//! Generic Agent Client Protocol (ACP) host for Termix.
//!
//! This module only speaks ACP JSON-RPC over stdio. It has no Harness-specific
//! branches; concrete Harness integration is supplied by the plugin manifest.

use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::time::timeout;

use super::HarnessModelOption;
use super::host::{build_minimal_env, validate_launch_path};
use super::protocol::{
    AgentEvent, ApprovalRequestEvent, ApproveDecision, ApproveParams, ApproveResult,
    CancelResult, CloseResult, DoneEvent, DoneStatus, ErrorEvent, HarnessError, McpServerConnection,
    PromptMessage, PromptParams, PromptResult, PromptRole, TextDeltaEvent, ToolCallEvent,
    ToolResultEvent, ToolResultStatus, UsageEvent, DEFAULT_INITIALIZE_TIMEOUT,
    DEFAULT_REQUEST_TIMEOUT, ERR_HARNESS_UNAVAILABLE, ERR_METHOD_NOT_FOUND, ERR_POLICY_DENIED,
    ERR_PROTOCOL_ERROR, ERR_TIMEOUT, JSONRPC_METHOD_NOT_FOUND, MAX_RECORD_BYTES,
};

const ACP_PROTOCOL_VERSION: u32 = 1;
const MAX_STDERR_TAIL: usize = 32 * 1024;
const ACP_CANCEL_GRACE: Duration = Duration::from_secs(3);
const ACP_SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
const TEXT_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct AcpSpawnConfig {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub workspace_dir: PathBuf,
    pub session_id: String,
    pub mcp: Option<McpServerConnection>,
    pub locale: String,
}

impl AcpSpawnConfig {
    pub fn new(
        command: impl Into<PathBuf>,
        args: Vec<String>,
        workspace_dir: impl Into<PathBuf>,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            command: command.into(),
            args,
            env: BTreeMap::new(),
            workspace_dir: workspace_dir.into(),
            session_id: session_id.into(),
            mcp: None,
            locale: "zh-CN".into(),
        }
    }
}

#[derive(Clone)]
struct AcpWriter {
    tx: Arc<StdMutex<Option<std::sync::mpsc::Sender<Vec<u8>>>>>,
}

impl AcpWriter {
    fn new(tx: std::sync::mpsc::Sender<Vec<u8>>) -> Self {
        Self {
            tx: Arc::new(StdMutex::new(Some(tx))),
        }
    }

    fn send(&self, value: &Value) -> Result<(), HarnessError> {
        let mut bytes = serde_json::to_vec(value)
            .map_err(|error| HarnessError::protocol(error.to_string()))?;
        if bytes.len() + 1 > MAX_RECORD_BYTES {
            return Err(HarnessError::protocol("ACP record exceeds 1 MiB limit"));
        }
        bytes.push(b'\n');
        let tx = self
            .tx
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| HarnessError::protocol("ACP stdin is closed"))?;
        tx.send(bytes)
            .map_err(|_| HarnessError::protocol("ACP stdin writer stopped"))
    }

    fn close(&self) {
        self.tx.lock().unwrap().take();
    }
}

type PendingMap =
    Arc<StdMutex<HashMap<String, oneshot::Sender<Result<Value, HarnessError>>>>>;

struct PendingPermission {
    id: Value,
    options: Vec<Value>,
}

struct AcpState {
    writer: AcpWriter,
    pending: PendingMap,
    permissions: Arc<StdMutex<HashMap<String, PendingPermission>>>,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
    termix_session_id: String,
    acp_session_id: StdMutex<Option<String>>,
    active_turn: StdMutex<Option<String>>,
    active_done: Notify,
    next_id: AtomicU64,
}

impl AcpState {
    fn request_id(&self) -> String {
        format!("acp-req-{}", self.next_id.fetch_add(1, Ordering::SeqCst))
    }

    fn active_turn_id(&self) -> String {
        self.active_turn
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "acp-turn".to_string())
    }

    fn emit(&self, event: AgentEvent) {
        let _ = self.event_tx.send(event);
    }

    fn send_error(&self, code: &str, message: impl Into<String>) {
        self.emit(AgentEvent::Error(ErrorEvent {
            session_id: self.termix_session_id.clone(),
            turn_id: self.active_turn.lock().unwrap().clone(),
            code: code.to_string(),
            message: message.into(),
            retryable: false,
        }));
    }
}

pub struct AcpHost {
    pid: u32,
    session_id: String,
    child: Arc<StdMutex<Option<Child>>>,
    state: Arc<AcpState>,
    event_rx: StdMutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
    stderr_tail: Arc<StdMutex<Vec<u8>>>,
    exited: Arc<AtomicBool>,
    intentional: Arc<AtomicBool>,
    seed_history: AtomicBool,
    session_close_supported: bool,
    model_info: StdMutex<Option<String>>,
    models: StdMutex<Vec<HarnessModelOption>>,
    model_id: StdMutex<Option<String>>,
    model_config_id: StdMutex<String>,
    effort_config_id: StdMutex<Option<String>>,
}

impl AcpHost {
    pub async fn start(config: AcpSpawnConfig) -> Result<Self, HarnessError> {
        validate_launch_path(&config.command)?;
        if config.session_id.trim().is_empty() {
            return Err(HarnessError::invalid_params("sessionId must not be empty"));
        }
        if !config.workspace_dir.is_dir() {
            return Err(HarnessError::new(
                ERR_HARNESS_UNAVAILABLE,
                format!(
                    "workspace directory does not exist: {}",
                    config.workspace_dir.display()
                ),
            ));
        }

        let mut command = Command::new(&config.command);
        command
            .args(&config.args)
            .current_dir(&config.workspace_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child_env = build_minimal_env(&config.env);
        prepend_executable_dir(&mut child_env, &config.command);
        command.env_clear().envs(child_env);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            command.creation_flags(CREATE_NEW_PROCESS_GROUP);
        }

        let mut child = command.spawn().map_err(|error| {
            HarnessError::new(
                ERR_HARNESS_UNAVAILABLE,
                format!("failed to start ACP agent: {error}"),
            )
        })?;
        let pid = child.id();
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(HarnessError::protocol("ACP stdio pipes are unavailable"));
        };

        let (out_tx, out_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let writer = AcpWriter::new(out_tx);
        thread::Builder::new()
            .name(format!("acp-stdin-{pid}"))
            .spawn(move || writer_loop(stdin, out_rx))
            .map_err(|error| HarnessError::protocol(format!("start ACP stdin writer: {error}")))?;

        let pending: PendingMap = Arc::new(StdMutex::new(HashMap::new()));
        let permissions = Arc::new(StdMutex::new(HashMap::new()));
        let (event_tx, event_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let child = Arc::new(StdMutex::new(Some(child)));
        let exited = Arc::new(AtomicBool::new(false));
        let intentional = Arc::new(AtomicBool::new(false));
        let stderr_tail = Arc::new(StdMutex::new(Vec::new()));
        let state = Arc::new(AcpState {
            writer: writer.clone(),
            pending: pending.clone(),
            permissions: permissions.clone(),
            event_tx,
            termix_session_id: config.session_id.clone(),
            acp_session_id: StdMutex::new(None),
            active_turn: StdMutex::new(None),
            active_done: Notify::new(),
            next_id: AtomicU64::new(1),
        });

        {
            let state = state.clone();
            let stdout = stdout;
            thread::Builder::new()
                .name(format!("acp-stdout-{pid}"))
                .spawn(move || stdout_loop(stdout, state))
                .map_err(|error| {
                    HarnessError::protocol(format!("start ACP stdout reader: {error}"))
                })?;
        }
        {
            let stderr_tail = stderr_tail.clone();
            thread::Builder::new()
                .name(format!("acp-stderr-{pid}"))
                .spawn(move || stderr_loop(stderr, stderr_tail))
                .map_err(|error| {
                    HarnessError::protocol(format!("start ACP stderr reader: {error}"))
                })?;
        }
        {
            let child = child.clone();
            let exited = exited.clone();
            let pending = pending.clone();
            let event_tx = state.event_tx.clone();
            let session_id = config.session_id.clone();
            let intentional = intentional.clone();
            thread::Builder::new()
                .name(format!("acp-monitor-{pid}"))
                .spawn(move || {
                    monitor_loop(child, exited, pending, event_tx, session_id, intentional)
                })
                .map_err(|error| {
                    HarnessError::protocol(format!("start ACP monitor: {error}"))
                })?;
        }

        let mut host = Self {
            pid,
            session_id: config.session_id,
            child,
            state,
            event_rx: StdMutex::new(Some(event_rx)),
            stderr_tail,
            exited,
            intentional,
            seed_history: AtomicBool::new(true),
            session_close_supported: false,
            model_info: StdMutex::new(None),
            models: StdMutex::new(Vec::new()),
            model_id: StdMutex::new(None),
            model_config_id: StdMutex::new("model".to_string()),
            effort_config_id: StdMutex::new(None),
        };

        let init_params = json!({
            "protocolVersion": ACP_PROTOCOL_VERSION,
            "clientCapabilities": {},
            "clientInfo": {
                "name": "termix",
                "version": env!("CARGO_PKG_VERSION"),
            }
        });
        let init = match host
            .request("initialize", init_params, DEFAULT_INITIALIZE_TIMEOUT)
            .await
        {
            Ok(value) => value,
            Err(error) => {
                host.terminate().await;
                return Err(error);
            }
        };
        if init.get("protocolVersion").and_then(Value::as_u64) != Some(ACP_PROTOCOL_VERSION as u64) {
            host.terminate().await;
            return Err(HarnessError::protocol(
                "ACP agent returned an unsupported protocolVersion",
            ));
        }
        host.session_close_supported = init
            .get("agentCapabilities")
            .and_then(|capabilities| capabilities.get("sessionCapabilities"))
            .and_then(|capabilities| capabilities.get("close"))
            .is_some();
        let supports_http = init
            .get("agentCapabilities")
            .and_then(|capabilities| capabilities.get("mcpCapabilities"))
            .and_then(|capabilities| capabilities.get("http"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if config.mcp.is_some() && !supports_http {
            host.terminate().await;
            return Err(HarnessError::new(
                ERR_HARNESS_UNAVAILABLE,
                "ACP agent does not advertise HTTP MCP support",
            ));
        }

        let mut mcp_servers = Vec::new();
        if let Some(mcp) = config.mcp.as_ref() {
            mcp_servers.push(json!({
                "type": "http",
                "name": if mcp.server_name.trim().is_empty() { "termix" } else { mcp.server_name.as_str() },
                "url": mcp.url,
                "headers": [{
                    "name": "Authorization",
                    "value": format!("Bearer {}", mcp.token),
                }],
            }));
        }
        let session_result = host
            .request(
                "session/new",
                json!({
                    "cwd": config.workspace_dir.to_string_lossy(),
                    "mcpServers": mcp_servers,
                }),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .await;
        let session = match session_result {
            Ok(value) => value,
            Err(error) => {
                host.terminate().await;
                return Err(error);
            }
        };
        let Some(acp_session_id) = session.get("sessionId").and_then(Value::as_str) else {
            host.terminate().await;
            return Err(HarnessError::protocol(
                "ACP session/new response is missing sessionId",
            ));
        };
        *host.state.acp_session_id.lock().unwrap() = Some(acp_session_id.to_string());
        host.apply_model_state(&session);
        let _ = config.locale;
        Ok(host)
    }

    pub fn event_receiver(&self) -> Option<mpsc::UnboundedReceiver<AgentEvent>> {
        self.event_rx.lock().unwrap().take()
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// 从 ACP `session/new` 的 `configOptions` 解析当前模型（只读展示）。
    pub fn model_info(&self) -> Option<String> {
        self.model_info.lock().unwrap().clone()
    }

    pub fn models(&self) -> Vec<HarnessModelOption> {
        self.models.lock().unwrap().clone()
    }

    pub fn model_id(&self) -> Option<String> {
        self.model_id.lock().unwrap().clone()
    }

    fn apply_model_state(&self, session: &Value) {
        let state = parse_model_state(session);
        *self.model_info.lock().unwrap() = state.model_info;
        *self.model_id.lock().unwrap() = state.model_id;
        *self.model_config_id.lock().unwrap() = state.config_id;
        *self.effort_config_id.lock().unwrap() = parse_effort_config_id(session);
        if !state.models.is_empty() {
            *self.models.lock().unwrap() = state.models;
        } else if self.model_id.lock().unwrap().is_none() {
            *self.models.lock().unwrap() = Vec::new();
        }
    }

    /// 通过 ACP 配置项切换模型（`session/set_config_option`），兼容 `session/set_model`。
    pub async fn set_model(&self, model_id: &str) -> Result<(), HarnessError> {
        let model_id = model_id.trim();
        if model_id.is_empty() {
            return Err(HarnessError::invalid_params("modelId must not be empty"));
        }
        {
            let models = self.models.lock().unwrap();
            if !models.is_empty() && !models.iter().any(|item| item.id == model_id) {
                return Err(HarnessError::invalid_params(format!(
                    "unknown model option: {model_id}"
                )));
            }
        }
        let acp_session_id = self
            .state
            .acp_session_id
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| HarnessError::protocol("ACP session is not initialized"))?;
        let config_id = self.model_config_id.lock().unwrap().clone();
        let result = self
            .request(
                "session/set_config_option",
                json!({
                    "sessionId": acp_session_id,
                    "configId": config_id,
                    "value": model_id,
                }),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .await;
        match result {
            Ok(value) => {
                if value.get("configOptions").is_some() {
                    self.apply_model_state(&value);
                } else {
                    self.set_model_local(model_id);
                }
                Ok(())
            }
            Err(error)
                if error.code == ERR_METHOD_NOT_FOUND
                    || error.message.to_ascii_lowercase().contains("method not found") =>
            {
                let value = self
                    .request(
                        "session/set_model",
                        json!({
                            "sessionId": acp_session_id,
                            "modelId": model_id,
                        }),
                        DEFAULT_REQUEST_TIMEOUT,
                    )
                    .await?;
                if value.get("configOptions").is_some() {
                    self.apply_model_state(&value);
                } else {
                    self.set_model_local(model_id);
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    fn set_model_local(&self, model_id: &str) {
        *self.model_id.lock().unwrap() = Some(model_id.to_string());
        let models = self.models.lock().unwrap();
        let display = models
            .iter()
            .find(|item| item.id == model_id)
            .map(|item| item.name.clone());
        *self.model_info.lock().unwrap() = display.or_else(|| Some(model_id.to_string()));
    }

    pub async fn set_effort(&self, effort: &str) -> Result<(), HarnessError> {
        let effort = effort.trim();
        if effort.is_empty() {
            return Err(HarnessError::invalid_params("effort must not be empty"));
        }
        let Some(config_id) = self.effort_config_id.lock().unwrap().clone() else {
            return Ok(());
        };
        let acp_session_id = self
            .state
            .acp_session_id
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| HarnessError::protocol("ACP session is not initialized"))?;
        match self
            .request(
                "session/set_config_option",
                json!({
                    "sessionId": acp_session_id,
                    "configId": config_id,
                    "value": effort,
                }),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .await
        {
            Ok(value) => {
                if value.get("configOptions").is_some() {
                    self.apply_model_state(&value);
                }
                Ok(())
            }
            Err(error)
                if error.code == ERR_METHOD_NOT_FOUND
                    || error.message.to_ascii_lowercase().contains("method not found") =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn is_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    pub fn stderr_tail(&self) -> String {
        String::from_utf8_lossy(&self.stderr_tail.lock().unwrap()).to_string()
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        request_timeout: Duration,
    ) -> Result<Value, HarnessError> {
        if self.is_exited() {
            return Err(HarnessError::new(
                ERR_HARNESS_UNAVAILABLE,
                "ACP agent process has exited",
            ));
        }
        let id = self.state.request_id();
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let (tx, rx) = oneshot::channel();
        self.state.pending.lock().unwrap().insert(id.clone(), tx);
        if let Err(error) = self.state.writer.send(&message) {
            self.state.pending.lock().unwrap().remove(&id);
            return Err(error);
        }
        match timeout(request_timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(HarnessError::protocol("ACP response channel closed")),
            Err(_) => {
                self.state.pending.lock().unwrap().remove(&id);
                Err(HarnessError::new(
                    ERR_TIMEOUT,
                    format!("ACP request timed out: {method}"),
                ))
            }
        }
    }

    pub async fn prompt(&self, params: PromptParams) -> Result<PromptResult, HarnessError> {
        params.validate()?;
        if params.session_id != self.session_id {
            return Err(HarnessError::invalid_params(
                "prompt sessionId does not match ACP host session",
            ));
        }
        if self.state.active_turn.lock().unwrap().is_some() {
            return Err(HarnessError::protocol("an ACP turn is already running"));
        }
        let Some(last_user) = params
            .messages
            .iter()
            .rev()
            .find(|message| matches!(message.role, PromptRole::User))
        else {
            return Err(HarnessError::invalid_params(
                "ACP prompt requires a user message",
            ));
        };
        let acp_session_id = self
            .state
            .acp_session_id
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| HarnessError::protocol("ACP session is not initialized"))?;
        let turn_id = params.turn_id.clone();
        let request_id = self.state.request_id();
        let should_seed = self.seed_history.load(Ordering::SeqCst);
        let prompt_text = if should_seed {
            seed_prompt_text(&params.messages)
        } else {
            last_user.content.clone()
        };
        let (tx, rx) = oneshot::channel();
        self.state.pending.lock().unwrap().insert(request_id.clone(), tx);
        *self.state.active_turn.lock().unwrap() = Some(turn_id.clone());
        let message = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": "session/prompt",
            "params": {
                "sessionId": acp_session_id,
                "prompt": [{
                    "type": "text",
                    "text": prompt_text,
                }],
            }
        });
        if let Err(error) = self.state.writer.send(&message) {
            self.state.pending.lock().unwrap().remove(&request_id);
            *self.state.active_turn.lock().unwrap() = None;
            return Err(error);
        }
        if should_seed {
            self.seed_history.store(false, Ordering::SeqCst);
        }

        let state = self.state.clone();
        let termix_session_id = self.session_id.clone();
        tokio::spawn(async move {
            let result = timeout(Duration::from_secs(30 * 60), rx).await;
            let status = match result {
                Ok(Ok(Ok(value))) => match value.get("stopReason").and_then(Value::as_str) {
                    Some("cancelled") => DoneStatus::Cancelled,
                    Some("refusal") => DoneStatus::Error,
                    _ => DoneStatus::Completed,
                },
                Ok(Ok(Err(error))) => {
                    state.emit(AgentEvent::Error(ErrorEvent {
                        session_id: termix_session_id.clone(),
                        turn_id: Some(turn_id.clone()),
                        code: error.code,
                        message: error.message,
                        retryable: false,
                    }));
                    DoneStatus::Error
                }
                _ => {
                    state.emit(AgentEvent::Error(ErrorEvent {
                        session_id: termix_session_id.clone(),
                        turn_id: Some(turn_id.clone()),
                        code: ERR_TIMEOUT.into(),
                        message: "ACP prompt timed out".into(),
                        retryable: false,
                    }));
                    DoneStatus::Error
                }
            };
            {
                let mut active = state.active_turn.lock().unwrap();
                *active = None;
                state.emit(AgentEvent::Done(DoneEvent {
                    session_id: termix_session_id,
                    turn_id,
                    status,
                    finish_reason: None,
                }));
            }
            state.active_done.notify_waiters();
        });

        Ok(PromptResult {
            session_id: params.session_id,
            turn_id: params.turn_id,
            accepted: true,
        })
    }

    pub async fn cancel(&self, session_id: &str) -> Result<CancelResult, HarnessError> {
        if session_id != self.session_id {
            return Err(HarnessError::invalid_params(
                "cancel sessionId does not match ACP host session",
            ));
        }
        if self.state.active_turn.lock().unwrap().is_none() {
            return Ok(CancelResult { cancelled: false });
        }
        let Some(acp_session_id) = self.state.acp_session_id.lock().unwrap().clone() else {
            return Ok(CancelResult { cancelled: false });
        };
        let notified = self.state.active_done.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        self.state.writer.send(&json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": acp_session_id },
        }))?;
        if timeout(ACP_CANCEL_GRACE, &mut notified).await.is_err() {
            self.terminate().await;
            return Ok(CancelResult { cancelled: false });
        }
        Ok(CancelResult { cancelled: true })
    }

    pub async fn approve(&self, params: ApproveParams) -> Result<ApproveResult, HarnessError> {
        let pending = self
            .state
            .permissions
            .lock()
            .unwrap()
            .remove(&params.request_id);
        let Some(pending) = pending else {
            return Ok(ApproveResult { accepted: false });
        };
        let option_id = select_permission_option(&pending.options, params.decision);
        let response = match option_id {
            Some(option_id) => json!({
                "jsonrpc": "2.0",
                "id": pending.id,
                "result": {
                    "outcome": {
                        "outcome": "selected",
                        "optionId": option_id,
                    }
                }
            }),
            None => json!({
                "jsonrpc": "2.0",
                "id": pending.id,
                "result": { "outcome": { "outcome": "cancelled" } }
            }),
        };
        self.state.writer.send(&response)?;
        Ok(ApproveResult { accepted: true })
    }

    pub async fn close_session(&self, session_id: &str) -> Result<CloseResult, HarnessError> {
        if session_id != self.session_id {
            return Ok(CloseResult { closed: false });
        }
        let acp_session_id = self.state.acp_session_id.lock().unwrap().clone();
        if let Some(acp_session_id) = acp_session_id {
            if self.session_close_supported {
                let _ = self
                    .request(
                        "session/close",
                        json!({ "sessionId": acp_session_id }),
                        Duration::from_secs(5),
                    )
                    .await;
            }
        }
        self.shutdown().await?;
        Ok(CloseResult { closed: true })
    }

    pub async fn shutdown(&self) -> Result<(), HarnessError> {
        self.intentional.store(true, Ordering::SeqCst);
        self.state.writer.close();
        for _ in 0..20 {
            if self.refresh_exited() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.terminate().await;
        Ok(())
    }

    pub async fn terminate(&self) {
        self.intentional.store(true, Ordering::SeqCst);
        self.state.writer.close();
        if self.refresh_exited() {
            return;
        }
        signal_process_tree(self.pid, false);
        for _ in 0..20 {
            if self.refresh_exited() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        signal_process_tree(self.pid, true);
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
        let _ = timeout(ACP_SHUTDOWN_GRACE, async {
            loop {
                if self.refresh_exited() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    }

    fn refresh_exited(&self) -> bool {
        if self.exited.load(Ordering::SeqCst) {
            return true;
        }
        let status = {
            let mut guard = self.child.lock().unwrap();
            let Some(child) = guard.as_mut() else {
                self.exited.store(true, Ordering::SeqCst);
                return true;
            };
            child.try_wait()
        };
        if let Ok(Some(_)) = status {
            self.exited.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    }
}

impl Drop for AcpHost {
    fn drop(&mut self) {
        let _ = self.state.writer.tx.lock().unwrap().take();
        if !self.exited.load(Ordering::SeqCst) {
            signal_process_tree(self.pid, true);
        }
    }
}

fn prepend_executable_dir(env: &mut BTreeMap<String, String>, command: &Path) {
    let Some(parent) = command.parent() else {
        return;
    };
    let parent = parent.to_string_lossy();
    let separator = if cfg!(windows) { ";" } else { ":" };
    let next = env
        .get("PATH")
        .filter(|value| !value.is_empty())
        .map(|existing| format!("{parent}{separator}{existing}"))
        .unwrap_or_else(|| parent.to_string());
    env.insert("PATH".to_string(), next);
}

fn writer_loop(mut stdin: ChildStdin, rx: std::sync::mpsc::Receiver<Vec<u8>>) {
    while let Ok(record) = rx.recv() {
        if stdin.write_all(&record).is_err() || stdin.flush().is_err() {
            break;
        }
    }
}

fn stderr_loop(mut stderr: impl Read, tail: Arc<StdMutex<Vec<u8>>>) {
    let mut buffer = [0_u8; 4096];
    loop {
        match stderr.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let mut guard = tail.lock().unwrap();
                guard.extend_from_slice(&buffer[..count]);
                if guard.len() > MAX_STDERR_TAIL {
                    let remove = guard.len() - MAX_STDERR_TAIL;
                    guard.drain(..remove);
                }
            }
        }
    }
}

fn monitor_loop(
    child: Arc<StdMutex<Option<Child>>>,
    exited: Arc<AtomicBool>,
    pending: PendingMap,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
    session_id: String,
    intentional: Arc<AtomicBool>,
) {
    loop {
        let status = {
            let mut guard = child.lock().unwrap();
            let Some(child) = guard.as_mut() else {
                exited.store(true, Ordering::SeqCst);
                break;
            };
            child.try_wait()
        };
        match status {
            Ok(Some(status)) => {
                exited.store(true, Ordering::SeqCst);
                let error = HarnessError::new(
                    ERR_HARNESS_UNAVAILABLE,
                    format!("ACP agent exited: {status}"),
                );
                fail_pending_on_exit(
                    &pending,
                    &event_tx,
                    &session_id,
                    error,
                    !intentional.load(Ordering::SeqCst),
                );
                break;
            }
            Ok(None) => {
                if exited.load(Ordering::SeqCst) {
                    let error =
                        HarnessError::new(ERR_HARNESS_UNAVAILABLE, "ACP agent exited");
                    fail_pending_on_exit(
                        &pending,
                        &event_tx,
                        &session_id,
                        error,
                        !intentional.load(Ordering::SeqCst),
                    );
                    break;
                }
            }
            Err(error) => {
                exited.store(true, Ordering::SeqCst);
                let error = HarnessError::protocol(format!("ACP monitor failed: {error}"));
                fail_pending_on_exit(
                    &pending,
                    &event_tx,
                    &session_id,
                    error,
                    !intentional.load(Ordering::SeqCst),
                );
                break;
            }
        }
        thread::sleep(Duration::from_millis(40));
    }
}

fn fail_pending_on_exit(
    pending: &PendingMap,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
    session_id: &str,
    error: HarnessError,
    emit_error: bool,
) {
    for (_, waiter) in pending.lock().unwrap().drain() {
        let _ = waiter.send(Err(error.clone()));
    }
    if emit_error {
        let _ = event_tx.send(AgentEvent::Error(ErrorEvent {
            session_id: session_id.to_string(),
            turn_id: None,
            code: error.code,
            message: error.message,
            retryable: false,
        }));
    }
}

fn seed_prompt_text(messages: &[PromptMessage]) -> String {
    const MAX_HISTORY_MESSAGES: usize = 20;
    const MAX_HISTORY_CHARS: usize = 12_000;
    let non_empty: Vec<&PromptMessage> = messages
        .iter()
        .filter(|message| !message.content.trim().is_empty())
        .collect();
    let Some(current_message) = non_empty.last() else {
        return String::new();
    };
    let start = non_empty.len().saturating_sub(MAX_HISTORY_MESSAGES);
    let selected = &non_empty[start..];
    if selected.len() <= 1 {
        return current_message.content.trim().to_string();
    }
    let current = current_message.content.trim();
    let mut budget = MAX_HISTORY_CHARS;
    let mut history_rev = Vec::new();
    for message in selected[..selected.len() - 1].iter().rev() {
        if budget == 0 {
            break;
        }
        let content = tail_chars(message.content.trim(), budget);
        budget = budget.saturating_sub(content.chars().count());
        let label = match message.role {
            PromptRole::Assistant => "assistant",
            PromptRole::User => "user",
            PromptRole::System => "system",
        };
        history_rev.push(format!("{label}: {content}"));
    }
    history_rev.reverse();
    format!(
        "Conversation history (limited to recent context):\n{}\n\nCurrent request:\n{}",
        history_rev.join("\n"),
        current
    )
}

fn tail_chars(input: &str, max_chars: usize) -> String {
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let skip = count.saturating_sub(max_chars.saturating_sub(1));
    let mut out = String::from("…");
    out.extend(input.chars().skip(skip));
    out
}

fn stdout_loop(stdout: impl Read, state: Arc<AcpState>) {
    let mut reader = BufReader::new(stdout);
    loop {
        let line = match read_bounded_line(&mut reader, MAX_RECORD_BYTES) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(_) => {
                state.send_error(ERR_PROTOCOL_ERROR, "ACP record exceeded 1 MiB limit");
                break;
            }
        };
        let value: Value = match serde_json::from_slice(&line) {
            Ok(value) => value,
            Err(_) => {
                state.send_error(ERR_PROTOCOL_ERROR, "malformed ACP JSON record");
                continue;
            }
        };
        let Some(object) = value.as_object() else {
            state.send_error(ERR_PROTOCOL_ERROR, "ACP record must be a JSON object");
            continue;
        };
        if let Some(id) = object.get("id") {
            let key = json_id_key(id);
            if object.contains_key("result") || object.contains_key("error") {
                let waiter = state.pending.lock().unwrap().remove(&key);
                if let Some(waiter) = waiter {
                    let result = if let Some(error) = object.get("error") {
                        Err(HarnessError::new(
                            ERR_PROTOCOL_ERROR,
                            error
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("ACP JSON-RPC error"),
                        ))
                    } else {
                        Ok(object.get("result").cloned().unwrap_or(Value::Null))
                    };
                    let _ = waiter.send(result);
                }
            } else if let Some(method) = object.get("method").and_then(Value::as_str) {
                handle_agent_request(&state, id, key, method, object.get("params"));
            }
            continue;
        }
        if let Some(method) = object.get("method").and_then(Value::as_str) {
            if method == "session/update" {
                if let Some(params) = object.get("params") {
                    translate_update(&state, params);
                }
            }
        }
    }
}

fn handle_agent_request(
    state: &AcpState,
    id: &Value,
    key: String,
    method: &str,
    params: Option<&Value>,
) {
    if method != "session/request_permission" {
        let response = json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": JSONRPC_METHOD_NOT_FOUND,
                "message": format!("unsupported ACP method: {method}"),
            }
        });
        let _ = state.writer.send(&response);
        return;
    }
    let params = params.cloned().unwrap_or(Value::Null);
    let tool_call = params.get("toolCall").cloned().unwrap_or(Value::Null);
    let tool_name = tool_call
        .get("title")
        .and_then(Value::as_str)
        .or_else(|| tool_call.get("name").and_then(Value::as_str))
        .unwrap_or("ACP tool");
    let kind = tool_call.get("kind").and_then(Value::as_str).unwrap_or("");
    let risk = if matches!(kind, "edit" | "delete" | "move" | "execute") {
        "write"
    } else {
        "read"
    };
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    state.permissions.lock().unwrap().insert(
        key.clone(),
        PendingPermission {
            id: id.clone(),
            options: options.clone(),
        },
    );
    state.emit(AgentEvent::ApprovalRequest(ApprovalRequestEvent {
        session_id: state.termix_session_id.clone(),
        turn_id: state.active_turn_id(),
        request_id: key,
        tool_name: tool_name.to_string(),
        arguments: tool_call.get("rawInput").cloned().unwrap_or_else(|| json!({})),
        risk: risk.to_string(),
        summary: tool_name.to_string(),
    }));
}

fn translate_update(state: &AcpState, params: &Value) {
    let update = params.get("update").unwrap_or(&Value::Null);
    let kind = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    match kind {
        "agent_message_chunk" => {
            let text = update
                .get("content")
                .and_then(|content| content.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            for chunk in split_text(text, TEXT_CHUNK_BYTES) {
                state.emit(AgentEvent::TextDelta(TextDeltaEvent {
                    session_id: state.termix_session_id.clone(),
                    turn_id: state.active_turn_id(),
                    text: chunk,
                }));
            }
        }
        "tool_call" => {
            let call_id = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("acp-call");
            let name = update
                .get("title")
                .and_then(Value::as_str)
                .or_else(|| update.get("name").and_then(Value::as_str))
                .unwrap_or("");
            if !allowed_tool(name) {
                state.emit(AgentEvent::Error(ErrorEvent {
                    session_id: state.termix_session_id.clone(),
                    turn_id: state.active_turn.lock().unwrap().clone(),
                    code: ERR_POLICY_DENIED.into(),
                    message: format!("blocked non-Termix ACP tool: {name}"),
                    retryable: false,
                }));
                if let Some(session_id) = state.acp_session_id.lock().unwrap().clone() {
                    let _ = state.writer.send(&json!({
                        "jsonrpc": "2.0",
                        "method": "session/cancel",
                        "params": { "sessionId": session_id },
                    }));
                }
                return;
            }
            state.emit(AgentEvent::ToolCall(ToolCallEvent {
                session_id: state.termix_session_id.clone(),
                turn_id: state.active_turn_id(),
                call_id: call_id.to_string(),
                name: name.to_string(),
                arguments: update
                    .get("rawInput")
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            }));
        }
        "tool_call_update" => {
            let call_id = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("acp-call");
            let status = update
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("");
            if status == "in_progress" || status == "pending" {
                return;
            }
            let output = tool_content_text(update);
            let ok = matches!(status, "completed" | "ok" | "success");
            state.emit(AgentEvent::ToolResult(ToolResultEvent {
                session_id: state.termix_session_id.clone(),
                turn_id: state.active_turn_id(),
                call_id: call_id.to_string(),
                status: if ok {
                    ToolResultStatus::Ok
                } else {
                    ToolResultStatus::Error
                },
                output: Some(output),
                truncated: false,
                duration_ms: None,
            }));
        }
        "usage_update" => {
            let tokens = update.get("tokens").unwrap_or(update);
            let input = tokens.get("input").and_then(Value::as_u64);
            let output = tokens.get("output").and_then(Value::as_u64);
            state.emit(AgentEvent::Usage(UsageEvent {
                session_id: state.termix_session_id.clone(),
                turn_id: Some(state.active_turn_id()),
                input_tokens: input,
                output_tokens: output,
                duration_ms: None,
            }));
        }
        _ => {}
    }
}

fn allowed_tool(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let base = lower
        .strip_prefix("mcp__termix__")
        .or_else(|| lower.strip_prefix("termix__"))
        .or_else(|| lower.strip_prefix("termix_"))
        .or_else(|| lower.strip_prefix("termix."))
        .unwrap_or(lower.as_str());
    matches!(
        base,
        "get_system_info"
            | "get_metrics"
            | "list_processes"
            | "inspect_services"
            | "inspect_ports"
            | "read_journal"
            | "restart_service"
    )
}

fn tool_content_text(update: &Value) -> String {
    let mut output = String::new();
    if let Some(items) = update.get("content").and_then(Value::as_array) {
        for item in items {
            if let Some(text) = item
                .get("content")
                .and_then(|content| content.get("text"))
                .and_then(Value::as_str)
                .or_else(|| item.get("text").and_then(Value::as_str))
            {
                output.push_str(text);
            }
        }
    }
    if output.is_empty() {
        if let Some(text) = update
            .get("rawOutput")
            .and_then(|raw| raw.get("text"))
            .and_then(Value::as_str)
        {
            output.push_str(text);
        }
    }
    output
}

fn select_permission_option(options: &[Value], decision: ApproveDecision) -> Option<String> {
    let preferred: &[&str] = match decision {
        ApproveDecision::AllowOnce => &["allow_once"],
        ApproveDecision::AllowSession => &["allow_always"],
        ApproveDecision::Deny => &["reject_once", "reject_always"],
    };
    for wanted in preferred.iter().copied() {
        for option in options {
            let kind = option.get("kind").and_then(Value::as_str).unwrap_or("");
            if kind == wanted || kind.eq_ignore_ascii_case(&wanted.replace('_', "-")) {
                if let Some(option_id) = option.get("optionId").and_then(Value::as_str) {
                    return Some(option_id.to_string());
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone, Default)]
struct AcpModelState {
    config_id: String,
    models: Vec<HarnessModelOption>,
    model_id: Option<String>,
    model_info: Option<String>,
}

fn parse_model_state(session: &Value) -> AcpModelState {
    let mut state = AcpModelState {
        config_id: "model".into(),
        ..Default::default()
    };
    let Some(options) = session.get("configOptions").and_then(Value::as_array) else {
        return state;
    };
    let Some(model) = options.iter().find(|entry| {
        entry.get("category").and_then(Value::as_str) == Some("model")
            || entry.get("id").and_then(Value::as_str) == Some("model")
    }) else {
        return state;
    };
    if let Some(id) = model
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        state.config_id = id.to_string();
    }
    let current = model
        .get("currentValue")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let mut models: Vec<HarnessModelOption> = Vec::new();
    if let Some(list) = model.get("options").and_then(Value::as_array) {
        for option in list {
            let Some(value) = option
                .get("value")
                .or_else(|| option.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                continue;
            };
            let name = option
                .get("name")
                .or_else(|| option.get("label"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(value);
            let context_window = [
                "context_window",
                "contextWindow",
                "context_length",
                "max_model_len",
                "max_context_length",
            ]
            .iter()
            .find_map(|key| option.get(*key).and_then(Value::as_u64))
            .filter(|limit| *limit > 0)
            .or_else(|| super::model_sources::context_window_from_id(value));
            if let Some(existing) = models
                .iter_mut()
                .find(|item| item.id == value)
            {
                if existing.context_window.is_none() {
                    existing.context_window = context_window;
                }
            } else {
                models.push(HarnessModelOption {
                    id: value.to_string(),
                    name: name.to_string(),
                    context_window,
                });
            }
        }
    }
    if let Some(current) = current.as_deref() {
        if !models.iter().any(|item| item.id == current) {
            models.push(HarnessModelOption {
                id: current.to_string(),
                name: current.to_string(),
                context_window: None,
            });
        }
        let display = models
            .iter()
            .find(|item| item.id == current)
            .map(|item| item.name.clone())
            .unwrap_or_else(|| current.to_string());
        state.model_info = Some(display);
    }
    state.model_id = current;
    state.models = models;
    state
}

fn parse_effort_config_id(session: &Value) -> Option<String> {
    let options = session.get("configOptions").and_then(Value::as_array)?;
    let option = options.iter().find(|entry| {
        let id = entry
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let category = entry
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        id.contains("effort")
            || id.contains("thinking")
            || id.contains("reasoning")
            || category == "thought_level"
            || category.contains("effort")
            || category.contains("thinking")
    })?;
    option
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// 从 ACP `session/new` 返回的 `configOptions` 中解析当前模型名称。
#[cfg(test)]
fn parse_model_info(session: &Value) -> Option<String> {
    parse_model_state(session).model_info
}

fn json_id_key(id: &Value) -> String {
    match id {
        Value::String(value) => value.clone(),
        other => other.to_string(),
    }
}

fn split_text(text: &str, max_bytes: usize) -> Vec<String> {
    if text.len() <= max_bytes {
        return vec![text.to_string()];
    }
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if current.len() + ch.len_utf8() > max_bytes && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        current.push(ch);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn read_bounded_line(reader: &mut impl BufRead, max_bytes: usize) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Ok(Some(line))
            };
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.map(|index| index + 1).unwrap_or(available.len());
        if line.len() + take > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "record too large",
            ));
        }
        line.extend_from_slice(&available[..take]);
        reader.consume(take);
        if newline.is_some() {
            while line.last().is_some_and(|byte| matches!(byte, b'\n' | b'\r')) {
                line.pop();
            }
            return Ok(Some(line));
        }
    }
}

fn signal_process_tree(pid: u32, force: bool) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        let signal = if force { "-KILL" } else { "-TERM" };
        let target = format!("-{pid}");
        let kill = if Path::new("/bin/kill").exists() {
            "/bin/kill"
        } else {
            "kill"
        };
        let _ = Command::new(kill)
            .args([signal, &target])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        let pid = pid.to_string();
        let mut command = Command::new("taskkill");
        command.args(["/PID", &pid, "/T"]);
        if force {
            command.arg("/F");
        }
        let _ = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_permission_option_by_decision() {
        let options = vec![
            json!({"optionId": "a1", "kind": "allow_once"}),
            json!({"optionId": "a2", "kind": "allow_always"}),
            json!({"optionId": "r1", "kind": "reject_once"}),
        ];
        assert_eq!(
            select_permission_option(&options, ApproveDecision::AllowOnce).as_deref(),
            Some("a1")
        );
        assert_eq!(
            select_permission_option(&options, ApproveDecision::AllowSession).as_deref(),
            Some("a2")
        );
        assert_eq!(
            select_permission_option(&options, ApproveDecision::Deny).as_deref(),
            Some("r1")
        );
    }

    #[test]
    fn only_termix_readonly_tools_are_allowed() {
        assert!(allowed_tool("termix_get_system_info"));
        assert!(allowed_tool("mcp__termix__get_system_info"));
        assert!(allowed_tool("termix__get_system_info"));
        assert!(allowed_tool("termix_restart_service"));
        assert!(allowed_tool("get_system_info"));
        assert!(allowed_tool("mcp__termix__restart_service"));
        assert!(!allowed_tool("shell"));
        assert!(!allowed_tool("edit"));
        assert!(!allowed_tool("summarize termix documentation"));
        assert!(!allowed_tool("termix_shell"));
    }

    #[test]
    fn permission_mapping_does_not_escalate_allow_once() {
        let always_only = vec![json!({"optionId": "a2", "kind": "allow_always"})];
        assert_eq!(
            select_permission_option(&always_only, ApproveDecision::AllowOnce),
            None
        );
        let once_only = vec![json!({"optionId": "a1", "kind": "allow_once"})];
        assert_eq!(
            select_permission_option(&once_only, ApproveDecision::AllowSession),
            None
        );
    }

    #[test]
    fn seeds_history_for_first_acp_prompt() {
        let messages = vec![
            PromptMessage {
                role: PromptRole::User,
                content: "first".into(),
            },
            PromptMessage {
                role: PromptRole::Assistant,
                content: "reply".into(),
            },
            PromptMessage {
                role: PromptRole::User,
                content: "second".into(),
            },
        ];
        let seeded = seed_prompt_text(&messages);
        assert!(seeded.contains("user: first"));
        assert!(seeded.contains("assistant: reply"));
        assert!(seeded.ends_with("Current request:\nsecond"));
        assert_eq!(
            seed_prompt_text(&[PromptMessage {
                role: PromptRole::User,
                content: "only".into(),
            }]),
            "only"
        );
    }

    #[test]
    fn parses_model_info_from_acp_config_options() {
        let session = json!({
            "sessionId": "s1",
            "configOptions": [
                {
                    "id": "mode",
                    "category": "mode",
                    "currentValue": "build",
                    "options": [{"value": "build", "name": "Build"}]
                },
                {
                    "id": "model",
                    "category": "model",
                    "currentValue": "opencode/big-pickle",
                    "options": [
                        {"value": "opencode/big-pickle", "name": "OpenCode / Big Pickle"}
                    ]
                }
            ]
        });
        assert_eq!(
            parse_model_info(&session).as_deref(),
            Some("OpenCode / Big Pickle")
        );
        let fallback = json!({
            "configOptions": [{
                "category": "model",
                "currentValue": "opencode/custom"
            }]
        });
        assert_eq!(parse_model_info(&fallback).as_deref(), Some("opencode/custom"));
        assert_eq!(parse_model_info(&json!({})), None);
    }

    #[test]
    fn parses_model_option_list_and_default() {
        let session = json!({
            "configOptions": [{
                "id": "model",
                "category": "model",
                "currentValue": "gpt-5",
                "options": [
                    {"value": "gpt-5", "name": "GPT-5"},
                    {"value": "claude-sonnet-4", "name": "Claude Sonnet 4"},
                    {"value": "gpt-5", "name": "duplicate"}
                ]
            }]
        });
        let state = parse_model_state(&session);
        assert_eq!(state.config_id, "model");
        assert_eq!(state.model_id.as_deref(), Some("gpt-5"));
        assert_eq!(state.model_info.as_deref(), Some("GPT-5"));
        assert_eq!(
            state.models,
            vec![
                HarnessModelOption {
                    id: "gpt-5".into(),
                    name: "GPT-5".into(),
                    context_window: None,
                },
                HarnessModelOption {
                    id: "claude-sonnet-4".into(),
                    name: "Claude Sonnet 4".into(),
                    context_window: None,
                }
            ]
        );
        let missing = parse_model_state(&json!({"configOptions": []}));
        assert!(missing.models.is_empty());
        assert!(missing.model_id.is_none());
    }
}

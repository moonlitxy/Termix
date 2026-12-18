//! 通用 Harness 插件宿主。
//!
//! 只认识 Termix Harness Protocol v1，不包含任何具体 Harness 的适配分支。
//! 使用标准库子进程与专用 I/O 线程，避免为 Tokio 引入额外 `process` feature。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender as StdSender;
use std::sync::{Arc, Mutex as StdMutex};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

use super::protocol::{
    encode_record, error_response, parse_agent_event, parse_incoming_record, request_envelope,
    AgentEvent, ApproveParams, ApproveResult, CancelParams, CancelResult, ClientInfo, CloseParams,
    CloseResult, ErrorEvent, HarnessCapabilities, HarnessError, HarnessRuntimeSelection,
    IncomingRpc, InitializeParams, InitializeResult, McpServerConnection, PingResult, PromptParams,
    PromptResult, ToolResultAccumulator, ToolResultChunkEvent, DEFAULT_INITIALIZE_TIMEOUT,
    DEFAULT_REQUEST_TIMEOUT, ERR_HARNESS_UNAVAILABLE, ERR_METHOD_NOT_FOUND, ERR_PROTOCOL_ERROR,
    ERR_TIMEOUT, MAX_RECORD_BYTES, MAX_STDERR_TAIL_BYTES, METHOD_HOST_PING, METHOD_HOST_SHUTDOWN,
    METHOD_INITIALIZE, METHOD_SESSION_APPROVE, METHOD_SESSION_CANCEL, METHOD_SESSION_CLOSE,
    METHOD_SESSION_PROMPT, PROTOCOL_V1,
};

const MINIMAL_ENV_KEYS: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "PATH",
    "PATHEXT",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
];

#[derive(Debug, Clone)]
pub struct PluginSpawnConfig {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub workspace_dir: PathBuf,
    pub session_id: String,
    pub client_version: String,
    pub locale: String,
    pub env: BTreeMap<String, String>,
    pub capabilities: HarnessCapabilities,
    pub mcp: Option<McpServerConnection>,
    pub harness: Option<HarnessRuntimeSelection>,
}

impl PluginSpawnConfig {
    pub fn new(
        command: impl Into<PathBuf>,
        args: Vec<String>,
        workspace_dir: impl Into<PathBuf>,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            command: command.into(),
            args,
            workspace_dir: workspace_dir.into(),
            session_id: session_id.into(),
            client_version: env!("CARGO_PKG_VERSION").to_string(),
            locale: "zh-CN".to_string(),
            env: BTreeMap::new(),
            capabilities: HarnessCapabilities::host_default(),
            mcp: None,
            harness: None,
        }
    }
}

#[derive(Clone)]
struct WriterHandle {
    tx: Arc<StdMutex<Option<StdSender<Vec<u8>>>>>,
}

impl WriterHandle {
    fn new(tx: StdSender<Vec<u8>>) -> Self {
        Self {
            tx: Arc::new(StdMutex::new(Some(tx))),
        }
    }

    fn send_json(&self, value: &Value) -> Result<(), HarnessError> {
        let record = encode_record(value)?;
        let tx = self
            .tx
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| HarnessError::protocol("plugin stdin is closed"))?;
        tx.send(record)
            .map_err(|_| HarnessError::protocol("plugin stdin writer stopped"))
    }

    fn close(&self) {
        self.tx.lock().unwrap().take();
    }
}

type PendingMap = Arc<StdMutex<HashMap<String, oneshot::Sender<Result<Value, HarnessError>>>>>;

/// 已启动并完成握手的插件适配器子进程。
pub struct PluginHost {
    pid: u32,
    session_id: String,
    child: Arc<StdMutex<Option<Child>>>,
    writer: WriterHandle,
    pending: PendingMap,
    event_rx: StdMutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
    stderr_tail: Arc<StdMutex<VecDeque<u8>>>,
    exited: Arc<AtomicBool>,
    intentional: Arc<AtomicBool>,
    active_turns: Arc<StdMutex<HashSet<String>>>,
    initialize_result: Option<InitializeResult>,
    next_id: AtomicU64,
}

impl PluginHost {
    pub async fn spawn(config: PluginSpawnConfig) -> Result<Self, HarnessError> {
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
        prepend_executable_dir_to_path(&mut child_env, &config.command);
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

        let mut child = command.spawn().map_err(|e| {
            HarnessError::new(
                ERR_HARNESS_UNAVAILABLE,
                format!("failed to start plugin adapter: {e}"),
            )
        })?;
        let pid = child.id();

        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(HarnessError::protocol("plugin stdio pipes are unavailable"));
        };

        let (out_tx, out_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let writer = WriterHandle::new(out_tx);
        if let Err(error) = thread::Builder::new()
            .name(format!("harness-stdin-{pid}"))
            .spawn(move || writer_loop(stdin, out_rx))
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(HarnessError::protocol(format!(
                "failed to start stdin writer: {error}"
            )));
        }

        let pending: PendingMap = Arc::new(StdMutex::new(HashMap::new()));
        let stderr_tail = Arc::new(StdMutex::new(VecDeque::new()));
        let exited = Arc::new(AtomicBool::new(false));
        let intentional = Arc::new(AtomicBool::new(false));
        let abnormal_reported = Arc::new(AtomicBool::new(false));
        let active_turns = Arc::new(StdMutex::new(HashSet::new()));
        let (event_tx, event_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let child = Arc::new(StdMutex::new(Some(child)));

        {
            let pending = pending.clone();
            let writer = writer.clone();
            let event_tx = event_tx.clone();
            let intentional = intentional.clone();
            let abnormal_reported = abnormal_reported.clone();
            let active_turns = active_turns.clone();
            let session_id = config.session_id.clone();
            if let Err(error) = thread::Builder::new()
                .name(format!("harness-stdout-{pid}"))
                .spawn(move || {
                    stdout_loop(
                        pid,
                        stdout,
                        writer,
                        pending,
                        event_tx,
                        active_turns,
                        intentional,
                        abnormal_reported,
                        session_id,
                    )
                })
            {
                abort_child(&child);
                return Err(HarnessError::protocol(format!(
                    "failed to start stdout reader: {error}"
                )));
            }
        }

        {
            let stderr_tail = stderr_tail.clone();
            if let Err(error) = thread::Builder::new()
                .name(format!("harness-stderr-{pid}"))
                .spawn(move || stderr_loop(stderr, stderr_tail))
            {
                abort_child(&child);
                return Err(HarnessError::protocol(format!(
                    "failed to start stderr reader: {error}"
                )));
            }
        }

        {
            let monitor_child = child.clone();
            let thread_child = child.clone();
            let pending = pending.clone();
            let event_tx = event_tx.clone();
            let exited = exited.clone();
            let intentional = intentional.clone();
            let abnormal_reported = abnormal_reported.clone();
            let active_turns = active_turns.clone();
            let session_id = config.session_id.clone();
            if let Err(error) = thread::Builder::new()
                .name(format!("harness-monitor-{pid}"))
                .spawn(move || {
                    monitor_loop(
                        thread_child,
                        pending,
                        event_tx,
                        exited,
                        intentional,
                        abnormal_reported,
                        active_turns,
                        session_id,
                    )
                })
            {
                abort_child(&monitor_child);
                return Err(HarnessError::protocol(format!(
                    "failed to start process monitor: {error}"
                )));
            }
        }

        let host = Self {
            pid,
            session_id: config.session_id.clone(),
            child,
            writer,
            pending,
            event_rx: StdMutex::new(Some(event_rx)),
            stderr_tail,
            exited,
            intentional,
            active_turns,
            initialize_result: None,
            next_id: AtomicU64::new(1),
        };

        let params = InitializeParams {
            protocol: PROTOCOL_V1.to_string(),
            client: ClientInfo {
                name: "termix".to_string(),
                version: config.client_version,
            },
            session_id: config.session_id,
            workspace_dir: config.workspace_dir.to_string_lossy().to_string(),
            locale: config.locale,
            capabilities: config.capabilities,
            mcp: config.mcp,
            harness: config.harness,
        };
        let result = match host
            .initialize_value(&params, DEFAULT_INITIALIZE_TIMEOUT)
            .await
        {
            Ok(result) => result,
            Err(error) => {
                host.terminate().await;
                return Err(error);
            }
        };
        let mut host = host;
        host.initialize_result = Some(result);
        Ok(host)
    }

    async fn initialize_value(
        &self,
        params: &InitializeParams,
        request_timeout: Duration,
    ) -> Result<InitializeResult, HarnessError> {
        let value = self
            .request_internal(METHOD_INITIALIZE, params, request_timeout)
            .await?;
        let result: InitializeResult = serde_json::from_value(value)
            .map_err(|e| HarnessError::protocol(format!("invalid initialize result: {e}")))?;
        result.validate()?;
        Ok(result)
    }

    pub fn event_receiver(&self) -> Option<mpsc::UnboundedReceiver<AgentEvent>> {
        self.event_rx.lock().unwrap().take()
    }

    pub fn initialize_result(&self) -> Option<&InitializeResult> {
        self.initialize_result.as_ref()
    }

    /// 插件在握手结果中提供的只读模型信息。
    pub fn model_info(&self) -> Option<String> {
        self.initialize_result
            .as_ref()
            .and_then(|result| result.model.clone())
            .map(|model| model.trim().to_string())
            .filter(|model| !model.is_empty())
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn is_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    pub fn stderr_tail(&self) -> String {
        let tail = self.stderr_tail.lock().unwrap();
        String::from_utf8_lossy(&tail.iter().copied().collect::<Vec<_>>()).to_string()
    }

    pub async fn request(
        &self,
        method: &str,
        params: impl Serialize,
        request_timeout: Duration,
    ) -> Result<Value, HarnessError> {
        let params =
            serde_json::to_value(params).map_err(|e| HarnessError::protocol(e.to_string()))?;
        self.request_internal(method, params, request_timeout).await
    }

    async fn request_internal(
        &self,
        method: &str,
        params: impl Serialize,
        request_timeout: Duration,
    ) -> Result<Value, HarnessError> {
        if self.is_exited() {
            return Err(HarnessError::new(
                ERR_HARNESS_UNAVAILABLE,
                "plugin process has exited",
            ));
        }
        let id = format!("req-{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        let message = request_envelope(&id, method, params)?;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        if let Err(error) = self.writer.send_json(&message) {
            self.pending.lock().unwrap().remove(&id);
            return Err(error);
        }
        match timeout(request_timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(HarnessError::protocol(
                "plugin response channel closed unexpectedly",
            )),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(HarnessError::new(
                    ERR_TIMEOUT,
                    format!(
                        "request timed out after {} ms: {method}",
                        request_timeout.as_millis()
                    ),
                ))
            }
        }
    }

    pub async fn prompt(&self, params: PromptParams) -> Result<PromptResult, HarnessError> {
        params.validate()?;
        self.ensure_session(&params.session_id)?;
        let turn_id = params.turn_id.clone();
        self.active_turns.lock().unwrap().insert(turn_id.clone());
        let response = self
            .request_internal(METHOD_SESSION_PROMPT, params, DEFAULT_REQUEST_TIMEOUT)
            .await;
        let result = match response {
            Ok(value) => serde_json::from_value::<PromptResult>(value)
                .map_err(|e| HarnessError::protocol(format!("invalid prompt result: {e}"))),
            Err(error) => Err(error),
        };
        let result = match result {
            Ok(result) if result.session_id != self.session_id || result.turn_id != turn_id => {
                self.active_turns.lock().unwrap().remove(&turn_id);
                Err(HarnessError::protocol(
                    "session/prompt response does not match request identifiers",
                ))
            }
            Ok(result) if !result.accepted => {
                self.active_turns.lock().unwrap().remove(&turn_id);
                Ok(result)
            }
            Ok(result) => Ok(result),
            Err(error) => {
                self.active_turns.lock().unwrap().remove(&turn_id);
                Err(error)
            }
        };
        result
    }

    pub async fn cancel(&self, session_id: &str) -> Result<CancelResult, HarnessError> {
        self.ensure_session(session_id)?;
        let response = self
            .request_internal(
                METHOD_SESSION_CANCEL,
                CancelParams {
                    session_id: session_id.to_string(),
                },
                Duration::from_secs(10),
            )
            .await;
        match response {
            Ok(value) => {
                let result: CancelResult = serde_json::from_value(value)
                    .map_err(|e| HarnessError::protocol(format!("invalid cancel result: {e}")))?;
                if !result.cancelled {
                    self.terminate().await;
                }
                Ok(result)
            }
            Err(error) => {
                if error.code == ERR_TIMEOUT {
                    self.terminate().await;
                }
                Err(error)
            }
        }
    }

    pub async fn approve(&self, params: ApproveParams) -> Result<ApproveResult, HarnessError> {
        if params.session_id.trim().is_empty()
            || params.turn_id.trim().is_empty()
            || params.request_id.trim().is_empty()
        {
            return Err(HarnessError::invalid_params(
                "approval must contain sessionId, turnId and requestId",
            ));
        }
        self.ensure_session(&params.session_id)?;
        let value = self
            .request_internal(METHOD_SESSION_APPROVE, params, DEFAULT_REQUEST_TIMEOUT)
            .await?;
        serde_json::from_value(value)
            .map_err(|e| HarnessError::protocol(format!("invalid approve result: {e}")))
    }

    pub async fn close_session(&self, session_id: &str) -> Result<CloseResult, HarnessError> {
        self.ensure_session(session_id)?;
        let value = self
            .request_internal(
                METHOD_SESSION_CLOSE,
                CloseParams {
                    session_id: session_id.to_string(),
                },
                Duration::from_secs(10),
            )
            .await?;
        let result: CloseResult = serde_json::from_value(value)
            .map_err(|e| HarnessError::protocol(format!("invalid close result: {e}")))?;
        if result.closed {
            self.active_turns.lock().unwrap().clear();
        }
        Ok(result)
    }

    pub async fn ping(&self) -> Result<PingResult, HarnessError> {
        let value = self
            .request_internal(METHOD_HOST_PING, json!({}), Duration::from_secs(5))
            .await?;
        if value == json!("pong") || value.get("pong").and_then(Value::as_bool) == Some(true) {
            return Ok(PingResult { pong: true });
        }
        Err(HarnessError::protocol("invalid host/ping response"))
    }

    pub async fn shutdown(&self) -> Result<(), HarnessError> {
        self.intentional.store(true, Ordering::SeqCst);
        let result = self
            .request_internal(METHOD_HOST_SHUTDOWN, json!({}), Duration::from_secs(2))
            .await;
        self.writer.close();
        for _ in 0..20 {
            if self.refresh_exited() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.terminate().await;
        match result {
            Ok(_) => Ok(()),
            Err(_) if self.is_exited() => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub async fn terminate(&self) {
        self.intentional.store(true, Ordering::SeqCst);
        self.writer.close();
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
        for _ in 0..10 {
            if self.refresh_exited() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn refresh_exited(&self) -> bool {
        if self.exited.load(Ordering::SeqCst) {
            return true;
        }
        let status = {
            let mut guard = self.child.lock().unwrap();
            match guard.as_mut() {
                Some(child) => child.try_wait(),
                None => Ok(None),
            }
        };
        if let Ok(Some(_)) = status {
            self.exited.store(true, Ordering::SeqCst);
        }
        self.exited.load(Ordering::SeqCst)
    }

    fn ensure_session(&self, session_id: &str) -> Result<(), HarnessError> {
        if session_id.trim().is_empty() {
            return Err(HarnessError::invalid_params("sessionId must not be empty"));
        }
        if session_id != self.session_id {
            return Err(HarnessError::new(
                "POLICY_DENIED",
                "sessionId does not match this plugin host",
            ));
        }
        Ok(())
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        self.intentional.store(true, Ordering::SeqCst);
        self.writer.close();
        if self.is_exited() {
            return;
        }
        signal_process_tree(self.pid, true);
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }
}

fn abort_child(child: &Arc<StdMutex<Option<Child>>>) {
    if let Some(child) = child.lock().unwrap().as_mut() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

pub fn build_minimal_env(explicit: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    build_minimal_env_from(explicit, |key| std::env::var(key).ok())
}

fn build_minimal_env_from<F>(
    explicit: &BTreeMap<String, String>,
    lookup: F,
) -> BTreeMap<String, String>
where
    F: Fn(&str) -> Option<String>,
{
    let mut env = BTreeMap::new();
    for key in MINIMAL_ENV_KEYS {
        if let Some(value) = lookup(key) {
            if !value.is_empty() {
                env.insert((*key).to_string(), value);
            }
        }
    }
    for (key, value) in explicit {
        env.insert(key.clone(), value.clone());
    }
    env
}

fn prepend_executable_dir_to_path(env: &mut BTreeMap<String, String>, command: &Path) {
    let Some(parent) = command.parent() else {
        return;
    };
    let parent = parent.to_string_lossy();
    if parent.is_empty() {
        return;
    }
    let separator = if cfg!(windows) { ";" } else { ":" };
    let next = match env.get("PATH").filter(|value| !value.is_empty()) {
        Some(existing) => format!("{parent}{separator}{existing}"),
        None => parent.to_string(),
    };
    env.insert("PATH".to_string(), next);
}

pub fn validate_launch_path(path: &Path) -> Result<(), HarnessError> {
    if !path.is_absolute() {
        return Err(HarnessError::new(
            ERR_HARNESS_UNAVAILABLE,
            format!("adapter path must be absolute: {}", path.display()),
        ));
    }
    if !path.is_file() {
        return Err(HarnessError::new(
            ERR_HARNESS_UNAVAILABLE,
            format!("adapter executable does not exist: {}", path.display()),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .map_err(|e| HarnessError::new(ERR_HARNESS_UNAVAILABLE, e.to_string()))?
            .permissions()
            .mode();
        if mode & 0o111 == 0 {
            return Err(HarnessError::new(
                ERR_HARNESS_UNAVAILABLE,
                format!("adapter is not executable: {}", path.display()),
            ));
        }
    }
    #[cfg(windows)]
    {
        if is_windows_script_entry(path) {
            return Err(HarnessError::new(
                ERR_HARNESS_UNAVAILABLE,
                "non-native .cmd/.bat adapter requires explicit confirmation and is not enabled",
            ));
        }
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if extension != "exe" {
            return Err(HarnessError::new(
                ERR_HARNESS_UNAVAILABLE,
                "Windows adapter must be a native .exe",
            ));
        }
    }
    Ok(())
}

/// 判定 Windows 非原生脚本入口（`.cmd` / `.bat`，大小写不敏感）。
pub fn is_windows_script_entry(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .map(|value| matches!(value.to_ascii_lowercase().as_str(), "cmd" | "bat"))
        .unwrap_or(false)
}

fn writer_loop(mut stdin: std::process::ChildStdin, rx: std::sync::mpsc::Receiver<Vec<u8>>) {
    while let Ok(record) = rx.recv() {
        if stdin.write_all(&record).is_err() || stdin.flush().is_err() {
            break;
        }
    }
}

fn stderr_loop(mut stderr: std::process::ChildStderr, tail: Arc<StdMutex<VecDeque<u8>>>) {
    let mut buffer = [0_u8; 4096];
    loop {
        match stderr.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => append_stderr_tail(&tail, &buffer[..count]),
        }
    }
}

fn append_stderr_tail(tail: &Arc<StdMutex<VecDeque<u8>>>, bytes: &[u8]) {
    let mut guard = tail.lock().unwrap();
    if bytes.len() >= MAX_STDERR_TAIL_BYTES {
        guard.clear();
        guard.extend(&bytes[bytes.len() - MAX_STDERR_TAIL_BYTES..]);
        return;
    }
    let overflow = guard
        .len()
        .saturating_add(bytes.len())
        .saturating_sub(MAX_STDERR_TAIL_BYTES);
    for _ in 0..overflow {
        guard.pop_front();
    }
    guard.extend(bytes);
}

fn monitor_loop(
    child: Arc<StdMutex<Option<Child>>>,
    pending: PendingMap,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
    exited: Arc<AtomicBool>,
    intentional: Arc<AtomicBool>,
    abnormal_reported: Arc<AtomicBool>,
    active_turns: Arc<StdMutex<HashSet<String>>>,
    session_id: String,
) {
    loop {
        if exited.load(Ordering::SeqCst) {
            break;
        }
        let status = {
            let mut guard = child.lock().unwrap();
            match guard.as_mut() {
                Some(child) => child.try_wait(),
                None => Ok(None),
            }
        };
        match status {
            Ok(Some(status)) => {
                exited.store(true, Ordering::SeqCst);
                let unfinished_turns = active_turns.lock().unwrap().len();
                fail_pending(
                    &pending,
                    HarnessError::new(
                        ERR_HARNESS_UNAVAILABLE,
                        format!("plugin process exited before event/done: {status}"),
                    ),
                );
                if unfinished_turns > 0 {
                    report_abnormal_exit(
                        &event_tx,
                        &intentional,
                        &abnormal_reported,
                        &session_id,
                        format!(
                            "plugin process exited with {unfinished_turns} unfinished turn(s) ({status})"
                        ),
                    );
                }
                break;
            }
            Ok(None) => {}
            Err(error) => {
                exited.store(true, Ordering::SeqCst);
                fail_pending(
                    &pending,
                    HarnessError::protocol(format!("failed to monitor plugin process: {error}")),
                );
                report_abnormal_exit(
                    &event_tx,
                    &intentional,
                    &abnormal_reported,
                    &session_id,
                    format!("failed to monitor plugin process: {error}"),
                );
                break;
            }
        }
        thread::sleep(Duration::from_millis(40));
    }
}

#[allow(clippy::too_many_arguments)]
fn stdout_loop(
    pid: u32,
    stdout: std::process::ChildStdout,
    writer: WriterHandle,
    pending: PendingMap,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
    active_turns: Arc<StdMutex<HashSet<String>>>,
    intentional: Arc<AtomicBool>,
    abnormal_reported: Arc<AtomicBool>,
    session_id: String,
) {
    let mut reader = BufReader::new(stdout);
    let mut chunks = ToolResultAccumulator::default();
    loop {
        match read_bounded_line(&mut reader, MAX_RECORD_BYTES) {
            Ok(BoundedLine::Eof) => break,
            Ok(BoundedLine::TooLong) => {
                fail_pending(
                    &pending,
                    HarnessError::protocol("plugin record exceeded 1 MiB limit"),
                );
                report_abnormal_exit(
                    &event_tx,
                    &intentional,
                    &abnormal_reported,
                    &session_id,
                    "plugin record exceeded 1 MiB limit".to_string(),
                );
                signal_process_tree(pid, true);
                break;
            }
            Ok(BoundedLine::Line(line)) => {
                let message = match parse_incoming_record(&line) {
                    Ok(message) => message,
                    Err(error) => {
                        let _ = event_tx.send(AgentEvent::Error(ErrorEvent {
                            session_id: session_id.clone(),
                            turn_id: None,
                            code: error.code.clone(),
                            message: error.message.clone(),
                            retryable: false,
                        }));
                        fail_pending(&pending, error);
                        continue;
                    }
                };
                match message {
                    IncomingRpc::Response {
                        id,
                        result: response,
                    } => {
                        let waiter = pending.lock().unwrap().remove(&id.as_key());
                        if let Some(waiter) = waiter {
                            let result =
                                response.map_err(|error| HarnessError::from_rpc_error(&error));
                            let _ = waiter.send(result);
                        }
                    }
                    IncomingRpc::Notification { method, params } => {
                        if !method.starts_with("event/") {
                            continue;
                        }
                        match parse_agent_event(&method, params) {
                            Ok(AgentEvent::ToolResultChunk(event)) => {
                                let key = tool_chunk_key(
                                    &event.session_id,
                                    &event.turn_id,
                                    &event.call_id,
                                );
                                let ready = chunks.push_chunk(&key, event.seq, &event.chunk);
                                for (seq, chunk) in ready {
                                    let _ = event_tx.send(AgentEvent::ToolResultChunk(
                                        ToolResultChunkEvent {
                                            session_id: event.session_id.clone(),
                                            turn_id: event.turn_id.clone(),
                                            call_id: event.call_id.clone(),
                                            seq,
                                            chunk,
                                        },
                                    ));
                                }
                            }
                            Ok(AgentEvent::ToolResult(event)) => {
                                let key = tool_chunk_key(
                                    &event.session_id,
                                    &event.turn_id,
                                    &event.call_id,
                                );
                                let _ = chunks.take_output(&key);
                                let _ = event_tx.send(AgentEvent::ToolResult(event));
                            }
                            Ok(AgentEvent::Done(event)) => {
                                active_turns.lock().unwrap().remove(&event.turn_id);
                                chunks.clear();
                                let _ = event_tx.send(AgentEvent::Done(event));
                            }
                            Ok(event) => {
                                let _ = event_tx.send(event);
                            }
                            Err(error) if error.code == ERR_METHOD_NOT_FOUND => {}
                            Err(error) => {
                                let _ = event_tx.send(AgentEvent::Error(ErrorEvent {
                                    session_id: session_id.clone(),
                                    turn_id: None,
                                    code: error.code,
                                    message: error.message,
                                    retryable: false,
                                }));
                            }
                        }
                    }
                    IncomingRpc::Request { id, method, .. } => {
                        let error = HarnessError::method_not_found(&method).to_rpc_error();
                        let _ = writer.send_json(&error_response(&id.as_key(), &error));
                    }
                }
            }
            Err(error) => {
                fail_pending(
                    &pending,
                    HarnessError::protocol(format!("failed reading plugin stdout: {error}")),
                );
                report_abnormal_exit(
                    &event_tx,
                    &intentional,
                    &abnormal_reported,
                    &session_id,
                    format!("failed reading plugin stdout: {error}"),
                );
                signal_process_tree(pid, true);
                break;
            }
        }
    }
}

fn fail_pending(pending: &PendingMap, error: HarnessError) {
    let waiters: Vec<_> = pending.lock().unwrap().drain().map(|(_, tx)| tx).collect();
    for waiter in waiters {
        let _ = waiter.send(Err(error.clone()));
    }
}

fn report_abnormal_exit(
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
    intentional: &Arc<AtomicBool>,
    abnormal_reported: &Arc<AtomicBool>,
    session_id: &str,
    message: String,
) {
    if intentional.load(Ordering::SeqCst) {
        return;
    }
    if abnormal_reported.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = event_tx.send(AgentEvent::Error(ErrorEvent {
        session_id: session_id.to_string(),
        turn_id: None,
        code: ERR_PROTOCOL_ERROR.to_string(),
        message,
        retryable: false,
    }));
}

fn tool_chunk_key(session_id: &str, turn_id: &str, call_id: &str) -> String {
    format!("{session_id}\u{1f}{turn_id}\u{1f}{call_id}")
}

enum BoundedLine {
    Line(Vec<u8>),
    Eof,
    TooLong,
}

fn read_bounded_line<R: BufRead>(reader: &mut R, limit: usize) -> io::Result<BoundedLine> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(if line.is_empty() {
                BoundedLine::Eof
            } else {
                BoundedLine::Line(line)
            });
        }
        if let Some(pos) = available.iter().position(|byte| *byte == b'\n') {
            let total = line.len().saturating_add(pos).saturating_add(1);
            if total > limit {
                reader.consume(pos + 1);
                return Ok(BoundedLine::TooLong);
            }
            line.extend_from_slice(&available[..=pos]);
            reader.consume(pos + 1);
            return Ok(BoundedLine::Line(line));
        }
        let available_len = available.len();
        if line.len().saturating_add(available_len) > limit {
            reader.consume(available_len);
            loop {
                let rest = reader.fill_buf()?;
                if rest.is_empty() {
                    break;
                }
                if let Some(pos) = rest.iter().position(|byte| *byte == b'\n') {
                    reader.consume(pos + 1);
                    break;
                }
                let rest_len = rest.len();
                reader.consume(rest_len);
            }
            return Ok(BoundedLine::TooLong);
        }
        line.extend_from_slice(available);
        reader.consume(available_len);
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
        let pid_arg = pid.to_string();
        let mut command = Command::new("taskkill");
        command.args(["/PID", &pid_arg, "/T"]);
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
    use crate::harness::protocol::{AgentMode, DoneEvent, DoneStatus, PromptMessage, PromptRole};
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("termix-host-test-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    fn write_fixture(dir: &Path, script: &str) -> PathBuf {
        let path = dir.join("fixture-harness.sh");
        fs::write(&path, script).unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        path
    }

    #[test]
    fn minimal_env_only_inherits_allowlisted_keys_and_explicit_overrides() {
        let explicit = BTreeMap::from([("PROVIDER_API_KEY".to_string(), "provider".to_string())]);
        let env = build_minimal_env_from(&explicit, |key| match key {
            "HOME" => Some("/home/user".into()),
            "PATH" => Some("/usr/bin".into()),
            "TERMIX_SECRET" => Some("must-not-leak".into()),
            _ => None,
        });
        assert_eq!(env.get("HOME").map(String::as_str), Some("/home/user"));
        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
        assert_eq!(
            env.get("PROVIDER_API_KEY").map(String::as_str),
            Some("provider")
        );
        assert!(!env.contains_key("TERMIX_SECRET"));
    }

    #[test]
    fn overlong_record_is_rejected_without_unbounded_allocation() {
        let mut reader = BufReader::new(io::Cursor::new(vec![b'a'; MAX_RECORD_BYTES + 16]));
        let result = read_bounded_line(&mut reader, MAX_RECORD_BYTES).unwrap();
        assert!(matches!(result, BoundedLine::TooLong));
    }

    #[test]
    fn stderr_tail_keeps_only_last_32_kib() {
        let tail = Arc::new(StdMutex::new(VecDeque::new()));
        append_stderr_tail(&tail, &vec![b'a'; MAX_STDERR_TAIL_BYTES]);
        append_stderr_tail(&tail, b"tail");
        let guard = tail.lock().unwrap();
        assert_eq!(guard.len(), MAX_STDERR_TAIL_BYTES);
        let bytes: Vec<u8> = guard.iter().copied().collect();
        assert_eq!(&bytes[bytes.len() - 4..], b"tail");
    }

    #[test]
    fn classifies_windows_script_entries_case_insensitively() {
        assert!(is_windows_script_entry(Path::new("C:\\tools\\harness.CMD")));
        assert!(is_windows_script_entry(Path::new("harness.Bat")));
        assert!(!is_windows_script_entry(Path::new("harness.exe")));
        assert!(!is_windows_script_entry(Path::new("harness")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fixture_handshakes_streams_and_cancels() {
        let dir = TempDir::new();
        let command = write_fixture(
            &dir.0,
            r###"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"protocol":"termix-harness-v1","plugin":{"id":"fixture","version":"1.0.0"},"harness":{"name":"fixture","version":"1.0.0","path":"/fixture"},"capabilities":{"streaming":true,"tools":true,"approvals":true,"cancel":true}}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"sessionId":"s1","turnId":"t1","accepted":true}}\n' "$id"
      printf '{"jsonrpc":"2.0","method":"event/text_delta","params":{"sessionId":"s1","turnId":"t1","text":"hello"}}\n'
      printf '{"jsonrpc":"2.0","method":"event/done","params":{"sessionId":"s1","turnId":"t1","status":"completed","finishReason":"stop"}}\n'
      ;;
    *'"method":"session/cancel"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"cancelled":true}}\n' "$id"
      ;;
    *'"method":"session/close"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"closed":true}}\n' "$id"
      ;;
    *'"method":"host/ping"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"pong":true}}\n' "$id"
      ;;
    *'"method":"host/shutdown"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"closed":true}}\n' "$id"
      exit 0
      ;;
  esac
done
"###,
        );
        let config = PluginSpawnConfig::new(command, vec![], &dir.0, "s1");
        let host = PluginHost::spawn(config).await.unwrap();
        let mut events = host.event_receiver().unwrap();
        assert_eq!(
            host.initialize_result().unwrap().plugin.id.as_str(),
            "fixture"
        );

        let accepted = host
            .prompt(PromptParams {
                session_id: "s1".into(),
                turn_id: "t1".into(),
                mode: AgentMode::Agent,
                messages: vec![PromptMessage {
                    role: PromptRole::User,
                    content: "check".into(),
                }],
            })
            .await
            .unwrap();
        assert!(accepted.accepted);

        let first = timeout(Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(first, AgentEvent::TextDelta(_)));
        let second = timeout(Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        match second {
            AgentEvent::Done(DoneEvent { status, .. }) => {
                assert_eq!(status, DoneStatus::Completed)
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(host.cancel("s1").await.unwrap().cancelled);
        assert!(host.close_session("s1").await.unwrap().closed);
        assert!(host.ping().await.unwrap().pong);
        host.shutdown().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancel_false_terminates_stuck_plugin_process_group() {
        let dir = TempDir::new();
        let command = write_fixture(
            &dir.0,
            r###"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"protocol":"termix-harness-v1","plugin":{"id":"fixture","version":"1.0.0"},"harness":{"name":"fixture","version":"1.0.0","path":"/fixture"},"capabilities":{"streaming":true,"tools":true,"approvals":true,"cancel":true}}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"sessionId":"s1","turnId":"t1","accepted":true}}\n' "$id"
      ;;
    *'"method":"session/cancel"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"cancelled":false}}\n' "$id"
      sleep 60
      ;;
  esac
done
"###,
        );
        let config = PluginSpawnConfig::new(command, vec![], &dir.0, "s1");
        let host = PluginHost::spawn(config).await.unwrap();
        let _events = host.event_receiver().unwrap();
        host.prompt(PromptParams {
            session_id: "s1".into(),
            turn_id: "t1".into(),
            mode: AgentMode::Agent,
            messages: vec![PromptMessage {
                role: PromptRole::User,
                content: "check".into(),
            }],
        })
        .await
        .unwrap();
        let cancelled = host.cancel("s1").await.unwrap();
        assert!(!cancelled.cancelled);
        assert!(host.is_exited());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn plugin_exit_with_unfinished_turn_reports_error_event() {
        let dir = TempDir::new();
        let command = write_fixture(
            &dir.0,
            r###"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"protocol":"termix-harness-v1","plugin":{"id":"fixture","version":"1.0.0"},"harness":{"name":"fixture","version":"1.0.0","path":"/fixture"},"capabilities":{"streaming":true,"tools":true,"approvals":true,"cancel":true}}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"sessionId":"s1","turnId":"t1","accepted":true}}\n' "$id"
      exit 7
      ;;
  esac
done
"###,
        );
        let config = PluginSpawnConfig::new(command, vec![], &dir.0, "s1");
        let host = PluginHost::spawn(config).await.unwrap();
        let mut events = host.event_receiver().unwrap();
        let accepted = host
            .prompt(PromptParams {
                session_id: "s1".into(),
                turn_id: "t1".into(),
                mode: AgentMode::Agent,
                messages: vec![PromptMessage {
                    role: PromptRole::User,
                    content: "check".into(),
                }],
            })
            .await
            .unwrap();
        assert!(accepted.accepted);

        let mut saw_error = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            let Ok(Some(event)) = timeout(Duration::from_secs(2), events.recv()).await else {
                break;
            };
            if let AgentEvent::Error(error) = event {
                assert_eq!(error.code, ERR_PROTOCOL_ERROR);
                assert!(error.message.contains("unfinished turn"));
                saw_error = true;
                break;
            }
        }
        assert!(saw_error, "expected abnormal exit error event");
        host.terminate().await;
    }
}

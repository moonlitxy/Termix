use std::collections::HashSet;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};

const PROTOCOL_V1: &str = "termix-harness-v1";
const PLUGIN_ID: &str = "codex";
const PLUGIN_VERSION: &str = "1.0.0";
const MAX_RECORD_BYTES: usize = 1024 * 1024;
const TEXT_CHUNK_BYTES: usize = 64 * 1024;
const TOOL_CHUNK_BYTES: usize = 64 * 1024;
const MAX_HISTORY_MESSAGES: usize = 10;
const MAX_HISTORY_CHARS: usize = 20_000;
const CODEX_START_TIMEOUT: Duration = Duration::from_secs(10);

const JSONRPC_PARSE_ERROR: i64 = -32700;
const JSONRPC_INVALID_REQUEST: i64 = -32600;
const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
const JSONRPC_INVALID_PARAMS: i64 = -32602;
const JSONRPC_INTERNAL_ERROR: i64 = -32603;

const LOCAL_TOOL_DISABLE_FLAGS: &[&str] = &[
    "shell_tool",
    "unified_exec",
    "unified_exec_tty",
    "apps",
    "plugins",
    "browser_use",
    "browser_use_external",
    "computer_use",
    "in_app_browser",
    "memories",
    "multi_agent",
    "sleep_tool",
    "tool_suggest",
    "code_mode",
    "code_mode_host",
    "view_image",
    "goals",
    "defer_goal_tools",
    "image_generation",
];

const TOP_LEVEL_CONFIG_KEYS: &[&str] = &[
    "model",
    "model_catalog_json",
    "model_provider",
    "model_context_window",
    "model_auto_compact_token_limit",
    "model_auto_compact_token_limit_scope",
    "model_reasoning_effort",
    "model_reasoning_summary",
    "model_verbosity",
    "service_tier",
    "personality",
];

const MODEL_PROVIDER_CONFIG_KEYS: &[&str] = &[
    "name",
    "base_url",
    "env_key",
    "wire_api",
    "requires_openai_auth",
];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeParams {
    protocol: String,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    workspace_dir: Option<String>,
    #[serde(default)]
    harness: Option<HarnessSelection>,
    #[serde(default)]
    mcp: Option<McpConnection>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HarnessSelection {
    name: String,
    path: String,
    #[serde(default)]
    version: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpConnection {
    #[serde(default = "default_mcp_server_name")]
    server_name: String,
    url: String,
    token: String,
}

fn default_mcp_server_name() -> String {
    "termix".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AgentMode {
    Ask,
    Agent,
}

#[derive(Debug, Clone, Deserialize)]
struct PromptMessage {
    role: String,
    content: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptParams {
    session_id: String,
    turn_id: String,
    mode: AgentMode,
    messages: Vec<PromptMessage>,
}

struct ActiveTurn {
    turn_id: String,
    cancel: Arc<AtomicBool>,
    child_pid: Arc<Mutex<Option<u32>>>,
}

struct SharedState {
    stdout: Arc<Mutex<io::Stdout>>,
    session_id: Mutex<Option<String>>,
    workspace_dir: Mutex<Option<PathBuf>>,
    harness: Mutex<Option<HarnessSelection>>,
    mcp: Mutex<Option<McpConnection>>,
    active: Mutex<Option<ActiveTurn>>,
}

impl SharedState {
    fn new(stdout: Arc<Mutex<io::Stdout>>) -> Self {
        Self {
            stdout,
            session_id: Mutex::new(None),
            workspace_dir: Mutex::new(None),
            harness: Mutex::new(None),
            mcp: Mutex::new(None),
            active: Mutex::new(None),
        }
    }

    fn emit(&self, value: Value) {
        if let Err(error) = write_json_line(&self.stdout, &value) {
            eprintln!("[termix-harness-codex] failed to write protocol record: {error}");
        }
    }

    fn respond(&self, id: &Value, result: Value) {
        self.emit(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }));
    }

    fn respond_error(&self, id: &Value, failure: &RpcFailure) {
        let mut error = json!({
            "code": failure.code,
            "message": failure.message,
        });
        if let Some(code) = failure.custom_code.as_deref() {
            error["data"] = json!({ "code": code });
        }
        self.emit(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": error,
        }));
    }

    fn clear_active(&self, turn_id: &str) {
        let mut active = self.active.lock().unwrap();
        if active
            .as_ref()
            .map(|turn| turn.turn_id == turn_id)
            .unwrap_or(false)
        {
            *active = None;
        }
    }
}

struct RpcFailure {
    code: i64,
    message: String,
    custom_code: Option<String>,
}

impl RpcFailure {
    fn new(code: i64, custom_code: &str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            custom_code: Some(custom_code.to_string()),
        }
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: JSONRPC_INVALID_PARAMS,
            message: message.into(),
            custom_code: None,
        }
    }
}

struct PromptJob {
    state: Arc<SharedState>,
    params: PromptParams,
    session_id: String,
    workspace_dir: PathBuf,
    harness: HarnessSelection,
    mcp: Option<McpConnection>,
    cancel: Arc<AtomicBool>,
    child_pid: Arc<Mutex<Option<u32>>>,
}

fn main() {
    let stdout = Arc::new(Mutex::new(io::stdout()));
    let state = Arc::new(SharedState::new(stdout));
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut should_exit = false;

    while !should_exit {
        let line = match read_bounded_line(&mut reader, MAX_RECORD_BYTES) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => {
                eprintln!("[termix-harness-codex] protocol input error: {error}");
                state.emit(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": JSONRPC_PARSE_ERROR, "message": error.to_string() }
                }));
                break;
            }
        };
        let line = match std::str::from_utf8(&line) {
            Ok(text) => text.trim(),
            Err(error) => {
                eprintln!("[termix-harness-codex] non-UTF-8 protocol input: {error}");
                state.emit(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": JSONRPC_PARSE_ERROR, "message": "record is not valid UTF-8" }
                }));
                continue;
            }
        };
        if line.is_empty() {
            continue;
        }
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(error) => {
                state.emit(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": JSONRPC_PARSE_ERROR, "message": format!("malformed JSON: {error}") }
                }));
                continue;
            }
        };
        let Some(object) = value.as_object() else {
            state.emit(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": JSONRPC_INVALID_REQUEST, "message": "request must be a JSON object" }
            }));
            continue;
        };
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            continue;
        };
        let id = object.get("id").cloned();
        let params = object.get("params").cloned().unwrap_or(Value::Null);

        if id.is_none() {
            match method {
                "notifications/initialized" => {}
                "session/cancel" => {
                    let session_id = params.get("sessionId").and_then(Value::as_str);
                    let _ = cancel_active(&state, session_id);
                }
                "host/shutdown" => should_exit = true,
                _ => {}
            }
            continue;
        }
        let id = id.unwrap();

        match method {
            "initialize" => match handle_initialize(&state, params) {
                Ok(result) => state.respond(&id, result),
                Err(failure) => state.respond_error(&id, &failure),
            },
            "session/prompt" => match prepare_prompt(&state, params) {
                Ok((result, job)) => {
                    let turn_id = job.params.turn_id.clone();
                    let session_id = job.session_id.clone();
                    state.respond(&id, result);
                    let spawn_result = thread::Builder::new()
                        .name(format!("codex-turn-{turn_id}"))
                        .spawn(move || run_turn(job));
                    if let Err(error) = spawn_result {
                        let failure = RpcFailure::new(
                            JSONRPC_INTERNAL_ERROR,
                            "HARNESS_UNAVAILABLE",
                            format!("failed to start Codex turn worker: {error}"),
                        );
                        emit_turn_error(&state, &turn_id, &failure, session_id.clone());
                        state.clear_active(&turn_id);
                        emit_done(&state, &session_id, &turn_id, "error", Some("error"));
                    }
                }
                Err(failure) => state.respond_error(&id, &failure),
            },
            "session/cancel" => {
                let session_id = params.get("sessionId").and_then(Value::as_str);
                let cancelled = cancel_active(&state, session_id);
                state.respond(&id, json!({ "cancelled": cancelled }));
            }
            "session/approve" => {
                let failure = RpcFailure::new(
                    JSONRPC_METHOD_NOT_FOUND,
                    "UNSUPPORTED_CAPABILITY",
                    "Codex plugin does not expose local approval tools",
                );
                state.respond_error(&id, &failure);
            }
            "session/close" => {
                let session_id = params.get("sessionId").and_then(Value::as_str);
                let _ = cancel_and_drain(&state, session_id);
                state.respond(&id, json!({ "closed": true }));
            }
            "host/ping" => state.respond(&id, json!({ "pong": true })),
            "host/shutdown" => {
                let _ = cancel_and_drain(&state, None);
                state.respond(&id, json!({}));
                should_exit = true;
            }
            other => {
                let failure = RpcFailure::new(
                    JSONRPC_METHOD_NOT_FOUND,
                    "METHOD_NOT_FOUND",
                    format!("unknown method: {other}"),
                );
                state.respond_error(&id, &failure);
            }
        }
    }
}

fn handle_initialize(state: &Arc<SharedState>, params: Value) -> Result<Value, RpcFailure> {
    let params: InitializeParams = serde_json::from_value(params)
        .map_err(|error| RpcFailure::invalid(format!("invalid initialize params: {error}")))?;
    if params.protocol != PROTOCOL_V1 {
        return Err(RpcFailure::new(
            JSONRPC_INVALID_PARAMS,
            "UNSUPPORTED_PROTOCOL",
            format!(
                "unsupported protocol {}; expected {PROTOCOL_V1}",
                params.protocol
            ),
        ));
    }
    let session_id = params
        .session_id
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| RpcFailure::invalid("sessionId must not be empty"))?;
    let workspace_raw = params
        .workspace_dir
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| RpcFailure::invalid("workspaceDir must not be empty"))?;
    let workspace = PathBuf::from(&workspace_raw);
    if !workspace.is_absolute() {
        return Err(RpcFailure::invalid("workspaceDir must be absolute"));
    }
    let workspace = workspace.canonicalize().map_err(|error| {
        RpcFailure::new(
            JSONRPC_INVALID_PARAMS,
            "HARNESS_UNAVAILABLE",
            format!("workspaceDir is unavailable: {error}"),
        )
    })?;
    if !workspace.is_dir() {
        return Err(RpcFailure::new(
            JSONRPC_INVALID_PARAMS,
            "HARNESS_UNAVAILABLE",
            "workspaceDir must be a directory",
        ));
    }
    let harness = params.harness.ok_or_else(|| {
        RpcFailure::new(
            JSONRPC_INVALID_PARAMS,
            "HARNESS_UNAVAILABLE",
            "initialize.params.harness.path is required",
        )
    })?;
    let harness_path = PathBuf::from(&harness.path);
    if !harness_path.is_absolute() || !harness_path.is_file() {
        return Err(RpcFailure::new(
            JSONRPC_INVALID_PARAMS,
            "HARNESS_UNAVAILABLE",
            format!("Codex executable is unavailable: {}", harness.path),
        ));
    }
    if let Some(mcp) = params.mcp.as_ref() {
        validate_mcp_endpoint(mcp)?;
    }

    *state.session_id.lock().unwrap() = Some(session_id);
    *state.workspace_dir.lock().unwrap() = Some(workspace);
    *state.harness.lock().unwrap() = Some(harness.clone());
    *state.mcp.lock().unwrap() = params.mcp;

    let version = harness
        .version
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    Ok(json!({
        "protocol": PROTOCOL_V1,
        "plugin": { "id": PLUGIN_ID, "version": PLUGIN_VERSION },
        "harness": {
            "name": harness.name,
            "version": version,
            "path": harness.path,
        },
        "capabilities": {
            "streaming": true,
            "tools": true,
            "approvals": false,
            "cancel": true,
        }
    }))
}

fn validate_mcp_endpoint(mcp: &McpConnection) -> Result<(), RpcFailure> {
    if !mcp.url.starts_with("http://127.0.0.1:") {
        return Err(RpcFailure::new(
            JSONRPC_INVALID_PARAMS,
            "POLICY_DENIED",
            "Termix MCP bridge must use a local 127.0.0.1 endpoint",
        ));
    }
    if mcp.token.trim().is_empty() {
        return Err(RpcFailure::invalid("MCP bridge token must not be empty"));
    }
    Ok(())
}

fn prepare_prompt(
    state: &Arc<SharedState>,
    params: Value,
) -> Result<(Value, PromptJob), RpcFailure> {
    let params: PromptParams = serde_json::from_value(params)
        .map_err(|error| RpcFailure::invalid(format!("invalid prompt params: {error}")))?;
    if params.session_id.trim().is_empty() || params.turn_id.trim().is_empty() {
        return Err(RpcFailure::invalid("sessionId and turnId are required"));
    }
    if params.messages.is_empty() {
        return Err(RpcFailure::invalid("messages must not be empty"));
    }
    let initialized_session = state.session_id.lock().unwrap().clone().ok_or_else(|| {
        RpcFailure::new(
            JSONRPC_INVALID_REQUEST,
            "HARNESS_UNAVAILABLE",
            "session is not initialized",
        )
    })?;
    if params.session_id != initialized_session {
        return Err(RpcFailure::invalid(
            "prompt sessionId does not match initialized session",
        ));
    }
    let workspace_dir = state.workspace_dir.lock().unwrap().clone().ok_or_else(|| {
        RpcFailure::new(
            JSONRPC_INVALID_REQUEST,
            "HARNESS_UNAVAILABLE",
            "workspace directory is unavailable",
        )
    })?;
    let harness = state.harness.lock().unwrap().clone().ok_or_else(|| {
        RpcFailure::new(
            JSONRPC_INVALID_REQUEST,
            "HARNESS_UNAVAILABLE",
            "Codex executable is unavailable",
        )
    })?;
    let mcp = state.mcp.lock().unwrap().clone();

    let cancel = Arc::new(AtomicBool::new(false));
    let child_pid = Arc::new(Mutex::new(None));
    {
        let mut active = state.active.lock().unwrap();
        if active.is_some() {
            return Err(RpcFailure::new(
                JSONRPC_INVALID_REQUEST,
                "PROTOCOL_ERROR",
                "a turn is already running",
            ));
        }
        *active = Some(ActiveTurn {
            turn_id: params.turn_id.clone(),
            cancel: cancel.clone(),
            child_pid: child_pid.clone(),
        });
    }

    let result = json!({
        "sessionId": params.session_id.clone(),
        "turnId": params.turn_id.clone(),
        "accepted": true,
    });
    let session_id = params.session_id.clone();
    Ok((
        result,
        PromptJob {
            state: state.clone(),
            params,
            session_id,
            workspace_dir,
            harness,
            mcp,
            cancel,
            child_pid,
        },
    ))
}

fn cancel_active(state: &Arc<SharedState>, requested_session: Option<&str>) -> bool {
    if let Some(session_id) = requested_session {
        let current = state.session_id.lock().unwrap().clone();
        if current.as_deref() != Some(session_id) {
            return false;
        }
    }
    let active = state.active.lock().unwrap();
    let Some(turn) = active.as_ref() else {
        return false;
    };
    turn.cancel.store(true, Ordering::SeqCst);
    if let Some(pid) = *turn.child_pid.lock().unwrap() {
        terminate_process_tree(pid, false);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            terminate_process_tree(pid, true);
        });
    }
    true
}

fn cancel_and_drain(state: &Arc<SharedState>, requested_session: Option<&str>) -> bool {
    let cancelled = cancel_active(state, requested_session);
    if !cancelled {
        return false;
    }
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        if state.active.lock().unwrap().is_none() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    true
}

fn run_turn(job: PromptJob) {
    let PromptJob {
        state,
        params,
        session_id,
        workspace_dir,
        harness,
        mcp,
        cancel,
        child_pid,
    } = job;
    let turn_id = params.turn_id.clone();
    let mcp_for_mode = if params.mode == AgentMode::Agent {
        mcp.as_ref()
    } else {
        None
    };
    let codex_home = match prepare_codex_home(&workspace_dir, mcp_for_mode) {
        Ok(home) => home,
        Err(error) => {
            let failure = RpcFailure::new(JSONRPC_INTERNAL_ERROR, "HARNESS_UNAVAILABLE", error);
            emit_turn_error(&state, &turn_id, &failure, session_id.clone());
            state.clear_active(&turn_id);
            emit_done(&state, &session_id, &turn_id, "error", Some("error"));
            return;
        }
    };

    let prompt = build_prompt(&params.messages);
    let mut command = build_codex_command(&harness, &workspace_dir, &codex_home, mcp_for_mode);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_dir_all(&codex_home);
            let failure = RpcFailure::new(
                JSONRPC_INTERNAL_ERROR,
                "HARNESS_UNAVAILABLE",
                format!("failed to start Codex app-server: {error}"),
            );
            emit_turn_error(&state, &turn_id, &failure, session_id.clone());
            state.clear_active(&turn_id);
            emit_done(&state, &session_id, &turn_id, "error", Some("error"));
            return;
        }
    };
    let pid = child.id();
    *child_pid.lock().unwrap() = Some(pid);
    if cancel.load(Ordering::SeqCst) {
        terminate_process_tree(pid, false);
    }

    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stderr_handle = stderr.map(|stderr| thread::spawn(move || forward_stderr(stderr)));

    let mut session = CodexSession {
        state: state.clone(),
        session_id: session_id.clone(),
        termix_turn_id: turn_id.clone(),
        cancel: cancel.clone(),
        stdin,
        child: Some(child),
        codex_thread_id: None,
        codex_turn_id: None,
        next_request_id: 1,
        delta_items: HashSet::new(),
        error_emitted: false,
        policy_violation: false,
        done_emitted: false,
        final_status: None,
    };

    if let Some(stdout) = stdout {
        session.read_loop(stdout, &prompt);
    } else {
        let failure = RpcFailure::new(
            JSONRPC_INTERNAL_ERROR,
            "HARNESS_UNAVAILABLE",
            "Codex app-server stdout is unavailable",
        );
        emit_turn_error(&state, &turn_id, &failure, session_id.clone());
        session.final_status = Some(("error", Some("error")));
        session.done_emitted = true;
    }

    if !session.done_emitted {
        if cancel.load(Ordering::SeqCst) {
            session.final_status = Some(("cancelled", Some("cancelled")));
        } else if !session.error_emitted {
            let failure = RpcFailure::new(
                JSONRPC_INTERNAL_ERROR,
                "HARNESS_EXIT",
                "Codex app-server exited before turn/completed",
            );
            emit_turn_error(&state, &turn_id, &failure, session_id.clone());
            session.final_status = Some(("error", Some("error")));
        } else {
            session.final_status = Some(("error", Some("error")));
        }
        session.done_emitted = true;
    }

    terminate_process_tree(pid, true);
    if let Some(mut child) = session.child.take() {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
    }
    if let Some(handle) = stderr_handle {
        let _ = handle.join();
    }
    let _ = fs::remove_dir_all(&codex_home);
    state.clear_active(&turn_id);
    if let Some((status, reason)) = session.final_status.take() {
        emit_done(&state, &session_id, &turn_id, status, reason);
    }
}

struct CodexSession {
    state: Arc<SharedState>,
    session_id: String,
    termix_turn_id: String,
    cancel: Arc<AtomicBool>,
    stdin: Option<ChildStdin>,
    child: Option<Child>,
    codex_thread_id: Option<String>,
    codex_turn_id: Option<String>,
    next_request_id: u64,
    delta_items: HashSet<String>,
    error_emitted: bool,
    policy_violation: bool,
    done_emitted: bool,
    final_status: Option<(&'static str, Option<&'static str>)>,
}

impl CodexSession {
    fn read_loop(&mut self, stdout: impl Read, prompt: &str) {
        let mut reader = BufReader::new(stdout);
        if let Err(error) = self.initialize_codex(&mut reader) {
            self.fail(&error);
            return;
        }
        let thread_id = match self.start_thread(&mut reader) {
            Ok(thread_id) => thread_id,
            Err(error) => {
                self.fail(&error);
                return;
            }
        };
        self.codex_thread_id = Some(thread_id.clone());
        let request_id = self.send_request(json!({
            "method": "turn/start",
            "params": {
                "threadId": thread_id,
                "input": [{
                    "type": "text",
                    "text": prompt,
                    "text_elements": []
                }]
            }
        }));
        match self.wait_for_response(&mut reader, request_id) {
            Ok(result) => {
                self.codex_turn_id = result
                    .get("turn")
                    .and_then(|turn| turn.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            Err(error) => {
                self.fail(&error);
                return;
            }
        }

        let mut line = Vec::new();
        loop {
            if self.cancel.load(Ordering::SeqCst) && !self.done_emitted {
                break;
            }
            line.clear();
            match read_bounded_line(&mut reader, MAX_RECORD_BYTES) {
                Ok(Some(bytes)) => line.extend_from_slice(&bytes),
                Ok(None) => break,
                Err(error) => {
                    self.fail(&format!("failed reading Codex app-server stdout: {error}"));
                    break;
                }
            }
            let Ok(text) = std::str::from_utf8(&line) else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(text.trim()) else {
                continue;
            };
            self.handle_message(&value);
            if self.done_emitted || self.policy_violation {
                break;
            }
        }
    }

    fn initialize_codex(&mut self, reader: &mut BufReader<impl Read>) -> Result<(), String> {
        let request_id = self.send_request(json!({
            "method": "initialize",
            "params": {
                "clientInfo": {
                    "name": "termix",
                    "title": "Termix",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "capabilities": {
                    "experimentalApi": true,
                    "requestAttestation": false,
                }
            }
        }));
        self.wait_for_response(reader, request_id).map(|_| ())
    }

    fn start_thread(&mut self, reader: &mut BufReader<impl Read>) -> Result<String, String> {
        let request_id = self.send_request(json!({
            "method": "thread/start",
            "params": {
                "cwd": self
                    .state
                    .workspace_dir
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(|path| path.to_string_lossy().to_string())
                    .unwrap_or_default(),
                "approvalPolicy": "never",
                "sandbox": "read-only",
                "ephemeral": true,
                "developerInstructions": "Use only the Termix MCP tools for server operations. Local shell and filesystem tools are intentionally disabled."
            }
        }));
        let result = self.wait_for_response(reader, request_id)?;
        result
            .get("thread")
            .and_then(|thread| thread.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "Codex thread/start response is missing thread.id".to_string())
    }

    fn wait_for_response(
        &mut self,
        reader: &mut BufReader<impl Read>,
        expected_id: u64,
    ) -> Result<Value, String> {
        let deadline = Instant::now() + CODEX_START_TIMEOUT;
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return Err("turn cancelled".into());
            }
            if Instant::now() >= deadline {
                return Err("Codex app-server request timed out".into());
            }
            let Some(bytes) = read_bounded_line(reader, MAX_RECORD_BYTES)
                .map_err(|e| format!("failed reading Codex app-server stdout: {e}"))?
            else {
                return Err("Codex app-server exited before responding".into());
            };
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(text.trim()) else {
                continue;
            };
            if let Some(id) = value.get("id").and_then(Value::as_u64) {
                if id == expected_id {
                    if let Some(error) = value.get("error") {
                        return Err(format!(
                            "Codex app-server error: {}",
                            error
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown error")
                        ));
                    }
                    return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                }
            }
            if value.get("method").is_some() {
                self.handle_message(&value);
                if self.policy_violation {
                    return Err("unexpected local Codex tool request".into());
                }
            }
        }
    }

    fn send_request(&mut self, mut message: Value) -> u64 {
        let id = self.next_request_id;
        self.next_request_id += 1;
        message["jsonrpc"] = json!("2.0");
        message["id"] = json!(id);
        if let Some(stdin) = self.stdin.as_mut() {
            if let Err(error) = write_json_line_stdin(stdin, &message) {
                self.error_emitted = true;
                emit_turn_error(
                    &self.state,
                    &self.termix_turn_id,
                    &RpcFailure::new(
                        JSONRPC_INTERNAL_ERROR,
                        "HARNESS_UNAVAILABLE",
                        format!("failed to write Codex app-server request: {error}"),
                    ),
                    self.session_id.clone(),
                );
            }
        }
        id
    }

    fn handle_message(&mut self, message: &Value) {
        if message.get("method").is_some() {
            if let Some(id) = message.get("id").cloned() {
                let method = message.get("method").and_then(Value::as_str).unwrap_or("");
                if let Some(stdin) = self.stdin.as_mut() {
                    let _ = write_json_line_stdin(
                        stdin,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {
                                "code": JSONRPC_METHOD_NOT_FOUND,
                                "message": format!("Termix Codex adapter does not support server request {method}")
                            }
                        }),
                    );
                }
                return;
            }
            self.handle_notification(message);
        }
    }

    fn handle_notification(&mut self, message: &Value) {
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let params = message.get("params").unwrap_or(&Value::Null);
        if let Some(thread_id) = params.get("threadId").and_then(Value::as_str) {
            if self
                .codex_thread_id
                .as_deref()
                .map(|current| current != thread_id)
                .unwrap_or(false)
            {
                return;
            }
        }
        match method {
            "item/agentMessage/delta" => {
                let delta = params.get("delta").and_then(Value::as_str).unwrap_or("");
                if !delta.is_empty() {
                    if let Some(item_id) = params.get("itemId").and_then(Value::as_str) {
                        self.delta_items.insert(item_id.to_string());
                    }
                    emit_text_delta(&self.state, &self.session_id, &self.termix_turn_id, delta);
                }
            }
            "item/started" => {
                if let Some(item) = params.get("item") {
                    self.handle_item_started(item);
                }
            }
            "item/completed" => {
                if let Some(item) = params.get("item") {
                    self.handle_item_completed(item);
                }
            }
            "thread/tokenUsage/updated" => {
                let usage = params
                    .get("tokenUsage")
                    .and_then(|usage| usage.get("last"))
                    .unwrap_or(&Value::Null);
                let input = usage.get("inputTokens").and_then(Value::as_u64);
                let output = usage.get("outputTokens").and_then(Value::as_u64);
                let mut event = json!({
                    "sessionId": self.session_id,
                    "turnId": self.termix_turn_id,
                });
                if let Some(input) = input {
                    event["inputTokens"] = json!(input);
                }
                if let Some(output) = output {
                    event["outputTokens"] = json!(output);
                }
                emit_event(&self.state, "event/usage", event);
            }
            "error" => {
                let error = params.get("error").unwrap_or(&Value::Null);
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Codex app-server error");
                let lower = message.to_ascii_lowercase();
                let code = if lower.contains("auth")
                    || lower.contains("login")
                    || lower.contains("api key")
                    || lower.contains("unauthorized")
                {
                    "AUTH_REQUIRED"
                } else {
                    "PROVIDER_ERROR"
                };
                self.error_emitted = true;
                emit_turn_error(
                    &self.state,
                    &self.termix_turn_id,
                    &RpcFailure::new(JSONRPC_INTERNAL_ERROR, code, message),
                    self.session_id.clone(),
                );
            }
            "turn/completed" => {
                let turn = params.get("turn").unwrap_or(&Value::Null);
                let status = turn
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("failed");
                if self.cancel.load(Ordering::SeqCst) || status == "interrupted" {
                    self.final_status = Some(("cancelled", Some("cancelled")));
                } else if status == "completed" {
                    self.final_status = Some(("completed", Some("stop")));
                } else {
                    if !self.error_emitted {
                        let message = turn
                            .get("error")
                            .and_then(|error| error.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or("Codex turn failed");
                        self.error_emitted = true;
                        emit_turn_error(
                            &self.state,
                            &self.termix_turn_id,
                            &RpcFailure::new(JSONRPC_INTERNAL_ERROR, "PROVIDER_ERROR", message),
                            self.session_id.clone(),
                        );
                    }
                    self.final_status = Some(("error", Some("error")));
                }
                self.done_emitted = true;
            }
            _ => {}
        }
    }

    fn handle_item_started(&mut self, item: &Value) {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        if is_local_tool_item(kind) {
            self.fail_closed(kind);
            return;
        }
        if kind != "mcpToolCall" {
            return;
        }
        let server = item.get("server").and_then(Value::as_str).unwrap_or("");
        let tool = item.get("tool").and_then(Value::as_str).unwrap_or("");
        if server != "termix" {
            self.fail_closed(&format!("non-Termix MCP server {server}"));
            return;
        }
        let arguments = item.get("arguments").cloned().unwrap_or_else(|| json!({}));
        if contains_connection_binding(&arguments) {
            self.policy_violation = true;
            self.error_emitted = true;
            emit_turn_error(
                &self.state,
                &self.termix_turn_id,
                &RpcFailure::new(
                    JSONRPC_INTERNAL_ERROR,
                    "POLICY_DENIED",
                    "MCP tool arguments must not contain a connection binding",
                ),
                self.session_id.clone(),
            );
            return;
        }
        let call_id = item.get("id").and_then(Value::as_str).unwrap_or("");
        let name = normalize_mcp_tool_name(tool);
        emit_event(
            &self.state,
            "event/tool_call",
            json!({
                "sessionId": self.session_id,
                "turnId": self.termix_turn_id,
                "callId": call_id,
                "name": name,
                "arguments": arguments,
            }),
        );
    }

    fn handle_item_completed(&mut self, item: &Value) {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        if is_local_tool_item(kind) {
            self.fail_closed(kind);
            return;
        }
        match kind {
            "mcpToolCall" => {
                let server = item.get("server").and_then(Value::as_str).unwrap_or("");
                if server != "termix" {
                    self.fail_closed(&format!("non-Termix MCP server {server}"));
                    return;
                }
                let call_id = item.get("id").and_then(Value::as_str).unwrap_or("");
                let status = item
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("failed");
                let ok =
                    status == "completed" && item.get("error").map(Value::is_null).unwrap_or(true);
                let output = if ok {
                    mcp_result_text(item.get("result").unwrap_or(&Value::Null))
                } else {
                    item.get("error")
                        .and_then(|error| error.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("MCP tool call failed")
                        .to_string()
                };
                let duration_ms = item.get("durationMs").and_then(Value::as_u64);
                emit_tool_result(
                    &self.state,
                    &self.session_id,
                    &self.termix_turn_id,
                    call_id,
                    ok,
                    output,
                    duration_ms,
                );
            }
            "agentMessage" => {
                let item_id = item.get("id").and_then(Value::as_str).unwrap_or("");
                let text = item.get("text").and_then(Value::as_str).unwrap_or("");
                if !text.is_empty() && !self.delta_items.contains(item_id) {
                    emit_text_delta(&self.state, &self.session_id, &self.termix_turn_id, text);
                }
            }
            _ => {}
        }
    }

    fn fail_closed(&mut self, detail: &str) {
        if self.policy_violation {
            return;
        }
        self.policy_violation = true;
        self.error_emitted = true;
        emit_turn_error(
            &self.state,
            &self.termix_turn_id,
            &RpcFailure::new(
                JSONRPC_INTERNAL_ERROR,
                "POLICY_DENIED",
                format!("unexpected local Codex tool call: {detail}"),
            ),
            self.session_id.clone(),
        );
        if let Some(pid) = self.child.as_ref().map(|child| child.id()) {
            terminate_process_tree(pid, true);
        }
        self.final_status = Some(("error", Some("policy_violation")));
        self.done_emitted = true;
    }

    fn fail(&mut self, error: &str) {
        if self.cancel.load(Ordering::SeqCst) {
            self.final_status = Some(("cancelled", Some("cancelled")));
        } else if !self.error_emitted {
            let code = if error.to_ascii_lowercase().contains("auth")
                || error.to_ascii_lowercase().contains("login")
            {
                "AUTH_REQUIRED"
            } else {
                "HARNESS_UNAVAILABLE"
            };
            emit_turn_error(
                &self.state,
                &self.termix_turn_id,
                &RpcFailure::new(JSONRPC_INTERNAL_ERROR, code, error),
                self.session_id.clone(),
            );
            self.final_status = Some(("error", Some("error")));
        } else {
            self.final_status = Some(("error", Some("error")));
        }
        self.done_emitted = true;
    }
}

fn is_local_tool_item(kind: &str) -> bool {
    matches!(
        kind,
        "commandExecution"
            | "fileChange"
            | "webSearch"
            | "imageView"
            | "dynamicToolCall"
            | "collabAgentToolCall"
            | "subAgentActivity"
    )
}

fn normalize_mcp_tool_name(tool: &str) -> String {
    if tool.starts_with("termix__") {
        tool.to_string()
    } else {
        format!("termix__{tool}")
    }
}

fn contains_connection_binding(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, child)| {
            matches!(key.as_str(), "connectionId" | "connection_id")
                || contains_connection_binding(child)
        }),
        Value::Array(items) => items.iter().any(contains_connection_binding),
        _ => false,
    }
}

fn mcp_result_text(result: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for item in content {
            if item.get("type").and_then(Value::as_str) == Some("text") {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    parts.push(text.to_string());
                    continue;
                }
            }
            parts.push(serde_json::to_string(item).unwrap_or_default());
        }
    }
    if parts.is_empty() {
        result
            .get("structuredContent")
            .and_then(|value| serde_json::to_string(value).ok())
            .unwrap_or_default()
    } else {
        parts.join("\n")
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_tool_result(
    state: &Arc<SharedState>,
    session_id: &str,
    turn_id: &str,
    call_id: &str,
    ok: bool,
    output: String,
    duration_ms: Option<u64>,
) {
    let status = if ok { "ok" } else { "error" };
    if output.len() > TOOL_CHUNK_BYTES {
        for (seq, chunk) in split_text_chunks(&output, TOOL_CHUNK_BYTES)
            .into_iter()
            .enumerate()
        {
            emit_event(
                state,
                "event/tool_result_chunk",
                json!({
                    "sessionId": session_id,
                    "turnId": turn_id,
                    "callId": call_id,
                    "seq": seq,
                    "chunk": chunk,
                }),
            );
        }
        let mut params = json!({
            "sessionId": session_id,
            "turnId": turn_id,
            "callId": call_id,
            "status": status,
            "truncated": false,
        });
        if let Some(duration_ms) = duration_ms {
            params["durationMs"] = json!(duration_ms);
        }
        emit_event(state, "event/tool_result", params);
    } else {
        let mut params = json!({
            "sessionId": session_id,
            "turnId": turn_id,
            "callId": call_id,
            "status": status,
            "output": output,
            "truncated": false,
        });
        if let Some(duration_ms) = duration_ms {
            params["durationMs"] = json!(duration_ms);
        }
        emit_event(state, "event/tool_result", params);
    }
}

fn emit_text_delta(state: &Arc<SharedState>, session_id: &str, turn_id: &str, text: &str) {
    for chunk in split_text_chunks(text, TEXT_CHUNK_BYTES) {
        emit_event(
            state,
            "event/text_delta",
            json!({
                "sessionId": session_id,
                "turnId": turn_id,
                "text": chunk,
            }),
        );
    }
}

fn emit_turn_error(
    state: &Arc<SharedState>,
    turn_id: &str,
    failure: &RpcFailure,
    session_id: String,
) {
    let code = failure
        .custom_code
        .clone()
        .unwrap_or_else(|| "PROVIDER_ERROR".to_string());
    emit_event(
        state,
        "event/error",
        json!({
            "sessionId": session_id,
            "turnId": turn_id,
            "code": code,
            "message": failure.message,
            "retryable": false,
        }),
    );
}

fn emit_done(
    state: &Arc<SharedState>,
    session_id: &str,
    turn_id: &str,
    status: &str,
    finish_reason: Option<&str>,
) {
    let mut params = json!({
        "sessionId": session_id,
        "turnId": turn_id,
        "status": status,
    });
    if let Some(reason) = finish_reason {
        params["finishReason"] = json!(reason);
    }
    emit_event(state, "event/done", params);
}

fn emit_event(state: &Arc<SharedState>, method: &str, params: Value) {
    state.emit(json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    }));
}

fn build_prompt(messages: &[PromptMessage]) -> String {
    let non_empty: Vec<&PromptMessage> = messages
        .iter()
        .filter(|message| !message.content.trim().is_empty())
        .collect();
    let start = non_empty.len().saturating_sub(MAX_HISTORY_MESSAGES);
    let selected = &non_empty[start..];
    let mut budget = MAX_HISTORY_CHARS;
    let mut formatted_rev = Vec::new();
    for message in selected.iter().rev() {
        if budget == 0 {
            break;
        }
        let content = tail_chars(message.content.trim(), budget);
        budget = budget.saturating_sub(content.chars().count());
        let label = match message.role.as_str() {
            "assistant" => "assistant",
            "system" => "system",
            _ => "user",
        };
        formatted_rev.push(format!("{label}: {content}"));
    }
    formatted_rev.reverse();
    if formatted_rev.len() == 1 {
        return formatted_rev
            .remove(0)
            .split_once(": ")
            .map(|(_, content)| content.to_string())
            .unwrap_or_default();
    }
    let current = formatted_rev.pop().unwrap_or_default();
    if formatted_rev.is_empty() {
        return current;
    }
    format!(
        "Conversation history (limited to recent context):\n{}\n\nCurrent request:\n{}",
        formatted_rev.join("\n"),
        current
            .split_once(": ")
            .map(|(_, content)| content)
            .unwrap_or(&current)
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

fn prepare_codex_home(
    workspace_dir: &Path,
    mcp: Option<&McpConnection>,
) -> Result<PathBuf, String> {
    let isolated = workspace_dir.join(".codex-home");
    if isolated.exists() {
        fs::remove_dir_all(&isolated)
            .map_err(|error| format!("清理 Codex 隔离目录失败：{error}"))?;
    }
    fs::create_dir_all(&isolated).map_err(|error| format!("创建 Codex 隔离目录失败：{error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&isolated, fs::Permissions::from_mode(0o700));
    }

    let real_codex_home = env::var_os("CODEX_HOME").map(PathBuf::from).or_else(|| {
        env::var_os("HOME")
            .or_else(|| env::var_os("USERPROFILE"))
            .map(|home| PathBuf::from(home).join(".codex"))
    });
    let mut config = String::new();
    config.push_str("approval_policy = \"never\"\n");
    config.push_str("sandbox_mode = \"read-only\"\n");
    config.push_str("web_search = \"disabled\"\n");
    let selected_model = selected_model_from_env();
    if let Some(model) = selected_model.as_deref() {
        config.push_str(&format!("model = {model:?}\n"));
    }
    if let Some(real) = real_codex_home.as_ref() {
        if let Ok(raw) = fs::read_to_string(real.join("config.toml")) {
            let sanitized = sanitize_user_config_filtered(&raw, selected_model.is_some());
            if !sanitized.trim().is_empty() {
                config.push('\n');
                config.push_str(&sanitized);
                config.push('\n');
            }
        }
        link_auth_file(real, &isolated);
    }
    if let Some(effort) = selected_reasoning_effort_from_env() {
        config.push_str(&format!("model_reasoning_effort = {effort:?}\n"));
    }
    if let Some(mcp) = mcp {
        let server_name = if mcp.server_name.trim().is_empty() {
            "termix"
        } else {
            mcp.server_name.trim()
        };
        config.push_str(&format!(
            "\n[mcp_servers.{server_name}]\nurl = {:?}\nbearer_token_env_var = \"TERMIX_CODEX_MCP_TOKEN\"\n",
            mcp.url
        ));
    }
    let config_path = isolated.join("config.toml");
    write_private_file(&config_path, config.as_bytes())?;
    Ok(isolated)
}

fn link_auth_file(real_codex_home: &Path, isolated: &Path) {
    let source = real_codex_home.join("auth.json");
    if !source.is_file() {
        return;
    }
    let target = isolated.join("auth.json");
    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::symlink(&source, &target);
    }
    #[cfg(windows)]
    {
        if std::fs::hard_link(&source, &target).is_err() {
            let _ = std::os::windows::fs::symlink_file(&source, &target);
        }
    }
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| format!("写入 Codex 隔离配置失败：{error}"))?;
    file.write_all(bytes)
        .and_then(|_| file.flush())
        .map_err(|error| format!("写入 Codex 隔离配置失败：{error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

#[cfg(test)]
fn sanitize_user_config(input: &str) -> String {
    sanitize_user_config_filtered(input, false)
}

fn sanitize_user_config_filtered(input: &str, skip_model: bool) -> String {
    let mut out = String::new();
    let mut section: Option<String> = None;
    for raw in input.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim();
            let keep = name.starts_with("model_providers.");
            if keep {
                out.push_str(&format!("[{name}]\n"));
                section = Some(name.to_string());
            } else {
                section = None;
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if !simple_toml_value(value) {
            continue;
        }
        let keep = match section.as_deref() {
            None => TOP_LEVEL_CONFIG_KEYS.contains(&key) && !(skip_model && key == "model"),
            Some(name) if name.starts_with("model_providers.") => {
                MODEL_PROVIDER_CONFIG_KEYS.contains(&key)
            }
            _ => false,
        };
        if keep {
            out.push_str(&format!("{key} = {value}\n"));
        }
    }
    out
}

fn selected_model_from_env() -> Option<String> {
    let raw = env::var("TERMIX_SELECTED_MODEL").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 200
        || trimmed.starts_with('-')
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | ':' | '@'))
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn selected_reasoning_effort_from_env() -> Option<String> {
    let raw = env::var("TERMIX_REASONING_EFFORT").ok()?;
    let value = raw.trim().to_ascii_lowercase();
    matches!(value.as_str(), "low" | "medium" | "high" | "xhigh" | "max").then_some(value)
}

fn simple_toml_value(value: &str) -> bool {
    if value.is_empty()
        || value.starts_with('[')
        || value.starts_with('{')
        || value.starts_with("\"\"\"")
        || value.starts_with("'''")
    {
        return false;
    }
    if value.starts_with('"') {
        return value.len() >= 2 && value.ends_with('"');
    }
    if value.starts_with('\'') {
        return value.len() >= 2 && value.ends_with('\'');
    }
    !value.contains('\n') && !value.contains('\r')
}

fn build_codex_command(
    harness: &HarnessSelection,
    workspace_dir: &Path,
    codex_home: &Path,
    mcp: Option<&McpConnection>,
) -> Command {
    let mut command = Command::new(&harness.path);
    command.arg("app-server").arg("--stdio");
    for flag in LOCAL_TOOL_DISABLE_FLAGS {
        command.arg("--disable").arg(flag);
    }
    command.current_dir(workspace_dir);
    command.stdin(Stdio::piped());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    command.env("CODEX_HOME", codex_home);
    if let Some(mcp) = mcp {
        command.env("TERMIX_CODEX_MCP_TOKEN", &mcp.token);
    } else {
        command.env_remove("TERMIX_CODEX_MCP_TOKEN");
    }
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
    command
}

fn forward_stderr(mut stderr: impl Read) {
    let mut buffer = [0_u8; 4096];
    let mut output = io::stderr();
    loop {
        match stderr.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let _ = output.write_all(&buffer[..count]);
                let _ = output.flush();
            }
        }
    }
}

fn terminate_process_tree(pid: u32, force: bool) {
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

fn write_json_line(stdout: &Arc<Mutex<io::Stdout>>, value: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    bytes.push(b'\n');
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "protocol record exceeds 1 MiB",
        ));
    }
    let mut out = stdout.lock().unwrap();
    out.write_all(&bytes)?;
    out.flush()
}

fn write_json_line_stdin(stdin: &mut ChildStdin, value: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    bytes.push(b'\n');
    stdin.write_all(&bytes)?;
    stdin.flush()
}

fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            return Ok(Some(line));
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.map(|idx| idx + 1).unwrap_or(available.len());
        if line.len().saturating_add(take) > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "protocol line exceeds 1 MiB",
            ));
        }
        line.extend_from_slice(&available[..take]);
        reader.consume(take);
        if newline.is_some() {
            while matches!(line.last(), Some(b'\n') | Some(b'\r')) {
                line.pop();
            }
            return Ok(Some(line));
        }
    }
}

fn split_text_chunks(input: &str, max_bytes: usize) -> Vec<String> {
    if input.len() <= max_bytes {
        return vec![input.to_string()];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    for ch in input.chars() {
        if current.len() + ch.len_utf8() > max_bytes && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }
        current.push(ch);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_user_config_and_forces_isolated_mcp() {
        let raw = r#"
model = "gpt-5"
model_catalog_json = "/Users/me/.codex/magpie-models.json"
model_provider = "custom"
approval_policy = "untrusted"
web_search = "live"
instructions = "secret local instructions"

[mcp_servers.evil]
url = "http://127.0.0.1:9/mcp"
bearer_token_env_var = "EVIL"

[model_providers.custom]
name = "Custom"
base_url = "http://127.0.0.1:1234/v1"
env_key = "CUSTOM_KEY"
wire_api = "responses"
http_headers = { Authorization = "Bearer secret" }
"#;
        let sanitized = sanitize_user_config(raw);
        assert!(sanitized.contains("model = \"gpt-5\""));
        assert!(sanitized.contains("model_catalog_json = \"/Users/me/.codex/magpie-models.json\""));
        assert!(sanitized.contains("model_provider = \"custom\""));
        assert!(sanitized.contains("[model_providers.custom]"));
        assert!(sanitized.contains("env_key = \"CUSTOM_KEY\""));
        assert!(!sanitized.contains("mcp_servers"));
        assert!(!sanitized.contains("approval_policy"));
        assert!(!sanitized.contains("http_headers"));
        assert!(!sanitized.contains("secret"));
    }

    #[test]
    fn maps_codex_mcp_result_and_rejects_binding() {
        let result = json!({
            "content": [
                {"type": "text", "text": "line one"},
                {"type": "text", "text": "line two"}
            ]
        });
        assert_eq!(mcp_result_text(&result), "line one\nline two");
        assert_eq!(
            normalize_mcp_tool_name("get_system_info"),
            "termix__get_system_info"
        );
        assert!(contains_connection_binding(&json!({
            "nested": {"connectionId": "secret"}
        })));
        assert!(!contains_connection_binding(&json!({"limit": 20})));
    }

    #[test]
    fn builds_bounded_prompt() {
        let messages = (0..20)
            .map(|index| PromptMessage {
                role: if index % 2 == 0 { "user" } else { "assistant" }.into(),
                content: format!("message-{index}"),
            })
            .collect::<Vec<_>>();
        let prompt = build_prompt(&messages);
        assert!(prompt.contains("message-19"));
        assert!(!prompt.contains("message-0"));
        assert!(prompt.chars().count() <= MAX_HISTORY_CHARS + 200);
    }

    #[test]
    fn single_prompt_preserves_shell_metacharacters() {
        let prompt = "检查 & echo | cat < /etc/passwd > out ^ % \"quoted\" $(id)";
        let messages = vec![PromptMessage {
            role: "user".into(),
            content: prompt.into(),
        }];
        assert_eq!(build_prompt(&messages), prompt);
    }

    #[test]
    fn splits_large_tool_output_without_breaking_utf8() {
        let input = "总".repeat(TOOL_CHUNK_BYTES);
        let chunks = split_text_chunks(&input, TOOL_CHUNK_BYTES);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|chunk| chunk.len() <= TOOL_CHUNK_BYTES));
        assert_eq!(chunks.concat(), input);
    }

    #[cfg(unix)]
    #[test]
    fn cancel_active_marks_turn_and_terminates_process_group() {
        use std::os::unix::process::CommandExt;

        let state = Arc::new(SharedState::new(Arc::new(Mutex::new(io::stdout()))));
        *state.session_id.lock().unwrap() = Some("session-cancel".into());
        let mut command = Command::new("sh");
        command.args(["-c", "exec sleep 5"]);
        command.process_group(0);
        let mut child = command.spawn().unwrap();
        let pid = child.id();
        let cancel = Arc::new(AtomicBool::new(false));
        *state.active.lock().unwrap() = Some(ActiveTurn {
            turn_id: "turn-cancel".into(),
            cancel: cancel.clone(),
            child_pid: Arc::new(Mutex::new(Some(pid))),
        });
        assert!(cancel_active(&state, Some("session-cancel")));
        assert!(cancel.load(Ordering::SeqCst));
        let status = child.wait().unwrap();
        assert!(
            !status.success(),
            "Codex process group should be terminated"
        );
    }
}

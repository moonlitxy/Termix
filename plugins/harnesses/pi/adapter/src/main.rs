use std::collections::HashMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Map, Value};

const PROTOCOL_V1: &str = "termix-harness-v1";
const PLUGIN_ID: &str = "pi";
const PLUGIN_VERSION: &str = "1.0.0";
const MAX_RECORD_BYTES: usize = 1024 * 1024;
const TEXT_CHUNK_BYTES: usize = 64 * 1024;
const TOOL_CHUNK_BYTES: usize = 64 * 1024;
const MAX_HISTORY_MESSAGES: usize = 10;
const MAX_HISTORY_CHARS: usize = 20_000;
const MCP_SERVER_NAME: &str = "termix";

const JSONRPC_PARSE_ERROR: i64 = -32700;
const JSONRPC_INVALID_REQUEST: i64 = -32600;
const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
const JSONRPC_INVALID_PARAMS: i64 = -32602;
const JSONRPC_INTERNAL_ERROR: i64 = -32603;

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
    MCP_SERVER_NAME.to_string()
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
            eprintln!("[termix-harness-pi] failed to write protocol record: {error}");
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
                eprintln!("[termix-harness-pi] protocol input error: {error}");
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
                eprintln!("[termix-harness-pi] non-UTF-8 protocol input: {error}");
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
                        .name(format!("pi-turn-{turn_id}"))
                        .spawn(move || run_turn(job));
                    if let Err(error) = spawn_result {
                        let failure = RpcFailure::new(
                            JSONRPC_INTERNAL_ERROR,
                            "HARNESS_UNAVAILABLE",
                            format!("failed to start Pi turn worker: {error}"),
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
                    "Pi rpc mode does not support interactive approval requests",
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
            format!("Pi executable is unavailable: {}", harness.path),
        ));
    }
    if let Some(mcp) = params.mcp.as_ref() {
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
            "Pi executable is unavailable",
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
    let job = PromptJob {
        state: state.clone(),
        params,
        session_id,
        workspace_dir,
        harness,
        mcp,
        cancel,
        child_pid,
    };
    Ok((result, job))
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
    }
    true
}

fn cancel_and_drain(state: &Arc<SharedState>, requested_session: Option<&str>) -> bool {
    let cancelled = cancel_active(state, requested_session);
    if !cancelled {
        return false;
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        if state.active.lock().unwrap().is_none() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let pid = state
        .active
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|turn| *turn.child_pid.lock().unwrap());
    if let Some(pid) = pid {
        terminate_process_tree(pid, true);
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
    let prompt = build_prompt(&params.messages);
    let agent_dir = workspace_dir.join(".termix-pi-agent");
    if let Err(error) = write_pi_mcp_config(&agent_dir, params.mode, mcp.as_ref()) {
        let failure = RpcFailure::new(
            JSONRPC_INTERNAL_ERROR,
            "HARNESS_UNAVAILABLE",
            format!("failed to write Pi agent config: {error}"),
        );
        emit_turn_error(&state, &turn_id, &failure, session_id.clone());
        state.clear_active(&turn_id);
        emit_done(&state, &session_id, &turn_id, "error", Some("error"));
        return;
    }
    bridge_user_config(&agent_dir);

    let mut command = build_pi_command(&harness, &workspace_dir, &agent_dir);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let failure = RpcFailure::new(
                JSONRPC_INTERNAL_ERROR,
                "HARNESS_UNAVAILABLE",
                format!("failed to start Pi: {error}"),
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

    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stderr_handle = stderr.map(|stderr| thread::spawn(move || forward_stderr(stderr)));
    let stdout_state = state.clone();
    let stdout_session = session_id.clone();
    let stdout_turn = turn_id.clone();
    let settled = Arc::new(AtomicBool::new(false));
    let settled_for_stdout = settled.clone();
    let stdout_handle = stdout.map(|stdout| {
        thread::spawn(move || {
            let mut translator = PiEventState::default();
            let expected_response_id = format!("termix-{stdout_turn}");
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else {
                    break;
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(trimmed) {
                    Ok(value) => {
                        if value.get("type").and_then(Value::as_str) == Some("agent_settled") {
                            settled_for_stdout.store(true, Ordering::SeqCst);
                        }
                        if value.get("type").and_then(Value::as_str) == Some("response") {
                            if let Some(response_id) = value.get("id") {
                                if response_id.as_str() != Some(expected_response_id.as_str()) {
                                    continue;
                                }
                            }
                        }
                        for event in translator.translate(&stdout_session, &stdout_turn, &value) {
                            emit_protocol_event(&stdout_state, event);
                        }
                    }
                    Err(error) => {
                        eprintln!("[termix-harness-pi] ignored non-JSON Pi stdout: {error}");
                    }
                }
            }
            translator
        })
    });

    let prompt_command = prompt_command(&turn_id, &prompt);
    if let Some(stdin) = stdin.as_mut() {
        if let Ok(line) = serde_json::to_string(&prompt_command) {
            let _ = writeln!(stdin, "{line}");
            let _ = stdin.flush();
        }
    }

    let mut term_sent = false;
    let mut term_sent_at: Option<Instant> = None;
    let exit_result = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(Some(status)),
            Ok(None) => {}
            Err(error) => break Err(error),
        }
        if settled.load(Ordering::SeqCst) {
            drop(stdin.take());
            terminate_process_tree(pid, false);
            let _ = child.wait();
            break Ok(None);
        }
        if cancel.load(Ordering::SeqCst) {
            if !term_sent {
                let _ = send_pi_abort(stdin.as_mut());
                terminate_process_tree(pid, false);
                term_sent = true;
                term_sent_at = Some(Instant::now());
            } else if term_sent_at
                .map(|started| started.elapsed() >= Duration::from_millis(350))
                .unwrap_or(false)
            {
                terminate_process_tree(pid, true);
            }
        }
        thread::sleep(Duration::from_millis(20));
    };
    drop(stdin);

    let translator = stdout_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    if let Some(handle) = stderr_handle {
        let _ = handle.join();
    }
    state.clear_active(&turn_id);

    if cancel.load(Ordering::SeqCst) || translator.settled_aborted {
        emit_done(
            &state,
            &session_id,
            &turn_id,
            "cancelled",
            Some("cancelled"),
        );
    } else {
        match exit_result {
            Ok(None) => {
                if translator.error_emitted {
                    emit_done(&state, &session_id, &turn_id, "error", Some("error"));
                } else {
                    let reason = translator
                        .finish_reason
                        .as_deref()
                        .filter(|value| !value.is_empty())
                        .unwrap_or("stop");
                    emit_done(&state, &session_id, &turn_id, "completed", Some(reason));
                }
            }
            Ok(Some(status)) if status.success() => {
                if translator.error_emitted {
                    emit_done(&state, &session_id, &turn_id, "error", Some("error"));
                } else {
                    let reason = translator
                        .finish_reason
                        .as_deref()
                        .filter(|value| !value.is_empty())
                        .unwrap_or("stop");
                    emit_done(&state, &session_id, &turn_id, "completed", Some(reason));
                }
            }
            Ok(Some(status)) => {
                if !translator.error_emitted {
                    let failure = RpcFailure::new(
                        JSONRPC_INTERNAL_ERROR,
                        "HARNESS_EXIT",
                        format!("Pi exited with {status}"),
                    );
                    emit_turn_error(&state, &turn_id, &failure, session_id.clone());
                }
                emit_done(&state, &session_id, &turn_id, "error", Some("error"));
            }
            Err(error) => {
                if !translator.error_emitted {
                    let failure = RpcFailure::new(
                        JSONRPC_INTERNAL_ERROR,
                        "HARNESS_EXIT",
                        format!("failed to monitor Pi process: {error}"),
                    );
                    emit_turn_error(&state, &turn_id, &failure, session_id.clone());
                }
                emit_done(&state, &session_id, &turn_id, "error", Some("error"));
            }
        }
    }
    state.clear_active(&turn_id);
}

fn send_pi_abort(stdin: Option<&mut impl Write>) {
    if let Some(stdin) = stdin {
        if let Ok(line) = serde_json::to_string(&json!({ "type": "abort" })) {
            let _ = writeln!(stdin, "{line}");
            let _ = stdin.flush();
        }
    }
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

fn build_pi_command(harness: &HarnessSelection, workspace_dir: &Path, agent_dir: &Path) -> Command {
    let mut command = Command::new(&harness.path);
    command.args(pi_args(agent_dir));
    if let Some(model) = selected_model_from_env() {
        command.args(["--model", &model]);
    }
    if let Some(effort) = selected_reasoning_effort_from_env() {
        command.args(["--thinking", &effort]);
    }
    command.current_dir(workspace_dir);
    command.stdin(Stdio::piped());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    command.env("PI_CODING_AGENT_DIR", agent_dir);
    command.env("PI_OFFLINE", "1");
    command.env("NO_COLOR", "1");

    if let Some(parent) = Path::new(&harness.path).parent() {
        let mut paths = vec![parent.to_path_buf()];
        if let Some(existing) = env::var_os("PATH") {
            paths.extend(env::split_paths(&existing));
        }
        if let Ok(joined) = env::join_paths(paths) {
            command.env("PATH", joined);
        }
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

fn pi_args(agent_dir: &Path) -> Vec<String> {
    vec![
        "--mode".to_string(),
        "rpc".to_string(),
        "--no-session".to_string(),
        "--no-extensions".to_string(),
        "-e".to_string(),
        "builtin:mcp".to_string(),
        "--no-skills".to_string(),
        "--no-prompt-templates".to_string(),
        "--no-context-files".to_string(),
        "--no-builtin-tools".to_string(),
        "--tools".to_string(),
        format!("mcp__{MCP_SERVER_NAME}__*"),
        "--session-dir".to_string(),
        agent_dir.join("sessions").to_string_lossy().to_string(),
    ]
}

fn sanitize_selected_model(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 200
        || trimmed.starts_with('-')
        || !trimmed.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '.' | '_' | '-' | '/' | ':' | '@' | '[' | ']')
        })
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn selected_model_from_env() -> Option<String> {
    env::var("TERMIX_SELECTED_MODEL")
        .ok()
        .and_then(|value| sanitize_selected_model(&value))
}

fn selected_reasoning_effort_from_env() -> Option<String> {
    let raw = env::var("TERMIX_REASONING_EFFORT").ok()?;
    let value = raw.trim().to_ascii_lowercase();
    matches!(value.as_str(), "low" | "medium" | "high" | "xhigh" | "max").then_some(value)
}

fn write_pi_mcp_config(
    agent_dir: &Path,
    mode: AgentMode,
    mcp: Option<&McpConnection>,
) -> io::Result<()> {
    fs::create_dir_all(agent_dir)?;
    fs::create_dir_all(agent_dir.join("sessions"))?;
    let mut servers = Map::new();
    if mode == AgentMode::Agent {
        if let Some(mcp) = mcp {
            let server_name = if mcp.server_name.trim().is_empty() {
                MCP_SERVER_NAME.to_string()
            } else {
                mcp.server_name.trim().to_string()
            };
            servers.insert(
                server_name,
                json!({
                    "url": mcp.url,
                    "exposure": "direct",
                    "headers": {
                        "Authorization": format!("Bearer {}", mcp.token),
                    },
                }),
            );
        }
    }
    let config = json!({
        "mcpServers": Value::Object(servers),
        "autoEnableCodemode": false,
    });
    let bytes = serde_json::to_vec_pretty(&config)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let path = agent_dir.join("mcp.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut options = OpenOptions::new();
        options.create(true).truncate(true).write(true).mode(0o600);
        let mut file = options.open(&path)?;
        file.write_all(&bytes)?;
        file.flush()?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    {
        fs::write(path, bytes)?;
    }
    Ok(())
}

/// 将用户 Pi 的登录态与 Provider 配置桥接到隔离 agent 目录（不覆盖已写入的 mcp.json）。
fn bridge_user_config(isolated_dir: &Path) {
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) else {
        return;
    };
    bridge_user_config_from(isolated_dir, &PathBuf::from(home).join(".pi").join("agent"));
}

fn bridge_user_config_from(isolated_dir: &Path, user_agent_dir: &Path) {
    for name in ["auth.json", "models.json", "settings.json"] {
        let source = user_agent_dir.join(name);
        if !source.is_file() {
            continue;
        }
        let target = isolated_dir.join(name);
        if target.exists() {
            continue;
        }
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
}

fn prompt_command(turn_id: &str, prompt: &str) -> Value {
    json!({
        "id": format!("termix-{turn_id}"),
        "type": "prompt",
        "message": prompt,
    })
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
        return formatted_rev.remove(0);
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

#[derive(Debug, Clone, PartialEq)]
struct ProtocolEvent {
    method: &'static str,
    params: Value,
}

#[derive(Default)]
struct PiEventState {
    text_by_index: HashMap<i64, String>,
    emitted_text: String,
    call_seq: u64,
    active_calls: HashMap<String, String>,
    finish_reason: Option<String>,
    settled_aborted: bool,
    error_emitted: bool,
}

impl PiEventState {
    fn translate(&mut self, session_id: &str, turn_id: &str, event: &Value) -> Vec<ProtocolEvent> {
        let mut out = Vec::new();
        match event.get("type").and_then(Value::as_str).unwrap_or_default() {
            "message_update" => {
                if let Some(assistant) = event.get("assistantMessageEvent") {
                    out.extend(self.translate_assistant(session_id, turn_id, assistant));
                }
                if let Some(usage) = event.get("usage") {
                    if usage.is_object() {
                        out.push(ProtocolEvent {
                            method: "event/usage",
                            params: usage_event_params(session_id, turn_id, usage),
                        });
                    }
                }
            }
            "tool_execution_start" => {
                let call_id = event
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let raw_tool = event.get("toolName").and_then(Value::as_str).unwrap_or("");
                let Some(tool_name) = normalize_remote_tool_name(raw_tool) else {
                    self.error_emitted = true;
                    out.push(policy_denied_event(
                        session_id,
                        turn_id,
                        &format!("blocked non-Termix Pi tool call: {raw_tool}"),
                    ));
                    return out;
                };
                let arguments = event
                    .get("args")
                    .filter(|value| value.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if contains_connection_binding(&arguments) {
                    self.error_emitted = true;
                    out.push(policy_denied_event(
                        session_id,
                        turn_id,
                        "tool arguments must not contain a connection binding",
                    ));
                    return out;
                }
                self.active_calls.insert(call_id.clone(), tool_name.clone());
                out.push(ProtocolEvent {
                    method: "event/tool_call",
                    params: json!({
                        "sessionId": session_id,
                        "turnId": turn_id,
                        "callId": call_id,
                        "name": tool_name,
                        "arguments": arguments,
                    }),
                });
            }
            "tool_execution_end" => {
                let call_id = event
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !self.active_calls.contains_key(&call_id) {
                    let tool_name = event.get("toolName").and_then(Value::as_str).unwrap_or("");
                    if normalize_remote_tool_name(tool_name).is_some() {
                        self.active_calls
                            .insert(call_id.clone(), tool_name.to_string());
                    }
                }
                if self.active_calls.remove(&call_id).is_none() {
                    return out;
                }
                let is_error = event.get("isError").and_then(Value::as_bool).unwrap_or(false);
                let output = tool_output(event.get("result").unwrap_or(&Value::Null));
                let duration_ms = event.get("durationMs").and_then(json_u64);
                self.push_tool_result(
                    &mut out,
                    session_id,
                    turn_id,
                    &call_id,
                    !is_error,
                    output,
                    duration_ms,
                );
            }
            "agent_settled" => {
                self.settled_aborted = event
                    .get("aborted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            }
            "agent_end" => {
                if let Some(messages) = event.get("messages").and_then(Value::as_array) {
                    for message in messages.iter().rev() {
                        if message.get("role").and_then(Value::as_str) != Some("assistant") {
                            continue;
                        }
                        let content = message.get("content").and_then(Value::as_array);
                        if let Some(usage) = message.get("usage") {
                            if usage.is_object() {
                                out.push(ProtocolEvent {
                                    method: "event/usage",
                                    params: usage_event_params(session_id, turn_id, usage),
                                });
                            }
                        }
                        if let Some(reason) = message.get("stopReason").and_then(Value::as_str) {
                            self.finish_reason = Some(reason.to_string());
                        }
                        if let Some(content) = content {
                            let mut final_text = String::new();
                            for block in content {
                                if block.get("type").and_then(Value::as_str) != Some("text") {
                                    continue;
                                }
                                final_text.push_str(
                                    block.get("text").and_then(Value::as_str).unwrap_or(""),
                                );
                            }
                            let fresh = if self.emitted_text.is_empty() {
                                final_text
                            } else if final_text.starts_with(&self.emitted_text) {
                                final_text[self.emitted_text.len()..].to_string()
                            } else {
                                String::new()
                            };
                            if !fresh.is_empty() {
                                self.emitted_text.push_str(&fresh);
                                for chunk in split_text_chunks(&fresh, TEXT_CHUNK_BYTES) {
                                    out.push(ProtocolEvent {
                                        method: "event/text_delta",
                                        params: json!({
                                            "sessionId": session_id,
                                            "turnId": turn_id,
                                            "text": chunk,
                                        }),
                                    });
                                }
                            }
                        }
                        break;
                    }
                }
            }
            "extension_error" => {
                self.error_emitted = true;
                let message = event
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Pi extension error");
                out.push(ProtocolEvent {
                    method: "event/error",
                    params: json!({
                        "sessionId": session_id,
                        "turnId": turn_id,
                        "code": "PROVIDER_ERROR",
                        "message": message,
                        "retryable": false,
                    }),
                });
            }
            "response" => {
                if event.get("success").and_then(Value::as_bool) == Some(false) {
                    self.error_emitted = true;
                    let message = event
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("Pi command failed");
                    out.push(ProtocolEvent {
                        method: "event/error",
                        params: json!({
                            "sessionId": session_id,
                            "turnId": turn_id,
                            "code": "PROVIDER_ERROR",
                            "message": message,
                            "retryable": false,
                        }),
                    });
                }
            }
            _ => {}
        }
        out
    }

    fn translate_assistant(
        &mut self,
        session_id: &str,
        turn_id: &str,
        assistant: &Value,
    ) -> Vec<ProtocolEvent> {
        let mut out = Vec::new();
        match assistant.get("type").and_then(Value::as_str).unwrap_or_default() {
            "text_delta" => {
                let index = assistant.get("contentIndex").and_then(json_i64).unwrap_or(0);
                let delta = assistant.get("delta").and_then(Value::as_str).unwrap_or("");
                if delta.is_empty() {
                    return out;
                }
                let previous = self.text_by_index.get(&index).cloned().unwrap_or_default();
                let fresh = if delta.starts_with(&previous) {
                    delta[previous.len()..].to_string()
                } else {
                    delta.to_string()
                };
                self.text_by_index.insert(index, delta.to_string());
                if !fresh.is_empty() {
                    self.emitted_text.push_str(&fresh);
                    for chunk in split_text_chunks(&fresh, TEXT_CHUNK_BYTES) {
                        out.push(ProtocolEvent {
                            method: "event/text_delta",
                            params: json!({
                                "sessionId": session_id,
                                "turnId": turn_id,
                                "text": chunk,
                            }),
                        });
                    }
                }
            }
            "toolcall_start" => {
                let raw_tool = assistant.get("toolName").and_then(Value::as_str).unwrap_or("");
                let id = assistant
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        self.call_seq += 1;
                        format!("call-{}", self.call_seq)
                    });
                if normalize_remote_tool_name(raw_tool).is_some() {
                    self.active_calls.insert(id, raw_tool.to_string());
                }
            }
            "done" => {
                if let Some(reason) = assistant.get("reason").and_then(Value::as_str) {
                    self.finish_reason = Some(reason.to_string());
                }
            }
            "error" => {
                self.error_emitted = true;
                let message = assistant
                    .pointer("/error/errorMessage")
                    .and_then(Value::as_str)
                    .or_else(|| assistant.get("reason").and_then(Value::as_str))
                    .unwrap_or("Pi reported an error");
                out.push(ProtocolEvent {
                    method: "event/error",
                    params: json!({
                        "sessionId": session_id,
                        "turnId": turn_id,
                        "code": "PROVIDER_ERROR",
                        "message": message,
                        "retryable": false,
                    }),
                });
            }
            _ => {}
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn push_tool_result(
        &self,
        out: &mut Vec<ProtocolEvent>,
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
                out.push(ProtocolEvent {
                    method: "event/tool_result_chunk",
                    params: json!({
                        "sessionId": session_id,
                        "turnId": turn_id,
                        "callId": call_id,
                        "seq": seq,
                        "chunk": chunk,
                    }),
                });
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
            out.push(ProtocolEvent {
                method: "event/tool_result",
                params,
            });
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
            out.push(ProtocolEvent {
                method: "event/tool_result",
                params,
            });
        }
    }
}

fn usage_event_params(session_id: &str, turn_id: &str, usage: &Value) -> Value {
    let mut params = json!({
        "sessionId": session_id,
        "turnId": turn_id,
    });
    for (source, target) in [
        ("input", "inputTokens"),
        ("output", "outputTokens"),
        ("totalTokens", "totalTokens"),
        ("cost", "cost"),
    ] {
        if let Some(value) = usage.get(source) {
            params[target] = value.clone();
        }
    }
    params
}

fn policy_denied_event(session_id: &str, turn_id: &str, message: &str) -> ProtocolEvent {
    ProtocolEvent {
        method: "event/error",
        params: json!({
            "sessionId": session_id,
            "turnId": turn_id,
            "code": "POLICY_DENIED",
            "message": message,
            "retryable": false,
        }),
    }
}

fn json_u64(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|number| number.is_finite() && *number >= 0.0)
            .map(|number| number as u64)
    })
}

fn json_i64(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        value
            .as_u64()
            .and_then(|number| i64::try_from(number).ok())
    })
}

fn tool_output(result: &Value) -> String {
    if let Some(text) = result.as_str() {
        return text.to_string();
    }
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        let mut parts = Vec::new();
        for block in content {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                parts.push(text.to_string());
            }
        }
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    if let Some(text) = result.get("text").and_then(Value::as_str) {
        return text.to_string();
    }
    if !result.is_null() {
        return result.to_string();
    }
    String::new()
}

fn normalize_remote_tool_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    for prefix in ["mcp__termix__", "mcp__termix_", "termix__", "termix_"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if !rest.is_empty() {
                return Some(format!("termix__{}", rest.trim_start_matches('_')));
            }
        }
    }
    None
}

fn contains_connection_binding(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, value)| {
            key.eq_ignore_ascii_case("connectionId")
                || key.eq_ignore_ascii_case("connection_id")
                || contains_connection_binding(value)
        }),
        Value::Array(items) => items.iter().any(contains_connection_binding),
        _ => false,
    }
}

fn split_text_chunks(text: &str, max_bytes: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    if text.len() <= max_bytes {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + max_bytes).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            end = text[start..]
                .char_indices()
                .nth(1)
                .map(|(idx, _)| start + idx)
                .unwrap_or(text.len());
        }
        chunks.push(text[start..end].to_string());
        start = end;
    }
    chunks
}

fn emit_protocol_event(state: &SharedState, event: ProtocolEvent) {
    state.emit(json!({
        "jsonrpc": "2.0",
        "method": event.method,
        "params": event.params,
    }));
}

fn emit_turn_error(state: &SharedState, turn_id: &str, failure: &RpcFailure, session_id: String) {
    state.emit(json!({
        "jsonrpc": "2.0",
        "method": "event/error",
        "params": {
            "sessionId": session_id,
            "turnId": turn_id,
            "code": failure.custom_code.as_deref().unwrap_or("PROTOCOL_ERROR"),
            "message": failure.message,
            "retryable": false,
        }
    }));
}

fn emit_done(
    state: &SharedState,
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
    state.emit(json!({
        "jsonrpc": "2.0",
        "method": "event/done",
        "params": params,
    }));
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
        let mut command = Command::new("taskkill");
        command.args(["/PID", &pid.to_string(), "/T"]);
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
    let mut record = serde_json::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if record.len() + 1 > MAX_RECORD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "protocol record exceeds 1 MiB limit",
        ));
    }
    record.push(b'\n');
    let mut out = stdout.lock().unwrap();
    out.write_all(&record)?;
    out.flush()
}

fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> io::Result<Option<Vec<u8>>> {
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
        let take = newline.map(|idx| idx + 1).unwrap_or(available.len());
        if line.len() + take > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "protocol record exceeds 1 MiB limit",
            ));
        }
        line.extend_from_slice(&available[..take]);
        reader.consume(take);
        if newline.is_some() {
            return Ok(Some(line));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mcp() -> McpConnection {
        McpConnection {
            server_name: MCP_SERVER_NAME.into(),
            url: "http://127.0.0.1:41000/mcp".into(),
            token: "secret-token".into(),
        }
    }

    #[test]
    fn pi_args_disable_local_tools_and_expose_rpc() {
        let args = pi_args(Path::new("/tmp/termix-agent/pi"));
        assert!(args.windows(2).any(|pair| pair == ["--mode", "rpc"]));
        assert!(args.windows(2).any(|pair| pair == ["-e", "builtin:mcp"]));
        assert!(args.iter().any(|value| value == "--no-builtin-tools"));
        assert!(args.iter().any(|value| value == "mcp__termix__*"));
        assert!(args.iter().any(|value| value == "--no-session"));
    }

    #[test]
    fn selected_model_is_sanitized_for_cli_argument() {
        assert_eq!(
            sanitize_selected_model("cc-switch-open-code-go/glm-5.2").as_deref(),
            Some("cc-switch-open-code-go/glm-5.2")
        );
        assert_eq!(
            sanitize_selected_model("openai/gpt-5.2:high").as_deref(),
            Some("openai/gpt-5.2:high")
        );
        assert_eq!(sanitize_selected_model("--danger"), None);
        assert_eq!(sanitize_selected_model("bad model"), None);
        assert_eq!(sanitize_selected_model(""), None);
    }

    #[test]
    fn mcp_config_is_local_and_uses_bearer_token() {
        let dir = std::env::temp_dir().join(format!(
            "termix-pi-config-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        write_pi_mcp_config(&dir, AgentMode::Agent, Some(&mcp())).unwrap();
        let config: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("mcp.json")).unwrap()).unwrap();
        let server = &config["mcpServers"]["termix"];
        assert_eq!(server["url"], "http://127.0.0.1:41000/mcp");
        assert_eq!(server["exposure"], "direct");
        assert_eq!(server["headers"]["Authorization"], "Bearer secret-token");
        assert_eq!(config["autoEnableCodemode"], false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join("mcp.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn ask_mode_has_no_mcp_servers() {
        let dir = std::env::temp_dir().join(format!(
            "termix-pi-ask-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        write_pi_mcp_config(&dir, AgentMode::Ask, Some(&mcp())).unwrap();
        let config: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("mcp.json")).unwrap()).unwrap();
        assert_eq!(config["mcpServers"], json!({}));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn maps_pi_rpc_events_to_protocol_events() {
        let mut translator = PiEventState::default();
        let session = "session-1";
        let turn = "turn-1";

        let events = translator.translate(
            session,
            turn,
            &json!({
                "type": "message_update",
                "usage": {"input": 7, "output": 3},
                "assistantMessageEvent": {
                    "type": "text_delta",
                    "contentIndex": 0,
                    "delta": "hello"
                }
            }),
        );
        assert!(events.iter().any(|event| {
            event.method == "event/text_delta" && event.params["text"] == "hello"
        }));
        assert!(events
            .iter()
            .any(|event| event.method == "event/usage" && event.params["inputTokens"] == 7));

        let events = translator.translate(
            session,
            turn,
            &json!({
                "type": "tool_execution_start",
                "toolCallId": "c1",
                "toolName": "mcp__termix__get_metrics",
                "args": {"limit": 5}
            }),
        );
        assert!(events.iter().any(|event| {
            event.method == "event/tool_call"
                && event.params["name"] == "termix__get_metrics"
                && event.params["arguments"]["limit"] == 5
        }));

        let events = translator.translate(
            session,
            turn,
            &json!({
                "type": "tool_execution_end",
                "toolCallId": "c1",
                "toolName": "mcp__termix__get_metrics",
                "result": {"content": [{"type": "text", "text": "metrics-ok"}]},
                "isError": false,
                "durationMs": 20
            }),
        );
        assert!(events.iter().any(|event| {
            event.method == "event/tool_result"
                && event.params["status"] == "ok"
                && event.params["output"] == "metrics-ok"
                && event.params["durationMs"] == 20
        }));

        let events = translator.translate(
            session,
            turn,
            &json!({
                "type": "agent_end",
                "messages": [{
                    "role": "assistant",
                    "stopReason": "stop",
                    "content": [{"type": "text", "text": "hello"}]
                }]
            }),
        );
        assert!(
            events
                .iter()
                .all(|event| event.method != "event/text_delta"),
            "agent_end must not re-emit already streamed text"
        );
        assert_eq!(translator.finish_reason.as_deref(), Some("stop"));

        let events = translator.translate(session, turn, &json!({"type": "agent_settled", "aborted": true}));
        assert!(events.is_empty());
        assert!(translator.settled_aborted);
    }

    #[test]
    fn agent_end_emits_text_when_nothing_was_streamed() {
        let mut translator = PiEventState::default();
        let events = translator.translate(
            "session-1",
            "turn-1",
            &json!({
                "type": "agent_end",
                "messages": [{
                    "role": "assistant",
                    "stopReason": "stop",
                    "content": [{"type": "text", "text": "final answer"}]
                }]
            }),
        );
        assert!(events.iter().any(|event| {
            event.method == "event/text_delta" && event.params["text"] == "final answer"
        }));
    }

    #[test]
    fn rejects_non_termix_tool_and_connection_binding() {
        let mut translator = PiEventState::default();
        let events = translator.translate(
            "session-1",
            "turn-1",
            &json!({
                "type": "tool_execution_start",
                "toolCallId": "c2",
                "toolName": "bash",
                "args": {}
            }),
        );
        assert!(events.iter().any(|event| {
            event.method == "event/error"
                && event.params["code"] == "POLICY_DENIED"
        }));
        assert!(translator.error_emitted);

        let mut translator = PiEventState::default();
        let events = translator.translate(
            "session-1",
            "turn-1",
            &json!({
                "type": "tool_execution_start",
                "toolCallId": "c3",
                "toolName": "mcp__termix__get_metrics",
                "args": {"connectionId": "secret"}
            }),
        );
        assert!(events.iter().any(|event| {
            event.method == "event/error"
                && event.params["code"] == "POLICY_DENIED"
        }));
    }

    #[test]
    fn prompt_command_preserves_shell_metacharacters() {
        let prompt = "检查 & echo | cat < /etc/passwd > out ^ % \"quoted\" $(id)";
        let command = prompt_command("turn-1", prompt);
        assert_eq!(command["message"], prompt);
        let line = serde_json::to_string(&command).unwrap();
        let parsed: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed["message"], prompt);
    }

    #[test]
    fn bridges_user_pi_credentials_without_overwriting_mcp_config() {
        let base = std::env::temp_dir().join(format!(
            "termix-pi-bridge-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let user_dir = base.join("home").join(".pi").join("agent");
        let isolated = base.join("agent");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::create_dir_all(&isolated).unwrap();
        std::fs::write(user_dir.join("auth.json"), b"{\"token\":\"x\"}").unwrap();
        std::fs::write(user_dir.join("models.json"), b"{}").unwrap();
        std::fs::write(isolated.join("mcp.json"), b"{\"mcpServers\":{}}").unwrap();

        bridge_user_config_from(&isolated, &user_dir);

        let auth = isolated.join("auth.json");
        assert!(auth.exists());
        assert!(isolated.join("models.json").exists());
        assert!(!isolated.join("settings.json").exists());
        #[cfg(unix)]
        assert!(std::fs::symlink_metadata(&auth)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_to_string(&auth).unwrap(), "{\"token\":\"x\"}");
        assert_eq!(
            std::fs::read_to_string(isolated.join("mcp.json")).unwrap(),
            "{\"mcpServers\":{}}"
        );
        let _ = std::fs::remove_dir_all(base);
    }
}

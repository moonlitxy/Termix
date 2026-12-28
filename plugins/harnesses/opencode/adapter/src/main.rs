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
const PLUGIN_ID: &str = "opencode";
const PLUGIN_VERSION: &str = "1.0.0";
const MAX_RECORD_BYTES: usize = 1024 * 1024;
const TEXT_CHUNK_BYTES: usize = 64 * 1024;
const TOOL_CHUNK_BYTES: usize = 64 * 1024;
const MAX_HISTORY_MESSAGES: usize = 10;
const MAX_HISTORY_CHARS: usize = 20_000;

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
            eprintln!("[termix-harness-opencode] failed to write protocol record: {error}");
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
                eprintln!("[termix-harness-opencode] protocol input error: {error}");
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
                eprintln!("[termix-harness-opencode] non-UTF-8 protocol input: {error}");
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
                    state.respond(&id, result);
                    let spawn_result = thread::Builder::new()
                        .name(format!("opencode-turn-{turn_id}"))
                        .spawn(move || run_turn(job));
                    if let Err(error) = spawn_result {
                        let failure = RpcFailure::new(
                            JSONRPC_INTERNAL_ERROR,
                            "HARNESS_UNAVAILABLE",
                            format!("failed to start OpenCode turn worker: {error}"),
                        );
                        let session_id = state
                            .session_id
                            .lock()
                            .unwrap()
                            .clone()
                            .unwrap_or_default();
                        emit_turn_error(
                            &state,
                            &turn_id,
                            &failure,
                            session_id.clone(),
                        );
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
                    "OpenCode run mode does not support approval requests",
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
            format!("OpenCode executable is unavailable: {}", harness.path),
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
            "OpenCode executable is unavailable",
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
    let config_path = workspace_dir.join(".termix-opencode.json");
    let config = build_opencode_config(params.mode, mcp.as_ref());
    if let Err(error) = write_private_config(&config_path, &config) {
        let failure = RpcFailure::new(
            JSONRPC_INTERNAL_ERROR,
            "HARNESS_UNAVAILABLE",
            format!("failed to write OpenCode config: {error}"),
        );
        emit_turn_error(&state, &turn_id, &failure, session_id.clone());
        state.clear_active(&turn_id);
        emit_done(&state, &session_id, &turn_id, "error", Some("error"));
        return;
    }

    let mut command = build_opencode_command(&harness, &workspace_dir, &prompt, &config_path);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let failure = RpcFailure::new(
                JSONRPC_INTERNAL_ERROR,
                "HARNESS_UNAVAILABLE",
                format!("failed to start OpenCode: {error}"),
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

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stderr_handle = stderr.map(|stderr| thread::spawn(move || forward_stderr(stderr)));
    let stdout_state = state.clone();
    let stdout_session = session_id.clone();
    let stdout_turn = turn_id.clone();
    let stdout_handle = stdout.map(|stdout| {
        thread::spawn(move || {
            let mut translator = OpenCodeEventState::default();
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
                        for event in translator.translate(&stdout_session, &stdout_turn, &value) {
                            emit_protocol_event(&stdout_state, event);
                        }
                    }
                    Err(error) => {
                        eprintln!(
                            "[termix-harness-opencode] ignored non-JSON OpenCode stdout: {error}"
                        );
                    }
                }
            }
            translator
        })
    });

    let mut term_sent = false;
    let mut term_sent_at: Option<Instant> = None;
    let exit_result = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(error) => break Err(error),
        }
        if cancel.load(Ordering::SeqCst) {
            if !term_sent {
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

    let translator = stdout_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    if let Some(handle) = stderr_handle {
        let _ = handle.join();
    }
    state.clear_active(&turn_id);

    if cancel.load(Ordering::SeqCst) {
        emit_done(
            &state,
            &session_id,
            &turn_id,
            "cancelled",
            Some("cancelled"),
        );
    } else {
        match exit_result {
            Ok(status) if status.success() => {
                if translator.error_emitted {
                    emit_done(&state, &session_id, &turn_id, "error", Some("error"));
                } else {
                    let reason = translator
                        .last_reason
                        .as_deref()
                        .filter(|value| !value.is_empty())
                        .unwrap_or("stop");
                    emit_done(&state, &session_id, &turn_id, "completed", Some(reason));
                }
            }
            Ok(status) => {
                if !translator.error_emitted {
                    let failure = RpcFailure::new(
                        JSONRPC_INTERNAL_ERROR,
                        "HARNESS_EXIT",
                        format!("OpenCode exited with {status}"),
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
                        format!("failed to monitor OpenCode process: {error}"),
                    );
                    emit_turn_error(&state, &turn_id, &failure, session_id.clone());
                }
                emit_done(&state, &session_id, &turn_id, "error", Some("error"));
            }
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

fn build_opencode_command(
    harness: &HarnessSelection,
    workspace_dir: &Path,
    prompt: &str,
    config_path: &Path,
) -> Command {
    let mut command = Command::new(&harness.path);
    command.args(opencode_args(prompt));
    command.current_dir(workspace_dir);
    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    command.env("OPENCODE_CONFIG", config_path);
    command.env("OPENCODE_DISABLE_AUTOUPDATE", "1");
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

fn opencode_args(prompt: &str) -> Vec<String> {
    opencode_args_with_model_and_effort(
        prompt,
        selected_model_from_env().as_deref(),
        selected_reasoning_effort_from_env().as_deref(),
    )
}

#[cfg(test)]
fn opencode_args_with_model(prompt: &str, model: Option<&str>) -> Vec<String> {
    opencode_args_with_model_and_effort(prompt, model, None)
}

fn opencode_args_with_model_and_effort(
    prompt: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Vec<String> {
    let prompt = if prompt.starts_with('-') {
        format!("\n{prompt}")
    } else {
        prompt.to_string()
    };
    let mut args = vec![
        "run".to_string(),
        "--format".to_string(),
        "json".to_string(),
        "--standalone".to_string(),
    ];
    if let Some(mut model) = model.and_then(sanitize_selected_model) {
        if let Some(effort) = effort.and_then(sanitize_reasoning_effort) {
            if !model.contains('#') {
                model.push('#');
                model.push_str(&effort);
            }
        }
        args.push("--model".to_string());
        args.push(model);
    }
    args.push(prompt);
    args
}

fn sanitize_selected_model(raw: &str) -> Option<String> {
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

fn selected_model_from_env() -> Option<String> {
    env::var("TERMIX_SELECTED_MODEL")
        .ok()
        .and_then(|value| sanitize_selected_model(&value))
}

fn sanitize_reasoning_effort(raw: &str) -> Option<String> {
    let value = raw.trim().to_ascii_lowercase();
    matches!(value.as_str(), "low" | "medium" | "high" | "xhigh" | "max").then_some(value)
}

fn selected_reasoning_effort_from_env() -> Option<String> {
    env::var("TERMIX_REASONING_EFFORT")
        .ok()
        .and_then(|value| sanitize_reasoning_effort(&value))
}

fn build_opencode_config(mode: AgentMode, mcp: Option<&McpConnection>) -> Value {
    let mut permissions = vec![json!({
        "action": "*",
        "resource": "*",
        "effect": "deny",
    })];
    let mut config = json!({
        "$schema": "https://opencode.ai/config.json",
        "autoupdate": false,
    });
    if mode == AgentMode::Agent {
        if let Some(mcp) = mcp {
            let server_name = if mcp.server_name.trim().is_empty() {
                "termix".to_string()
            } else {
                mcp.server_name.trim().to_string()
            };
            let action_prefix = normalized_mcp_prefix(&server_name);
            permissions.push(json!({
                "action": format!("{action_prefix}_*"),
                "resource": "*",
                "effect": "allow",
            }));
            let mut servers = Map::new();
            servers.insert(
                server_name,
                json!({
                    "type": "remote",
                    "url": mcp.url,
                    "headers": {
                        "Authorization": format!("Bearer {}", mcp.token),
                    },
                    "oauth": false,
                    "codemode": false,
                }),
            );
            config["mcp"] = json!({ "servers": Value::Object(servers) });
        }
    }
    config["permissions"] = Value::Array(permissions);
    config
}

fn normalized_mcp_prefix(server_name: &str) -> String {
    let normalized: String = server_name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    normalized.trim_matches('_').to_string()
}

fn write_private_config(path: &Path, config: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(config)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut options = OpenOptions::new();
        options.create(true).truncate(true).write(true).mode(0o600);
        let mut file = options.open(path)?;
        file.write_all(&bytes)?;
        file.flush()?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, bytes)
    }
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
struct OpenCodeEventState {
    text_by_part: HashMap<String, String>,
    call_seq: u64,
    last_reason: Option<String>,
    error_emitted: bool,
}

impl OpenCodeEventState {
    fn translate(&mut self, session_id: &str, turn_id: &str, event: &Value) -> Vec<ProtocolEvent> {
        let mut out = Vec::new();
        match event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "text" => {
                let part = event.get("part").unwrap_or(&Value::Null);
                let text = part.get("text").and_then(Value::as_str).unwrap_or("");
                if text.is_empty() {
                    return out;
                }
                let part_key = part
                    .get("id")
                    .and_then(Value::as_str)
                    .or_else(|| part.get("messageID").and_then(Value::as_str))
                    .unwrap_or("text")
                    .to_string();
                let previous = self
                    .text_by_part
                    .get(&part_key)
                    .cloned()
                    .unwrap_or_default();
                let delta = if text.starts_with(&previous) {
                    text[previous.len()..].to_string()
                } else if previous.is_empty() {
                    text.to_string()
                } else {
                    format!("\n{text}")
                };
                self.text_by_part.insert(part_key, text.to_string());
                for chunk in split_text_chunks(&delta, TEXT_CHUNK_BYTES) {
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
            "tool_use" => {
                let part = event.get("part").unwrap_or(&Value::Null);
                let raw_tool = part.get("tool").and_then(Value::as_str).unwrap_or("");
                let Some(tool_name) = normalize_remote_tool_name(raw_tool) else {
                    self.error_emitted = true;
                    out.push(ProtocolEvent {
                        method: "event/error",
                        params: json!({
                            "sessionId": session_id,
                            "turnId": turn_id,
                            "code": "POLICY_DENIED",
                            "message": format!("blocked non-Termix OpenCode tool call: {raw_tool}"),
                            "retryable": false,
                        }),
                    });
                    return out;
                };
                let call_id = part
                    .get("callID")
                    .and_then(Value::as_str)
                    .or_else(|| part.get("id").and_then(Value::as_str))
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        self.call_seq += 1;
                        format!("call-{}", self.call_seq)
                    });
                let state = part.get("state").unwrap_or(&Value::Null);
                let arguments = state
                    .get("input")
                    .filter(|value| value.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if contains_connection_binding(&arguments) {
                    self.error_emitted = true;
                    out.push(ProtocolEvent {
                        method: "event/error",
                        params: json!({
                            "sessionId": session_id,
                            "turnId": turn_id,
                            "code": "POLICY_DENIED",
                            "message": "tool arguments must not contain a connection binding",
                            "retryable": false,
                        }),
                    });
                    return out;
                }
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
                let status_text = state.get("status").and_then(Value::as_str).unwrap_or("");
                let ok = status_text != "error";
                let output = tool_output(state);
                let duration_ms = duration_from_part(part);
                self.push_tool_result(
                    &mut out,
                    session_id,
                    turn_id,
                    &call_id,
                    ok,
                    output,
                    duration_ms,
                );
            }
            "step_finish" => {
                let part = event.get("part").unwrap_or(&Value::Null);
                if let Some(reason) = part.get("reason").and_then(Value::as_str) {
                    self.last_reason = Some(reason.to_string());
                }
                let tokens = part.get("tokens").unwrap_or(&Value::Null);
                let mut params = json!({
                    "sessionId": session_id,
                    "turnId": turn_id,
                });
                if let Some(input) = tokens.get("input").and_then(json_u64) {
                    params["inputTokens"] = json!(input);
                }
                if let Some(output) = tokens.get("output").and_then(json_u64) {
                    params["outputTokens"] = json!(output);
                }
                out.push(ProtocolEvent {
                    method: "event/usage",
                    params,
                });
            }
            "error" => {
                let message = extract_error_message(event);
                let lower = message.to_ascii_lowercase();
                let code = if lower.contains("api key")
                    || lower.contains("auth")
                    || lower.contains("login")
                    || lower.contains("401")
                {
                    "AUTH_REQUIRED"
                } else {
                    "PROVIDER_ERROR"
                };
                let retryable = lower.contains("timeout")
                    || lower.contains("timed out")
                    || lower.contains("rate limit")
                    || lower.contains("429");
                self.error_emitted = true;
                out.push(ProtocolEvent {
                    method: "event/error",
                    params: json!({
                        "sessionId": session_id,
                        "turnId": turn_id,
                        "code": code,
                        "message": message,
                        "retryable": retryable,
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

fn json_u64(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|number| number.is_finite() && *number >= 0.0)
            .map(|number| number as u64)
    })
}

fn tool_output(state: &Value) -> String {
    if let Some(output) = state.get("output") {
        if let Some(text) = output.as_str() {
            return text.to_string();
        }
        if !output.is_null() {
            return output.to_string();
        }
    }
    if let Some(error) = state.get("error") {
        if let Some(text) = error.as_str() {
            return text.to_string();
        }
        if !error.is_null() {
            return error.to_string();
        }
    }
    String::new()
}

fn duration_from_part(part: &Value) -> Option<u64> {
    let time = part.get("time")?;
    let start = time.get("start").and_then(json_u64)?;
    let end = time.get("end").and_then(json_u64)?;
    Some(end.saturating_sub(start))
}

fn extract_error_message(event: &Value) -> String {
    event
        .pointer("/error/data/message")
        .and_then(Value::as_str)
        .or_else(|| event.pointer("/error/message").and_then(Value::as_str))
        .or_else(|| event.get("message").and_then(Value::as_str))
        .map(str::to_string)
        .unwrap_or_else(|| {
            event
                .get("error")
                .map(Value::to_string)
                .unwrap_or_else(|| "OpenCode reported an error".to_string())
        })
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
            server_name: "termix".into(),
            url: "http://127.0.0.1:41000/mcp".into(),
            token: "secret-token".into(),
        }
    }

    #[test]
    fn agent_config_denies_local_tools_and_allows_only_termix_mcp() {
        let config = build_opencode_config(AgentMode::Agent, Some(&mcp()));
        let permissions = config["permissions"].as_array().unwrap();
        assert_eq!(permissions.len(), 2);
        assert_eq!(permissions[0]["action"], "*");
        assert_eq!(permissions[0]["effect"], "deny");
        assert_eq!(permissions[1]["action"], "termix_*");
        assert_eq!(permissions[1]["effect"], "allow");
        let server = &config["mcp"]["servers"]["termix"];
        assert_eq!(server["type"], "remote");
        assert_eq!(server["url"], "http://127.0.0.1:41000/mcp");
        assert_eq!(server["headers"]["Authorization"], "Bearer secret-token");
        assert_eq!(server["codemode"], false);
    }

    #[test]
    fn ask_config_has_no_mcp_and_denies_everything() {
        let config = build_opencode_config(AgentMode::Ask, Some(&mcp()));
        assert!(config.get("mcp").is_none());
        let permissions = config["permissions"].as_array().unwrap();
        assert_eq!(permissions.len(), 1);
        assert_eq!(permissions[0]["action"], "*");
        assert_eq!(permissions[0]["effect"], "deny");
    }

    #[test]
    fn history_limits_message_count_and_total_characters() {
        let messages: Vec<PromptMessage> = (0..12)
            .map(|index| PromptMessage {
                role: if index % 2 == 0 {
                    "user".into()
                } else {
                    "assistant".into()
                },
                content: format!("message-{index}"),
            })
            .collect();
        let prompt = build_prompt(&messages);
        assert!(!prompt.contains("message-0"));
        assert!(!prompt.contains("assistant: message-1\n"));
        assert!(prompt.contains("user: message-2"));
        assert!(prompt.contains("Current request:\nmessage-11"));

        let long = PromptMessage {
            role: "user".into(),
            content: "字".repeat(MAX_HISTORY_CHARS + 5000),
        };
        let prompt = build_prompt(&[long]);
        assert!(prompt.contains('…'));
        assert!(prompt.chars().count() <= MAX_HISTORY_CHARS + 32);
    }

    #[test]
    fn translates_cumulative_text_without_duplicating_prefix() {
        let mut state = OpenCodeEventState::default();
        let first = json!({"type":"text","part":{"id":"p1","text":"hello"}});
        let second = json!({"type":"text","part":{"id":"p1","text":"hello world"}});
        let first_events = state.translate("s1", "t1", &first);
        let second_events = state.translate("s1", "t1", &second);
        assert_eq!(first_events[0].params["text"], "hello");
        assert_eq!(second_events[0].params["text"], " world");
    }

    #[test]
    fn translates_tool_use_and_rejects_non_termix_tools() {
        let mut state = OpenCodeEventState::default();
        let event = json!({
            "type":"tool_use",
            "part":{
                "callID":"c1",
                "tool":"termix_get_metrics",
                "state":{
                    "status":"completed",
                    "input":{"limit":10},
                    "output":"ok"
                },
                "time":{"start":100,"end":180}
            }
        });
        let events = state.translate("s1", "t1", &event);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].method, "event/tool_call");
        assert_eq!(events[0].params["name"], "termix__get_metrics");
        assert_eq!(events[0].params["arguments"]["limit"], 10);
        assert_eq!(events[1].method, "event/tool_result");
        assert_eq!(events[1].params["status"], "ok");
        assert_eq!(events[1].params["output"], "ok");
        assert_eq!(events[1].params["durationMs"], 80);

        let local = json!({
            "type":"tool_use",
            "part":{
                "callID":"c2",
                "tool":"bash",
                "state":{"status":"completed","input":{"command":"id"},"output":"uid=0"}
            }
        });
        let events = state.translate("s1", "t1", &local);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].method, "event/error");
        assert_eq!(events[0].params["code"], "POLICY_DENIED");
        assert!(state.error_emitted);
    }

    #[test]
    fn rejects_tool_arguments_with_connection_binding() {
        let mut state = OpenCodeEventState::default();
        let event = json!({
            "type":"tool_use",
            "part":{
                "callID":"c1",
                "tool":"termix_get_metrics",
                "state":{
                    "status":"completed",
                    "input":{"connectionId":"other"},
                    "output":"ok"
                }
            }
        });
        let events = state.translate("s1", "t1", &event);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].params["code"], "POLICY_DENIED");
    }

    #[test]
    fn translates_usage_and_provider_errors() {
        let mut state = OpenCodeEventState::default();
        let finish = json!({
            "type":"step_finish",
            "part":{"reason":"stop","tokens":{"input":12,"output":34}}
        });
        let events = state.translate("s1", "t1", &finish);
        assert_eq!(events[0].method, "event/usage");
        assert_eq!(events[0].params["inputTokens"], 12);
        assert_eq!(events[0].params["outputTokens"], 34);
        assert_eq!(state.last_reason.as_deref(), Some("stop"));

        let error = json!({
            "type":"error",
            "error":{"data":{"message":"401 unauthorized: missing API key"}}
        });
        let events = state.translate("s1", "t1", &error);
        assert_eq!(events[0].params["code"], "AUTH_REQUIRED");
        assert_eq!(events[0].params["retryable"], false);
        assert!(state.error_emitted);
    }

    #[test]
    fn command_args_are_componentized_and_guard_leading_dash_prompt() {
        let args = opencode_args("--help-seems-like-flag");
        assert_eq!(args[0], "run");
        assert_eq!(args[1], "--format");
        assert_eq!(args[2], "json");
        assert_eq!(args[3], "--standalone");
        assert!(args[4].starts_with('\n'));
    }

    #[test]
    fn prompt_with_shell_metacharacters_stays_one_argument() {
        let prompt = "检查 & echo | cat < /etc/passwd > out ^ % \"quoted\" $(id) `id`";
        let args = opencode_args(prompt);
        assert_eq!(args.len(), 5);
        assert_eq!(args[4], prompt);
    }

    #[test]
    fn optional_model_is_passed_before_prompt() {
        let args = opencode_args_with_model("check", Some("anthropic/claude-sonnet-4-5"));
        assert_eq!(
            args,
            vec![
                "run",
                "--format",
                "json",
                "--standalone",
                "--model",
                "anthropic/claude-sonnet-4-5",
                "check"
            ]
        );
        assert_eq!(opencode_args_with_model("check", Some("--bad")).len(), 5);
    }

    #[test]
    fn optional_effort_is_passed_as_model_variant() {
        let args = opencode_args_with_model_and_effort(
            "check",
            Some("anthropic/claude-sonnet-4-5"),
            Some("high"),
        );
        assert_eq!(
            args,
            vec![
                "run",
                "--format",
                "json",
                "--standalone",
                "--model",
                "anthropic/claude-sonnet-4-5#high",
                "check"
            ]
        );
    }

    #[test]
    fn large_tool_output_is_chunked() {
        let mut state = OpenCodeEventState::default();
        let output = "x".repeat(TOOL_CHUNK_BYTES + 100);
        let event = json!({
            "type":"tool_use",
            "part":{
                "callID":"c1",
                "tool":"termix_get_metrics",
                "state":{"status":"completed","input":{},"output":output}
            }
        });
        let events = state.translate("s1", "t1", &event);
        assert!(events
            .iter()
            .any(|event| event.method == "event/tool_result_chunk"));
        assert!(events
            .iter()
            .any(|event| event.method == "event/tool_result"));
    }
}

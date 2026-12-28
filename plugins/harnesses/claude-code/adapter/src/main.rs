use std::env;
use std::fs;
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
const PLUGIN_ID: &str = "claude-code";
const PLUGIN_VERSION: &str = "1.0.0";
const MAX_RECORD_BYTES: usize = 1024 * 1024;
const TEXT_CHUNK_BYTES: usize = 64 * 1024;
const TOOL_CHUNK_BYTES: usize = 64 * 1024;
const MAX_HISTORY_MESSAGES: usize = 10;
const MAX_HISTORY_CHARS: usize = 20_000;
const CLAUDE_START_TIMEOUT: Duration = Duration::from_secs(10);
const STDERR_TAIL_BYTES: usize = 32 * 1024;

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
            eprintln!("[termix-harness-claude] failed to write protocol record: {error}");
        }
    }

    fn respond(&self, id: &Value, result: Value) {
        self.emit(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn respond_error(&self, id: &Value, failure: &RpcFailure) {
        let mut error = json!({ "code": failure.code, "message": failure.message });
        if let Some(code) = failure.custom_code.as_deref() {
            error["data"] = json!({ "code": code });
        }
        self.emit(json!({ "jsonrpc": "2.0", "id": id, "error": error }));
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
                eprintln!("[termix-harness-claude] protocol input error: {error}");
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
                eprintln!("[termix-harness-claude] non-UTF-8 protocol input: {error}");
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
                        .name(format!("claude-turn-{turn_id}"))
                        .spawn(move || run_turn(job));
                    if let Err(error) = spawn_result {
                        let failure = RpcFailure::new(
                            JSONRPC_INTERNAL_ERROR,
                            "HARNESS_UNAVAILABLE",
                            format!("failed to start Claude turn worker: {error}"),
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
                    "Claude Code plugin does not expose local approval tools",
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
            format!("Claude executable is unavailable: {}", harness.path),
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
            "Claude executable is unavailable",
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
    let mcp_config = match prepare_mcp_config(&workspace_dir, mcp_for_mode) {
        Ok(config) => config,
        Err(error) => {
            emit_turn_error(&state, &turn_id, &error, session_id.clone());
            state.clear_active(&turn_id);
            emit_done(&state, &session_id, &turn_id, "error", Some("error"));
            return;
        }
    };

    let prompt = build_prompt(&params.messages);
    let mut command = build_claude_command(
        &harness,
        &workspace_dir,
        mcp_config.as_deref(),
        params.mode,
        mcp_for_mode,
    );
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            if let Some(path) = mcp_config.as_deref() {
                let _ = fs::remove_file(path);
            }
            let failure = RpcFailure::new(
                JSONRPC_INTERNAL_ERROR,
                "HARNESS_UNAVAILABLE",
                format!("failed to start Claude Code: {error}"),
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
    let stderr_handle = stderr.map(|mut stderr| {
        thread::spawn(move || {
            let mut tail = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                match stderr.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        tail.extend_from_slice(&buffer[..count]);
                        if tail.len() > STDERR_TAIL_BYTES {
                            let drain = tail.len() - STDERR_TAIL_BYTES;
                            tail.drain(..drain);
                        }
                    }
                }
            }
            if !tail.is_empty() {
                eprintln!(
                    "[termix-harness-claude] claude stderr tail: {}",
                    String::from_utf8_lossy(&tail)
                );
            }
        })
    });

    let mut session = ClaudeSession {
        state: state.clone(),
        session_id: session_id.clone(),
        termix_turn_id: turn_id.clone(),
        cancel: cancel.clone(),
        stdin,
        child: Some(child),
        delta_seen: false,
        error_emitted: false,
        done_emitted: false,
        final_status: None,
    };

    if let Some(stdout) = stdout {
        session.read_loop(stdout, &prompt);
    } else {
        let failure = RpcFailure::new(
            JSONRPC_INTERNAL_ERROR,
            "HARNESS_UNAVAILABLE",
            "Claude stdout is unavailable",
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
                "Claude exited before stream ended",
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
        let _ = child.wait();
    }
    if let Some(handle) = stderr_handle {
        let _ = handle.join();
    }
    if let Some(path) = mcp_config.as_deref() {
        let _ = fs::remove_file(path);
    }
    state.clear_active(&turn_id);
    if let Some((status, reason)) = session.final_status.take() {
        emit_done(&state, &session_id, &turn_id, status, reason);
    }
}

struct ClaudeSession {
    state: Arc<SharedState>,
    session_id: String,
    termix_turn_id: String,
    cancel: Arc<AtomicBool>,
    stdin: Option<ChildStdin>,
    child: Option<Child>,
    delta_seen: bool,
    error_emitted: bool,
    done_emitted: bool,
    final_status: Option<(&'static str, Option<&'static str>)>,
}

impl ClaudeSession {
    fn read_loop(&mut self, stdout: impl Read, prompt: &str) {
        let mut reader = BufReader::new(stdout);
        if let Err(error) = self.send_prompt(prompt) {
            self.fail(&error);
            return;
        }
        let deadline = Instant::now() + CLAUDE_START_TIMEOUT;
        let mut received = false;
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                break;
            }
            let line = match read_bounded_line(&mut reader, MAX_RECORD_BYTES) {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(error) => {
                    self.fail(&RpcFailure::new(
                        JSONRPC_INTERNAL_ERROR,
                        "PROTOCOL_ERROR",
                        format!("failed to read Claude stream: {error}"),
                    ));
                    return;
                }
            };
            received = true;
            let text = match std::str::from_utf8(&line) {
                Ok(text) => text,
                Err(error) => {
                    self.fail(&RpcFailure::new(
                        JSONRPC_INTERNAL_ERROR,
                        "PROTOCOL_ERROR",
                        format!("Claude stream is not valid UTF-8: {error}"),
                    ));
                    return;
                }
            };
            if text.trim().is_empty() {
                continue;
            }
            let value: Value = match serde_json::from_str(text) {
                Ok(value) => value,
                Err(error) => {
                    self.fail(&RpcFailure::new(
                        JSONRPC_INTERNAL_ERROR,
                        "PROTOCOL_ERROR",
                        format!("malformed Claude stream record: {error}"),
                    ));
                    return;
                }
            };
            self.handle_record(&value);
            if self.done_emitted {
                break;
            }
        }
        if !received && Instant::now() < deadline && !self.cancel.load(Ordering::SeqCst) {
            let failure = RpcFailure::new(
                JSONRPC_INTERNAL_ERROR,
                "HARNESS_UNAVAILABLE",
                "Claude produced no output",
            );
            self.fail(&failure);
        }
    }

    fn send_prompt(&mut self, prompt: &str) -> Result<(), RpcFailure> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(RpcFailure::new(
                JSONRPC_INTERNAL_ERROR,
                "HARNESS_UNAVAILABLE",
                "Claude stdin is unavailable",
            ));
        };
        let record = json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": [{ "type": "text", "text": prompt }]
            }
        });
        write_json_line_stdin(stdin, &record).map_err(|error| {
            RpcFailure::new(
                JSONRPC_INTERNAL_ERROR,
                "HARNESS_UNAVAILABLE",
                format!("failed to send prompt to Claude: {error}"),
            )
        })?;
        self.stdin.take();
        Ok(())
    }

    fn handle_record(&mut self, value: &Value) {
        if self.cancel.load(Ordering::SeqCst) {
            self.final_status = Some(("cancelled", Some("cancelled")));
            self.done_emitted = true;
            return;
        }
        let record_type = value.get("type").and_then(Value::as_str).unwrap_or("");
        match record_type {
            "assistant" => {
                self.handle_assistant_message(value);
            }
            "user" => {
                self.handle_tool_results(value);
            }
            "stream_event" => {
                self.handle_stream_event(value);
            }
            "result" => {
                self.handle_result(value);
            }
            "system" => {}
            other => {
                eprintln!("[termix-harness-claude] ignoring record type: {other}");
            }
        }
    }

    fn handle_assistant_message(&mut self, value: &Value) {
        let message = value.get("message").unwrap_or(value);
        let content = message.get("content").and_then(Value::as_array);
        if content.is_none() {
            return;
        }
        for block in content.unwrap() {
            let block_type = block.get("type").and_then(Value::as_str).unwrap_or("");
            match block_type {
                "text" => {
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        if !text.is_empty() {
                            emit_text_delta(
                                &self.state,
                                &self.session_id,
                                &self.termix_turn_id,
                                text,
                            );
                            self.delta_seen = true;
                        }
                    }
                }
                "thinking" => {}
                "tool_use" => {
                    let call_id = block
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if call_id.is_empty() {
                        continue;
                    }
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if !is_allowed_tool(&name) {
                        self.fail(&RpcFailure::new(
                            JSONRPC_INVALID_REQUEST,
                            "POLICY_DENIED",
                            format!("non-Termix tool {name} was invoked"),
                        ));
                        return;
                    }
                    let arguments = block.get("input").cloned().unwrap_or_else(|| json!({}));
                    if contains_connection_binding(&arguments) {
                        self.fail(&RpcFailure::new(
                            JSONRPC_INVALID_REQUEST,
                            "POLICY_DENIED",
                            "MCP tool arguments must not contain a connection binding",
                        ));
                        return;
                    }
                    let normalized = normalize_mcp_tool_name(&name);
                    emit_event(
                        &self.state,
                        "event/tool_call",
                        json!({
                            "sessionId": self.session_id,
                            "turnId": self.termix_turn_id,
                            "callId": call_id,
                            "name": normalized,
                            "arguments": arguments,
                        }),
                    );
                }
                "tool_result" => {
                    self.handle_tool_result_block(block);
                }
                _ => {}
            }
        }
        if let Some(usage) = message.get("usage") {
            emit_event(
                &self.state,
                "event/usage",
                json!({
                    "sessionId": self.session_id,
                    "turnId": self.termix_turn_id,
                    "inputTokens": usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
                    "outputTokens": usage.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
                }),
            );
        }
    }

    fn handle_tool_results(&mut self, value: &Value) {
        let message = value.get("message").unwrap_or(value);
        let Some(content) = message.get("content").and_then(Value::as_array) else {
            return;
        };
        for block in content {
            if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                self.handle_tool_result_block(block);
            }
        }
    }

    fn handle_tool_result_block(&mut self, block: &Value) {
        let call_id = match block.get("tool_use_id").and_then(Value::as_str) {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => return,
        };
        let is_error = block
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let output = mcp_result_text(block);
        emit_tool_result(
            &self.state,
            &self.session_id,
            &self.termix_turn_id,
            &call_id,
            !is_error,
            output,
            None,
        );
    }

    fn handle_stream_event(&mut self, value: &Value) {
        let Some(event) = value.get("event") else {
            return;
        };
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
        match event_type {
            "content_block_delta" => {
                let delta = event.get("delta").unwrap_or(event);
                let delta_type = delta.get("type").and_then(Value::as_str).unwrap_or("");
                if delta_type == "text_delta" {
                    if let Some(text) = delta.get("text").and_then(Value::as_str) {
                        if !text.is_empty() {
                            emit_text_delta(
                                &self.state,
                                &self.session_id,
                                &self.termix_turn_id,
                                text,
                            );
                            self.delta_seen = true;
                        }
                    }
                }
            }
            "message_delta" => {
                if let Some(usage) = event.get("usage") {
                    emit_event(
                        &self.state,
                        "event/usage",
                        json!({
                            "sessionId": self.session_id,
                            "turnId": self.termix_turn_id,
                            "outputTokens": usage.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
                        }),
                    );
                }
            }
            "message_stop" => {
                self.finish_completed();
            }
            _ => {}
        }
    }

    fn handle_result(&mut self, value: &Value) {
        let is_error = value
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_error {
            let message = value
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or("Claude returned an error");
            let failure = RpcFailure::new(JSONRPC_INTERNAL_ERROR, "PROVIDER_ERROR", message);
            self.fail(&failure);
            self.final_status = Some(("error", Some("error")));
            self.done_emitted = true;
            return;
        }
        if value.get("usage").is_some() {
            let usage = value.get("usage").unwrap();
            emit_event(
                &self.state,
                "event/usage",
                json!({
                    "sessionId": self.session_id,
                    "turnId": self.termix_turn_id,
                    "inputTokens": usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
                    "outputTokens": usage.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
                }),
            );
        }
        self.finish_completed();
    }

    fn finish_completed(&mut self) {
        self.final_status = Some(("completed", Some("stop")));
        self.done_emitted = true;
    }

    fn fail(&mut self, failure: &RpcFailure) {
        if self.error_emitted {
            return;
        }
        emit_turn_error(
            &self.state,
            &self.termix_turn_id,
            failure,
            self.session_id.clone(),
        );
        self.error_emitted = true;
    }
}

fn is_allowed_tool(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix("mcp__termix__") {
        return !rest.is_empty();
    }
    name == "mcp__termix"
}

fn normalize_mcp_tool_name(name: &str) -> String {
    match name.strip_prefix("mcp__termix__") {
        Some(tool) => format!("termix__{tool}"),
        None => "termix__unknown".to_string(),
    }
}

fn contains_connection_binding(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, nested)| {
            key.eq_ignore_ascii_case("connectionid")
                || key.eq_ignore_ascii_case("sessionid")
                || contains_connection_binding(nested)
        }),
        Value::Array(values) => values.iter().any(contains_connection_binding),
        _ => false,
    }
}

fn mcp_result_text(result: &Value) -> String {
    let content = result.get("content").and_then(Value::as_array);
    if let Some(content) = content {
        let mut parts = Vec::new();
        for item in content {
            if item.get("type").and_then(Value::as_str) != Some("text") {
                continue;
            }
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                parts.push(text.to_string());
            }
        }
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    match result.get("text").and_then(Value::as_str) {
        Some(text) => text.to_string(),
        None => result.to_string(),
    }
}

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
    state.emit(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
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
    formatted_rev.join("\n\n")
}

fn tail_chars(input: &str, max_chars: usize) -> String {
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_string();
    }
    input.chars().skip(count - max_chars).collect()
}

fn prepare_mcp_config(
    workspace_dir: &Path,
    mcp: Option<&McpConnection>,
) -> Result<Option<PathBuf>, RpcFailure> {
    let Some(mcp) = mcp else {
        return Ok(None);
    };
    let server = sanitize_server_name(&mcp.server_name);
    let config = json!({
        "mcpServers": {
            server: {
                "type": "http",
                "url": mcp.url,
                "headers": {
                    "Authorization": format!("Bearer {}", mcp.token)
                }
            }
        }
    });
    let path = workspace_dir.join(".termix-claude-mcp.json");
    let bytes = serde_json::to_vec_pretty(&config).map_err(|error| {
        RpcFailure::new(
            JSONRPC_INTERNAL_ERROR,
            "HARNESS_UNAVAILABLE",
            format!("failed to serialize MCP config: {error}"),
        )
    })?;
    fs::write(&path, bytes).map_err(|error| {
        RpcFailure::new(
            JSONRPC_INTERNAL_ERROR,
            "HARNESS_UNAVAILABLE",
            format!("failed to write MCP config: {error}"),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(Some(path))
}

fn sanitize_server_name(name: &str) -> String {
    let filtered: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if filtered.is_empty() || filtered.chars().all(|ch| ch == '_' || ch == '-') {
        "termix".to_string()
    } else {
        filtered
    }
}

fn is_safe_claude_settings_env_key(key: &str) -> bool {
    if key.is_empty() || key.contains('=') || key.contains('\0') {
        return false;
    }
    let upper = key.to_ascii_uppercase();
    !matches!(
        upper.as_str(),
        "HOME"
            | "USERPROFILE"
            | "PATH"
            | "PATHEXT"
            | "TEMP"
            | "TMP"
            | "LANG"
            | "LC_ALL"
            | "PWD"
            | "OLDPWD"
            | "LD_PRELOAD"
            | "LD_LIBRARY_PATH"
            | "NODE_OPTIONS"
            | "BASH_ENV"
            | "ENV"
    ) && !upper.starts_with("DYLD_")
        && !upper.starts_with("LD_")
        && !upper.starts_with("TERMIX_HARNESS_")
}

fn read_claude_settings_env(path: &Path) -> Vec<(String, String)> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let Some(env) = value.get("env").and_then(Value::as_object) else {
        return Vec::new();
    };
    env.iter()
        .filter_map(|(key, value)| {
            let value = value.as_str()?;
            is_safe_claude_settings_env_key(key)
                .then(|| (key.clone(), value.to_string()))
        })
        .collect()
}

fn load_claude_settings_env() -> Vec<(String, String)> {
    let settings_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".claude"))
        });
    let Some(settings_dir) = settings_dir else {
        return Vec::new();
    };
    read_claude_settings_env(&settings_dir.join("settings.json"))
}

fn build_claude_command(
    harness: &HarnessSelection,
    workspace_dir: &Path,
    mcp_config: Option<&Path>,
    mode: AgentMode,
    mcp: Option<&McpConnection>,
) -> Command {
    let mut command = Command::new(&harness.path);
    command.current_dir(workspace_dir);
    command.args([
        "--print",
        "--verbose",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--permission-mode",
        "dontAsk",
        "--no-session-persistence",
        "--disable-slash-commands",
        "--setting-sources",
        "",
        "--tools",
        "",
    ]);
    if let Some(model) = selected_model_from_env() {
        command.arg("--model").arg(model);
    }
    if let Some(effort) = selected_reasoning_effort_from_env() {
        command.arg("--effort").arg(effort);
    }
    command.arg("--disallowedTools").arg(
        "Bash,PowerShell,Edit,Write,NotebookEdit,WebFetch,WebSearch,Read,Glob,Grep,Task,Agent",
    );
    if let Some(config) = mcp_config {
        command.arg("--mcp-config").arg(config);
        command.arg("--strict-mcp-config");
    }
    command.arg("--append-system-prompt").arg(
        "Use only the Termix MCP tools named termix__* for server operations. \
         Local shell and filesystem tools are intentionally disabled. \
         Never attempt to inspect or modify the local client machine.",
    );
    if mode == AgentMode::Agent && mcp.is_some() {
        command.arg("--allowedTools").arg("mcp__termix");
    }
    command.stdin(Stdio::piped());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    for (key, value) in load_claude_settings_env() {
        command.env(key, value);
    }
    command.env(
        "TERMIX_HARNESS_MCP_TOKEN",
        mcp.map(|value| value.token.as_str()).unwrap_or(""),
    );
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

fn selected_reasoning_effort_from_env() -> Option<String> {
    let raw = env::var("TERMIX_REASONING_EFFORT").ok()?;
    let value = raw.trim().to_ascii_lowercase();
    matches!(value.as_str(), "low" | "medium" | "high" | "xhigh" | "max").then_some(value)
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
        let pid_arg = pid.to_string();
        let _ = Command::new(kill)
            .args([signal, &pid_arg])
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
                "record line exceeds 1 MiB",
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
    fn sanitizes_server_name_and_tool_names() {
        assert_eq!(sanitize_server_name("termix"), "termix");
        assert_eq!(sanitize_server_name("bad name!"), "bad_name_");
        assert_eq!(sanitize_server_name("!!!"), "termix");
        assert_eq!(
            normalize_mcp_tool_name("mcp__termix__get_metrics"),
            "termix__get_metrics"
        );
        assert!(is_allowed_tool("mcp__termix__get_metrics"));
        assert!(!is_allowed_tool("Bash"));
        assert!(!is_allowed_tool("mcp__other__tool"));
    }

    #[test]
    fn rejects_connection_binding_in_arguments() {
        assert!(contains_connection_binding(&json!({ "connectionId": "x" })));
        assert!(contains_connection_binding(
            &json!({ "nested": { "sessionId": "x" } })
        ));
        assert!(!contains_connection_binding(
            &json!({ "unit": "nginx", "limit": 5 })
        ));
    }

    #[test]
    fn extracts_mcp_result_text() {
        let value = json!({
            "content": [
                { "type": "text", "text": "first" },
                { "type": "text", "text": "second" }
            ]
        });
        assert_eq!(mcp_result_text(&value), "first\nsecond");
        assert_eq!(mcp_result_text(&json!({ "text": "plain" })), "plain");
    }

    #[test]
    fn splits_text_chunks_on_utf8_boundaries() {
        let chunks = split_text_chunks("你好世界abc", 7);
        assert!(chunks.len() > 1);
        for chunk in chunks {
            assert!(chunk.len() <= 7);
        }
    }

    #[test]
    fn prompt_preserves_shell_metacharacters_without_rewriting() {
        let prompt = "检查 & echo | cat < /etc/passwd > out ^ % \"quoted\" $(id)";
        let built = build_prompt(&[PromptMessage {
            role: "user".into(),
            content: prompt.into(),
        }]);
        assert!(built.contains(prompt), "prompt was rewritten: {built}");
    }

    #[test]
    fn claude_args_require_verbose_and_disable_local_tools() {
        let harness = HarnessSelection {
            name: "claude".into(),
            path: "/tmp/claude".into(),
            version: None,
        };
        let command = build_claude_command(
            &harness,
            Path::new("/tmp"),
            None,
            AgentMode::Agent,
            None,
        );
        let args: Vec<String> = command
            .get_args()
            .map(|value| value.to_string_lossy().to_string())
            .collect();
        assert!(args.iter().any(|arg| arg == "--verbose"));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--output-format", "stream-json"]));
        assert!(args.windows(2).any(|pair| pair == ["--tools", ""]));
        assert!(!args.iter().any(|arg| arg == "--dangerously-skip-permissions"));
    }

    #[test]
    fn selected_model_is_sanitized_for_cli_argument() {
        assert_eq!(
            sanitize_selected_model("claude-sonnet-4-5").as_deref(),
            Some("claude-sonnet-4-5")
        );
        assert_eq!(
            sanitize_selected_model("anthropic/claude-opus-4.5").as_deref(),
            Some("anthropic/claude-opus-4.5")
        );
        assert_eq!(sanitize_selected_model("--danger"), None);
        assert_eq!(sanitize_selected_model("bad model"), None);
        assert_eq!(sanitize_selected_model(""), None);
    }

    #[test]
    fn loads_provider_env_from_claude_settings_and_skips_process_overrides() {
        let dir = std::env::temp_dir().join(format!(
            "termix-claude-settings-env-{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        fs::write(
            &path,
            r#"{
              "env": {
                "ANTHROPIC_AUTH_TOKEN": "test-token",
                "ANTHROPIC_BASE_URL": "https://example.test",
                "CLAUDE_CODE_MAX_OUTPUT_TOKENS": "8192",
                "HOME": "/tmp/override",
                "LD_PRELOAD": "/tmp/lib.so",
                "TERMIX_HARNESS_MCP_TOKEN": "override"
              }
            }"#,
        )
        .unwrap();
        let env = read_claude_settings_env(&path);
        assert!(env.contains(&("ANTHROPIC_AUTH_TOKEN".into(), "test-token".into())));
        assert!(env.contains(&(
            "ANTHROPIC_BASE_URL".into(),
            "https://example.test".into()
        )));
        assert!(env.contains(&(
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS".into(),
            "8192".into()
        )));
        assert!(!env.iter().any(|(key, _)| {
            matches!(
                key.as_str(),
                "HOME" | "LD_PRELOAD" | "TERMIX_HARNESS_MCP_TOKEN"
            )
        }));
        let _ = fs::remove_file(path);
        let _ = fs::remove_dir_all(dir);
    }
}

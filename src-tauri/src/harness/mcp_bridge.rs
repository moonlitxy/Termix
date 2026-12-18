//! Host-authoritative MCP server for SSH tools.
//!
//! The server binds only to `127.0.0.1` on an ephemeral port, requires a
//! per-session 256-bit bearer token, and keeps the `connection_id` binding
//! entirely inside the host process. Harness adapters only see MCP tool names.
//!
//! Read-only tools execute directly. Write tools are only exposed when an
//! [`ApprovalCoordinator`] is attached and every call blocks until the user
//! approves or denies it (fail-closed on denial or timeout).

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use super::protocol::{AgentEvent, ApprovalRequestEvent, ApproveDecision};
use super::tools::{
    build_tool_command, build_write_tool_command, execute_command_tool, execute_tool,
    is_readonly_tool, is_write_tool, tool_definitions, write_tool_definitions,
};
use crate::crypto::{gen_salt, to_hex};
use crate::db::Db;
use crate::models::AgentAuditEntry;
use crate::ssh::SshManager;

const MAX_HEADER_BYTES: usize = 32 * 1024;
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
pub const WRITE_APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);
const SUPPORTED_PROTOCOLS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];
const DEFAULT_PROTOCOL: &str = "2025-03-26";

/// 写工具审批事件发射器。抽成回调以便测试不依赖 Tauri AppHandle。
pub type ApprovalEmitter = Arc<dyn Fn(AgentEvent) + Send + Sync>;

/// 会话级写工具审批协调器。
///
/// `tools/call` 命中写工具时在此登记一次性等待者，通过 emitter 发
/// `approval_request` 事件，然后阻塞等待 `HarnessService::approve` 调用
/// [`ApprovalCoordinator::resolve`] 回传决策。拒绝、超时、会话关闭一律
/// 视为拒绝（fail-closed）。
pub struct ApprovalCoordinator {
    emit: ApprovalEmitter,
    db: Db,
    session_id: String,
    timeout: Duration,
    pending: Mutex<HashMap<String, PendingApproval>>,
    allowed_tools: Mutex<HashSet<String>>,
    active_turn: Mutex<String>,
    write_enabled: AtomicBool,
}

struct PendingApproval {
    tool_name: String,
    sender: oneshot::Sender<ApproveDecision>,
}

impl ApprovalCoordinator {
    pub fn new(db: Db, session_id: String, emit: ApprovalEmitter) -> Self {
        Self {
            emit,
            db,
            session_id,
            timeout: WRITE_APPROVAL_TIMEOUT,
            pending: Mutex::new(HashMap::new()),
            allowed_tools: Mutex::new(HashSet::new()),
            active_turn: Mutex::new(String::new()),
            write_enabled: AtomicBool::new(true),
        }
    }

    #[cfg(test)]
    fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// 把用户决策投递给等待中的写工具调用；返回是否命中待审批请求。
    pub fn resolve(&self, request_id: &str, decision: ApproveDecision) -> bool {
        let pending = self.pending.lock().unwrap().remove(request_id);
        match pending {
            Some(pending) => {
                if decision == ApproveDecision::AllowSession {
                    self.allowed_tools
                        .lock()
                        .unwrap()
                        .insert(pending.tool_name);
                }
                pending.sender.send(decision).is_ok()
            }
            None => false,
        }
    }

    /// 会话关闭/取消时拒绝所有尚未决策的写工具调用。
    pub fn deny_all(&self) {
        let mut pending = self.pending.lock().unwrap();
        for (_, pending) in pending.drain() {
            let _ = pending.sender.send(ApproveDecision::Deny);
        }
    }

    /// 宿主能力协商结果决定是否对插件开放写工具。
    pub fn set_write_enabled(&self, enabled: bool) {
        self.write_enabled.store(enabled, Ordering::SeqCst);
    }

    pub fn write_enabled(&self) -> bool {
        self.write_enabled.load(Ordering::SeqCst)
    }

    pub fn set_active_turn(&self, turn_id: Option<String>) {
        *self.active_turn.lock().unwrap() = turn_id.unwrap_or_default();
    }

    pub fn current_turn_id(&self) -> String {
        self.active_turn.lock().unwrap().clone()
    }

    async fn request(&self, tool_name: &str, arguments: &Value) -> ApproveDecision {
        if self.allowed_tools.lock().unwrap().contains(tool_name) {
            return ApproveDecision::AllowSession;
        }
        let request_id = format!("write-{}", random_token());
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap()
            .insert(
                request_id.clone(),
                PendingApproval {
                    tool_name: tool_name.to_string(),
                    sender,
                },
            );
        (self.emit)(AgentEvent::ApprovalRequest(ApprovalRequestEvent {
            session_id: self.session_id.clone(),
            turn_id: self.current_turn_id(),
            request_id: request_id.clone(),
            tool_name: tool_name.to_string(),
            arguments: arguments.clone(),
            risk: "write".to_string(),
            summary: format!("write tool: {tool_name}"),
        }));
        let decision = match tokio::time::timeout(self.timeout, receiver).await {
            Ok(Ok(decision)) => decision,
            _ => ApproveDecision::Deny,
        };
        self.pending.lock().unwrap().remove(&request_id);
        decision
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn decision_label(decision: ApproveDecision) -> &'static str {
    match decision {
        ApproveDecision::AllowOnce => "allow_once",
        ApproveDecision::AllowSession => "allow_session",
        ApproveDecision::Deny => "deny",
    }
}

#[allow(clippy::too_many_arguments)]
fn record_write_audit(
    db: &Db,
    session_id: &str,
    turn_id: Option<&str>,
    tool_name: &str,
    arguments: &Value,
    decision: ApproveDecision,
    result: &str,
    output: Option<String>,
) {
    let entry = AgentAuditEntry {
        id: None,
        session_id: session_id.to_string(),
        turn_id: turn_id.map(str::to_string),
        tool_name: tool_name.to_string(),
        arguments: arguments.clone(),
        decision: decision_label(decision).to_string(),
        result: result.to_string(),
        output,
        created_at: now_ms(),
    };
    if let Err(error) = db.append_agent_audit(&entry) {
        log::warn!("mcp bridge: failed to append write audit entry: {error}");
    }
}

#[derive(Clone)]
struct BridgeState {
    ssh: Arc<SshManager>,
    connection_id: String,
    cancel_tx: watch::Sender<bool>,
    approval: Option<Arc<ApprovalCoordinator>>,
    tools_enabled: Arc<AtomicBool>,
}

struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct HttpResponse {
    status: u16,
    content_type: Option<&'static str>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            content_type: Some("application/json"),
            body: serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec()),
        }
    }

    fn empty(status: u16) -> Self {
        Self {
            status,
            content_type: None,
            body: Vec::new(),
        }
    }
}

pub struct McpBridgeServer {
    #[cfg_attr(not(test), allow(dead_code))]
    addr: SocketAddr,
    url: String,
    token: String,
    #[cfg_attr(not(test), allow(dead_code))]
    session_header: String,
    cancel_tx: watch::Sender<bool>,
    approval: Option<Arc<ApprovalCoordinator>>,
    tools_enabled: Arc<AtomicBool>,
    accept_task: Mutex<Option<JoinHandle<()>>>,
    stopped: AtomicBool,
}

impl McpBridgeServer {
    /// Start a per-agent-session read-only MCP endpoint.
    pub async fn start(
        ssh: Arc<SshManager>,
        connection_id: String,
        session_id: String,
    ) -> Result<Self, String> {
        Self::start_internal(ssh, connection_id, session_id, None).await
    }

    /// Start a per-agent-session MCP endpoint that also exposes write tools
    /// behind a human approval gate.
    pub async fn start_with_approval(
        ssh: Arc<SshManager>,
        connection_id: String,
        session_id: String,
        approval: Arc<ApprovalCoordinator>,
    ) -> Result<Self, String> {
        Self::start_internal(ssh, connection_id, session_id, Some(approval)).await
    }

    async fn start_internal(
        ssh: Arc<SshManager>,
        connection_id: String,
        session_id: String,
        approval: Option<Arc<ApprovalCoordinator>>,
    ) -> Result<Self, String> {
        if connection_id.trim().is_empty() {
            return Err("connection_id must not be empty".into());
        }
        if session_id.trim().is_empty() {
            return Err("session_id must not be empty".into());
        }
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| format!("failed to bind local MCP bridge: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("failed to read MCP bridge address: {e}"))?;
        let token = random_token();
        let session_header = random_token();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let tools_enabled = Arc::new(AtomicBool::new(true));
        let state = Arc::new(BridgeState {
            ssh,
            connection_id,
            cancel_tx: cancel_tx.clone(),
            approval: approval.clone(),
            tools_enabled: tools_enabled.clone(),
        });
        let token_for_task = token.clone();
        let session_for_task = session_header.clone();
        let accept_task = tokio::spawn(async move {
            accept_loop(listener, token_for_task, session_for_task, state, cancel_rx).await;
        });
        Ok(Self {
            addr,
            url: format!("http://127.0.0.1:{}/mcp", addr.port()),
            token,
            session_header,
            cancel_tx,
            approval,
            tools_enabled,
            accept_task: Mutex::new(Some(accept_task)),
            stopped: AtomicBool::new(false),
        })
    }

    pub fn url(&self) -> String {
        self.url.clone()
    }

    pub fn token(&self) -> String {
        self.token.clone()
    }

    pub fn approval(&self) -> Option<Arc<ApprovalCoordinator>> {
        self.approval.clone()
    }

    /// Ask 模式（`false`）下对模型隐藏全部工具并拒绝所有 `tools/call`。
    pub fn set_tools_enabled(&self, enabled: bool) {
        self.tools_enabled.store(enabled, Ordering::SeqCst);
    }

    pub fn set_active_turn(&self, turn_id: Option<String>) {
        if let Some(approval) = &self.approval {
            approval.set_active_turn(turn_id);
        }
    }

    /// Stop accepting requests, cancel in-flight tool calls, and wait briefly
    /// for their remote cleanup to finish.
    pub async fn stop(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self.cancel_tx.send(true);
        if let Some(approval) = &self.approval {
            approval.deny_all();
        }
        let task = self.accept_task.lock().unwrap().take();
        if let Some(mut task) = task {
            if tokio::time::timeout(SHUTDOWN_GRACE, &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        }
    }

    #[cfg(test)]
    fn addr(&self) -> SocketAddr {
        self.addr
    }

    #[cfg(test)]
    fn session_header(&self) -> &str {
        &self.session_header
    }
}

impl Drop for McpBridgeServer {
    fn drop(&mut self) {
        let _ = self.cancel_tx.send(true);
        if let Ok(guard) = self.accept_task.get_mut() {
            if let Some(task) = guard.take() {
                task.abort();
            }
        }
    }
}

fn random_token() -> String {
    let mut bytes = gen_salt();
    bytes.extend_from_slice(&gen_salt());
    to_hex(&bytes)
}

async fn accept_loop(
    listener: TcpListener,
    token: String,
    session_header: String,
    state: Arc<BridgeState>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut connections = JoinSet::new();
    loop {
        while let Some(result) = connections.try_join_next() {
            if let Err(error) = result {
                if !error.is_cancelled() {
                    log::warn!("mcp bridge connection task failed: {error}");
                }
            }
        }
        tokio::select! {
            _ = wait_for_shutdown(&mut shutdown_rx) => break,
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _peer)) => {
                        let token = token.clone();
                        let session = session_header.clone();
                        let state = Arc::clone(&state);
                        connections.spawn(async move {
                            serve_connection(stream, token, session, state).await;
                        });
                    }
                    Err(error) => {
                        log::warn!("mcp bridge accept failed: {error}");
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                }
            }
        }
    }
    drop(listener);

    let drain = async { while connections.join_next().await.is_some() {} };
    if tokio::time::timeout(Duration::from_secs(2), drain)
        .await
        .is_err()
    {
        connections.abort_all();
        while connections.join_next().await.is_some() {}
    }
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    loop {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        if *rx.borrow() {
            return;
        }
    }
}

async fn serve_connection(
    mut stream: TcpStream,
    token: String,
    session_header: String,
    state: Arc<BridgeState>,
) {
    let request = match tokio::time::timeout(READ_TIMEOUT, read_http_request(&mut stream)).await {
        Ok(Ok(request)) => request,
        Ok(Err(status)) => {
            let response = HttpResponse::empty(status);
            let _ = write_http_response(&mut stream, response, &session_header).await;
            return;
        }
        Err(_) => return,
    };

    if request.path != "/mcp" {
        let response = HttpResponse::empty(404);
        let _ = write_http_response(&mut stream, response, &session_header).await;
        return;
    }

    if !authorized(&request.headers, &token) {
        let response = HttpResponse::json(401, &json!({"error": "unauthorized"}));
        let _ = write_http_response(&mut stream, response, &session_header).await;
        return;
    }

    let response = match request.method.as_str() {
        "GET" => HttpResponse::empty(405),
        "DELETE" => HttpResponse::empty(204),
        "POST" => handle_post(&request.body, &state).await,
        _ => HttpResponse::empty(405),
    };
    let _ = write_http_response(&mut stream, response, &session_header).await;
}

fn authorized(headers: &HashMap<String, String>, expected: &str) -> bool {
    let mut provided = None;
    if let Some(value) = headers.get("authorization") {
        if let Some((scheme, token)) = value.trim().split_once(' ') {
            if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() {
                provided = Some(token.trim());
            }
        }
    }
    if provided.is_none() {
        provided = headers
            .get("x-termix-bridge-token")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());
    }
    provided
        .map(|token| constant_time_eq(expected.as_bytes(), token.as_bytes()))
        .unwrap_or(false)
}

fn constant_time_eq(expected: &[u8], provided: &[u8]) -> bool {
    if expected.len() != provided.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (left, right) in expected.iter().zip(provided.iter()) {
        diff |= left ^ right;
    }
    diff == 0
}

async fn handle_post(body: &[u8], state: &BridgeState) -> HttpResponse {
    let message: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => {
            return HttpResponse::json(400, &rpc_error(Value::Null, -32700, "parse error"));
        }
    };
    let Some(object) = message.as_object() else {
        return HttpResponse::json(400, &rpc_error(Value::Null, -32600, "invalid request"));
    };
    let is_notification = !object.contains_key("id");
    let id = object.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        if is_notification {
            return HttpResponse::empty(202);
        }
        return HttpResponse::json(200, &rpc_error(id, -32600, "invalid request"));
    };
    let params = object.get("params").cloned().unwrap_or_else(|| json!({}));

    if method.starts_with("notifications/") {
        return HttpResponse::empty(202);
    }
    if is_notification {
        return HttpResponse::empty(202);
    }

    let response = match method {
        "initialize" => initialize_result(&params),
        "ping" => Ok(json!({})),
        "tools/list" => {
            if !state.tools_enabled.load(Ordering::SeqCst) {
                return HttpResponse::json(200, &json!({"jsonrpc": "2.0", "id": id, "result": {"tools": []}}));
            }
            let mut tools = tool_definitions();
            if state
                .approval
                .as_ref()
                .is_some_and(|approval| approval.write_enabled())
            {
                tools.extend(write_tool_definitions());
            }
            Ok(json!({"tools": tools}))
        }
        "resources/list" => Ok(json!({"resources": []})),
        "prompts/list" => Ok(json!({"prompts": []})),
        "tools/call" => call_tool(&params, state).await,
        _ => Err((-32601, "method not found".to_string())),
    };
    match response {
        Ok(result) => {
            HttpResponse::json(200, &json!({"jsonrpc": "2.0", "id": id, "result": result}))
        }
        Err((code, message)) => HttpResponse::json(200, &rpc_error(id, code, &message)),
    }
}

fn initialize_result(params: &Value) -> Result<Value, (i64, String)> {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_PROTOCOL);
    let protocol = if SUPPORTED_PROTOCOLS.contains(&requested) {
        requested
    } else {
        DEFAULT_PROTOCOL
    };
    Ok(json!({
        "protocolVersion": protocol,
        "capabilities": {
            "tools": {
                "listChanged": false
            }
        },
        "serverInfo": {
            "name": "termix-mcp-bridge",
            "version": env!("CARGO_PKG_VERSION")
        }
    }))
}

async fn call_tool(params: &Value, state: &BridgeState) -> Result<Value, (i64, String)> {
    if !state.tools_enabled.load(Ordering::SeqCst) {
        return Err((-32602, "tools are disabled in ask mode".to_string()));
    }
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| (-32602, "tool name is required".to_string()))?;
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !arguments.is_object() {
        return Err((-32602, "tool arguments must be an object".to_string()));
    }

    if is_write_tool(name) {
        return call_write_tool(name, &arguments, state).await;
    }
    if !is_readonly_tool(name) {
        return Err((-32602, "unknown or non-read-only tool".to_string()));
    }
    build_tool_command(name, &arguments).map_err(|error| (-32602, error))?;

    let result = execute_tool(
        &state.ssh,
        &state.connection_id,
        name,
        &arguments,
        state.cancel_tx.subscribe(),
    )
    .await;
    Ok(tool_execution_response(&result))
}

async fn call_write_tool(
    name: &str,
    arguments: &Value,
    state: &BridgeState,
) -> Result<Value, (i64, String)> {
    let Some(approval) = state.approval.as_ref() else {
        return Err((-32602, "write tools are disabled".to_string()));
    };
    if !approval.write_enabled() {
        return Err((-32602, "write tools are disabled".to_string()));
    }
    let command =
        build_write_tool_command(name, arguments).map_err(|error| (-32602, error))?;
    let turn_id = approval.current_turn_id();
    let turn_id = (!turn_id.trim().is_empty()).then_some(turn_id.as_str());
    let decision = approval.request(name, arguments).await;
    if decision == ApproveDecision::Deny {
        record_write_audit(
            &approval.db,
            &approval.session_id,
            turn_id,
            name,
            arguments,
            decision,
            "denied",
            None,
        );
        return Ok(json!({
            "content": [{
                "type": "text",
                "text": "write operation was denied by the user"
            }],
            "isError": true,
            "_meta": { "denied": true }
        }));
    }
    let result = execute_command_tool(
        &state.ssh,
        &state.connection_id,
        &command,
        state.cancel_tx.subscribe(),
    )
    .await;
    if result.cancelled || result.timed_out || result.truncated {
        log::warn!(
            "harness write tool={name} conn={} cancelled={} timed_out={} truncated={} cleanup_mode={:?}",
            state.connection_id,
            result.cancelled,
            result.timed_out,
            result.truncated,
            result.cleanup_mode
        );
    }
    record_write_audit(
        &approval.db,
        &approval.session_id,
        turn_id,
        name,
        arguments,
        decision,
        if result.ok { "ok" } else { "failed" },
        Some(result.output.clone()),
    );
    Ok(tool_execution_response(&result))
}

fn tool_execution_response(result: &super::tools::ToolExecution) -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": result.output
        }],
        "isError": !result.ok,
        "_meta": {
            "cleanupMode": result.cleanup_mode,
            "truncated": result.truncated,
            "timedOut": result.timed_out,
            "cancelled": result.cancelled
        }
    })
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

async fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequest, u16> {
    let mut buffer = Vec::with_capacity(4096);
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(431_u16);
        }
        let read = stream.read(&mut chunk).await.map_err(|_| 400_u16)?;
        if read == 0 {
            return Err(400_u16);
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_bytes(&buffer, b"\r\n\r\n") {
            break position + 4;
        }
    };

    let head = std::str::from_utf8(&buffer[..header_end]).map_err(|_| 400_u16)?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or(400_u16)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or(400_u16)?.to_ascii_uppercase();
    let target = parts.next().ok_or(400_u16)?;
    let version = parts.next().ok_or(400_u16)?;
    if !version.starts_with("HTTP/1.") {
        return Err(400_u16);
    }
    let path = target.split('?').next().unwrap_or(target).to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line.split_once(':').ok_or(400_u16)?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
    }
    if headers.contains_key("transfer-encoding") {
        return Err(400_u16);
    }
    let content_length = headers
        .get("content-length")
        .map(|value| value.parse::<usize>().map_err(|_| 400_u16))
        .transpose()?
        .unwrap_or(0);
    if content_length > MAX_BODY_BYTES {
        return Err(413_u16);
    }

    let mut body = buffer[header_end..].to_vec();
    if body.len() > content_length {
        body.truncate(content_length);
    }
    while body.len() < content_length {
        let read = stream.read(&mut chunk).await.map_err(|_| 400_u16)?;
        if read == 0 {
            return Err(400_u16);
        }
        let remaining = content_length - body.len();
        body.extend_from_slice(&chunk[..read.min(remaining)]);
    }
    Ok(HttpRequest {
        method,
        path,
        headers,
        body,
    })
}

async fn write_http_response(
    stream: &mut TcpStream,
    response: HttpResponse,
    session_header: &str,
) -> std::io::Result<()> {
    let reason = match response.status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        _ => "Error",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nConnection: close\r\nCache-Control: no-store\r\nMcp-Session-Id: {}\r\n",
        response.status, reason, session_header
    );
    if let Some(content_type) = response.content_type {
        head.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    if response.status == 405 {
        head.push_str("Allow: POST, GET, DELETE\r\n");
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n", response.body.len()));
    stream.write_all(head.as_bytes()).await?;
    if !response.body.is_empty() {
        stream.write_all(&response.body).await?;
    }
    stream.shutdown().await
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    async fn start_test_bridge() -> McpBridgeServer {
        McpBridgeServer::start(
            Arc::new(SshManager::new()),
            "connection-secret-42".into(),
            "agent-session-secret".into(),
        )
        .await
        .unwrap()
    }

    async fn raw_request(
        addr: SocketAddr,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: &[u8],
        content_length_override: Option<usize>,
    ) -> (u16, HashMap<String, String>, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let mut request = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n");
        if let Some(token) = token {
            request.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            content_length_override.unwrap_or(body.len())
        ));
        stream.write_all(request.as_bytes()).await.unwrap();
        if !body.is_empty() {
            stream.write_all(body).await.unwrap();
        }
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        parse_response(&response)
    }

    fn parse_response(raw: &[u8]) -> (u16, HashMap<String, String>, Vec<u8>) {
        let split = find_bytes(raw, b"\r\n\r\n").unwrap();
        let head = std::str::from_utf8(&raw[..split]).unwrap();
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
            }
        }
        (status, headers, raw[split + 4..].to_vec())
    }

    fn json_body(body: &[u8]) -> Value {
        serde_json::from_slice(body).unwrap()
    }

    #[tokio::test]
    async fn rejects_missing_or_wrong_token_without_leaking_binding() {
        let server = start_test_bridge().await;
        let body = b"{}";
        let (status, _, response) =
            raw_request(server.addr(), "POST", "/mcp", None, body, None).await;
        assert_eq!(status, 401);
        assert!(!String::from_utf8_lossy(&response).contains("connection-secret"));

        let (status, _, response) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some("wrong-token"),
            body,
            None,
        )
        .await;
        assert_eq!(status, 401);
        assert!(!String::from_utf8_lossy(&response).contains("connection-secret"));
        server.stop().await;
    }

    #[tokio::test]
    async fn initializes_and_lists_only_readonly_tools() {
        let server = start_test_bridge().await;
        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-03-26"}
        });
        let (status, headers, body) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &serde_json::to_vec(&init).unwrap(),
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert!(headers.contains_key("mcp-session-id"));
        assert_eq!(
            headers.get("mcp-session-id").unwrap(),
            server.session_header()
        );
        let value = json_body(&body);
        assert_eq!(value["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(
            value["result"]["capabilities"]["tools"]["listChanged"],
            false
        );

        let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let (status, _, body) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &serde_json::to_vec(&list).unwrap(),
            None,
        )
        .await;
        assert_eq!(status, 200);
        let tools = json_body(&body)["result"]["tools"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(tools.len(), 6);
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str))
            .collect();
        for expected in [
            "get_system_info",
            "get_metrics",
            "list_processes",
            "inspect_services",
            "inspect_ports",
            "read_journal",
        ] {
            assert!(names.contains(&expected));
        }
        assert!(!names.contains(&"exec_command"));
        assert!(!names.contains(&"write_file"));
        server.stop().await;
    }

    #[tokio::test]
    async fn rejects_non_whitelisted_or_invalid_tool_calls() {
        let server = start_test_bridge().await;
        let unknown = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "exec_command", "arguments": {"command": "id"}}
        });
        let (status, _, body) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &serde_json::to_vec(&unknown).unwrap(),
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(json_body(&body)["error"]["code"], -32602);

        let bad_args = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {"name": "inspect_ports", "arguments": {"command": "id"}}
        });
        let (_, _, body) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &serde_json::to_vec(&bad_args).unwrap(),
            None,
        )
        .await;
        assert_eq!(json_body(&body)["error"]["code"], -32602);
        server.stop().await;
    }

    #[tokio::test]
    async fn valid_tool_call_without_connection_returns_is_error() {
        let server = start_test_bridge().await;
        let call = json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {"name": "inspect_ports", "arguments": {}}
        });
        let (status, _, body) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &serde_json::to_vec(&call).unwrap(),
            None,
        )
        .await;
        assert_eq!(status, 200);
        let value = json_body(&body);
        assert_eq!(value["result"]["isError"], true);
        let text = value["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("command failed"));
        assert!(!text.contains("connection-secret"));
        server.stop().await;
    }

    #[tokio::test]
    async fn handles_notifications_http_methods_and_stop() {
        let server = start_test_bridge().await;
        let notification = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let (status, _, body) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &serde_json::to_vec(&notification).unwrap(),
            None,
        )
        .await;
        assert_eq!(status, 202);
        assert!(body.is_empty());

        let (status, _, _) = raw_request(
            server.addr(),
            "GET",
            "/mcp",
            Some(&server.token()),
            b"",
            None,
        )
        .await;
        assert_eq!(status, 405);
        let (status, _, _) = raw_request(
            server.addr(),
            "DELETE",
            "/mcp",
            Some(&server.token()),
            b"",
            None,
        )
        .await;
        assert_eq!(status, 204);
        let (status, _, _) = raw_request(
            server.addr(),
            "POST",
            "/other",
            Some(&server.token()),
            b"{}",
            None,
        )
        .await;
        assert_eq!(status, 404);

        let oversized = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            b"",
            Some(MAX_BODY_BYTES + 1),
        )
        .await;
        assert_eq!(oversized.0, 413);

        let addr = server.addr();
        server.stop().await;
        assert!(server.stopped.load(Ordering::SeqCst));
        let mut refused = false;
        for _ in 0..40 {
            if TcpStream::connect(addr).await.is_err() {
                refused = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(refused, "bridge listener should stop accepting connections");
    }

    #[tokio::test]
    async fn malformed_json_returns_parse_error() {
        let server = start_test_bridge().await;
        let (status, _, body) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            b"{",
            None,
        )
        .await;
        assert_eq!(status, 400);
        assert_eq!(json_body(&body)["error"]["code"], -32700);
        server.stop().await;
    }

    fn test_coordinator(
        db: Db,
        timeout: Duration,
    ) -> (Arc<ApprovalCoordinator>, Arc<Mutex<Vec<AgentEvent>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        let emitter: ApprovalEmitter = Arc::new(move |event| {
            sink.lock().unwrap().push(event);
        });
        let coordinator = Arc::new(
            ApprovalCoordinator::new(db, "agent-session-approval".into(), emitter)
                .with_timeout(timeout),
        );
        (coordinator, events)
    }

    async fn wait_for_approval_request(events: &Arc<Mutex<Vec<AgentEvent>>>) -> ApprovalRequestEvent {
        for _ in 0..200 {
            if let Some(AgentEvent::ApprovalRequest(event)) =
                events.lock().unwrap().first().cloned()
            {
                return event;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("timed out waiting for approval request event");
    }

    fn write_call_body(unit: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {"name": "restart_service", "arguments": {"unit": unit}}
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn write_tool_requires_approval_coordinator() {
        let server = start_test_bridge().await;
        let body = write_call_body("nginx.service");
        let (status, _, response) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &body,
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(json_body(&response)["error"]["code"], -32602);
        server.stop().await;
    }

    #[tokio::test]
    async fn write_tools_are_listed_only_when_approval_is_enabled() {
        let db = Db::open(":memory:").unwrap();
        let (coordinator, _events) = test_coordinator(db, Duration::from_secs(5));
        let server = McpBridgeServer::start_with_approval(
            Arc::new(SshManager::new()),
            "connection-1".into(),
            "agent-session-approval".into(),
            coordinator,
        )
        .await
        .unwrap();
        let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let (status, _, body) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &serde_json::to_vec(&list).unwrap(),
            None,
        )
        .await;
        assert_eq!(status, 200);
        let tools = json_body(&body)["result"]["tools"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(tools.len(), 7);
        let restart = tools
            .iter()
            .find(|tool| tool["name"] == "restart_service")
            .expect("restart_service tool");
        assert_eq!(restart["annotations"]["readOnlyHint"], false);
        assert_eq!(restart["annotations"]["destructiveHint"], true);
        server.stop().await;
    }

    #[tokio::test]
    async fn denied_write_tool_is_fail_closed_and_audited() {
        let db = Db::open(":memory:").unwrap();
        let (coordinator, events) = test_coordinator(db.clone(), Duration::from_secs(5));
        coordinator.set_active_turn(Some("turn-approval-1".into()));
        let server = McpBridgeServer::start_with_approval(
            Arc::new(SshManager::new()),
            "connection-1".into(),
            "agent-session-approval".into(),
            coordinator.clone(),
        )
        .await
        .unwrap();
        let addr = server.addr();
        let token = server.token();
        let body = write_call_body("nginx.service");
        let request = tokio::spawn(async move {
            raw_request(addr, "POST", "/mcp", Some(&token), &body, None).await
        });
        let approval = wait_for_approval_request(&events).await;
        assert_eq!(approval.tool_name, "restart_service");
        assert_eq!(approval.risk, "write");
        assert_eq!(approval.turn_id, "turn-approval-1");
        assert_eq!(approval.arguments["unit"], "nginx.service");
        assert!(coordinator.resolve(&approval.request_id, ApproveDecision::Deny));
        assert!(!coordinator.resolve(&approval.request_id, ApproveDecision::Deny));
        let (status, _, response) = request.await.unwrap();
        assert_eq!(status, 200);
        let value = json_body(&response);
        assert_eq!(value["result"]["isError"], true);
        assert_eq!(value["result"]["_meta"]["denied"], true);

        let audit = db
            .list_agent_audit("agent-session-approval", 10)
            .unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].turn_id.as_deref(), Some("turn-approval-1"));
        assert_eq!(audit[0].tool_name, "restart_service");
        assert_eq!(audit[0].decision, "deny");
        assert_eq!(audit[0].result, "denied");
        server.stop().await;
    }

    #[tokio::test]
    async fn allowed_write_tool_executes_and_audits() {
        let db = Db::open(":memory:").unwrap();
        let (coordinator, events) = test_coordinator(db.clone(), Duration::from_secs(5));
        let server = McpBridgeServer::start_with_approval(
            Arc::new(SshManager::new()),
            "connection-1".into(),
            "agent-session-approval".into(),
            coordinator.clone(),
        )
        .await
        .unwrap();
        let addr = server.addr();
        let token = server.token();
        let body = write_call_body("nginx.service");
        let request = tokio::spawn(async move {
            raw_request(addr, "POST", "/mcp", Some(&token), &body, None).await
        });
        let approval = wait_for_approval_request(&events).await;
        assert!(coordinator.resolve(&approval.request_id, ApproveDecision::AllowOnce));
        let (status, _, response) = request.await.unwrap();
        assert_eq!(status, 200);
        let value = json_body(&response);
        assert!(value["result"]["_meta"].get("denied").is_none());
        let audit = db
            .list_agent_audit("agent-session-approval", 10)
            .unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].decision, "allow_once");
        assert!(audit[0].result == "failed" || audit[0].result == "ok");
        server.stop().await;
    }

    #[tokio::test]
    async fn allow_session_reuses_approval_without_second_prompt() {
        let db = Db::open(":memory:").unwrap();
        let (coordinator, events) = test_coordinator(db.clone(), Duration::from_secs(5));
        let server = McpBridgeServer::start_with_approval(
            Arc::new(SshManager::new()),
            "connection-1".into(),
            "agent-session-approval".into(),
            coordinator.clone(),
        )
        .await
        .unwrap();
        let addr = server.addr();
        let token = server.token();
        let first_body = write_call_body("nginx.service");
        let first = tokio::spawn(async move {
            raw_request(addr, "POST", "/mcp", Some(&token), &first_body, None).await
        });
        let approval = wait_for_approval_request(&events).await;
        assert!(coordinator.resolve(&approval.request_id, ApproveDecision::AllowSession));
        let (status, _, _) = first.await.unwrap();
        assert_eq!(status, 200);

        let second_body = write_call_body("nginx.service");
        let (status, _, response) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &second_body,
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert!(json_body(&response)["result"]["_meta"]
            .get("denied")
            .is_none());
        assert_eq!(
            events.lock().unwrap().len(),
            1,
            "approved tool should not prompt again in the same session"
        );
        let audit = db
            .list_agent_audit("agent-session-approval", 10)
            .unwrap();
        assert_eq!(audit.len(), 2);
        assert!(audit
            .iter()
            .all(|entry| entry.decision == "allow_session"));
        server.stop().await;
    }

    #[tokio::test]
    async fn write_tools_hidden_when_capability_disabled() {
        let db = Db::open(":memory:").unwrap();
        let (coordinator, _events) = test_coordinator(db, Duration::from_secs(5));
        coordinator.set_write_enabled(false);
        let server = McpBridgeServer::start_with_approval(
            Arc::new(SshManager::new()),
            "connection-1".into(),
            "agent-session-approval".into(),
            coordinator,
        )
        .await
        .unwrap();
        let list = serde_json::to_vec(
            &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        )
        .unwrap();
        let (_, _, body) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &list,
            None,
        )
        .await;
        assert_eq!(
            json_body(&body)["result"]["tools"]
                .as_array()
                .unwrap()
                .len(),
            6
        );
        let write = write_call_body("nginx.service");
        let (_, _, response) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &write,
            None,
        )
        .await;
        assert_eq!(json_body(&response)["error"]["code"], -32602);
        server.stop().await;
    }

    #[tokio::test]
    async fn write_tool_approval_timeout_denies_and_audits() {
        let db = Db::open(":memory:").unwrap();
        let (coordinator, _events) =
            test_coordinator(db.clone(), Duration::from_millis(50));
        let server = McpBridgeServer::start_with_approval(
            Arc::new(SshManager::new()),
            "connection-1".into(),
            "agent-session-approval".into(),
            coordinator,
        )
        .await
        .unwrap();
        let body = write_call_body("nginx.service");
        let (status, _, response) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &body,
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(json_body(&response)["result"]["_meta"]["denied"], true);
        let audit = db
            .list_agent_audit("agent-session-approval", 10)
            .unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].decision, "deny");
        assert_eq!(audit[0].result, "denied");
        server.stop().await;
    }

    #[tokio::test]
    async fn ask_mode_hides_and_rejects_tools() {
        let server = start_test_bridge().await;
        server.set_tools_enabled(false);
        let list = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        }))
        .unwrap();
        let (status, _, body) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &list,
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            json_body(&body)["result"]["tools"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        let call = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "get_system_info", "arguments": {}}
        }))
        .unwrap();
        let (_, _, body) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &call,
            None,
        )
        .await;
        assert_eq!(json_body(&body)["error"]["code"], -32602);

        server.set_tools_enabled(true);
        let (_, _, body) = raw_request(
            server.addr(),
            "POST",
            "/mcp",
            Some(&server.token()),
            &list,
            None,
        )
        .await;
        assert_eq!(
            json_body(&body)["result"]["tools"]
                .as_array()
                .unwrap()
                .len(),
            6
        );
        server.stop().await;
    }

    #[tokio::test]
    async fn token_is_bound_to_one_bridge_instance() {
        let first = start_test_bridge().await;
        let second = start_test_bridge().await;
        assert_ne!(first.token(), second.token());
        let body = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/list"
        }))
        .unwrap();
        let (status, _, _) = raw_request(
            first.addr(),
            "POST",
            "/mcp",
            Some(&second.token()),
            &body,
            None,
        )
        .await;
        assert_eq!(status, 401);
        let (status, _, _) = raw_request(
            first.addr(),
            "POST",
            "/mcp",
            Some(&first.token()),
            &body,
            None,
        )
        .await;
        assert_eq!(status, 200);
        first.stop().await;
        second.stop().await;
    }
}

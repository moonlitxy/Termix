//! Termix Harness Protocol v1 的强类型消息与编解码辅助。
//!
//! 这里只定义协议，不认识任何具体 Harness。宿主与插件适配器均通过
//! JSON-RPC 2.0 over UTF-8 JSONL 交换消息。

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const PROTOCOL_V1: &str = "termix-harness-v1";
pub const JSONRPC_VERSION: &str = "2.0";

/// 单条协议记录（含结尾 LF）的最大字节数。
pub const MAX_RECORD_BYTES: usize = 1024 * 1024;
/// 宿主保留的插件 stderr 尾部上限。
pub const MAX_STDERR_TAIL_BYTES: usize = 32 * 1024;

pub const DEFAULT_INITIALIZE_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(15);
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

pub const JSONRPC_PARSE_ERROR: i64 = -32700;
pub const JSONRPC_INVALID_REQUEST: i64 = -32600;
pub const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
pub const JSONRPC_INVALID_PARAMS: i64 = -32602;
pub const JSONRPC_INTERNAL_ERROR: i64 = -32603;

pub const ERR_UNSUPPORTED_PROTOCOL: &str = "UNSUPPORTED_PROTOCOL";
pub const ERR_UNSUPPORTED_CAPABILITY: &str = "UNSUPPORTED_CAPABILITY";
pub const ERR_HARNESS_UNAVAILABLE: &str = "HARNESS_UNAVAILABLE";
pub const ERR_AUTH_REQUIRED: &str = "AUTH_REQUIRED";
pub const ERR_TIMEOUT: &str = "TIMEOUT";
pub const ERR_CANCELLED: &str = "CANCELLED";
pub const ERR_POLICY_DENIED: &str = "POLICY_DENIED";
pub const ERR_PROTOCOL_ERROR: &str = "PROTOCOL_ERROR";
pub const ERR_METHOD_NOT_FOUND: &str = "METHOD_NOT_FOUND";
pub const ERR_INVALID_PARAMS: &str = "INVALID_PARAMS";

pub const METHOD_INITIALIZE: &str = "initialize";
pub const METHOD_SESSION_PROMPT: &str = "session/prompt";
pub const METHOD_SESSION_CANCEL: &str = "session/cancel";
pub const METHOD_SESSION_APPROVE: &str = "session/approve";
pub const METHOD_SESSION_CLOSE: &str = "session/close";
pub const METHOD_HOST_SHUTDOWN: &str = "host/shutdown";
pub const METHOD_HOST_PING: &str = "host/ping";

pub const EVENT_TEXT_DELTA: &str = "event/text_delta";
pub const EVENT_TOOL_CALL: &str = "event/tool_call";
pub const EVENT_TOOL_RESULT_CHUNK: &str = "event/tool_result_chunk";
pub const EVENT_TOOL_RESULT: &str = "event/tool_result";
pub const EVENT_APPROVAL_REQUEST: &str = "event/approval_request";
pub const EVENT_USAGE: &str = "event/usage";
pub const EVENT_DONE: &str = "event/done";
pub const EVENT_ERROR: &str = "event/error";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessError {
    pub code: String,
    pub message: String,
}

impl HarnessError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn protocol(message: impl Into<String>) -> Self {
        Self::new(ERR_PROTOCOL_ERROR, message)
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(ERR_INVALID_PARAMS, message)
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::new(ERR_METHOD_NOT_FOUND, format!("unknown method: {method}"))
    }

    pub fn to_rpc_error(&self) -> RpcError {
        let code = match self.code.as_str() {
            ERR_METHOD_NOT_FOUND => JSONRPC_METHOD_NOT_FOUND,
            ERR_INVALID_PARAMS => JSONRPC_INVALID_PARAMS,
            ERR_PROTOCOL_ERROR => JSONRPC_PARSE_ERROR,
            _ => JSONRPC_INTERNAL_ERROR,
        };
        RpcError {
            code,
            message: self.message.clone(),
            data: Some(json!({ "code": self.code })),
        }
    }

    pub fn from_rpc_error(error: &RpcError) -> Self {
        let code = error
            .data
            .as_ref()
            .and_then(|data| data.get("code"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| match error.code {
                JSONRPC_METHOD_NOT_FOUND => ERR_METHOD_NOT_FOUND.to_string(),
                JSONRPC_INVALID_PARAMS => ERR_INVALID_PARAMS.to_string(),
                JSONRPC_PARSE_ERROR | JSONRPC_INVALID_REQUEST => ERR_PROTOCOL_ERROR.to_string(),
                _ => "JSON_RPC_ERROR".to_string(),
            });
        Self {
            code,
            message: error.message.clone(),
        }
    }
}

impl fmt::Display for HarnessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for HarnessError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RpcId {
    String(String),
    Number(i64),
}

impl RpcId {
    pub fn as_key(&self) -> String {
        match self {
            Self::String(value) => value.clone(),
            Self::Number(value) => value.to_string(),
        }
    }
}

impl fmt::Display for RpcId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::String(value) => f.write_str(value),
            Self::Number(value) => write!(f, "{value}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum IncomingRpc {
    Request {
        id: RpcId,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: RpcId,
        result: Result<Value, RpcError>,
    },
}

#[derive(Debug, Deserialize)]
struct RawIncomingRpc {
    #[serde(default)]
    jsonrpc: Option<String>,
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Option<Value>,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<RpcError>,
}

pub fn request_envelope(
    id: &str,
    method: &str,
    params: impl Serialize,
) -> Result<Value, HarnessError> {
    let params = serde_json::to_value(params).map_err(|e| HarnessError::protocol(e.to_string()))?;
    Ok(json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "method": method,
        "params": params,
    }))
}

pub fn success_response(id: &str, result: impl Serialize) -> Result<Value, HarnessError> {
    let result = serde_json::to_value(result).map_err(|e| HarnessError::protocol(e.to_string()))?;
    Ok(json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "result": result,
    }))
}

pub fn error_response(id: &str, error: &RpcError) -> Value {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "error": error,
    })
}

pub fn encode_record(value: &Value) -> Result<Vec<u8>, HarnessError> {
    let mut bytes = serde_json::to_vec(value).map_err(|e| HarnessError::protocol(e.to_string()))?;
    if bytes.len() + 1 > MAX_RECORD_BYTES {
        return Err(HarnessError::new(
            ERR_PROTOCOL_ERROR,
            format!(
                "protocol record exceeds {} bytes",
                MAX_RECORD_BYTES.saturating_sub(1)
            ),
        ));
    }
    bytes.push(b'\n');
    Ok(bytes)
}

pub fn decode_record(bytes: &[u8]) -> Result<Value, HarnessError> {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    if bytes.len() + 1 > MAX_RECORD_BYTES {
        return Err(HarnessError::protocol(format!(
            "protocol record exceeds {} bytes",
            MAX_RECORD_BYTES.saturating_sub(1)
        )));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|e| HarnessError::protocol(format!("invalid UTF-8: {e}")))?;
    serde_json::from_str(text).map_err(|e| HarnessError::protocol(format!("invalid JSON: {e}")))
}

pub fn parse_incoming_record(bytes: &[u8]) -> Result<IncomingRpc, HarnessError> {
    let value = decode_record(bytes)?;
    parse_incoming_value(value)
}

pub fn parse_incoming_value(value: Value) -> Result<IncomingRpc, HarnessError> {
    let raw: RawIncomingRpc = serde_json::from_value(value)
        .map_err(|e| HarnessError::protocol(format!("invalid JSON-RPC message: {e}")))?;
    if raw.jsonrpc.as_deref() != Some(JSONRPC_VERSION) {
        return Err(HarnessError::protocol("jsonrpc must be \"2.0\""));
    }

    match (raw.method, raw.id) {
        (Some(method), Some(id)) => {
            let id = parse_rpc_id(id)?;
            Ok(IncomingRpc::Request {
                id,
                method,
                params: raw.params.unwrap_or(Value::Null),
            })
        }
        (Some(method), None) => Ok(IncomingRpc::Notification {
            method,
            params: raw.params.unwrap_or(Value::Null),
        }),
        (None, Some(id)) => {
            let id = parse_rpc_id(id)?;
            match (raw.result, raw.error) {
                (_, Some(error)) => Ok(IncomingRpc::Response {
                    id,
                    result: Err(error),
                }),
                (Some(result), None) => Ok(IncomingRpc::Response {
                    id,
                    result: Ok(result),
                }),
                (None, None) => Err(HarnessError::protocol(
                    "response must contain result or error",
                )),
            }
        }
        (None, None) => Err(HarnessError::protocol("message must contain method or id")),
    }
}

fn parse_rpc_id(value: Value) -> Result<RpcId, HarnessError> {
    match value {
        Value::String(value) => Ok(RpcId::String(value)),
        Value::Number(value) => value
            .as_i64()
            .map(RpcId::Number)
            .ok_or_else(|| HarnessError::protocol("numeric id must be an integer")),
        _ => Err(HarnessError::protocol("id must be a string or integer")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct HarnessCapabilities {
    pub streaming: bool,
    pub tools: bool,
    pub approvals: bool,
    pub cancel: bool,
}

impl HarnessCapabilities {
    pub fn host_default() -> Self {
        Self {
            streaming: true,
            tools: true,
            approvals: true,
            cancel: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConnection {
    pub server_name: String,
    pub url: String,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessRuntimeSelection {
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    pub protocol: String,
    pub client: ClientInfo,
    pub session_id: String,
    pub workspace_dir: String,
    pub locale: String,
    pub capabilities: HarnessCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpServerConnection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<HarnessRuntimeSelection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginIdentity {
    pub id: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessIdentity {
    pub name: String,
    pub version: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    pub protocol: String,
    pub plugin: PluginIdentity,
    pub harness: HarnessIdentity,
    #[serde(default)]
    pub capabilities: HarnessCapabilities,
    /// 可选：Harness 当前使用的模型信息，仅用于只读展示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl InitializeResult {
    pub fn validate_protocol(&self) -> Result<(), HarnessError> {
        if self.protocol == PROTOCOL_V1 {
            return Ok(());
        }
        Err(HarnessError::new(
            ERR_UNSUPPORTED_PROTOCOL,
            format!(
                "unsupported protocol {}, expected {}",
                self.protocol, PROTOCOL_V1
            ),
        ))
    }

    pub fn validate(&self) -> Result<(), HarnessError> {
        self.validate_protocol()?;
        if self.plugin.id.trim().is_empty() {
            return Err(HarnessError::protocol("plugin.id must not be empty"));
        }
        if self.plugin.version.trim().is_empty() {
            return Err(HarnessError::protocol("plugin.version must not be empty"));
        }
        if self.harness.name.trim().is_empty() {
            return Err(HarnessError::protocol("harness.name must not be empty"));
        }
        if self.harness.version.trim().is_empty() {
            return Err(HarnessError::protocol("harness.version must not be empty"));
        }
        if self.harness.path.trim().is_empty() {
            return Err(HarnessError::protocol("harness.path must not be empty"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    Ask,
    #[default]
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptRole {
    User,
    Assistant,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptMessage {
    pub role: PromptRole,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptParams {
    pub session_id: String,
    pub turn_id: String,
    pub mode: AgentMode,
    pub messages: Vec<PromptMessage>,
}

impl PromptParams {
    pub fn validate(&self) -> Result<(), HarnessError> {
        if self.session_id.trim().is_empty() {
            return Err(HarnessError::invalid_params("sessionId must not be empty"));
        }
        if self.turn_id.trim().is_empty() {
            return Err(HarnessError::invalid_params("turnId must not be empty"));
        }
        if self.messages.is_empty() {
            return Err(HarnessError::invalid_params("messages must not be empty"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptResult {
    pub session_id: String,
    pub turn_id: String,
    pub accepted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelParams {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelResult {
    pub cancelled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApproveDecision {
    AllowOnce,
    AllowSession,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApproveParams {
    pub session_id: String,
    pub turn_id: String,
    pub request_id: String,
    pub decision: ApproveDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApproveResult {
    pub accepted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseParams {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseResult {
    pub closed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PingResult {
    pub pong: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoneStatus {
    Completed,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolResultStatus {
    Ok,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextDeltaEvent {
    pub session_id: String,
    pub turn_id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallEvent {
    pub session_id: String,
    pub turn_id: String,
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultChunkEvent {
    pub session_id: String,
    pub turn_id: String,
    pub call_id: String,
    pub seq: u64,
    pub chunk: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultEvent {
    pub session_id: String,
    pub turn_id: String,
    pub call_id: String,
    pub status: ToolResultStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequestEvent {
    pub session_id: String,
    pub turn_id: String,
    pub request_id: String,
    pub tool_name: String,
    #[serde(default = "empty_object")]
    pub arguments: Value,
    pub risk: String,
    #[serde(default)]
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UsageEvent {
    pub session_id: String,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoneEvent {
    pub session_id: String,
    pub turn_id: String,
    pub status: DoneStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorEvent {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
}

fn empty_object() -> Value {
    Value::Object(Default::default())
}

/// 发给前端的统一事件模型（`type` 为 snake_case，其余字段 camelCase）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AgentEvent {
    #[serde(rename = "text_delta")]
    TextDelta(TextDeltaEvent),
    #[serde(rename = "tool_call")]
    ToolCall(ToolCallEvent),
    #[serde(rename = "tool_result_chunk")]
    ToolResultChunk(ToolResultChunkEvent),
    #[serde(rename = "tool_result")]
    ToolResult(ToolResultEvent),
    #[serde(rename = "approval_request")]
    ApprovalRequest(ApprovalRequestEvent),
    #[serde(rename = "usage")]
    Usage(UsageEvent),
    #[serde(rename = "done")]
    Done(DoneEvent),
    #[serde(rename = "error")]
    Error(ErrorEvent),
}

impl AgentEvent {
    pub fn method(&self) -> &'static str {
        match self {
            Self::TextDelta(_) => EVENT_TEXT_DELTA,
            Self::ToolCall(_) => EVENT_TOOL_CALL,
            Self::ToolResultChunk(_) => EVENT_TOOL_RESULT_CHUNK,
            Self::ToolResult(_) => EVENT_TOOL_RESULT,
            Self::ApprovalRequest(_) => EVENT_APPROVAL_REQUEST,
            Self::Usage(_) => EVENT_USAGE,
            Self::Done(_) => EVENT_DONE,
            Self::Error(_) => EVENT_ERROR,
        }
    }

    pub fn session_id(&self) -> &str {
        match self {
            Self::TextDelta(event) => &event.session_id,
            Self::ToolCall(event) => &event.session_id,
            Self::ToolResultChunk(event) => &event.session_id,
            Self::ToolResult(event) => &event.session_id,
            Self::ApprovalRequest(event) => &event.session_id,
            Self::Usage(event) => &event.session_id,
            Self::Done(event) => &event.session_id,
            Self::Error(event) => &event.session_id,
        }
    }
}

pub fn parse_agent_event(method: &str, params: Value) -> Result<AgentEvent, HarnessError> {
    let event = match method {
        EVENT_TEXT_DELTA => {
            let event: TextDeltaEvent = parse_params(params)?;
            validate_session_turn(&event.session_id, &event.turn_id)?;
            AgentEvent::TextDelta(event)
        }
        EVENT_TOOL_CALL => {
            let event: ToolCallEvent = parse_params(params)?;
            validate_session_turn(&event.session_id, &event.turn_id)?;
            if event.call_id.trim().is_empty() || event.name.trim().is_empty() {
                return Err(HarnessError::protocol(
                    "tool call must contain callId and name",
                ));
            }
            if !event.arguments.is_object() {
                return Err(HarnessError::protocol(
                    "tool call arguments must be an object",
                ));
            }
            if contains_connection_binding(&event.arguments) {
                return Err(HarnessError::new(
                    ERR_POLICY_DENIED,
                    "tool call arguments must not contain a connection binding",
                ));
            }
            AgentEvent::ToolCall(event)
        }
        EVENT_TOOL_RESULT_CHUNK => {
            let event: ToolResultChunkEvent = parse_params(params)?;
            validate_session_turn(&event.session_id, &event.turn_id)?;
            if event.call_id.trim().is_empty() {
                return Err(HarnessError::protocol(
                    "tool result chunk must contain callId",
                ));
            }
            AgentEvent::ToolResultChunk(event)
        }
        EVENT_TOOL_RESULT => {
            let event: ToolResultEvent = parse_params(params)?;
            validate_session_turn(&event.session_id, &event.turn_id)?;
            if event.call_id.trim().is_empty() {
                return Err(HarnessError::protocol("tool result must contain callId"));
            }
            AgentEvent::ToolResult(event)
        }
        EVENT_APPROVAL_REQUEST => {
            let event: ApprovalRequestEvent = parse_params(params)?;
            validate_session_turn(&event.session_id, &event.turn_id)?;
            if event.request_id.trim().is_empty() || event.tool_name.trim().is_empty() {
                return Err(HarnessError::protocol(
                    "approval request must contain requestId and toolName",
                ));
            }
            if !event.arguments.is_object() {
                return Err(HarnessError::protocol(
                    "approval arguments must be an object",
                ));
            }
            AgentEvent::ApprovalRequest(event)
        }
        EVENT_USAGE => {
            let event: UsageEvent = parse_params(params)?;
            if event.session_id.trim().is_empty() {
                return Err(HarnessError::protocol("usage event must contain sessionId"));
            }
            AgentEvent::Usage(event)
        }
        EVENT_DONE => {
            let event: DoneEvent = parse_params(params)?;
            validate_session_turn(&event.session_id, &event.turn_id)?;
            AgentEvent::Done(event)
        }
        EVENT_ERROR => {
            let event: ErrorEvent = parse_params(params)?;
            if event.session_id.trim().is_empty() || event.code.trim().is_empty() {
                return Err(HarnessError::protocol(
                    "error event must contain sessionId and code",
                ));
            }
            AgentEvent::Error(event)
        }
        _ => return Err(HarnessError::method_not_found(method)),
    };
    Ok(event)
}

fn parse_params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, HarnessError> {
    serde_json::from_value(params)
        .map_err(|e| HarnessError::protocol(format!("invalid event params: {e}")))
}

fn validate_session_turn(session_id: &str, turn_id: &str) -> Result<(), HarnessError> {
    if session_id.trim().is_empty() || turn_id.trim().is_empty() {
        return Err(HarnessError::protocol(
            "event must contain sessionId and turnId",
        ));
    }
    Ok(())
}

fn contains_connection_binding(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, value)| {
            let normalized: String = key
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .flat_map(|c| c.to_lowercase())
                .collect();
            normalized == "connectionid" || contains_connection_binding(value)
        }),
        Value::Array(items) => items.iter().any(contains_connection_binding),
        _ => false,
    }
}

/// 按 `callId` 将 `event/tool_result_chunk` 重排、去重并顺序拼接。
#[derive(Debug, Default)]
pub struct ToolResultAccumulator {
    next_seq: HashMap<String, u64>,
    pending: HashMap<String, BTreeMap<u64, String>>,
    ordered: HashMap<String, String>,
}

impl ToolResultAccumulator {
    /// 返回本次调用后已可按序交付的新分片；重复或乱序分片不会重复输出。
    pub fn push_chunk(&mut self, call_id: &str, seq: u64, chunk: &str) -> Vec<(u64, String)> {
        let next = *self.next_seq.entry(call_id.to_string()).or_insert(0);
        if seq < next {
            return Vec::new();
        }
        let pending = self.pending.entry(call_id.to_string()).or_default();
        pending.entry(seq).or_insert_with(|| chunk.to_string());

        let mut ready = Vec::new();
        let mut cursor = next;
        loop {
            let value = {
                let Some(pending) = self.pending.get_mut(call_id) else {
                    break;
                };
                pending.remove(&cursor)
            };
            let Some(value) = value else {
                break;
            };
            self.ordered
                .entry(call_id.to_string())
                .or_default()
                .push_str(&value);
            ready.push((cursor, value));
            cursor += 1;
        }
        self.next_seq.insert(call_id.to_string(), cursor);
        ready
    }

    pub fn take_output(&mut self, call_id: &str) -> String {
        self.next_seq.remove(call_id);
        self.pending.remove(call_id);
        self.ordered.remove(call_id).unwrap_or_default()
    }

    pub fn discard(&mut self, call_id: &str) {
        self.next_seq.remove(call_id);
        self.pending.remove(call_id);
        self.ordered.remove(call_id);
    }

    pub fn clear(&mut self) {
        self.next_seq.clear();
        self.pending.clear();
        self.ordered.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initializes_and_validates_protocol_version() {
        let params = InitializeParams {
            protocol: PROTOCOL_V1.into(),
            client: ClientInfo {
                name: "termix".into(),
                version: "1.0.29".into(),
            },
            session_id: "s1".into(),
            workspace_dir: "/tmp/termix-agent".into(),
            locale: "zh-CN".into(),
            capabilities: HarnessCapabilities::host_default(),
            mcp: None,
            harness: None,
        };
        let message = request_envelope("init-1", METHOD_INITIALIZE, params).unwrap();
        assert_eq!(message["method"], METHOD_INITIALIZE);
        assert_eq!(message["params"]["protocol"], PROTOCOL_V1);

        let result = InitializeResult {
            protocol: PROTOCOL_V1.into(),
            plugin: PluginIdentity {
                id: "opencode".into(),
                version: "1.0.0".into(),
            },
            harness: HarnessIdentity {
                name: "opencode".into(),
                version: "2.6.0".into(),
                path: "/opt/opencode".into(),
            },
            capabilities: HarnessCapabilities::host_default(),
            model: None,
        };
        result.validate().unwrap();

        let mut wrong = result;
        wrong.protocol = "termix-harness-v2".into();
        assert_eq!(
            wrong.validate_protocol().unwrap_err().code,
            ERR_UNSUPPORTED_PROTOCOL
        );
    }

    #[test]
    fn initialize_roundtrips_optional_harness_and_mcp_fields() {
        let params = InitializeParams {
            protocol: PROTOCOL_V1.into(),
            client: ClientInfo {
                name: "termix".into(),
                version: "1.0.29".into(),
            },
            session_id: "s1".into(),
            workspace_dir: "/tmp/termix agent".into(),
            locale: "zh-CN".into(),
            capabilities: HarnessCapabilities::host_default(),
            mcp: Some(McpServerConnection {
                server_name: "termix".into(),
                url: "http://127.0.0.1:4567/mcp".into(),
                token: "secret-token".into(),
            }),
            harness: Some(HarnessRuntimeSelection {
                name: "opencode".into(),
                path: "/opt/OpenCode/opencode".into(),
                version: Some("2.6.0".into()),
            }),
        };
        let value = serde_json::to_value(&params).unwrap();
        assert_eq!(value["mcp"]["serverName"], "termix");
        assert_eq!(value["mcp"]["url"], "http://127.0.0.1:4567/mcp");
        assert_eq!(value["harness"]["path"], "/opt/OpenCode/opencode");
        let decoded: InitializeParams = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, params);

        let minimal = InitializeParams {
            mcp: None,
            harness: None,
            ..params
        };
        let value = serde_json::to_value(&minimal).unwrap();
        assert!(value.get("mcp").is_none());
        assert!(value.get("harness").is_none());
    }

    #[test]
    fn parses_response_request_and_notification() {
        let response = parse_incoming_value(json!({
            "jsonrpc": "2.0",
            "id": "turn-1",
            "result": { "accepted": true }
        }))
        .unwrap();
        assert!(matches!(
            response,
            IncomingRpc::Response {
                id: RpcId::String(_),
                result: Ok(_)
            }
        ));

        let notification = parse_incoming_record(
            br#"{"jsonrpc":"2.0","method":"event/text_delta","params":{"sessionId":"s1","turnId":"t1","text":"hi"}}"#,
        )
        .unwrap();
        match notification {
            IncomingRpc::Notification { method, params } => {
                let event = parse_agent_event(&method, params).unwrap();
                assert_eq!(event.method(), EVENT_TEXT_DELTA);
                assert_eq!(event.session_id(), "s1");
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }

    #[test]
    fn parses_tool_call_and_rejects_connection_binding() {
        let event = parse_agent_event(
            EVENT_TOOL_CALL,
            json!({
                "sessionId": "s1",
                "turnId": "t1",
                "callId": "c1",
                "name": "termix__get_metrics",
                "arguments": {}
            }),
        )
        .unwrap();
        assert!(matches!(event, AgentEvent::ToolCall(_)));

        let denied = parse_agent_event(
            EVENT_TOOL_CALL,
            json!({
                "sessionId": "s1",
                "turnId": "t1",
                "callId": "c1",
                "name": "termix__get_metrics",
                "arguments": { "nested": { "connection_id": "secret" } }
            }),
        )
        .unwrap_err();
        assert_eq!(denied.code, ERR_POLICY_DENIED);
    }

    #[test]
    fn serializes_frontend_events_with_snake_type_and_camel_fields() {
        let event = AgentEvent::TextDelta(TextDeltaEvent {
            session_id: "s1".into(),
            turn_id: "t1".into(),
            text: "hello".into(),
        });
        let value = serde_json::to_value(event).unwrap();
        assert_eq!(value["type"], "text_delta");
        assert_eq!(value["sessionId"], "s1");
        assert_eq!(value["turnId"], "t1");
        assert_eq!(value["text"], "hello");
    }

    #[test]
    fn tool_result_chunks_are_reordered_and_deduplicated() {
        let mut acc = ToolResultAccumulator::default();
        assert!(acc.push_chunk("c1", 1, "B").is_empty());
        assert!(acc.push_chunk("c1", 1, "B-duplicate").is_empty());
        let ready = acc.push_chunk("c1", 0, "A");
        assert_eq!(ready, vec![(0, "A".to_string()), (1, "B".to_string())]);
        assert!(acc.push_chunk("c1", 0, "A-duplicate").is_empty());
        assert_eq!(acc.push_chunk("c1", 2, "C"), vec![(2, "C".to_string())]);
        assert_eq!(acc.take_output("c1"), "ABC");
    }

    #[test]
    fn encodes_and_decodes_records_with_size_limit() {
        let value = json!({ "ok": true });
        let record = encode_record(&value).unwrap();
        assert_eq!(decode_record(&record).unwrap(), value);

        let too_large = json!({ "text": "x".repeat(MAX_RECORD_BYTES) });
        let error = encode_record(&too_large).unwrap_err();
        assert_eq!(error.code, ERR_PROTOCOL_ERROR);

        let malformed = decode_record(b"{not-json}\n").unwrap_err();
        assert_eq!(malformed.code, ERR_PROTOCOL_ERROR);
    }

    #[test]
    fn parses_done_and_error_events() {
        let done = parse_agent_event(
            EVENT_DONE,
            json!({
                "sessionId": "s1",
                "turnId": "t1",
                "status": "completed",
                "finishReason": "stop"
            }),
        )
        .unwrap();
        match done {
            AgentEvent::Done(event) => {
                assert_eq!(event.status, DoneStatus::Completed);
                assert_eq!(event.finish_reason.as_deref(), Some("stop"));
            }
            other => panic!("unexpected event: {other:?}"),
        }

        let error = parse_agent_event(
            EVENT_ERROR,
            json!({
                "sessionId": "s1",
                "turnId": "t1",
                "code": "AUTH_REQUIRED",
                "message": "login first",
                "retryable": false
            }),
        )
        .unwrap();
        assert!(matches!(error, AgentEvent::Error(_)));
    }

    #[test]
    fn parses_and_serializes_approval_request_event() {
        let event = parse_agent_event(
            EVENT_APPROVAL_REQUEST,
            json!({
                "sessionId": "s1",
                "turnId": "t1",
                "requestId": "req-1",
                "toolName": "restart_service",
                "arguments": {"unit": "nginx.service"},
                "risk": "write",
                "summary": "restart nginx"
            }),
        )
        .unwrap();
        match &event {
            AgentEvent::ApprovalRequest(request) => {
                assert_eq!(request.request_id, "req-1");
                assert_eq!(request.tool_name, "restart_service");
                assert_eq!(request.arguments["unit"], "nginx.service");
                assert_eq!(request.risk, "write");
                assert_eq!(request.summary, "restart nginx");
            }
            other => panic!("unexpected event: {other:?}"),
        }
        let serialized = serde_json::to_value(event).unwrap();
        assert_eq!(serialized["type"], "approval_request");
        assert_eq!(serialized["requestId"], "req-1");
        assert_eq!(serialized["toolName"], "restart_service");
    }

    #[test]
    fn rejects_malformed_and_unknown_protocol_records() {
        let malformed = parse_incoming_record(b"{not json}\n").unwrap_err();
        assert_eq!(malformed.code, ERR_PROTOCOL_ERROR);

        let wrong_version = parse_incoming_value(json!({
            "jsonrpc": "1.0",
            "id": "x",
            "result": {}
        }))
        .unwrap_err();
        assert_eq!(wrong_version.code, ERR_PROTOCOL_ERROR);

        let unknown = parse_agent_event("event/unknown", json!({})).unwrap_err();
        assert_eq!(unknown.code, ERR_METHOD_NOT_FOUND);

        let invalid_params = parse_agent_event(
            EVENT_TOOL_RESULT_CHUNK,
            json!({ "sessionId": "s1", "turnId": "t1", "seq": 0, "chunk": "x" }),
        )
        .unwrap_err();
        assert_eq!(invalid_params.code, ERR_PROTOCOL_ERROR);
    }
}

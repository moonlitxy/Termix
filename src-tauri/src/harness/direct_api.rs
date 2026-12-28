//! Built-in direct API harness provider (OpenAI-compatible Chat Completions
//! and Anthropic Messages) with optional local MCP bridge tool calls.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use reqwest::Url;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use super::protocol::{
    AgentEvent, DoneEvent, DoneStatus, ErrorEvent, HarnessError, McpServerConnection,
    PromptMessage, PromptParams, PromptResult, PromptRole, TextDeltaEvent, ToolCallEvent,
    ToolResultEvent, ToolResultStatus, UsageEvent, ERR_HARNESS_UNAVAILABLE, ERR_PROTOCOL_ERROR,
};
use super::{AgentMode, DirectApiSettingsInput, DirectApiSettingsView, HarnessModelOption};
use crate::db::Db;

pub const DIRECT_API_HARNESS_ID: &str = "direct-api";

const SETTING_PROTOCOL: &str = "direct_api_protocol";
const SETTING_BASE_URL: &str = "direct_api_base_url";
const SETTING_MODEL: &str = "direct_api_model";
const SETTING_MODELS: &str = "direct_api_models";
const SETTING_API_KEY: &str = "direct_api_key";
const MAX_TOOL_ROUNDS: usize = 12;
const MAX_MODELS: usize = 50;
const MAX_FETCHED_MODELS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectApiConfig {
    pub protocol: String,
    pub base_url: String,
    pub model: String,
    pub models: Vec<String>,
    pub api_key: String,
    pub reasoning_effort: Option<String>,
}

impl DirectApiConfig {
    pub fn model_options(&self) -> Vec<HarnessModelOption> {
        normalize_models(&self.model, &self.models)
            .into_iter()
            .map(|id| HarnessModelOption {
                name: id.clone(),
                id,
                context_window: None,
            })
            .collect()
    }
}

pub fn mask_api_key(key: &str) -> String {
    let key = key.trim();
    if key.is_empty() {
        return String::new();
    }
    if key.len() > 8 {
        let prefix: String = key.chars().take(3).collect();
        let suffix: String = key
            .chars()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("{prefix}…{suffix}")
    } else {
        "••••".into()
    }
}

pub fn normalize_models(model: &str, extra: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let push = |value: &str, out: &mut Vec<String>| {
        let trimmed = value.trim();
        if !trimmed.is_empty() && trimmed.len() <= 200 && !out.iter().any(|v| v == trimmed) {
            out.push(trimmed.to_string());
        }
    };
    push(model, &mut out);
    for item in extra {
        for part in item.split([',', '\n', '\r']) {
            if out.len() >= MAX_MODELS {
                break;
            }
            push(part, &mut out);
        }
    }
    out.truncate(MAX_MODELS);
    out
}

fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost")
        || host == "127.0.0.1"
        || host == "::1"
        || host == "0.0.0.0"
}

pub fn validate_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err("API Base URL 不能包含空白或控制字符".into());
    }
    let url = Url::parse(trimmed).map_err(|e| format!("API Base URL 无效：{e}"))?;
    let scheme = url.scheme();
    if scheme != "https" && scheme != "http" {
        return Err("API Base URL 仅支持 http/https".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("API Base URL 不能包含用户名或密码".into());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("API Base URL 不能包含查询参数或片段".into());
    }
    let Some(host) = url.host_str() else {
        return Err("API Base URL 缺少主机名".into());
    };
    if scheme == "http" && !is_loopback_host(host) {
        return Err("非本机 API 必须使用 https".into());
    }
    Ok(trimmed.trim_end_matches('/').to_string())
}

pub fn is_configured(config: &DirectApiConfig) -> bool {
    if config.base_url.trim().is_empty() || config.model.trim().is_empty() {
        return false;
    }
    if !config.api_key.trim().is_empty() {
        return true;
    }
    Url::parse(&config.base_url)
        .ok()
        .and_then(|url| url.host_str().map(is_loopback_host))
        .unwrap_or(false)
}

pub fn load_raw_config(db: &Db) -> DirectApiConfig {
    let protocol = db
        .get_setting(SETTING_PROTOCOL)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "openai".into());
    let base_url = db.get_setting(SETTING_BASE_URL).unwrap_or_default();
    let model = db.get_setting(SETTING_MODEL).unwrap_or_default();
    let models = db
        .get_setting(SETTING_MODELS)
        .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
        .unwrap_or_default();
    let api_key = db.get_setting(SETTING_API_KEY).unwrap_or_default();
    DirectApiConfig {
        protocol,
        base_url,
        model,
        models,
        api_key,
        reasoning_effort: None,
    }
}

pub fn settings_view(db: &Db) -> DirectApiSettingsView {
    let raw = load_raw_config(db);
    let has_api_key = !raw.api_key.trim().is_empty();
    let models = normalize_models(&raw.model, &raw.models);
    let configured = is_configured(&raw);
    DirectApiSettingsView {
        protocol: if raw.protocol == "anthropic" {
            "anthropic".into()
        } else {
            "openai".into()
        },
        base_url: raw.base_url,
        model: raw.model,
        models,
        has_api_key,
        api_key_hint: mask_api_key(&raw.api_key),
        configured,
    }
}

pub fn save_settings(db: &Db, input: DirectApiSettingsInput) -> Result<(), String> {
    let protocol = match input.protocol.trim().to_ascii_lowercase().as_str() {
        "anthropic" => "anthropic",
        "" | "openai" => "openai",
        other => return Err(format!("不支持的直接 API 协议：{other}")),
    };
    let base_url = validate_base_url(&input.base_url)?;
    let model = input.model.trim().to_string();
    if !base_url.is_empty() && model.is_empty() {
        return Err("请填写默认模型".into());
    }
    if model.len() > 200 {
        return Err("模型名称过长".into());
    }
    let models = normalize_models(&model, &input.models);
    let api_key_to_save = match input.api_key.as_deref().map(str::trim) {
        Some(key) if !key.is_empty() => {
            if key.len() > 4096 || key.chars().any(|ch| ch.is_control()) {
                return Err("API Key 格式无效".into());
            }
            Some(key.to_string())
        }
        _ => None,
    };
    db.set_setting(SETTING_PROTOCOL, protocol)?;
    db.set_setting(SETTING_BASE_URL, &base_url)?;
    db.set_setting(SETTING_MODEL, &model)?;
    db.set_setting(
        SETTING_MODELS,
        &serde_json::to_string(&models).unwrap_or_else(|_| "[]".into()),
    )?;
    if input.clear_api_key {
        db.remove_setting(SETTING_API_KEY)?;
    }
    if let Some(key) = api_key_to_save {
        db.set_setting(SETTING_API_KEY, &key)?;
    }
    Ok(())
}

pub fn load_config(db: &Db) -> Result<DirectApiConfig, String> {
    let config = load_raw_config(db);
    if !is_configured(&config) {
        return Err("直接 API 尚未配置：请在“设置 → Agent”填写 Base URL、模型和 API Key".into());
    }
    let protocol = if config.protocol == "anthropic" {
        "anthropic"
    } else {
        "openai"
    };
    Ok(DirectApiConfig {
        protocol: protocol.into(),
        base_url: validate_base_url(&config.base_url)?,
        model: config.model.trim().to_string(),
        models: normalize_models(&config.model, &config.models),
        api_key: config.api_key,
        reasoning_effort: config.reasoning_effort,
    })
}

fn openai_endpoint(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        return base.to_string();
    }
    match Url::parse(base) {
        Ok(url) if url.path() == "/" || url.path().is_empty() => {
            format!("{base}/v1/chat/completions")
        }
        _ => format!("{base}/chat/completions"),
    }
}

fn anthropic_endpoint(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/messages") {
        return base.to_string();
    }
    match Url::parse(base) {
        Ok(url) if url.path() == "/" || url.path().is_empty() => {
            format!("{base}/v1/messages")
        }
        _ => format!("{base}/messages"),
    }
}

fn models_endpoints(base_url: &str) -> Vec<String> {
    let mut base = base_url.trim().trim_end_matches('/').to_string();
    for suffix in ["/chat/completions", "/messages"] {
        if base.ends_with(suffix) {
            base.truncate(base.len() - suffix.len());
            break;
        }
    }
    let root_path = Url::parse(&base)
        .map(|url| url.path().is_empty() || url.path() == "/")
        .unwrap_or(false);
    let mut candidates = Vec::new();
    if root_path {
        candidates.push(format!("{base}/v1/models"));
    }
    candidates.push(format!("{base}/models"));
    candidates
}

fn parse_remote_models(value: &Value) -> Vec<HarnessModelOption> {
    let items = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.get("models").and_then(Value::as_array))
        .or_else(|| value.as_array());
    let Some(items) = items else {
        return Vec::new();
    };
    let mut out: Vec<HarnessModelOption> = Vec::new();
    for item in items {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty() && id.len() <= 200)
        else {
            continue;
        };
        if out.iter().any(|existing| existing.id == id) {
            continue;
        }
        let name = item
            .get("display_name")
            .or_else(|| item.get("displayName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(id);
        let context_window = [
            "context_window",
            "contextWindow",
            "context_length",
            "max_model_len",
            "max_context_length",
        ]
        .iter()
        .find_map(|key| item.get(*key).and_then(Value::as_u64))
        .filter(|limit| *limit > 0)
        .or_else(|| super::model_sources::context_window_from_id(id));
        out.push(HarnessModelOption {
            id: id.to_string(),
            name: name.to_string(),
            context_window,
        });
        if out.len() >= MAX_FETCHED_MODELS {
            break;
        }
    }
    out
}

fn merge_remote_models(
    remote: Vec<HarnessModelOption>,
    fallback: Vec<HarnessModelOption>,
) -> Vec<HarnessModelOption> {
    let mut merged = remote;
    for item in fallback {
        if merged.len() >= MAX_FETCHED_MODELS {
            break;
        }
        if !merged.iter().any(|existing| existing.id == item.id) {
            merged.push(item);
        }
    }
    merged
}

pub async fn fetch_models(db: &Db) -> Result<Vec<HarnessModelOption>, String> {
    let raw = load_raw_config(db);
    let fallback = raw.model_options();
    if raw.base_url.trim().is_empty() {
        return if fallback.is_empty() {
            Err("请先填写 API Base URL".into())
        } else {
            Ok(fallback)
        };
    }
    let base_url = validate_base_url(&raw.base_url)?;
    let protocol = if raw.protocol == "anthropic" {
        "anthropic"
    } else {
        "openai"
    };
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("初始化 API 客户端失败：{e}"))?;

    let mut last_error: Option<String> = None;
    for endpoint in models_endpoints(&base_url) {
        let mut request = client
            .get(&endpoint)
            .header("accept", "application/json");
        if protocol == "anthropic" {
            request = request
                .header("anthropic-version", "2023-06-01")
                .header("anthropic-dangerous-direct-browser-access", "true");
            if !raw.api_key.trim().is_empty() {
                request = request
                    .header("x-api-key", raw.api_key.trim())
                    .bearer_auth(raw.api_key.trim());
            }
        } else if !raw.api_key.trim().is_empty() {
            request = request.bearer_auth(raw.api_key.trim());
        }

        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                last_error = Some(format!(
                    "请求模型列表失败：{}",
                    sanitize_error(&error.to_string(), &raw.api_key)
                ));
                continue;
            }
        };
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            last_error = Some("模型列表接口不存在（HTTP 404）".into());
            continue;
        }
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            last_error = Some(format!(
                "获取模型列表返回 HTTP {status}: {}",
                sanitize_error(&body, &raw.api_key)
            ));
            if status.as_u16() == 401 || status.as_u16() == 403 {
                break;
            }
            continue;
        }
        let parsed = serde_json::from_str::<Value>(&body)
            .map(|value| parse_remote_models(&value))
            .unwrap_or_default();
        if !parsed.is_empty() {
            return Ok(merge_remote_models(parsed, fallback));
        }
        last_error = Some("接口未返回可用模型".into());
    }

    if !fallback.is_empty() {
        return Ok(fallback);
    }
    Err(last_error.unwrap_or_else(|| "未能获取模型列表".into()))
}

fn sanitize_error(text: &str, api_key: &str) -> String {
    let mut output = text.replace('\r', "").replace('\n', " ");
    if !api_key.trim().is_empty() {
        output = output.replace(api_key.trim(), "***");
    }
    if output.chars().count() > 500 {
        output = output.chars().take(500).collect::<String>() + "…";
    }
    output
}

/// Extract complete SSE `data:` payloads from a chunk buffer.
pub fn extract_sse_data(buffer: &mut String, chunk: &str) -> Vec<String> {
    buffer.push_str(chunk);
    let mut out = Vec::new();
    while let Some(index) = buffer.find('\n') {
        let mut line = buffer[..index].to_string();
        buffer.drain(..=index);
        if line.ends_with('\r') {
            line.pop();
        }
        let trimmed = line.trim();
        if let Some(data) = trimmed.strip_prefix("data:") {
            let data = data.trim();
            if !data.is_empty() {
                out.push(data.to_string());
            }
        }
    }
    out
}

#[derive(Debug, Clone, Default)]
struct ToolCallAccum {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Debug, Default)]
struct ParsedModelTurn {
    text: String,
    tool_calls: Vec<ToolCallAccum>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    finish_reason: Option<String>,
}

#[derive(Debug, Clone)]
struct ToolDef {
    name: String,
    description: String,
    schema: Value,
}

enum TurnError {
    Cancelled,
    Fatal(String),
}

struct ActiveTurn {
    turn_id: String,
    cancel: watch::Sender<bool>,
}

struct DirectApiInner {
    session_id: String,
    config: DirectApiConfig,
    mcp: Option<McpServerConnection>,
    client: reqwest::Client,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
    active: StdMutex<Option<ActiveTurn>>,
    closed: AtomicBool,
}

impl DirectApiInner {
    fn emit(&self, event: AgentEvent) {
        let _ = self.event_tx.send(event);
    }

    fn emit_text(&self, turn_id: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        self.emit(AgentEvent::TextDelta(TextDeltaEvent {
            session_id: self.session_id.clone(),
            turn_id: turn_id.to_string(),
            text: text.to_string(),
        }));
    }

    fn emit_usage(&self, turn_id: &str, input: Option<u64>, output: Option<u64>) {
        if input.is_none() && output.is_none() {
            return;
        }
        self.emit(AgentEvent::Usage(UsageEvent {
            session_id: self.session_id.clone(),
            turn_id: Some(turn_id.to_string()),
            input_tokens: input,
            output_tokens: output,
            duration_ms: None,
        }));
    }

    fn finish_turn(&self, turn_id: &str) {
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

pub struct DirectApiHost {
    inner: Arc<DirectApiInner>,
    event_rx: StdMutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
}

impl DirectApiHost {
    pub async fn start(
        session_id: String,
        config: DirectApiConfig,
        mcp: Option<McpServerConnection>,
    ) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| format!("初始化 API 客户端失败：{e}"))?;
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        Ok(Self {
            inner: Arc::new(DirectApiInner {
                session_id,
                config,
                mcp,
                client,
                event_tx,
                active: StdMutex::new(None),
                closed: AtomicBool::new(false),
            }),
            event_rx: StdMutex::new(Some(event_rx)),
        })
    }

    pub fn event_receiver(&self) -> Option<mpsc::UnboundedReceiver<AgentEvent>> {
        self.event_rx.lock().unwrap().take()
    }

    pub fn model(&self) -> String {
        self.inner.config.model.clone()
    }

    pub fn models(&self) -> Vec<HarnessModelOption> {
        self.inner.config.model_options()
    }

    pub async fn prompt(&self, params: PromptParams) -> Result<PromptResult, HarnessError> {
        if params.session_id != self.inner.session_id {
            return Err(HarnessError::invalid_params(
                "prompt sessionId does not match direct API session",
            ));
        }
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(HarnessError::new(
                ERR_HARNESS_UNAVAILABLE,
                "direct API session is closed",
            ));
        }
        let turn_id = params.turn_id.clone();
        let mut active = self.inner.active.lock().unwrap();
        if active.is_some() {
            return Err(HarnessError::protocol(
                "a direct API turn is already running",
            ));
        }
        let (cancel_tx, cancel_rx) = watch::channel(false);
        *active = Some(ActiveTurn {
            turn_id: turn_id.clone(),
            cancel: cancel_tx,
        });
        drop(active);

        let session_id = params.session_id.clone();
        let inner = self.inner.clone();
        let task_turn_id = turn_id.clone();
        tokio::spawn(async move {
            let status = run_turn(inner.clone(), &params, cancel_rx).await;
            match status {
                Ok((status, finish_reason)) => {
                    inner.emit(AgentEvent::Done(DoneEvent {
                        session_id: inner.session_id.clone(),
                        turn_id: task_turn_id.clone(),
                        status,
                        finish_reason,
                    }));
                }
                Err(TurnError::Cancelled) => {
                    inner.emit(AgentEvent::Done(DoneEvent {
                        session_id: inner.session_id.clone(),
                        turn_id: task_turn_id.clone(),
                        status: DoneStatus::Cancelled,
                        finish_reason: Some("cancelled".into()),
                    }));
                }
                Err(TurnError::Fatal(message)) => {
                    inner.emit(AgentEvent::Error(ErrorEvent {
                        session_id: inner.session_id.clone(),
                        turn_id: Some(task_turn_id.clone()),
                        code: ERR_PROTOCOL_ERROR.into(),
                        message,
                        retryable: true,
                    }));
                    inner.emit(AgentEvent::Done(DoneEvent {
                        session_id: inner.session_id.clone(),
                        turn_id: task_turn_id.clone(),
                        status: DoneStatus::Error,
                        finish_reason: Some("error".into()),
                    }));
                }
            }
            inner.finish_turn(&task_turn_id);
        });

        Ok(PromptResult {
            session_id,
            turn_id,
            accepted: true,
        })
    }

    pub async fn cancel(&self, session_id: &str) -> Result<super::protocol::CancelResult, HarnessError> {
        if session_id != self.inner.session_id {
            return Ok(super::protocol::CancelResult { cancelled: false });
        }
        let active = self.inner.active.lock().unwrap();
        let Some(turn) = active.as_ref() else {
            return Ok(super::protocol::CancelResult { cancelled: false });
        };
        let _ = turn.cancel.send(true);
        Ok(super::protocol::CancelResult { cancelled: true })
    }

    pub async fn close_session(
        &self,
        session_id: &str,
    ) -> Result<super::protocol::CloseResult, HarnessError> {
        if session_id != self.inner.session_id {
            return Ok(super::protocol::CloseResult { closed: false });
        }
        self.shutdown().await?;
        Ok(super::protocol::CloseResult { closed: true })
    }

    pub async fn shutdown(&self) -> Result<(), HarnessError> {
        self.inner.closed.store(true, Ordering::SeqCst);
        if let Some(turn) = self.inner.active.lock().unwrap().as_ref() {
            let _ = turn.cancel.send(true);
        }
        Ok(())
    }
}

async fn run_turn(
    inner: Arc<DirectApiInner>,
    params: &PromptParams,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<(DoneStatus, Option<String>), TurnError> {
    let turn_id = &params.turn_id;
    let tools = if params.mode == AgentMode::Agent {
        if let Some(mcp) = inner.mcp.as_ref() {
            match mcp_list_tools(&inner.client, mcp).await {
                Ok(tools) => tools,
                Err(error) => {
                    inner.emit(AgentEvent::Error(ErrorEvent {
                        session_id: inner.session_id.clone(),
                        turn_id: Some(turn_id.clone()),
                        code: "MCP_BRIDGE_ERROR".into(),
                        message: format!("读取 MCP 工具失败：{error}"),
                        retryable: false,
                    }));
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let protocol = inner.config.protocol.as_str();
    let mut messages: Vec<Value> = params
        .messages
        .iter()
        .map(prompt_message_to_value)
        .collect();

    for _round in 0..MAX_TOOL_ROUNDS {
        if *cancel_rx.borrow() {
            return Err(TurnError::Cancelled);
        }
        let parsed = if protocol == "anthropic" {
            call_anthropic_stream(
                &inner,
                turn_id,
                &messages,
                &tools,
                &mut cancel_rx,
            )
            .await?
        } else {
            call_openai_stream(
                &inner,
                turn_id,
                &messages,
                &tools,
                &mut cancel_rx,
            )
            .await?
        };
        inner.emit_usage(turn_id, parsed.input_tokens, parsed.output_tokens);
        if parsed.tool_calls.is_empty() {
            return Ok((
                DoneStatus::Completed,
                parsed.finish_reason.or(Some("stop".into())),
            ));
        }
        if *cancel_rx.borrow() {
            return Err(TurnError::Cancelled);
        }
        let mut results = Vec::new();
        for (index, call) in parsed.tool_calls.iter().enumerate() {
            let call_id = if call.id.trim().is_empty() {
                format!("call-{}-{index}", params.turn_id)
            } else {
                call.id.clone()
            };
            let arguments = serde_json::from_str::<Value>(&call.arguments)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            inner.emit(AgentEvent::ToolCall(ToolCallEvent {
                session_id: inner.session_id.clone(),
                turn_id: turn_id.clone(),
                call_id: call_id.clone(),
                name: call.name.clone(),
                arguments: arguments.clone(),
            }));
            let (status, output) = if let Some(mcp) = inner.mcp.as_ref() {
                match mcp_call_tool(&inner.client, mcp, &call.name, &arguments).await {
                    Ok(text) => (ToolResultStatus::Ok, text),
                    Err(error) => (
                        ToolResultStatus::Error,
                        format!("工具调用失败：{error}"),
                    ),
                }
            } else {
                (
                    ToolResultStatus::Error,
                    "MCP bridge is not available".into(),
                )
            };
            inner.emit(AgentEvent::ToolResult(ToolResultEvent {
                session_id: inner.session_id.clone(),
                turn_id: turn_id.clone(),
                call_id: call_id.clone(),
                status,
                output: Some(output.clone()),
                truncated: false,
                duration_ms: None,
            }));
            results.push((call_id, call, output, status));
        }
        if protocol == "anthropic" {
            let mut assistant_content = Vec::new();
            if !parsed.text.is_empty() {
                assistant_content.push(json!({ "type": "text", "text": parsed.text }));
            }
            for (index, (_, call, _, _)) in results.iter().enumerate() {
                let id = results
                    .get(index)
                    .map(|(id, _, _, _)| id.clone())
                    .unwrap_or_default();
                let arguments = serde_json::from_str::<Value>(&call.arguments)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                assistant_content.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": call.name,
                    "input": arguments,
                }));
            }
            messages.push(json!({ "role": "assistant", "content": assistant_content }));
            let tool_results: Vec<Value> = results
                .iter()
                .map(|(id, _, output, status)| {
                    json!({
                        "type": "tool_result",
                        "tool_use_id": id,
                        "content": output,
                        "is_error": *status == ToolResultStatus::Error,
                    })
                })
                .collect();
            messages.push(json!({ "role": "user", "content": tool_results }));
        } else {
            let tool_calls: Vec<Value> = results
                .iter()
                .map(|(id, call, _, _)| {
                    let arguments = serde_json::from_str::<Value>(&call.arguments)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({}));
                    json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": call.name,
                            "arguments": serde_json::to_string(&arguments).unwrap_or_else(|_| "{}".into()),
                        }
                    })
                })
                .collect();
            messages.push(json!({
                "role": "assistant",
                "content": if parsed.text.is_empty() { Value::Null } else { json!(parsed.text) },
                "tool_calls": tool_calls,
            }));
            for (id, _, output, _) in results.iter() {
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "content": output,
                }));
            }
        }
    }
    Err(TurnError::Fatal(format!(
        "工具调用超过 {MAX_TOOL_ROUNDS} 轮仍未得到最终回答"
    )))
}

fn prompt_message_to_value(message: &PromptMessage) -> Value {
    json!({
        "role": match message.role {
            PromptRole::User => "user",
            PromptRole::Assistant => "assistant",
            PromptRole::System => "system",
        },
        "content": message.content,
    })
}

async fn call_openai_stream(
    inner: &DirectApiInner,
    turn_id: &str,
    messages: &[Value],
    tools: &[ToolDef],
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<ParsedModelTurn, TurnError> {
    let endpoint = openai_endpoint(&inner.config.base_url);
    let mut body = json!({
        "model": inner.config.model,
        "messages": messages,
        "stream": true,
    });
    if let Some(effort) = inner.config.reasoning_effort.as_deref() {
        body["reasoning_effort"] = json!(effort);
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools
            .iter()
            .map(|tool| json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.schema,
                }
            }))
            .collect::<Vec<_>>());
    }
    let mut request = inner
        .client
        .post(&endpoint)
        .header("content-type", "application/json")
        .header("accept", "text/event-stream");
    if !inner.config.api_key.trim().is_empty() {
        request = request.bearer_auth(&inner.config.api_key);
    }
    let response = tokio::select! {
        changed = cancel_rx.changed() => {
            let _ = changed;
            return Err(TurnError::Cancelled);
        }
        sent = request.json(&body).send() => sent.map_err(|e| {
            TurnError::Fatal(format!("请求 OpenAI 兼容 API 失败：{}", sanitize_error(&e.to_string(), &inner.config.api_key)))
        })?,
    };
    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(TurnError::Fatal(format!(
            "API 返回 HTTP {status}: {}",
            sanitize_error(&text, &inner.config.api_key)
        )));
    }
    let mut response = response;
    let mut buffer = String::new();
    let mut parsed = ParsedModelTurn::default();
    let mut tool_map: BTreeMap<usize, ToolCallAccum> = BTreeMap::new();
    loop {
        let chunk = tokio::select! {
            changed = cancel_rx.changed() => {
                let _ = changed;
                return Err(TurnError::Cancelled);
            }
            next = response.chunk() => next.map_err(|e| TurnError::Fatal(format!("读取 API 流失败：{}", sanitize_error(&e.to_string(), &inner.config.api_key))))?,
        };
        let Some(bytes) = chunk else { break; };
        let text = String::from_utf8_lossy(&bytes);
        for data in extract_sse_data(&mut buffer, &text) {
            if data == "[DONE]" {
                break;
            }
            let Ok(value) = serde_json::from_str::<Value>(&data) else {
                continue;
            };
            if let Some(error) = value.get("error") {
                return Err(TurnError::Fatal(format!(
                    "API 流错误：{}",
                    sanitize_error(&error.to_string(), &inner.config.api_key)
                )));
            }
            if let Some(usage) = value.get("usage").filter(|v| v.is_object()) {
                parsed.input_tokens = usage
                    .get("prompt_tokens")
                    .and_then(Value::as_u64)
                    .or(parsed.input_tokens);
                parsed.output_tokens = usage
                    .get("completion_tokens")
                    .and_then(Value::as_u64)
                    .or(parsed.output_tokens);
            }
            let Some(choice) = value
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|list| list.first())
            else {
                continue;
            };
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                parsed.finish_reason = Some(reason.to_string());
            }
            let Some(delta) = choice.get("delta") else {
                continue;
            };
            if let Some(content) = delta.get("content").and_then(Value::as_str) {
                if !content.is_empty() {
                    parsed.text.push_str(content);
                    inner.emit_text(turn_id, content);
                }
            }
            if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for tool_call in tool_calls {
                    let index = tool_call
                        .get("index")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize;
                    let entry = tool_map.entry(index).or_default();
                    if let Some(id) = tool_call.get("id").and_then(Value::as_str) {
                        if !id.is_empty() {
                            entry.id = id.to_string();
                        }
                    }
                    if let Some(function) = tool_call.get("function") {
                        if let Some(name) = function.get("name").and_then(Value::as_str) {
                            if !name.is_empty() && entry.name.is_empty() {
                                entry.name = name.to_string();
                            }
                        }
                        if let Some(arguments) = function.get("arguments").and_then(Value::as_str) {
                            entry.arguments.push_str(arguments);
                        }
                    }
                }
            }
        }
    }
    parsed.tool_calls = tool_map.into_values().collect();
    Ok(parsed)
}

async fn call_anthropic_stream(
    inner: &DirectApiInner,
    turn_id: &str,
    messages: &[Value],
    tools: &[ToolDef],
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<ParsedModelTurn, TurnError> {
    let endpoint = anthropic_endpoint(&inner.config.base_url);
    let (api_messages, system) = anthropic_messages(messages);
    let mut body = json!({
        "model": inner.config.model,
        "max_tokens": 4096,
        "messages": api_messages,
        "stream": true,
    });
    if let Some(effort) = inner.config.reasoning_effort.as_deref() {
        let budget_tokens = match effort {
            "low" => 1024,
            "high" => 8192,
            "xhigh" => 12_000,
            "max" => 16_000,
            _ => 4096,
        };
        body["max_tokens"] = json!(budget_tokens + 2048);
        body["thinking"] = json!({
            "type": "enabled",
            "budget_tokens": budget_tokens,
        });
    }
    if let Some(system) = system {
        body["system"] = json!(system);
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools
            .iter()
            .map(|tool| json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.schema,
            }))
            .collect::<Vec<_>>());
    }
    let mut request = inner
        .client
        .post(&endpoint)
        .header("content-type", "application/json")
        .header("accept", "text/event-stream")
        .header("anthropic-version", "2023-06-01");
    if !inner.config.api_key.trim().is_empty() {
        request = request.header("x-api-key", &inner.config.api_key);
    }
    let response = tokio::select! {
        changed = cancel_rx.changed() => {
            let _ = changed;
            return Err(TurnError::Cancelled);
        }
        sent = request.json(&body).send() => sent.map_err(|e| {
            TurnError::Fatal(format!("请求 Anthropic API 失败：{}", sanitize_error(&e.to_string(), &inner.config.api_key)))
        })?,
    };
    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(TurnError::Fatal(format!(
            "API 返回 HTTP {status}: {}",
            sanitize_error(&text, &inner.config.api_key)
        )));
    }
    let mut response = response;
    let mut buffer = String::new();
    let mut parsed = ParsedModelTurn::default();
    let mut tool_map: BTreeMap<usize, ToolCallAccum> = BTreeMap::new();
    loop {
        let chunk = tokio::select! {
            changed = cancel_rx.changed() => {
                let _ = changed;
                return Err(TurnError::Cancelled);
            }
            next = response.chunk() => next.map_err(|e| TurnError::Fatal(format!("读取 API 流失败：{}", sanitize_error(&e.to_string(), &inner.config.api_key))))?,
        };
        let Some(bytes) = chunk else { break; };
        let text = String::from_utf8_lossy(&bytes);
        for data in extract_sse_data(&mut buffer, &text) {
            if data == "[DONE]" {
                break;
            }
            let Ok(value) = serde_json::from_str::<Value>(&data) else {
                continue;
            };
            let event_type = value.get("type").and_then(Value::as_str).unwrap_or("");
            match event_type {
                "error" => {
                    return Err(TurnError::Fatal(format!(
                        "Anthropic 流错误：{}",
                        sanitize_error(&value.to_string(), &inner.config.api_key)
                    )));
                }
                "message_start" => {
                    let usage = value
                        .get("message")
                        .and_then(|message| message.get("usage"));
                    parsed.input_tokens = usage
                        .and_then(|usage| usage.get("input_tokens"))
                        .and_then(Value::as_u64)
                        .or(parsed.input_tokens);
                    parsed.output_tokens = usage
                        .and_then(|usage| usage.get("output_tokens"))
                        .and_then(Value::as_u64)
                        .or(parsed.output_tokens);
                }
                "content_block_start" => {
                    let index = value
                        .get("index")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize;
                    if let Some(block) = value.get("content_block") {
                        match block.get("type").and_then(Value::as_str).unwrap_or("") {
                            "text" => {
                                if let Some(text) = block.get("text").and_then(Value::as_str) {
                                    if !text.is_empty() {
                                        parsed.text.push_str(text);
                                        inner.emit_text(turn_id, text);
                                    }
                                }
                            }
                            "tool_use" => {
                                let entry = tool_map.entry(index).or_default();
                                if let Some(id) = block.get("id").and_then(Value::as_str) {
                                    entry.id = id.to_string();
                                }
                                if let Some(name) = block.get("name").and_then(Value::as_str) {
                                    entry.name = name.to_string();
                                }
                                if let Some(input) = block.get("input") {
                                    if input.is_object()
                                        && input.as_object().is_some_and(|obj| !obj.is_empty())
                                    {
                                        entry.arguments =
                                            serde_json::to_string(input).unwrap_or_default();
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "content_block_delta" => {
                    let index = value
                        .get("index")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize;
                    let delta = value.get("delta");
                    let delta_type = delta
                        .and_then(|delta| delta.get("type"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    match delta_type {
                        "text_delta" => {
                            if let Some(text) = delta
                                .and_then(|delta| delta.get("text"))
                                .and_then(Value::as_str)
                            {
                                if !text.is_empty() {
                                    parsed.text.push_str(text);
                                    inner.emit_text(turn_id, text);
                                }
                            }
                        }
                        "input_json_delta" => {
                            if let Some(partial) = delta
                                .and_then(|delta| delta.get("partial_json"))
                                .and_then(Value::as_str)
                            {
                                tool_map.entry(index).or_default().arguments.push_str(partial);
                            }
                        }
                        _ => {}
                    }
                }
                "message_delta" => {
                    if let Some(reason) = value
                        .get("delta")
                        .and_then(|delta| delta.get("stop_reason"))
                        .and_then(Value::as_str)
                    {
                        parsed.finish_reason = Some(reason.to_string());
                    }
                    if let Some(output) = value
                        .get("usage")
                        .and_then(|usage| usage.get("output_tokens"))
                        .and_then(Value::as_u64)
                    {
                        parsed.output_tokens = Some(output);
                    }
                }
                "message_stop" => {}
                _ => {}
            }
        }
    }
    parsed.tool_calls = tool_map
        .into_values()
        .filter(|call| !call.name.trim().is_empty())
        .collect();
    Ok(parsed)
}

fn anthropic_messages(messages: &[Value]) -> (Vec<Value>, Option<String>) {
    let mut system = Vec::new();
    let mut out: Vec<Value> = Vec::new();
    for message in messages {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user");
        let content = message.get("content").cloned().unwrap_or_else(|| json!(""));
        if role == "system" {
            if let Some(text) = content.as_str() {
                if !text.trim().is_empty() {
                    system.push(text.trim().to_string());
                }
            }
            continue;
        }
        let role = if role == "assistant" { "assistant" } else { "user" };
        if let Some(last) = out.last_mut() {
            if last.get("role").and_then(Value::as_str) == Some(role) {
                if let (Some(previous), Some(next)) = (
                    last.get("content").and_then(Value::as_str),
                    content.as_str(),
                ) {
                    last["content"] = json!(format!("{previous}\n\n{next}"));
                    continue;
                }
            }
        }
        out.push(json!({ "role": role, "content": content }));
    }
    let system = if system.is_empty() {
        None
    } else {
        Some(system.join("\n\n"))
    };
    (out, system)
}

async fn mcp_rpc(
    client: &reqwest::Client,
    mcp: &McpServerConnection,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let mut request = client
        .post(&mcp.url)
        .header("content-type", "application/json")
        .header("accept", "application/json");
    if !mcp.token.trim().is_empty() {
        request = request.bearer_auth(mcp.token.trim());
    }
    let response = request
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        }))
        .send()
        .await
        .map_err(|e| format!("MCP 请求失败：{e}"))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|e| format!("读取 MCP 响应失败：{e}"))?;
    if !status.is_success() {
        return Err(format!(
            "MCP HTTP {}：{}",
            status.as_u16(),
            sanitize_error(&text, "")
        ));
    }
    let value: Value =
        serde_json::from_str(&text).map_err(|e| format!("MCP 响应不是 JSON：{e}"))?;
    if let Some(error) = value.get("error") {
        return Err(sanitize_error(&error.to_string(), ""));
    }
    Ok(value.get("result").cloned().unwrap_or(Value::Null))
}

async fn mcp_list_tools(
    client: &reqwest::Client,
    mcp: &McpServerConnection,
) -> Result<Vec<ToolDef>, String> {
    let result = mcp_rpc(client, mcp, "tools/list", json!({})).await?;
    let mut tools = Vec::new();
    if let Some(list) = result.get("tools").and_then(Value::as_array) {
        for item in list {
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            tools.push(ToolDef {
                name: name.to_string(),
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                schema: item
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
            });
        }
    }
    Ok(tools)
}

async fn mcp_call_tool(
    client: &reqwest::Client,
    mcp: &McpServerConnection,
    name: &str,
    arguments: &Value,
) -> Result<String, String> {
    let result = mcp_rpc(
        client,
        mcp,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    )
    .await?;
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        let mut output = String::new();
        for item in content {
            if let Some(text) = item
                .get("text")
                .and_then(Value::as_str)
                .or_else(|| item.get("content").and_then(|c| c.get("text")).and_then(Value::as_str))
            {
                if !output.is_empty() {
                    output.push('\n');
                }
                output.push_str(text);
            }
        }
        if !output.is_empty() {
            return Ok(output);
        }
    }
    Ok(result.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn spawn_sse_server(body: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let count = stream.read(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..count]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.flush().await.unwrap();
        });
        format!("http://127.0.0.1:{port}")
    }

    #[tokio::test]
    async fn streams_openai_compatible_sse_text_and_usage() {
        let base_url = spawn_sse_server(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello \"}}]}\n\n\
             data: {\"choices\":[{\"delta\":{\"content\":\"world\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n\
             data: [DONE]\n\n",
        )
        .await;
        let host = DirectApiHost::start(
            "s1".into(),
            DirectApiConfig {
                protocol: "openai".into(),
                base_url,
                model: "test-model".into(),
                models: vec!["test-model".into()],
                api_key: "sk-test".into(),
                reasoning_effort: None,
            },
            None,
        )
        .await
        .unwrap();
        let mut events = host.event_receiver().unwrap();
        host.prompt(PromptParams {
            session_id: "s1".into(),
            turn_id: "t1".into(),
            mode: AgentMode::Ask,
            messages: vec![PromptMessage {
                role: PromptRole::User,
                content: "hi".into(),
            }],
        })
        .await
        .unwrap();
        let mut text = String::new();
        let mut usage = None;
        let mut completed = false;
        while let Some(event) = events.recv().await {
            match event {
                AgentEvent::TextDelta(delta) => text.push_str(&delta.text),
                AgentEvent::Usage(usage_event) => {
                    usage = Some((usage_event.input_tokens, usage_event.output_tokens));
                }
                AgentEvent::Done(done) => {
                    completed = done.status == DoneStatus::Completed;
                    break;
                }
                AgentEvent::Error(error) => panic!("unexpected error: {}", error.message),
                _ => {}
            }
        }
        assert_eq!(text, "hello world");
        assert_eq!(usage, Some((Some(3), Some(2))));
        assert!(completed);
    }

    #[tokio::test]
    async fn streams_anthropic_sse_text_and_usage() {
        let base_url = spawn_sse_server(
            "event: message_start\n\
             data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":4,\"output_tokens\":0}}}\n\n\
             event: content_block_delta\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"你好\"}}\n\n\
             event: message_delta\n\
             data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n\
             event: message_stop\n\
             data: {\"type\":\"message_stop\"}\n\n",
        )
        .await;
        let host = DirectApiHost::start(
            "s2".into(),
            DirectApiConfig {
                protocol: "anthropic".into(),
                base_url,
                model: "claude-test".into(),
                models: vec!["claude-test".into()],
                api_key: "sk-ant-test".into(),
                reasoning_effort: None,
            },
            None,
        )
        .await
        .unwrap();
        let mut events = host.event_receiver().unwrap();
        host.prompt(PromptParams {
            session_id: "s2".into(),
            turn_id: "t2".into(),
            mode: AgentMode::Ask,
            messages: vec![PromptMessage {
                role: PromptRole::User,
                content: "hi".into(),
            }],
        })
        .await
        .unwrap();
        let mut text = String::new();
        let mut usage = None;
        while let Some(event) = events.recv().await {
            match event {
                AgentEvent::TextDelta(delta) => text.push_str(&delta.text),
                AgentEvent::Usage(usage_event) => {
                    usage = Some((usage_event.input_tokens, usage_event.output_tokens));
                }
                AgentEvent::Done(done) => {
                    assert_eq!(done.status, DoneStatus::Completed);
                    break;
                }
                AgentEvent::Error(error) => panic!("unexpected error: {}", error.message),
                _ => {}
            }
        }
        assert_eq!(text, "你好");
        assert_eq!(usage, Some((Some(4), Some(2))));
    }

    #[test]
    fn endpoint_normalization() {
        assert_eq!(
            openai_endpoint("https://api.openai.com/v1"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            openai_endpoint("https://api.openai.com/v1/"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            openai_endpoint("https://api.openai.com"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            anthropic_endpoint("https://api.anthropic.com"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            anthropic_endpoint("https://api.anthropic.com/v1"),
            "https://api.anthropic.com/v1/messages"
        );
    }

    #[test]
    fn models_endpoints_handle_root_v1_and_trailing_slash() {
        assert_eq!(
            models_endpoints("https://api.openai.com"),
            vec![
                "https://api.openai.com/v1/models".to_string(),
                "https://api.openai.com/models".to_string(),
            ]
        );
        assert_eq!(
            models_endpoints("https://api.openai.com/"),
            vec![
                "https://api.openai.com/v1/models".to_string(),
                "https://api.openai.com/models".to_string(),
            ]
        );
        assert_eq!(
            models_endpoints("https://api.openai.com/v1/"),
            vec!["https://api.openai.com/v1/models".to_string()]
        );
        assert_eq!(
            models_endpoints("https://api.anthropic.com/v1"),
            vec!["https://api.anthropic.com/v1/models".to_string()]
        );
        assert_eq!(
            models_endpoints("https://api.openai.com/v1/chat/completions"),
            vec!["https://api.openai.com/v1/models".to_string()]
        );
    }

    #[test]
    fn remote_model_parsing_supports_openai_and_anthropic_shapes() {
        let openai = parse_remote_models(&json!({
            "object": "list",
            "data": [
                { "id": "gpt-5", "object": "model", "context_length": 128000 },
                { "id": "gpt-5-mini" },
                { "id": "gpt-5" },
                { "id": "" }
            ]
        }));
        assert_eq!(
            openai,
            vec![
                HarnessModelOption {
                    id: "gpt-5".into(),
                    name: "gpt-5".into(),
                    context_window: Some(128_000),
                },
                HarnessModelOption {
                    id: "gpt-5-mini".into(),
                    name: "gpt-5-mini".into(),
                    context_window: None,
                },
            ]
        );
        let anthropic = parse_remote_models(&json!({
            "data": [
                { "type": "model", "id": "claude-sonnet-4-5", "display_name": "Claude Sonnet 4.5" }
            ]
        }));
        assert_eq!(anthropic[0].name, "Claude Sonnet 4.5");
        assert_eq!(anthropic[0].id, "claude-sonnet-4-5");
    }

    #[test]
    fn remote_models_merge_with_local_fallback_without_duplicates() {
        let remote = parse_remote_models(&json!({
            "data": [{ "id": "gpt-5" }]
        }));
        let fallback = DirectApiConfig {
            protocol: "openai".into(),
            base_url: "https://api.openai.com/v1".into(),
            model: "local-default".into(),
            models: vec!["gpt-5".into(), "extra".into()],
            api_key: String::new(),
            reasoning_effort: None,
        }
        .model_options();
        let merged = merge_remote_models(remote, fallback);
        let ids: Vec<&str> = merged.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, vec!["gpt-5", "local-default", "extra"]);
    }

    async fn spawn_models_server(
        status: &'static str,
        body: &'static str,
    ) -> (String, Arc<StdMutex<Vec<String>>>) {
        let requests = Arc::new(StdMutex::new(Vec::new()));
        let captured = requests.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let Ok(count) = stream.read(&mut chunk).await else {
                        break;
                    };
                    if count == 0 {
                        break;
                    }
                    buffer.extend_from_slice(&chunk[..count]);
                    if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                captured
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buffer).to_string());
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.flush().await;
            }
        });
        (format!("http://127.0.0.1:{port}"), requests)
    }

    #[tokio::test]
    async fn fetch_models_openai_reads_remote_and_merges_local() {
        let db = Db::open(":memory:").unwrap();
        let (base_url, requests) = spawn_models_server(
            "200 OK",
            r#"{"object":"list","data":[{"id":"gpt-5-remote"},{"id":"gpt-5-mini"}]}"#,
        )
        .await;
        save_settings(
            &db,
            DirectApiSettingsInput {
                protocol: "openai".into(),
                base_url: format!("{base_url}/v1"),
                model: "local-only".into(),
                models: vec!["gpt-5-mini".into()],
                api_key: Some("sk-secret-123456".into()),
                clear_api_key: false,
            },
        )
        .unwrap();
        let models = fetch_models(&db).await.unwrap();
        let ids: Vec<&str> = models.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, vec!["gpt-5-remote", "gpt-5-mini", "local-only"]);
        let raw = requests.lock().unwrap().join("\n");
        assert!(raw.contains("GET /v1/models HTTP/1.1"));
        assert!(raw.to_ascii_lowercase().contains("authorization: bearer sk-secret-123456"));
    }

    #[tokio::test]
    async fn fetch_models_falls_back_to_local_when_remote_fails() {
        let db = Db::open(":memory:").unwrap();
        let (base_url, _requests) =
            spawn_models_server("500 Internal Server Error", r#"{"error":"boom"}"#).await;
        save_settings(
            &db,
            DirectApiSettingsInput {
                protocol: "openai".into(),
                base_url: format!("{base_url}/v1"),
                model: "local-only".into(),
                models: vec![],
                api_key: Some("sk-secret-123456".into()),
                clear_api_key: false,
            },
        )
        .unwrap();
        let models = fetch_models(&db).await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "local-only");
    }

    #[test]
    fn base_url_and_key_validation() {
        assert_eq!(
            validate_base_url("https://api.openai.com/v1/").unwrap(),
            "https://api.openai.com/v1"
        );
        assert!(validate_base_url("http://127.0.0.1:11434/v1").is_ok());
        assert!(validate_base_url("http://example.com/v1").is_err());
        assert!(validate_base_url("https://user:pass@example.com/v1").is_err());
        assert!(validate_base_url("https://example.com/v1?x=1").is_err());
        assert_eq!(mask_api_key("sk-1234567890abcd"), "sk-…abcd");
        assert_eq!(mask_api_key("short"), "••••");
        assert_eq!(mask_api_key(""), "");
    }

    #[test]
    fn models_are_normalized_in_order() {
        assert_eq!(
            normalize_models("gpt-5", &["gpt-5, claude-sonnet-4".into(), " gpt-5 ".into()]),
            vec!["gpt-5", "claude-sonnet-4"]
        );
    }

    #[test]
    fn sse_data_lines_extract_across_chunks() {
        let mut buffer = String::new();
        assert_eq!(
            extract_sse_data(&mut buffer, "event: message\ndata: {\"a\":1}\n\ndata: [DO"),
            vec!["{\"a\":1}"]
        );
        assert_eq!(
            extract_sse_data(&mut buffer, "NE]\n"),
            vec!["[DONE]"]
        );
    }

    #[test]
    fn anthropic_messages_extract_system_and_merge_roles() {
        let messages = vec![
            json!({ "role": "system", "content": "be safe" }),
            json!({ "role": "user", "content": "hello" }),
            json!({ "role": "user", "content": "again" }),
            json!({ "role": "assistant", "content": "hi" }),
        ];
        let (normalized, system) = anthropic_messages(&messages);
        assert_eq!(system.as_deref(), Some("be safe"));
        assert_eq!(
            normalized,
            vec![
                json!({ "role": "user", "content": "hello\n\nagain" }),
                json!({ "role": "assistant", "content": "hi" }),
            ]
        );
    }

    #[test]
    fn error_text_redacts_api_key_and_truncates() {
        let text = sanitize_error("bad key sk-secret-12345\nnext line", "sk-secret-12345");
        assert!(text.contains("***"));
        assert!(!text.contains("sk-secret-12345"));
        assert!(!text.contains('\n'));
        assert!(sanitize_error(&"x".repeat(900), "").chars().count() <= 501);
    }

    #[test]
    fn direct_api_settings_store_mask_key_and_models() {
        let db = Db::open(":memory:").unwrap();
        let before = settings_view(&db);
        assert!(!before.configured);
        assert!(!before.has_api_key);
        assert!(load_config(&db).is_err());

        save_settings(
            &db,
            DirectApiSettingsInput {
                protocol: "openai".into(),
                base_url: "https://api.example.com/v1/".into(),
                model: "gpt-5".into(),
                models: vec!["gpt-5-mini".into(), "gpt-5".into(), "extra".into()],
                api_key: Some("sk-test-1234567890".into()),
                clear_api_key: false,
            },
        )
        .unwrap();
        let view = settings_view(&db);
        assert!(view.configured);
        assert!(view.has_api_key);
        assert_eq!(view.base_url, "https://api.example.com/v1");
        assert_eq!(view.model, "gpt-5");
        assert_eq!(view.models, vec!["gpt-5", "gpt-5-mini", "extra"]);
        assert_eq!(view.api_key_hint, "sk-…7890");
        assert!(!format!("{view:?}").contains("sk-test-1234567890"));
        let loaded = load_config(&db).unwrap();
        assert_eq!(loaded.api_key, "sk-test-1234567890");
        assert_eq!(loaded.model_options().len(), 3);

        save_settings(
            &db,
            DirectApiSettingsInput {
                protocol: "anthropic".into(),
                base_url: "https://api.anthropic.com".into(),
                model: "claude-sonnet-4".into(),
                models: vec![],
                api_key: None,
                clear_api_key: true,
            },
        )
        .unwrap();
        let cleared = settings_view(&db);
        assert!(!cleared.has_api_key);
        assert!(!cleared.configured);
        assert_eq!(cleared.protocol, "anthropic");
        assert_eq!(cleared.api_key_hint, "");
        assert!(load_config(&db).is_err());

        assert!(save_settings(
            &db,
            DirectApiSettingsInput {
                protocol: "unknown".into(),
                ..Default::default()
            }
        )
        .is_err());
        assert!(save_settings(
            &db,
            DirectApiSettingsInput {
                protocol: "openai".into(),
                base_url: "http://example.com/v1".into(),
                model: "m".into(),
                ..Default::default()
            }
        )
        .is_err());
    }
}

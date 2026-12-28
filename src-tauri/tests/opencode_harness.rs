#[cfg(unix)]
mod unix {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use serde_json::{json, Value};
    use termix::harness::acp::{AcpHost, AcpSpawnConfig};
    use termix::harness::host::{PluginHost, PluginSpawnConfig};
    use termix::harness::mcp_bridge::McpBridgeServer;
    use termix::harness::protocol::{
        AgentEvent, AgentMode, HarnessRuntimeSelection, McpServerConnection, PromptMessage,
        PromptParams, PromptRole,
    };
    use termix::models::Session;
    use termix::ssh::{HostKeyStatus, SshManager};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "termix-opencode-e2e-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn plugin_host_adapter_and_mcp_bridge_roundtrip() {
        let Some(adapter) = std::env::var_os("TERMIX_TEST_OPENCODE_ADAPTER") else {
            eprintln!("skip OpenCode harness e2e: TERMIX_TEST_OPENCODE_ADAPTER is not set");
            return;
        };
        let adapter = PathBuf::from(adapter);
        if !adapter.is_file() {
            eprintln!("skip OpenCode harness e2e: adapter binary not found");
            return;
        }

        let root = temp_dir("work");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        let fake_opencode = root.join("opencode");
        let script = r#"#!/usr/bin/env node
const fs = require("fs");
const configPath = process.env.OPENCODE_CONFIG;
if (!configPath) throw new Error("OPENCODE_CONFIG is missing");
const config = JSON.parse(fs.readFileSync(configPath, "utf8"));
const permissions = config.permissions || [];
if (!permissions.some((p) => p.action === "*" && p.effect === "deny")) {
  throw new Error("local tools are not denied");
}
if (!permissions.some((p) => p.action === "termix_*" && p.effect === "allow")) {
  throw new Error("termix MCP tools are not allowed");
}
const server = config.mcp && config.mcp.servers && config.mcp.servers.termix;
if (!server || server.type !== "remote" || !server.url) {
  throw new Error("termix remote MCP is missing");
}
const auth = server.headers && server.headers.Authorization;
if (!auth || !auth.startsWith("Bearer ")) {
  throw new Error("MCP bearer token is missing");
}
async function rpc(method, params) {
  const response = await fetch(server.url, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "Accept": "application/json, text/event-stream",
      "Authorization": auth
    },
    body: JSON.stringify({ jsonrpc: "2.0", id: method, method, params })
  });
  if (!response.ok) throw new Error(`MCP HTTP ${response.status}`);
  return response.json();
}
async function main() {
  const init = await rpc("initialize", { protocolVersion: "2025-03-26" });
  if (!init.result || !init.result.capabilities) {
    throw new Error("MCP initialize failed");
  }
  const list = await rpc("tools/list", {});
  if (!list.result || list.result.tools.length !== 6) {
    throw new Error("MCP tool list mismatch");
  }
  const tool = await rpc("tools/call", {
    name: "get_system_info",
    arguments: {}
  });
  if (!tool.result || !Array.isArray(tool.result.content)) {
    throw new Error("MCP tool call failed");
  }
  process.stdout.write(JSON.stringify({ type: "step_start", part: {} }) + "\n");
  process.stdout.write(JSON.stringify({
    type: "tool_use",
    part: {
      callID: "call-1",
      tool: "termix_get_system_info",
      state: {
        status: "completed",
        input: {},
        output: "mcp-ok",
        time: { start: 1, end: 2 }
      }
    }
  }) + "\n");
  process.stdout.write(JSON.stringify({
    type: "text",
    part: { id: "text-1", messageID: "msg-1", text: "巡检完成" }
  }) + "\n");
  process.stdout.write(JSON.stringify({
    type: "step_finish",
    part: { reason: "stop", tokens: { input: 12, output: 4 } }
  }) + "\n");
}
main().catch((error) => {
  console.error(error && error.stack ? error.stack : String(error));
  process.exit(1);
});
"#;
        fs::write(&fake_opencode, script).unwrap();
        fs::set_permissions(&fake_opencode, fs::Permissions::from_mode(0o755)).unwrap();

        let ssh = Arc::new(SshManager::new());
        let bridge = McpBridgeServer::start(
            ssh,
            "fake-connection".into(),
            "agent-session-e2e".into(),
        )
        .await
        .expect("start MCP bridge");

        let mut config = PluginSpawnConfig::new(
            adapter,
            vec![],
            &workspace,
            "agent-session-e2e",
        );
        config.harness = Some(HarnessRuntimeSelection {
            name: "opencode".into(),
            path: fake_opencode.to_string_lossy().to_string(),
            version: Some("2.6.0".into()),
        });
        config.mcp = Some(McpServerConnection {
            server_name: "termix".into(),
            url: bridge.url(),
            token: bridge.token(),
        });
        let host = PluginHost::spawn(config).await.expect("spawn adapter");
        let mut events = host.event_receiver().expect("event receiver");
        let accepted = host
            .prompt(PromptParams {
                session_id: "agent-session-e2e".into(),
                turn_id: "turn-e2e".into(),
                mode: AgentMode::Agent,
                messages: vec![PromptMessage {
                    role: PromptRole::User,
                    content: "检查服务器".into(),
                }],
            })
            .await
            .expect("prompt accepted");
        assert!(accepted.accepted);

        let mut text = String::new();
        let mut tool_name = None;
        let mut usage = None;
        let mut completed = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
                .await
                .expect("event timeout")
                .expect("event channel closed");
            match event {
                AgentEvent::TextDelta(delta) => text.push_str(&delta.text),
                AgentEvent::ToolCall(call) => tool_name = Some(call.name),
                AgentEvent::Usage(event) => usage = event.input_tokens,
                AgentEvent::Done(done) => {
                    completed = done.status
                        == termix::harness::protocol::DoneStatus::Completed;
                    break;
                }
                AgentEvent::Error(error) => {
                    panic!("agent event error: {}: {}", error.code, error.message);
                }
                _ => {}
            }
        }
        assert!(completed, "did not receive completed event");
        assert_eq!(text, "巡检完成");
        assert_eq!(tool_name.as_deref(), Some("termix__get_system_info"));
        assert_eq!(usage, Some(12));

        host.shutdown().await.expect("shutdown adapter");
        bridge.stop().await;
        let _ = fs::remove_dir_all(root);
    }

    async fn read_http_json(stream: &mut tokio::net::TcpStream) -> Value {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 4096];
        let header_end = loop {
            let count = stream.read(&mut chunk).await.unwrap();
            assert!(count > 0, "unexpected EOF before HTTP headers");
            buffer.extend_from_slice(&chunk[..count]);
            if let Some(pos) = buffer
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
            {
                break pos + 4;
            }
        };
        let head = std::str::from_utf8(&buffer[..header_end]).unwrap();
        let content_length = head
            .split("\r\n")
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        let mut body = buffer[header_end..].to_vec();
        while body.len() < content_length {
            let count = stream.read(&mut chunk).await.unwrap();
            assert!(count > 0, "unexpected EOF before request body");
            body.extend_from_slice(&chunk[..count]);
        }
        body.truncate(content_length);
        serde_json::from_slice(&body).unwrap()
    }

    fn sse_chunk(delta: Value, finish_reason: Option<&str>) -> String {
        let value = json!({
            "id": "chatcmpl-mock",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "mock-model",
            "choices": [{
                "index": 0,
                "delta": delta,
                "finish_reason": finish_reason,
            }]
        });
        format!("data: {value}\n\n")
    }

    async fn start_mock_openai() -> (u16, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let captured = captured.clone();
                tokio::spawn(async move {
                    let body = read_http_json(&mut stream).await;
                    captured.lock().await.push(body.clone());
                    if serde_json::to_string(&body)
                        .map(|text| text.contains("取消测试"))
                        .unwrap_or(false)
                    {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                    let messages = body
                        .get("messages")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let last_user_index = messages.iter().rposition(|message| {
                        message.get("role").and_then(Value::as_str) == Some("user")
                    });
                    let has_tool_result = match last_user_index {
                        Some(index) => messages[index + 1..].iter().any(|message| {
                            message.get("role").and_then(Value::as_str) == Some("tool")
                        }),
                        None => messages.iter().any(|message| {
                            message.get("role").and_then(Value::as_str) == Some("tool")
                        }),
                    };
                    let tools = body
                        .get("tools")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let tool_name = tools
                        .iter()
                        .filter_map(|tool| {
                            tool.get("function")
                                .and_then(|function| function.get("name"))
                                .or_else(|| tool.get("name"))
                                .and_then(Value::as_str)
                        })
                        .find(|name| name.contains("get_system_info"))
                        .or_else(|| {
                            tools.first().and_then(|tool| {
                                tool.get("function")
                                    .and_then(|function| function.get("name"))
                                    .or_else(|| tool.get("name"))
                                    .and_then(Value::as_str)
                            })
                        })
                        .unwrap_or("termix_get_system_info")
                        .to_string();
                    let streamed = body
                        .get("stream")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let (content_type, response) = if streamed {
                        let mut sse = String::new();
                        if !has_tool_result && !tools.is_empty() {
                            sse.push_str(&sse_chunk(
                                json!({
                                    "role": "assistant",
                                    "tool_calls": [{
                                        "index": 0,
                                        "id": "call_mock_1",
                                        "type": "function",
                                        "function": {
                                            "name": tool_name,
                                            "arguments": "{}"
                                        }
                                    }]
                                }),
                                None,
                            ));
                            sse.push_str(&sse_chunk(json!({}), Some("tool_calls")));
                        } else {
                            sse.push_str(&sse_chunk(
                                json!({"role": "assistant", "content": "巡检完成"}),
                                None,
                            ));
                            sse.push_str(&sse_chunk(json!({}), Some("stop")));
                        }
                        sse.push_str("data: [DONE]\n\n");
                        ("text/event-stream", sse.into_bytes())
                    } else {
                        let response = if !has_tool_result && !tools.is_empty() {
                            json!({
                                "id": "chatcmpl-mock",
                                "object": "chat.completion",
                                "created": 1,
                                "model": "mock-model",
                                "choices": [{
                                    "index": 0,
                                    "message": {
                                        "role": "assistant",
                                        "content": null,
                                        "tool_calls": [{
                                            "id": "call_mock_1",
                                            "type": "function",
                                            "function": {"name": tool_name, "arguments": "{}"}
                                        }]
                                    },
                                    "finish_reason": "tool_calls"
                                }]
                            })
                        } else {
                            json!({
                                "id": "chatcmpl-mock",
                                "object": "chat.completion",
                                "created": 1,
                                "model": "mock-model",
                                "choices": [{
                                    "index": 0,
                                    "message": {"role": "assistant", "content": "巡检完成"},
                                    "finish_reason": "stop"
                                }]
                            })
                        };
                        ("application/json", response.to_string().into_bytes())
                    };
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        response.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&response).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (port, requests, task)
    }

    async fn connect_local_sshd_if_configured(
        manager: &Arc<SshManager>,
    ) -> Result<Option<String>, String> {
        let (port, key, fingerprint) = match (
            std::env::var("TERMIX_TEST_SSH_PORT"),
            std::env::var("TERMIX_TEST_SSH_KEY"),
            std::env::var("TERMIX_TEST_SSH_FINGERPRINT"),
        ) {
            (Ok(port), Ok(key), Ok(fingerprint)) => (port, key, fingerprint),
            _ => return Ok(None),
        };
        let user = std::env::var("TERMIX_TEST_SSH_USER").unwrap_or_else(|_| "mac".into());
        let session = Session {
            id: "local-e2e".into(),
            name: "local-e2e".into(),
            host: "127.0.0.1".into(),
            port: port.parse().map_err(|_| "invalid TERMIX_TEST_SSH_PORT".to_string())?,
            username: user,
            auth_type: "key".into(),
            password: None,
            private_key_path: Some(key),
            private_key_passphrase: None,
            group_id: None,
            memo: None,
            region: None,
            encoding: "utf-8".into(),
            jump_session_id: None,
            agent_forward: false,
            created_at: 0,
            last_connected_at: None,
        };
        let pending = Arc::new(Mutex::new(None::<HostKeyStatus>));
        manager
            .connect(session, None, Some(fingerprint), pending)
            .await
            .map(Some)
            .map_err(|e| format!("connect local sshd failed: {e}"))
    }

    #[tokio::test]
    async fn real_opencode_uses_termix_mcp_bridge() {
        let Some(adapter) = std::env::var_os("TERMIX_TEST_OPENCODE_ADAPTER") else {
            eprintln!("skip real OpenCode e2e: TERMIX_TEST_OPENCODE_ADAPTER is not set");
            return;
        };
        let Some(opencode) = std::env::var_os("TERMIX_TEST_REAL_OPENCODE") else {
            eprintln!("skip real OpenCode e2e: TERMIX_TEST_REAL_OPENCODE is not set");
            return;
        };
        let adapter = PathBuf::from(adapter);
        let opencode = PathBuf::from(opencode);
        if !adapter.is_file() || !opencode.is_file() {
            eprintln!("skip real OpenCode e2e: binary not found");
            return;
        }

        let root = temp_dir("real-opencode");
        let workspace = root.join("workspace");
        let home = root.join("home");
        fs::create_dir_all(&workspace).unwrap();
        let config_dir = home.join(".config").join("opencode");
        fs::create_dir_all(&config_dir).unwrap();
        let (port, requests, mock_task) = start_mock_openai().await;
        let global_config = json!({
            "$schema": "https://opencode.ai/config.json",
            "providers": {
                "mock": {
                    "name": "Mock",
                    "package": "@opencode/ai/providers/openai-compatible",
                    "settings": {
                        "baseURL": format!("http://127.0.0.1:{port}/v1"),
                        "apiKey": "mock-key"
                    },
                    "models": {
                        "mock-model": {"name": "Mock Model"}
                    }
                }
            },
            "model": "mock/mock-model"
        });
        fs::write(
            config_dir.join("opencode.json"),
            serde_json::to_vec_pretty(&global_config).unwrap(),
        )
        .unwrap();

        let ssh = Arc::new(SshManager::new());
        let real_connection = connect_local_sshd_if_configured(&ssh)
            .await
            .expect("configured local sshd connection failed");
        let connection_id = real_connection
            .clone()
            .unwrap_or_else(|| "fake-connection".into());
        let bridge = McpBridgeServer::start(
            ssh.clone(),
            connection_id.clone(),
            "agent-session-real".into(),
        )
        .await
        .expect("start MCP bridge");
        let mut config = PluginSpawnConfig::new(
            adapter,
            vec![],
            &workspace,
            "agent-session-real",
        );
        config.harness = Some(HarnessRuntimeSelection {
            name: "opencode".into(),
            path: opencode.to_string_lossy().to_string(),
            version: Some("2.6.0".into()),
        });
        config.mcp = Some(McpServerConnection {
            server_name: "termix".into(),
            url: bridge.url(),
            token: bridge.token(),
        });
        config
            .env
            .insert("HOME".into(), home.to_string_lossy().to_string());
        config
            .env
            .insert("OPENCODE_DISABLE_MODELS_FETCH".into(), "1".into());
        let host = PluginHost::spawn(config).await.expect("spawn adapter");
        let mut events = host.event_receiver().expect("event receiver");
        let accepted = host
            .prompt(PromptParams {
                session_id: "agent-session-real".into(),
                turn_id: "turn-real".into(),
                mode: AgentMode::Agent,
                messages: vec![PromptMessage {
                    role: PromptRole::User,
                    content: "检查服务器".into(),
                }],
            })
            .await
            .expect("prompt accepted");
        assert!(accepted.accepted);

        let mut text = String::new();
        let mut completed = false;
        let mut error_message = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
        while tokio::time::Instant::now() < deadline {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .expect("event timeout")
                .expect("event channel closed");
            match event {
                AgentEvent::TextDelta(delta) => text.push_str(&delta.text),
                AgentEvent::Error(error) => {
                    error_message = Some(format!("{}: {}", error.code, error.message));
                }
                AgentEvent::Done(done) => {
                    completed = done.status
                        == termix::harness::protocol::DoneStatus::Completed;
                    break;
                }
                _ => {}
            }
        }

        bridge.set_tools_enabled(false);
        let ask_requests_before = requests.lock().await.len();
        let accepted_ask = host
            .prompt(PromptParams {
                session_id: "agent-session-real".into(),
                turn_id: "turn-real-ask".into(),
                mode: AgentMode::Ask,
                messages: vec![PromptMessage {
                    role: PromptRole::User,
                    content: "你好".into(),
                }],
            })
            .await
            .expect("ask prompt accepted");
        assert!(accepted_ask.accepted);
        let mut ask_text = String::new();
        let mut ask_completed = false;
        let ask_deadline = tokio::time::Instant::now() + Duration::from_secs(25);
        while tokio::time::Instant::now() < ask_deadline {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .expect("ask event timeout")
                .expect("ask event channel closed");
            match event {
                AgentEvent::TextDelta(delta) => ask_text.push_str(&delta.text),
                AgentEvent::Done(done) => {
                    ask_completed = done.status
                        == termix::harness::protocol::DoneStatus::Completed;
                    break;
                }
                _ => {}
            }
        }
        let ask_requests = requests.lock().await[ask_requests_before..].to_vec();

        let cancel_requests_before = requests.lock().await.len();
        let accepted_cancel_turn = host
            .prompt(PromptParams {
                session_id: "agent-session-real".into(),
                turn_id: "turn-real-cancel".into(),
                mode: AgentMode::Agent,
                messages: vec![PromptMessage {
                    role: PromptRole::User,
                    content: "取消测试".into(),
                }],
            })
            .await
            .expect("cancel prompt accepted");
        assert!(accepted_cancel_turn.accepted);
        let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while tokio::time::Instant::now() < wait_deadline {
            if requests.lock().await.len() > cancel_requests_before {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            requests.lock().await.len() > cancel_requests_before,
            "mock model did not receive cancel-turn request"
        );
        let cancel_result = host
            .cancel("agent-session-real")
            .await
            .expect("cancel accepted");
        assert!(cancel_result.cancelled, "cancel should be accepted");
        let mut cancel_done = None;
        let cancel_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while tokio::time::Instant::now() < cancel_deadline {
            let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
                .await
                .expect("cancel done timeout")
                .expect("cancel event channel closed");
            if let AgentEvent::Done(done) = event {
                if done.turn_id == "turn-real-cancel" {
                    cancel_done = Some(done.status);
                    break;
                }
            }
        }
        assert_eq!(
            cancel_done,
            Some(termix::harness::protocol::DoneStatus::Cancelled),
            "cancel turn should end with cancelled done"
        );

        host.shutdown().await.ok();
        bridge.stop().await;
        mock_task.abort();
        let requests = requests.lock().await.clone();
        let _ = fs::remove_dir_all(root);
        if let Some(connection_id) = real_connection.clone() {
            let _ = ssh.disconnect(&connection_id).await;
        }

        assert!(
            completed,
            "real OpenCode did not complete: error={error_message:?}, text={text:?}, requests={}",
            requests.len()
        );
        assert!(text.contains("巡检完成"), "unexpected text: {text}");
        assert!(
            ask_completed,
            "real OpenCode ask turn did not complete: text={ask_text:?}"
        );
        assert!(
            ask_text.contains("巡检完成"),
            "unexpected ask text: {ask_text:?}"
        );
        assert!(
            !ask_requests.is_empty(),
            "ask turn should call the mock model"
        );
        let ask_tools = ask_requests
            .last()
            .and_then(|request| request.get("tools"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(
            ask_tools.iter().all(|tool| {
                !tool
                    .get("function")
                    .and_then(|function| function.get("name"))
                    .or_else(|| tool.get("name"))
                    .and_then(Value::as_str)
                    .map(|name| name.contains("get_system_info"))
                    .unwrap_or(false)
            }),
            "ask mode must not expose MCP tools: {ask_tools:?}"
        );
        assert!(
            requests.iter().any(|request| request
                .get("messages")
                .and_then(Value::as_array)
                .map(|messages| messages.iter().any(|message| {
                    message.get("role").and_then(Value::as_str) == Some("tool")
                }))
                .unwrap_or(false)),
            "mock model never received an MCP tool result"
        );
        if real_connection.is_some() {
            let serialized = serde_json::to_string(&requests).unwrap();
            assert!(
                serialized.contains("Darwin") || serialized.contains("Linux"),
                "real SSH MCP tool did not return remote uname output: {serialized}"
            );
        }
    }

    #[tokio::test]
    async fn real_opencode_acp_uses_termix_mcp_bridge() {
        let Some(opencode) = std::env::var_os("TERMIX_TEST_REAL_OPENCODE") else {
            eprintln!("skip real OpenCode ACP e2e: TERMIX_TEST_REAL_OPENCODE is not set");
            return;
        };
        let opencode = PathBuf::from(opencode);
        if !opencode.is_file() {
            eprintln!("skip real OpenCode ACP e2e: binary not found");
            return;
        }

        let root = temp_dir("real-opencode-acp");
        let workspace = root.join("workspace");
        let home = root.join("home");
        let xdg_config = root.join("config");
        let xdg_data = root.join("data");
        let xdg_cache = root.join("cache");
        let xdg_state = root.join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(xdg_config.join("opencode")).unwrap();
        fs::create_dir_all(&xdg_data).unwrap();
        fs::create_dir_all(&xdg_cache).unwrap();
        fs::create_dir_all(&xdg_state).unwrap();
        let acp_config = root.join("acp-config.json");
        fs::write(
            &acp_config,
            serde_json::to_vec_pretty(&json!({
                "$schema": "https://opencode.ai/config.json",
                "autoupdate": false,
                "permissions": [
                    {"action": "*", "resource": "*", "effect": "deny"},
                    {"action": "termix_*", "resource": "*", "effect": "allow"}
                ]
            }))
            .unwrap(),
        )
        .unwrap();

        let (port, requests, mock_task) = start_mock_openai().await;
        let global_config = json!({
            "$schema": "https://opencode.ai/config.json",
            "providers": {
                "mock": {
                    "name": "Mock",
                    "package": "@opencode/ai/providers/openai-compatible",
                    "settings": {
                        "baseURL": format!("http://127.0.0.1:{port}/v1"),
                        "apiKey": "mock-key"
                    },
                    "models": {
                        "mock-model": {"name": "Mock Model"}
                    }
                }
            },
            "model": "mock/mock-model"
        });
        fs::write(
            xdg_config.join("opencode").join("opencode.json"),
            serde_json::to_vec_pretty(&global_config).unwrap(),
        )
        .unwrap();

        let ssh = Arc::new(SshManager::new());
        let real_connection = connect_local_sshd_if_configured(&ssh)
            .await
            .expect("configured local sshd connection failed");
        let connection_id = real_connection
            .clone()
            .unwrap_or_else(|| "fake-connection".into());
        let bridge = McpBridgeServer::start(
            ssh.clone(),
            connection_id.clone(),
            "acp-session-real".into(),
        )
        .await
        .expect("start MCP bridge");
        let mut config = AcpSpawnConfig::new(
            opencode,
            vec!["acp".into()],
            &workspace,
            "acp-session-real",
        );
        config.mcp = Some(McpServerConnection {
            server_name: "termix".into(),
            url: bridge.url(),
            token: bridge.token(),
        });
        config.env.insert("HOME".into(), home.to_string_lossy().to_string());
        config
            .env
            .insert("XDG_CONFIG_HOME".into(), xdg_config.to_string_lossy().to_string());
        config
            .env
            .insert("XDG_DATA_HOME".into(), xdg_data.to_string_lossy().to_string());
        config
            .env
            .insert("XDG_CACHE_HOME".into(), xdg_cache.to_string_lossy().to_string());
        config
            .env
            .insert("XDG_STATE_HOME".into(), xdg_state.to_string_lossy().to_string());
        config.env.insert(
            "OPENCODE_CONFIG".into(),
            acp_config.to_string_lossy().to_string(),
        );
        config
            .env
            .insert("OPENCODE_DISABLE_AUTOUPDATE".into(), "1".into());
        config
            .env
            .insert("OPENCODE_DISABLE_MODELS_FETCH".into(), "1".into());

        let host = AcpHost::start(config.clone())
            .await
            .expect("start ACP host");
        assert!(
            host.model_info().is_some(),
            "real OpenCode ACP should expose current model info"
        );
        let mut events = host.event_receiver().expect("ACP event receiver");
        let accepted = host
            .prompt(PromptParams {
                session_id: "acp-session-real".into(),
                turn_id: "turn-acp".into(),
                mode: AgentMode::Agent,
                messages: vec![PromptMessage {
                    role: PromptRole::User,
                    content: "检查服务器".into(),
                }],
            })
            .await
            .expect("ACP prompt accepted");
        assert!(accepted.accepted);

        let mut text = String::new();
        let mut tool_names = Vec::new();
        let mut completed = false;
        let mut error_message = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while tokio::time::Instant::now() < deadline {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .expect("ACP event timeout")
                .expect("ACP event channel closed");
            match event {
                AgentEvent::TextDelta(delta) => text.push_str(&delta.text),
                AgentEvent::ToolCall(call) => tool_names.push(call.name),
                AgentEvent::Error(error) => {
                    error_message = Some(format!("{}: {}", error.code, error.message));
                }
                AgentEvent::Done(done) => {
                    completed = done.status
                        == termix::harness::protocol::DoneStatus::Completed;
                    break;
                }
                _ => {}
            }
        }

        let second_requests_before = requests.lock().await.len();
        let accepted_second = host
            .prompt(PromptParams {
                session_id: "acp-session-real".into(),
                turn_id: "turn-acp-2".into(),
                mode: AgentMode::Agent,
                messages: vec![PromptMessage {
                    role: PromptRole::User,
                    content: "再次检查服务器".into(),
                }],
            })
            .await
            .expect("second ACP prompt accepted");
        assert!(accepted_second.accepted);
        let mut second_text = String::new();
        let mut second_tool_names = Vec::new();
        let mut second_completed = false;
        let second_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while tokio::time::Instant::now() < second_deadline {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .expect("second ACP event timeout")
                .expect("ACP event channel closed");
            match event {
                AgentEvent::TextDelta(delta) => second_text.push_str(&delta.text),
                AgentEvent::ToolCall(call) => second_tool_names.push(call.name),
                AgentEvent::Error(error) => {
                    error_message = Some(format!("{}: {}", error.code, error.message));
                }
                AgentEvent::Done(done) => {
                    if done.turn_id == "turn-acp-2" {
                        second_completed = done.status
                            == termix::harness::protocol::DoneStatus::Completed;
                        break;
                    }
                }
                _ => {}
            }
        }

        host.shutdown().await.ok();
        bridge.set_tools_enabled(false);
        let mut ask_config = config.clone();
        ask_config.mcp = None;
        let ask_host = AcpHost::start(ask_config)
            .await
            .expect("start ask ACP host");
        let mut ask_events = ask_host
            .event_receiver()
            .expect("ask ACP event receiver");
        let ask_requests_before = requests.lock().await.len();
        let accepted_ask = ask_host
            .prompt(PromptParams {
                session_id: "acp-session-real".into(),
                turn_id: "turn-acp-ask".into(),
                mode: AgentMode::Ask,
                messages: vec![PromptMessage {
                    role: PromptRole::User,
                    content: "你好".into(),
                }],
            })
            .await
            .expect("ask ACP prompt accepted");
        assert!(accepted_ask.accepted);
        let mut ask_text = String::new();
        let mut ask_completed = false;
        let ask_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while tokio::time::Instant::now() < ask_deadline {
            let event = tokio::time::timeout(Duration::from_secs(20), ask_events.recv())
                .await
                .expect("ask ACP event timeout")
                .expect("ACP event channel closed");
            match event {
                AgentEvent::TextDelta(delta) => ask_text.push_str(&delta.text),
                AgentEvent::Error(error) => {
                    error_message = Some(format!("{}: {}", error.code, error.message));
                }
                AgentEvent::Done(done) => {
                    if done.turn_id == "turn-acp-ask" {
                        ask_completed = done.status
                            == termix::harness::protocol::DoneStatus::Completed;
                        break;
                    }
                }
                _ => {}
            }
        }
        ask_host.shutdown().await.ok();
        bridge.stop().await;
        mock_task.abort();
        let requests = requests.lock().await.clone();
        let second_requests = requests[second_requests_before.min(requests.len())..].to_vec();
        let ask_requests = requests[ask_requests_before.min(requests.len())..].to_vec();
        if let Some(connection_id) = real_connection.clone() {
            let _ = ssh.disconnect(&connection_id).await;
        }
        let _ = fs::remove_dir_all(root);

        assert!(
            completed,
            "real OpenCode ACP did not complete: error={error_message:?}, text={text:?}, tools={tool_names:?}"
        );
        assert!(
            text.contains("巡检完成"),
            "unexpected ACP text: {text}; error={error_message:?}"
        );
        assert!(
            tool_names.iter().any(|name| name.contains("termix")),
            "ACP did not surface a Termix tool call: {tool_names:?}"
        );
        assert!(
            second_completed,
            "second ACP turn did not complete: error={error_message:?}, text={second_text:?}, tools={second_tool_names:?}"
        );
        assert!(
            second_text.contains("巡检完成"),
            "unexpected second ACP text: {second_text}; error={error_message:?}"
        );
        assert!(
            second_tool_names
                .iter()
                .any(|name| name.contains("termix")),
            "second ACP turn did not surface a Termix tool call: {second_tool_names:?}"
        );
        assert!(
            !second_requests.is_empty(),
            "second ACP turn did not call the mock model"
        );
        assert!(
            second_requests.iter().any(|request| request
                .get("messages")
                .and_then(Value::as_array)
                .map(|messages| messages.iter().any(|message| {
                    message.get("role").and_then(Value::as_str) == Some("tool")
                }))
                .unwrap_or(false)),
            "second ACP turn did not receive an MCP tool result"
        );
        let second_serialized = serde_json::to_string(&second_requests).unwrap();
        assert!(
            second_serialized.contains("巡检完成"),
            "second ACP turn did not retain first-turn assistant history"
        );
        assert!(
            ask_completed,
            "ACP ask turn did not complete: error={error_message:?}, text={ask_text:?}"
        );
        assert!(
            ask_text.contains("巡检完成"),
            "unexpected ACP ask text: {ask_text}"
        );
        assert!(!ask_requests.is_empty(), "ACP ask turn did not call the mock model");
        let ask_tools = ask_requests
            .last()
            .and_then(|request| request.get("tools"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(
            ask_tools.iter().all(|tool| {
                !tool
                    .get("function")
                    .and_then(|function| function.get("name"))
                    .or_else(|| tool.get("name"))
                    .and_then(Value::as_str)
                    .map(|name| name.contains("get_system_info"))
                    .unwrap_or(false)
            }),
            "ACP ask mode must not expose MCP tools: {ask_tools:?}"
        );
        assert!(
            requests.iter().all(|request| {
                request
                    .get("tools")
                    .and_then(Value::as_array)
                    .map(|tools| {
                        tools.iter().all(|tool| {
                            let name = tool
                                .get("function")
                                .and_then(|function| function.get("name"))
                                .or_else(|| tool.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            !matches!(name, "shell" | "bash" | "edit" | "write" | "patch")
                        })
                    })
                    .unwrap_or(true)
            }),
            "OpenCode ACP exposed a local tool despite permission policy"
        );
        if real_connection.is_some() {
            let serialized = serde_json::to_string(&requests).unwrap();
            assert!(
                serialized.contains("Darwin") || serialized.contains("Linux"),
                "ACP MCP tool did not return remote uname output"
            );
        }
    }
}

#[cfg(unix)]
mod unix {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::time::Duration;

    use termix::harness::acp::{AcpHost, AcpSpawnConfig};
    use termix::harness::protocol::{
        AgentEvent, AgentMode, ApproveDecision, ApproveParams, DoneStatus, McpServerConnection,
        PromptMessage, PromptParams, PromptRole,
    };

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "termix-acp-test-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn acp_host_handshakes_streams_tools_and_mcp_config() {
        let root = temp_dir("fixture");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        let capture = root.join("session-new.jsonl");
        let script = root.join("agent.sh");
        fs::write(
            &script,
            r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"protocolVersion":1,"agentCapabilities":{"mcpCapabilities":{"http":true},"sessionCapabilities":{"close":{}}},"agentInfo":{"name":"Fixture","version":"1.0.0"}}}\n' "$id"
      ;;
    *'"method":"session/new"'*)
      printf '%s\n' "$line" > "$ACP_CAPTURE"
      printf '{"jsonrpc":"2.0","id":"%s","result":{"sessionId":"acp-fixture-session","configOptions":[{"id":"model","category":"model","currentValue":"opencode/big-pickle","options":[{"value":"opencode/big-pickle","name":"OpenCode / Big Pickle"},{"value":"opencode/other","name":"OpenCode / Other"}]}]}}\n' "$id"
      ;;
    *'"method":"session/set_config_option"'*)
      case "$line" in
        *'"value":"opencode/other"'*)
          printf '{"jsonrpc":"2.0","id":"%s","result":{"configOptions":[{"id":"model","category":"model","currentValue":"opencode/other","options":[{"value":"opencode/big-pickle","name":"OpenCode / Big Pickle"},{"value":"opencode/other","name":"OpenCode / Other"}]}]}}\n' "$id"
          ;;
        *)
          printf '{"jsonrpc":"2.0","id":"%s","error":{"code":-32602,"message":"unknown model"}}\n' "$id"
          ;;
      esac
      ;;
    *'"method":"session/prompt"'*)
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp-fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}}}\n'
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp-fixture-session","update":{"sessionUpdate":"tool_call","toolCallId":"call-1","title":"termix_get_system_info","kind":"read","status":"pending","rawInput":{}}}}\n'
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp-fixture-session","update":{"sessionUpdate":"tool_call_update","toolCallId":"call-1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"fixture-output"}}]}}}\n'
      printf '{"jsonrpc":"2.0","id":"%s","result":{"stopReason":"end_turn"}}\n' "$id"
      ;;
    *'"method":"session/close"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"closed":true}}\n' "$id"
      ;;
  esac
done
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let mut config = AcpSpawnConfig::new(
            "/bin/sh",
            vec![script.to_string_lossy().to_string()],
            &workspace,
            "termix-acp-session",
        );
        config.env.insert(
            "ACP_CAPTURE".into(),
            capture.to_string_lossy().to_string(),
        );
        config.mcp = Some(McpServerConnection {
            server_name: "termix".into(),
            url: "http://127.0.0.1:4567/mcp".into(),
            token: "test-token".into(),
        });
        let host = AcpHost::start(config).await.expect("ACP host start");
        assert_eq!(
            host.model_info().as_deref(),
            Some("OpenCode / Big Pickle")
        );
        assert_eq!(host.model_id().as_deref(), Some("opencode/big-pickle"));
        assert_eq!(host.models().len(), 2);
        host.set_model("opencode/other")
            .await
            .expect("ACP set model");
        assert_eq!(host.model_id().as_deref(), Some("opencode/other"));
        assert_eq!(host.model_info().as_deref(), Some("OpenCode / Other"));
        assert!(host.set_model("opencode/missing").await.is_err());
        let mut events = host.event_receiver().expect("ACP event receiver");
        let accepted = host
            .prompt(PromptParams {
                session_id: "termix-acp-session".into(),
                turn_id: "turn-acp".into(),
                mode: AgentMode::Agent,
                messages: vec![PromptMessage {
                    role: PromptRole::User,
                    content: "check".into(),
                }],
            })
            .await
            .expect("ACP prompt");
        assert!(accepted.accepted);

        let mut text = String::new();
        let mut tool_name = None;
        let mut tool_output = None;
        let mut completed = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
                .await
                .expect("event timeout")
                .expect("event channel closed");
            match event {
                AgentEvent::TextDelta(delta) => text.push_str(&delta.text),
                AgentEvent::ToolCall(call) => tool_name = Some(call.name),
                AgentEvent::ToolResult(result) => tool_output = result.output,
                AgentEvent::Done(done) => {
                    completed = done.status == DoneStatus::Completed;
                    break;
                }
                _ => {}
            }
        }
        assert!(completed);
        assert_eq!(text, "hello");
        assert_eq!(tool_name.as_deref(), Some("termix_get_system_info"));
        assert_eq!(tool_output.as_deref(), Some("fixture-output"));

        let captured = fs::read_to_string(&capture).unwrap();
        assert!(captured.contains("\"type\":\"http\""));
        assert!(captured.contains("http://127.0.0.1:4567/mcp"));
        assert!(captured.contains("Bearer test-token"));
        host.shutdown().await.ok();
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn acp_host_maps_permission_approval_without_escalating() {
        let root = temp_dir("permission");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        let capture = root.join("permission-responses.jsonl");
        let script = root.join("agent.sh");
        fs::write(
            &script,
            r#"#!/bin/sh
count=0
prompt_id=""
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"protocolVersion":1,"agentCapabilities":{"mcpCapabilities":{"http":true},"sessionCapabilities":{"close":{}}},"agentInfo":{"name":"Fixture","version":"1.0.0"}}}\n' "$id"
      ;;
    *'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"sessionId":"acp-fixture-session"}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      count=$((count+1))
      prompt_id="$id"
      if [ "$count" = "1" ]; then
        printf '{"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":{"sessionId":"acp-fixture-session","toolCall":{"toolCallId":"call-w","title":"termix_restart_service","kind":"execute","status":"pending","rawInput":{"unit":"nginx.service"}},"options":[{"optionId":"a1","kind":"allow_once"},{"optionId":"r1","kind":"reject_once"}]}}\n'
      else
        printf '{"jsonrpc":"2.0","id":"perm-2","method":"session/request_permission","params":{"sessionId":"acp-fixture-session","toolCall":{"toolCallId":"call-w2","title":"termix_restart_service","kind":"execute","status":"pending","rawInput":{}},"options":[{"optionId":"a2","kind":"allow_always"}]}}\n'
      fi
      ;;
    *'"id":"perm-1"'*)
      printf '%s\n' "$line" >> "$ACP_CAPTURE"
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp-fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"approved"}}}}\n'
      printf '{"jsonrpc":"2.0","id":"%s","result":{"stopReason":"end_turn"}}\n' "$prompt_id"
      ;;
    *'"id":"perm-2"'*)
      printf '%s\n' "$line" >> "$ACP_CAPTURE"
      printf '{"jsonrpc":"2.0","id":"%s","result":{"stopReason":"cancelled"}}\n' "$prompt_id"
      ;;
    *'"method":"session/close"'*)
      printf '{"jsonrpc":"2.0","id":"%s","result":{"closed":true}}\n' "$id"
      ;;
  esac
done
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let mut config = AcpSpawnConfig::new(
            "/bin/sh",
            vec![script.to_string_lossy().to_string()],
            &workspace,
            "termix-acp-session",
        );
        config.env.insert(
            "ACP_CAPTURE".into(),
            capture.to_string_lossy().to_string(),
        );
        let host = AcpHost::start(config).await.expect("ACP host start");
        let mut events = host.event_receiver().expect("ACP event receiver");

        let accepted = host
            .prompt(PromptParams {
                session_id: "termix-acp-session".into(),
                turn_id: "turn-perm-1".into(),
                mode: AgentMode::Agent,
                messages: vec![PromptMessage {
                    role: PromptRole::User,
                    content: "restart".into(),
                }],
            })
            .await
            .expect("ACP prompt");
        assert!(accepted.accepted);
        let mut approval = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
                .await
                .expect("event timeout")
                .expect("event channel closed");
            if let AgentEvent::ApprovalRequest(request) = event {
                approval = Some(request);
                break;
            }
        }
        let approval = approval.expect("permission request event");
        assert_eq!(approval.turn_id, "turn-perm-1");
        assert_eq!(approval.tool_name, "termix_restart_service");
        assert_eq!(approval.risk, "write");
        assert_eq!(approval.arguments["unit"], "nginx.service");
        let result = host
            .approve(ApproveParams {
                session_id: "termix-acp-session".into(),
                turn_id: "turn-perm-1".into(),
                request_id: approval.request_id,
                decision: ApproveDecision::AllowOnce,
            })
            .await
            .expect("approve");
        assert!(result.accepted);
        let mut completed = false;
        while tokio::time::Instant::now() < deadline {
            let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
                .await
                .expect("event timeout")
                .expect("event channel closed");
            if let AgentEvent::Done(done) = event {
                completed = done.status == DoneStatus::Completed;
                break;
            }
        }
        assert!(completed);

        let accepted = host
            .prompt(PromptParams {
                session_id: "termix-acp-session".into(),
                turn_id: "turn-perm-2".into(),
                mode: AgentMode::Agent,
                messages: vec![PromptMessage {
                    role: PromptRole::User,
                    content: "restart again".into(),
                }],
            })
            .await
            .expect("second ACP prompt");
        assert!(accepted.accepted);
        let mut second_approval = None;
        let second_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < second_deadline {
            let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
                .await
                .expect("event timeout")
                .expect("event channel closed");
            if let AgentEvent::ApprovalRequest(request) = event {
                second_approval = Some(request);
                break;
            }
        }
        let second_approval = second_approval.expect("second permission request event");
        assert_eq!(second_approval.turn_id, "turn-perm-2");
        let result = host
            .approve(ApproveParams {
                session_id: "termix-acp-session".into(),
                turn_id: "turn-perm-2".into(),
                request_id: second_approval.request_id,
                decision: ApproveDecision::AllowOnce,
            })
            .await
            .expect("second approve");
        assert!(result.accepted);
        let mut cancelled = false;
        while tokio::time::Instant::now() < second_deadline {
            let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
                .await
                .expect("event timeout")
                .expect("event channel closed");
            if let AgentEvent::Done(done) = event {
                cancelled = done.status == DoneStatus::Cancelled;
                break;
            }
        }
        assert!(cancelled, "missing allow_once must end as cancelled");
        let captured = fs::read_to_string(&capture).unwrap();
        assert!(
            captured.contains("\"optionId\":\"a1\""),
            "allow_once should map to a1: {captured}"
        );
        assert!(
            captured.contains("\"outcome\":\"cancelled\""),
            "missing allow_once must not escalate to allow_always: {captured}"
        );
        host.shutdown().await.ok();
        let _ = fs::remove_dir_all(root);
    }
}

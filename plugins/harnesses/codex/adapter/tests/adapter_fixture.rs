#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

fn temp_dir(label: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "termix-codex-adapter-{label}-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct AdapterProcess {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
    _stdout_thread: thread::JoinHandle<()>,
}

impl AdapterProcess {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_termix-harness-codex"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn adapter");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        let stdout_thread = thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else {
                    break;
                };
                if line.trim().is_empty() {
                    continue;
                }
                let value: Value = serde_json::from_str(&line).expect("adapter emitted JSONL");
                let _ = tx.send(value);
            }
        });
        Self {
            child,
            stdin,
            rx,
            _stdout_thread: stdout_thread,
        }
    }

    fn send(&mut self, value: &Value) {
        let line = serde_json::to_string(value).unwrap();
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn recv_until(
        &self,
        timeout: Duration,
        mut predicate: impl FnMut(&Value) -> bool,
    ) -> Vec<Value> {
        let deadline = Instant::now() + timeout;
        let mut seen = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("timed out waiting for adapter output; saw: {seen:?}");
            }
            let value = self
                .rx
                .recv_timeout(remaining)
                .unwrap_or_else(|error| panic!("adapter output timeout: {error}; saw: {seen:?}"));
            let matched = predicate(&value);
            seen.push(value);
            if matched {
                return seen;
            }
        }
    }

    fn shutdown(mut self) {
        let _ = self.send_without_flush(&json!({
            "jsonrpc": "2.0",
            "id": "shutdown",
            "method": "host/shutdown",
            "params": {}
        }));
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn send_without_flush(&mut self, value: &Value) -> std::io::Result<()> {
        let line = serde_json::to_string(value).unwrap();
        writeln!(self.stdin, "{line}")?;
        self.stdin.flush()
    }
}

fn initialize(adapter: &mut AdapterProcess, workspace: &Path, harness: &Path) {
    adapter.send(&json!({
        "jsonrpc": "2.0",
        "id": "init",
        "method": "initialize",
        "params": {
            "protocol": "termix-harness-v1",
            "client": {"name": "termix-test", "version": "1.0.0"},
            "sessionId": "session-1",
            "workspaceDir": workspace,
            "locale": "zh-CN",
            "capabilities": {
                "streaming": true,
                "tools": true,
                "approvals": true,
                "cancel": true
            },
            "harness": {
                "name": "codex",
                "path": harness,
                "version": "0.178.0"
            },
            "mcp": {
                "serverName": "termix",
                "url": "http://127.0.0.1:41000/mcp",
                "token": "test-token"
            }
        }
    }));
    let responses = adapter.recv_until(Duration::from_secs(5), |value| {
        value.get("id") == Some(&json!("init"))
    });
    let response = responses.last().unwrap();
    assert_eq!(response["result"]["protocol"], "termix-harness-v1");
    assert_eq!(response["result"]["plugin"]["id"], "codex");
    assert_eq!(
        response["result"]["harness"]["path"],
        json!(harness.to_string_lossy())
    );
}

fn prompt(adapter: &mut AdapterProcess, turn_id: &str, text: &str) {
    adapter.send(&json!({
        "jsonrpc": "2.0",
        "id": format!("prompt-{turn_id}"),
        "method": "session/prompt",
        "params": {
            "sessionId": "session-1",
            "turnId": turn_id,
            "mode": "agent",
            "messages": [
                {"role": "user", "content": text}
            ]
        }
    }));
}

fn fixture_script(capture: &Path, pid_file: &Path) -> String {
    r#"#!/bin/sh
if [ -n "$CODEX_HOME" ] && [ -f "$CODEX_HOME/config.toml" ]; then
  cat "$CODEX_HOME/config.toml" > "__CAPTURE__"
fi
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"userAgent":"fixture"}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"thread":{"id":"thread-1"}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"turn":{"id":"turn-1"}}}\n' "$id"
      case "$line" in
        *LOCAL_TOOL_TEST*)
          printf '%s\n' '{"jsonrpc":"2.0","method":"item/started","params":{"threadId":"thread-1","item":{"type":"commandExecution","id":"local-1","command":"id"}}}'
          exit 0
          ;;
        *CANCEL_TEST*)
          printf '%s\n' "$$" > "__PID_FILE__"
          exec sleep 60
          ;;
      esac
      printf '%s\n' '{"jsonrpc":"2.0","method":"item/started","params":{"threadId":"thread-1","item":{"type":"mcpToolCall","id":"call-1","server":"termix","tool":"get_system_info","arguments":{}}}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"item/completed","params":{"threadId":"thread-1","item":{"type":"mcpToolCall","id":"call-1","server":"termix","tool":"get_system_info","status":"completed","result":{"content":[{"type":"text","text":"uname-ok"}]},"durationMs":12}}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"thread-1","itemId":"msg-1","delta":"巡检完成"}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"thread-1","turn":{"id":"turn-1","status":"completed"}}}'
      exit 0
      ;;
  esac
done
"#
    .replace("__CAPTURE__", &capture.to_string_lossy())
    .replace("__PID_FILE__", &pid_file.to_string_lossy())
}

#[test]
fn streams_codex_app_server_events_and_tool_results() {
    let dir = temp_dir("stream");
    let workspace = dir.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let capture = dir.join("config.toml");
    let fixture = dir.join("codex-fixture");
    write_script(&fixture, &fixture_script(&capture, &dir.join("unused.pid")));

    let mut adapter = AdapterProcess::spawn();
    initialize(&mut adapter, &workspace, &fixture);
    prompt(&mut adapter, "turn-1", "hello");
    let output = adapter.recv_until(Duration::from_secs(8), |value| {
        value.get("method") == Some(&json!("event/done"))
            && value.pointer("/params/turnId") == Some(&json!("turn-1"))
    });
    assert!(output.iter().any(|value| {
        value.get("method") == Some(&json!("event/tool_call"))
            && value.pointer("/params/name") == Some(&json!("termix__get_system_info"))
    }));
    assert!(output.iter().any(|value| {
        value.get("method") == Some(&json!("event/tool_result"))
            && value.pointer("/params/output") == Some(&json!("uname-ok"))
    }));
    assert!(output.iter().any(|value| {
        value.get("method") == Some(&json!("event/text_delta"))
            && value.pointer("/params/text") == Some(&json!("巡检完成"))
    }));
    let done = output.last().unwrap();
    assert_eq!(done.pointer("/params/status"), Some(&json!("completed")));
    assert_eq!(done.pointer("/params/finishReason"), Some(&json!("stop")));

    let captured = fs::read_to_string(&capture).unwrap();
    assert!(captured.contains("approval_policy = \"never\""), "{captured}");
    assert!(captured.contains("[mcp_servers.termix]"), "{captured}");
    assert!(
        captured.contains("bearer_token_env_var = \"TERMIX_CODEX_MCP_TOKEN\""),
        "{captured}"
    );
    adapter.shutdown();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn rejects_local_codex_tool_and_cancels_process() {
    let dir = temp_dir("policy");
    let workspace = dir.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let pid_file = dir.join("codex.pid");
    let fixture = dir.join("codex-fixture");
    write_script(&fixture, &fixture_script(&dir.join("config.toml"), &pid_file));

    let mut adapter = AdapterProcess::spawn();
    initialize(&mut adapter, &workspace, &fixture);
    prompt(&mut adapter, "turn-policy", "LOCAL_TOOL_TEST");
    let output = adapter.recv_until(Duration::from_secs(5), |value| {
        value.get("method") == Some(&json!("event/done"))
            && value.pointer("/params/turnId") == Some(&json!("turn-policy"))
    });
    assert!(output.iter().any(|value| {
        value.get("method") == Some(&json!("event/error"))
            && value.pointer("/params/code") == Some(&json!("POLICY_DENIED"))
    }));
    assert_eq!(
        output.last().unwrap().pointer("/params/status"),
        Some(&json!("error"))
    );

    prompt(&mut adapter, "turn-cancel", "CANCEL_TEST");
    adapter.recv_until(Duration::from_secs(5), |value| {
        value.get("id") == Some(&json!("prompt-turn-cancel"))
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while !pid_file.exists() {
        if Instant::now() >= deadline {
            panic!("fixture Codex did not start");
        }
        thread::sleep(Duration::from_millis(20));
    }
    let pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(process_exists(pid));

    adapter.send(&json!({
        "jsonrpc": "2.0",
        "id": "cancel",
        "method": "session/cancel",
        "params": {"sessionId": "session-1"}
    }));
    let output = adapter.recv_until(Duration::from_secs(5), |value| {
        value.get("method") == Some(&json!("event/done"))
            && value.pointer("/params/turnId") == Some(&json!("turn-cancel"))
    });
    assert!(output.iter().any(|value| {
        value.get("id") == Some(&json!("cancel"))
            && value.pointer("/result/cancelled") == Some(&json!(true))
    }));
    assert_eq!(
        output.last().unwrap().pointer("/params/status"),
        Some(&json!("cancelled"))
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while process_exists(pid) {
        if Instant::now() >= deadline {
            panic!("Codex fixture process {pid} was not killed");
        }
        thread::sleep(Duration::from_millis(20));
    }

    adapter.shutdown();
    let _ = fs::remove_dir_all(dir);
}

fn process_exists(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

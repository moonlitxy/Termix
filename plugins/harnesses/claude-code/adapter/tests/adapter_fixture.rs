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
        "termix-claude-adapter-{label}-{}-{stamp}",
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
        let mut child = Command::new(env!("CARGO_BIN_EXE_termix-harness-claude"))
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
                "name": "claude",
                "path": harness,
                "version": "2.0.0"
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
    assert_eq!(response["result"]["plugin"]["id"], "claude-code");
    assert_eq!(
        response["result"]["harness"]["path"],
        json!(harness.to_string_lossy())
    );
}

fn prompt(adapter: &mut AdapterProcess, turn_id: &str) {
    adapter.send(&json!({
        "jsonrpc": "2.0",
        "id": format!("prompt-{turn_id}"),
        "method": "session/prompt",
        "params": {
            "sessionId": "session-1",
            "turnId": turn_id,
            "mode": "agent",
            "messages": [
                {"role": "user", "content": "hello"}
            ]
        }
    }));
}

#[test]
fn streams_claude_stream_json_events_through_protocol() {
    let dir = temp_dir("stream");
    let workspace = dir.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let fixture = dir.join("claude-fixture");
    write_script(
        &fixture,
        r#"#!/bin/sh
found=0
prev=""
for arg in "$@"; do
  if [ "$prev" = "--mcp-config" ]; then
    test -f "$arg" || { echo "missing mcp config: $arg" >&2; exit 42; }
    cp -p "$arg" .mcp-config-captured || exit 44
    found=1
  fi
  prev="$arg"
done
test "$found" = 1 || { echo "no --mcp-config passed" >&2; exit 43; }
cat >/dev/null
printf '%s\n' '{"type":"system","subtype":"init"}'
printf '%s\n' '{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"hello"}],"usage":{"input_tokens":7,"output_tokens":0}}}'
printf '%s\n' '{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"c1","name":"mcp__termix__get_metrics","input":{"unit":"nginx"}}]}}'
printf '%s\n' '{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","content":[{"type":"text","text":"metrics-ok"}],"is_error":false}]}}'
printf '%s\n' '{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":" world"}],"usage":{"input_tokens":0,"output_tokens":3}}}'
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done","usage":{"input_tokens":7,"output_tokens":3}}'
exit 0
"#,
    );

    let mut adapter = AdapterProcess::spawn();
    initialize(&mut adapter, &workspace, &fixture);
    prompt(&mut adapter, "turn-1");
    let output = adapter.recv_until(Duration::from_secs(8), |value| {
        value.get("method") == Some(&json!("event/done"))
            && value.pointer("/params/turnId") == Some(&json!("turn-1"))
    });
    assert!(output.iter().any(|value| {
        value.get("method") == Some(&json!("event/text_delta"))
            && value.pointer("/params/text") == Some(&json!("hello"))
    }));
    assert!(output.iter().any(|value| {
        value.get("method") == Some(&json!("event/text_delta"))
            && value.pointer("/params/text") == Some(&json!(" world"))
    }));
    assert!(output.iter().any(|value| {
        value.get("method") == Some(&json!("event/tool_call"))
            && value.pointer("/params/name") == Some(&json!("termix__get_metrics"))
    }));
    assert!(output.iter().any(|value| {
        value.get("method") == Some(&json!("event/tool_result"))
            && value.pointer("/params/output") == Some(&json!("metrics-ok"))
    }));
    assert!(output.iter().any(|value| {
        value.get("method") == Some(&json!("event/usage"))
            && value.pointer("/params/inputTokens") == Some(&json!(7))
    }));
    let done = output.last().unwrap();
    assert_eq!(done.pointer("/params/status"), Some(&json!("completed")));

    let config_text = fs::read_to_string(workspace.join(".mcp-config-captured")).unwrap();
    let config: Value = serde_json::from_str(&config_text).unwrap();
    assert_eq!(
        config["mcpServers"]["termix"]["url"],
        json!("http://127.0.0.1:41000/mcp")
    );
    assert_eq!(
        config["mcpServers"]["termix"]["headers"]["Authorization"],
        "Bearer test-token"
    );
    let mode = fs::metadata(workspace.join(".mcp-config-captured"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    adapter.shutdown();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn rejects_non_termix_tool_and_reports_error() {
    let dir = temp_dir("policy");
    let workspace = dir.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let fixture = dir.join("claude-fixture");
    write_script(
        &fixture,
        r#"#!/bin/sh
cat >/dev/null
printf '%s\n' '{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"c1","name":"Bash","input":{"command":"rm -rf /"}}]}}'
exit 0
"#,
    );

    let mut adapter = AdapterProcess::spawn();
    initialize(&mut adapter, &workspace, &fixture);
    prompt(&mut adapter, "turn-policy");
    let output = adapter.recv_until(Duration::from_secs(8), |value| {
        value.get("method") == Some(&json!("event/done"))
            && value.pointer("/params/turnId") == Some(&json!("turn-policy"))
    });
    assert!(output.iter().any(|value| {
        value.get("method") == Some(&json!("event/error"))
            && value.pointer("/params/code") == Some(&json!("POLICY_DENIED"))
    }));
    let done = output.last().unwrap();
    assert_eq!(done.pointer("/params/status"), Some(&json!("error")));

    adapter.shutdown();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn initialize_rejects_wrong_protocol_and_non_local_mcp() {
    let dir = temp_dir("init");
    let workspace = dir.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let fixture = dir.join("claude-fixture");
    write_script(&fixture, "#!/bin/sh\nexit 0\n");

    let mut adapter = AdapterProcess::spawn();
    adapter.send(&json!({
        "jsonrpc": "2.0",
        "id": "bad-protocol",
        "method": "initialize",
        "params": {
            "protocol": "termix-harness-v2",
            "sessionId": "session-1",
            "workspaceDir": workspace,
            "harness": {"name": "claude", "path": fixture}
        }
    }));
    let responses = adapter.recv_until(Duration::from_secs(5), |value| {
        value.get("id") == Some(&json!("bad-protocol"))
    });
    assert_eq!(
        responses.last().unwrap().pointer("/error/data/code"),
        Some(&json!("UNSUPPORTED_PROTOCOL"))
    );

    adapter.send(&json!({
        "jsonrpc": "2.0",
        "id": "bad-mcp",
        "method": "initialize",
        "params": {
            "protocol": "termix-harness-v1",
            "sessionId": "session-1",
            "workspaceDir": workspace,
            "harness": {"name": "claude", "path": fixture},
            "mcp": {
                "serverName": "termix",
                "url": "http://example.com/mcp",
                "token": "test-token"
            }
        }
    }));
    let responses = adapter.recv_until(Duration::from_secs(5), |value| {
        value.get("id") == Some(&json!("bad-mcp"))
    });
    assert_eq!(
        responses.last().unwrap().pointer("/error/data/code"),
        Some(&json!("POLICY_DENIED"))
    );

    adapter.shutdown();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cancellation_kills_claude_process_tree_and_emits_done_cancelled() {
    let dir = temp_dir("cancel");
    let workspace = dir.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let pid_file = dir.join("claude.pid");
    let fixture = dir.join("claude-fixture");
    write_script(
        &fixture,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$$\" > \"{}\"\ncat >/dev/null\nexec sleep 60\n",
            pid_file.display()
        ),
    );

    let mut adapter = AdapterProcess::spawn();
    initialize(&mut adapter, &workspace, &fixture);
    prompt(&mut adapter, "turn-cancel");
    adapter.recv_until(Duration::from_secs(5), |value| {
        value.get("id") == Some(&json!("prompt-turn-cancel"))
    });

    let deadline = Instant::now() + Duration::from_secs(3);
    while !pid_file.exists() {
        if Instant::now() >= deadline {
            panic!("fixture Claude did not start");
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
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut output = Vec::new();
    let mut saw_cancel_response = false;
    let mut saw_done = false;
    while Instant::now() < deadline && !(saw_cancel_response && saw_done) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let value = adapter
            .rx
            .recv_timeout(remaining)
            .unwrap_or_else(|error| panic!("adapter output timeout: {error}; saw: {output:?}"));
        if value.get("id") == Some(&json!("cancel")) {
            saw_cancel_response = true;
        }
        if value.get("method") == Some(&json!("event/done"))
            && value.pointer("/params/turnId") == Some(&json!("turn-cancel"))
        {
            saw_done = true;
        }
        output.push(value);
    }
    assert!(output.iter().any(|value| {
        value.get("id") == Some(&json!("cancel"))
            && value.pointer("/result/cancelled") == Some(&json!(true))
    }));
    let done = output
        .iter()
        .find(|value| {
            value.get("method") == Some(&json!("event/done"))
                && value.pointer("/params/turnId") == Some(&json!("turn-cancel"))
        })
        .expect("done event");
    assert_eq!(done.pointer("/params/status"), Some(&json!("cancelled")));

    let deadline = Instant::now() + Duration::from_secs(8);
    while process_exists(pid) {
        if Instant::now() >= deadline {
            panic!("Claude fixture process {pid} was not killed");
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

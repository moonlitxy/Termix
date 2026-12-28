use std::sync::Arc;

use termix::models::Session;
use termix::sftp::SftpService;
use termix::ssh::{ExecCleanupMode, HostKeyStatus, SshManager};
use tokio::sync::{watch, Mutex};

fn local_sshd_config() -> Option<(u16, String, String, String, String)> {
    let (Ok(port), Ok(key), Ok(sandbox), Ok(fingerprint)) = (
        std::env::var("TERMIX_TEST_SSH_PORT"),
        std::env::var("TERMIX_TEST_SSH_KEY"),
        std::env::var("TERMIX_TEST_SSH_SANDBOX"),
        std::env::var("TERMIX_TEST_SSH_FINGERPRINT"),
    ) else {
        return None;
    };
    let user = std::env::var("TERMIX_TEST_SSH_USER").unwrap_or_else(|_| "mac".into());
    Some((
        port.parse().expect("invalid test ssh port"),
        key,
        sandbox,
        fingerprint,
        user,
    ))
}

fn local_sshd_session(port: u16, key: String, user: String) -> Session {
    Session {
        id: "local-test".into(),
        name: "local-test".into(),
        host: "127.0.0.1".into(),
        port,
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
    }
}

/// SSH Agent 认证端到端：需显式设置 TERMIX_TEST_AGENT=1，且外部已起
/// ssh-agent 并 ssh-add 测试私钥、传入 SSH_AUTH_SOCK；否则跳过（CI 默认跳过）。
#[tokio::test]
async fn local_sshd_agent_auth_when_configured() {
    if std::env::var("TERMIX_TEST_AGENT").ok().as_deref() != Some("1") {
        eprintln!("skip agent auth test: set TERMIX_TEST_AGENT=1 to enable");
        return;
    }
    let Some((port, _key, _sandbox, fingerprint, user)) = local_sshd_config() else {
        eprintln!("skip agent auth test: TERMIX_TEST_SSH_* not configured");
        return;
    };
    if std::env::var("SSH_AUTH_SOCK").is_err() {
        eprintln!("skip agent auth test: SSH_AUTH_SOCK not set");
        return;
    }
    let mut session = local_sshd_session(port, String::new(), user);
    session.auth_type = "agent".into();
    session.private_key_path = None;
    let manager = Arc::new(SshManager::new());
    let pending = Arc::new(Mutex::new(None));
    let connection_id = manager
        .connect(session, None, Some(fingerprint), pending)
        .await
        .expect("agent auth to local sshd");
    let output = manager
        .exec_command(&connection_id, "printf agent-auth-ok")
        .await
        .expect("exec over agent-authenticated connection");
    assert!(output.contains("agent-auth-ok"), "unexpected output: {output}");
    manager.disconnect(&connection_id).await.unwrap();
}

/// 跳板机端到端：用本地 sshd 同时充当跳板与目标，
/// 真实走「跳板握手 → direct-tcpip 隧道 → 目标握手 → 认证 → exec」整条链路。
/// 两台主机是同一实例，但隧道与双层认证代码路径与生产一致。
#[tokio::test]
async fn local_sshd_jump_host_when_configured() {
    let Some((port, key, _sandbox, fingerprint, user)) = local_sshd_config() else {
        eprintln!("skip jump-host test: TERMIX_TEST_SSH_* not configured");
        return;
    };
    let manager = Arc::new(SshManager::new());

    // 跳板会话：与目标同一台测试机
    let mut jump_session = local_sshd_session(port, key.clone(), user.clone());
    jump_session.id = "jump-test".into();
    jump_session.name = "jump-test".into();

    let target = local_sshd_session(port, key, user);
    let pending = Arc::new(Mutex::new(None));
    let connection_id = manager
        .connect(
            target,
            Some(termix::ssh::JumpTarget {
                session: jump_session,
                known_fingerprint: Some(fingerprint.clone()),
            }),
            Some(fingerprint),
            pending,
        )
        .await
        .expect("connect through jump host");

    let output = manager
        .exec_command(&connection_id, "printf jump-ok")
        .await
        .expect("exec over jump-tunneled connection");
    assert!(output.contains("jump-ok"), "unexpected output: {output}");

    // 断开目标应连带清理跳板连接（disconnect 内递归处理）
    manager.disconnect(&connection_id).await.unwrap();
}

#[tokio::test]
async fn local_sshd_exec_and_sftp_when_configured() {
    let Some((port, key, sandbox, fingerprint, user)) = local_sshd_config() else {
        eprintln!("skip local sshd test: TERMIX_TEST_SSH_* not configured");
        return;
    };
    let manager = Arc::new(SshManager::new());
    let pending = Arc::new(Mutex::new(None));
    let connection_id = manager
        .connect(
            local_sshd_session(port, key, user),
            None,
            Some(fingerprint),
            pending,
        )
        .await
        .expect("connect to local sshd");
    let output = manager
        .exec_command(&connection_id, "printf local-exec-ok")
        .await
        .expect("exec command");
    assert_eq!(output, "local-exec-ok");

    let sftp = SftpService::new(manager.clone());
    let file_name = format!("termix-sftp-{}.txt", uuid::Uuid::new_v4());
    let file_path = format!("{sandbox}/{file_name}");
    let renamed_path = format!("{file_path}.renamed");
    sftp.create_file(&connection_id, &file_path)
        .await
        .expect("sftp create file");
    let items = sftp
        .list(&connection_id, &sandbox)
        .await
        .expect("sftp list");
    assert!(items.iter().any(|item| item.path == file_path));
    assert!(
        sftp.canonical_dir(&connection_id, &file_path)
            .await
            .expect("sftp canonical file")
            .is_none(),
        "regular file must not be accepted as a cd target"
    );
    sftp.rename(&connection_id, &file_path, &renamed_path)
        .await
        .expect("sftp rename");
    sftp.remove(&connection_id, &renamed_path, false)
        .await
        .expect("sftp remove");

    let dir_name = format!("termix-sftp-dir-{}", uuid::Uuid::new_v4());
    let dir_path = format!("{sandbox}/{dir_name}");
    sftp.mkdir(&connection_id, &dir_path)
        .await
        .expect("sftp mkdir");
    sftp.chmod(&connection_id, &dir_path, 0o755)
        .await
        .expect("sftp chmod");
    let canonical_dir = sftp
        .canonical_dir(&connection_id, &dir_path)
        .await
        .expect("sftp canonical dir")
        .expect("directory should be accepted");
    assert!(canonical_dir.ends_with(&dir_name));
    let items = sftp
        .list(&connection_id, &sandbox)
        .await
        .expect("sftp list dir");
    assert!(items
        .iter()
        .any(|item| item.path == dir_path && item.is_dir));
    sftp.remove(&connection_id, &dir_path, true)
        .await
        .expect("sftp remove dir");

    let nested_root = format!("{sandbox}/termix-sftp-tree-{}", uuid::Uuid::new_v4());
    let nested_dir = format!("{nested_root}/nested");
    let nested_file = format!("{nested_dir}/deep.txt");
    sftp.mkdir(&connection_id, &nested_root)
        .await
        .expect("sftp mkdir nested root");
    sftp.mkdir(&connection_id, &nested_dir)
        .await
        .expect("sftp mkdir nested dir");
    sftp.create_file(&connection_id, &nested_file)
        .await
        .expect("sftp create nested file");
    sftp.remove(&connection_id, &nested_root, true)
        .await
        .expect("sftp recursive remove dir");
    let remaining = sftp
        .list(&connection_id, &sandbox)
        .await
        .expect("sftp list after recursive remove");
    assert!(
        !remaining.iter().any(|item| item.path == nested_root),
        "recursive delete must remove the whole directory tree"
    );

    sftp.drop_session(&connection_id).await;
    manager
        .disconnect(&connection_id)
        .await
        .expect("disconnect");
}

#[tokio::test]
async fn local_sshd_rejects_wrong_host_fingerprint_when_configured() {
    let Some((port, key, _, fingerprint, user)) = local_sshd_config() else {
        eprintln!("skip local sshd test: TERMIX_TEST_SSH_* not configured");
        return;
    };
    let manager = Arc::new(SshManager::new());
    let pending = Arc::new(Mutex::new(None));
    let result = manager
        .connect(
            local_sshd_session(port, key, user),
            None,
            Some("SHA256:deliberately-wrong".into()),
            pending.clone(),
        )
        .await;
    assert!(result.is_err(), "wrong host fingerprint must be rejected");
    match pending.lock().await.as_ref() {
        Some(HostKeyStatus::Mismatch {
            fingerprint: actual,
            expected,
        }) => {
            assert_eq!(expected, "SHA256:deliberately-wrong");
            assert_eq!(actual, &fingerprint);
        }
        other => panic!("expected HostKeyStatus::Mismatch, got {other:?}"),
    };
}

fn process_exists(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[tokio::test]
async fn local_sshd_exec_cancel_cleans_remote_process_when_configured() {
    let Some((port, key, sandbox, fingerprint, user)) = local_sshd_config() else {
        eprintln!("skip exec-cancel test: TERMIX_TEST_SSH_* not configured");
        return;
    };
    let manager = Arc::new(SshManager::new());
    let pending = Arc::new(Mutex::new(None));
    let connection_id = manager
        .connect(
            local_sshd_session(port, key, user),
            None,
            Some(fingerprint),
            pending,
        )
        .await
        .expect("connect to local sshd");

    let pid_file = format!("{sandbox}/exec-cancel-{}.pid", uuid::Uuid::new_v4());
    let child_pid_file = format!("{sandbox}/exec-cancel-child-{}.pid", uuid::Uuid::new_v4());
    let command = format!(
        "echo $$ > '{}'; sleep 60 & child=$!; echo $child > '{}'; wait",
        pid_file, child_pid_file
    );
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let cancel_task = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let _ = cancel_tx.send(true);
    });

    let capture = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        manager.exec_command_capture_with_cancel(
            &connection_id,
            &command,
            std::time::Duration::from_secs(20),
            64 * 1024,
            cancel_rx,
        ),
    )
    .await
    .expect("cancel should return promptly")
    .expect("cancel capture");
    cancel_task.abort();
    assert!(capture.cancelled);
    assert!(!capture.timed_out);
    assert!(
        matches!(
            capture.cleanup_mode,
            ExecCleanupMode::Killed | ExecCleanupMode::BestEffort
        ),
        "unexpected cleanup mode: {:?}",
        capture.cleanup_mode
    );

    let pid_text = std::fs::read_to_string(&pid_file).expect("read pid file");
    let pid = pid_text.trim().parse::<u32>().expect("valid remote pid");
    let child_text = std::fs::read_to_string(&child_pid_file).expect("read child pid file");
    let child_pid = child_text
        .trim()
        .parse::<u32>()
        .expect("valid remote child pid");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!process_exists(pid), "remote sleep process {pid} still running");
    assert!(
        !process_exists(child_pid),
        "remote child sleep process {child_pid} still running"
    );
    let _ = std::fs::remove_file(&pid_file);
    let _ = std::fs::remove_file(&child_pid_file);
    manager.disconnect(&connection_id).await.unwrap();
}

#[tokio::test]
async fn local_sshd_write_tool_requires_approval_and_audits_when_configured() {
    use std::sync::Mutex as StdMutex;

    use termix::db::Db;
    use termix::harness::mcp_bridge::{ApprovalCoordinator, ApprovalEmitter, McpBridgeServer};
    use termix::harness::protocol::{AgentEvent, ApproveDecision};

    let Some((port, key, _sandbox, fingerprint, user)) = local_sshd_config() else {
        eprintln!("skip write-tool test: TERMIX_TEST_SSH_* not configured");
        return;
    };
    let manager = Arc::new(SshManager::new());
    let pending = Arc::new(Mutex::new(None));
    let connection_id = manager
        .connect(
            local_sshd_session(port, key, user),
            None,
            Some(fingerprint),
            pending,
        )
        .await
        .expect("connect to local sshd");

    let db = Db::open(":memory:").expect("in-memory audit db");
    let events: Arc<StdMutex<Vec<AgentEvent>>> = Arc::new(StdMutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let emitter: ApprovalEmitter = Arc::new(move |event| {
        sink.lock().unwrap().push(event);
    });
    let coordinator = Arc::new(ApprovalCoordinator::new(
        db.clone(),
        "write-tool-session".into(),
        emitter,
    ));
    let bridge = McpBridgeServer::start_with_approval(
        manager.clone(),
        connection_id.clone(),
        "write-tool-session".into(),
        coordinator.clone(),
    )
    .await
    .expect("start MCP bridge");
    let client = reqwest::Client::new();
    let url = bridge.url();
    let token = bridge.token();

    async fn wait_approval_request_id(
        events: &Arc<StdMutex<Vec<AgentEvent>>>,
        index: usize,
    ) -> String {
        for _ in 0..500 {
            let found = events.lock().unwrap().get(index).and_then(|event| match event {
                AgentEvent::ApprovalRequest(request) => Some(request.request_id.clone()),
                _ => None,
            });
            if let Some(request_id) = found {
                return request_id;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for approval request #{index}");
    }

    let denied_task = {
        let client = client.clone();
        let url = url.clone();
        let token = token.clone();
        tokio::spawn(async move {
            let response = client
                .post(&url)
                .bearer_auth(token)
                .json(&serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "restart_service",
                        "arguments": { "unit": "termix-nonexistent.service" }
                    }
                }))
                .send()
                .await
                .expect("denied write call");
            (
                response.status(),
                response
                    .json::<serde_json::Value>()
                    .await
                    .expect("json response"),
            )
        })
    };
    let request_id = wait_approval_request_id(&events, 0).await;
    assert!(coordinator.resolve(&request_id, ApproveDecision::Deny));
    let (status, body) = denied_task.await.unwrap();
    assert_eq!(status.as_u16(), 200);
    assert_eq!(body["result"]["isError"], true);
    assert_eq!(body["result"]["_meta"]["denied"], true);
    let audit = db.list_agent_audit("write-tool-session", 10).unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].tool_name, "restart_service");
    assert_eq!(audit[0].decision, "deny");
    assert_eq!(audit[0].result, "denied");

    let allowed_task = {
        let client = client.clone();
        let url = url.clone();
        let token = token.clone();
        tokio::spawn(async move {
            let response = client
                .post(&url)
                .bearer_auth(token)
                .json(&serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "restart_service",
                        "arguments": { "unit": "termix-nonexistent.service" }
                    }
                }))
                .send()
                .await
                .expect("allowed write call");
            (
                response.status(),
                response
                    .json::<serde_json::Value>()
                    .await
                    .expect("json response"),
            )
        })
    };
    let request_id = wait_approval_request_id(&events, 1).await;
    assert!(coordinator.resolve(&request_id, ApproveDecision::AllowOnce));
    let (status, body) = allowed_task.await.unwrap();
    assert_eq!(status.as_u16(), 200);
    assert!(body["result"]["_meta"].get("denied").is_none());
    let audit = db.list_agent_audit("write-tool-session", 10).unwrap();
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[0].decision, "allow_once");
    assert!(audit[0].result == "failed" || audit[0].result == "ok");
    assert_eq!(audit[0].arguments["unit"], "termix-nonexistent.service");

    bridge.stop().await;
    manager.disconnect(&connection_id).await.unwrap();
}

#[tokio::test]
async fn local_sshd_exec_capture_truncates_output_when_configured() {
    let Some((port, key, _sandbox, fingerprint, user)) = local_sshd_config() else {
        eprintln!("skip exec-truncate test: TERMIX_TEST_SSH_* not configured");
        return;
    };
    let manager = Arc::new(SshManager::new());
    let pending = Arc::new(Mutex::new(None));
    let connection_id = manager
        .connect(
            local_sshd_session(port, key, user),
            None,
            Some(fingerprint),
            pending,
        )
        .await
        .expect("connect to local sshd");

    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let capture = manager
        .exec_command_capture_with_cancel(
            &connection_id,
            "yes x | head -c 4096",
            std::time::Duration::from_secs(5),
            512,
            cancel_rx,
        )
        .await
        .expect("truncated capture");
    assert!(capture.truncated);
    assert!(!capture.timed_out);
    assert!(!capture.cancelled);
    assert!(!capture.stdout.is_empty());
    assert!(
        capture.stdout.len() <= 512,
        "stdout exceeded cap: {}",
        capture.stdout.len()
    );
    manager.disconnect(&connection_id).await.unwrap();
}

#[tokio::test]
async fn local_sshd_exec_timeout_cleans_remote_process_when_configured() {
    let Some((port, key, sandbox, fingerprint, user)) = local_sshd_config() else {
        eprintln!("skip exec-timeout test: TERMIX_TEST_SSH_* not configured");
        return;
    };
    let manager = Arc::new(SshManager::new());
    let pending = Arc::new(Mutex::new(None));
    let connection_id = manager
        .connect(
            local_sshd_session(port, key, user),
            None,
            Some(fingerprint),
            pending,
        )
        .await
        .expect("connect to local sshd");

    let pid_file = format!("{sandbox}/exec-timeout-{}.pid", uuid::Uuid::new_v4());
    let command = format!("echo $$ > '{}'; exec sleep 60", pid_file);
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let capture = manager
        .exec_command_capture_with_cancel(
            &connection_id,
            &command,
            std::time::Duration::from_millis(500),
            64 * 1024,
            cancel_rx,
        )
        .await
        .expect("timeout capture");
    assert!(capture.timed_out);
    assert!(!capture.cancelled);
    assert!(
        matches!(
            capture.cleanup_mode,
            ExecCleanupMode::Killed | ExecCleanupMode::BestEffort
        ),
        "unexpected cleanup mode: {:?}",
        capture.cleanup_mode
    );

    let pid_text = std::fs::read_to_string(&pid_file).expect("read pid file");
    let pid = pid_text.trim().parse::<u32>().expect("valid remote pid");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!process_exists(pid), "remote sleep process {pid} still running");
    let _ = std::fs::remove_file(&pid_file);
    manager.disconnect(&connection_id).await.unwrap();
}

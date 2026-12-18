use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::watch;

use crate::ssh::{ExecCleanupMode, SshManager};

pub const MAX_TOOL_OUTPUT_BYTES: usize = 64 * 1024;
pub const MAX_TOOL_OUTPUT_FOR_MODEL_CHARS: usize = 12_000;
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(15);

const READONLY_TOOL_NAMES: [&str; 6] = [
    "get_system_info",
    "get_metrics",
    "list_processes",
    "inspect_services",
    "inspect_ports",
    "read_journal",
];

/// 第一版唯一开放的写工具：重启指定的 systemd 服务。
///
/// 写工具默认不暴露给模型；即使暴露，调用也必须经过宿主侧审批闸门。
/// 命令由固定模板构造，参数仅接受受控服务名，绝不接受模型提供的 shell 片段。
const WRITE_TOOL_NAMES: [&str; 1] = ["restart_service"];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecution {
    pub ok: bool,
    pub output: String,
    pub exit_code: Option<u32>,
    pub truncated: bool,
    pub timed_out: bool,
    pub cancelled: bool,
    pub cleanup_mode: ExecCleanupMode,
}

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "get_system_info",
            "description": "Get OS, kernel, architecture, CPU, memory and disk information from the connected server.",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_metrics",
            "description": "Get CPU, memory, disk, network, TCP connection, uptime and load metrics.",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_processes",
            "description": "List top processes sorted by CPU usage.",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "inspect_services",
            "description": "Inspect failed and running systemd services and Docker containers.",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "inspect_ports",
            "description": "List listening TCP/UDP ports and owning processes when available.",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "read_journal",
            "description": "Read recent systemd journal errors, optionally for one unit.",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "unit": { "type": "string", "maxLength": 80 },
                    "lines": { "type": "integer", "minimum": 1, "maximum": 200 }
                },
                "additionalProperties": false
            }
        }),
    ]
}

pub fn is_readonly_tool(name: &str) -> bool {
    READONLY_TOOL_NAMES.contains(&name)
}

/// 是否为需要审批的写工具。写工具永远不进入默认只读工具清单。
pub fn is_write_tool(name: &str) -> bool {
    WRITE_TOOL_NAMES.contains(&name)
}

/// 写工具在 `tools/list` 中的定义（仅在宿主显式启用时才暴露给模型）。
pub fn write_tool_definitions() -> Vec<Value> {
    vec![json!({
        "name": "restart_service",
        "description": "Restart a systemd service on the connected server. Requires explicit user approval.",
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": true,
            "openWorldHint": false
        },
        "inputSchema": {
            "type": "object",
            "properties": {
                "unit": { "type": "string", "maxLength": 80 }
            },
            "required": ["unit"],
            "additionalProperties": false
        }
    })]
}

fn reject_unknown_fields(args: &Value, allowed: &[&str]) -> Result<(), String> {
    let object = args
        .as_object()
        .ok_or_else(|| "tool arguments must be a JSON object".to_string())?;
    if let Some(extra) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("unexpected tool argument: {extra}"));
    }
    Ok(())
}

fn valid_journal_unit(unit: &str) -> bool {
    !unit.is_empty()
        && unit.len() <= 80
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | '-' | ':'))
}

/// systemd 服务名校验：只允许字母数字、`_ . @ -`，禁止任何 shell 元字符。
fn valid_service_name(unit: &str) -> bool {
    !unit.is_empty()
        && unit.len() <= 80
        && unit.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | '-' | ':' | '\\')
        })
}

/// 构造写工具命令。仅接受受控参数，命令由固定模板生成，不接受 shell 片段。
pub fn build_write_tool_command(name: &str, args: &Value) -> Result<String, String> {
    if !is_write_tool(name) {
        return Err(format!("unknown write tool: {name}"));
    }
    match name {
        "restart_service" => {
            reject_unknown_fields(args, &["unit"])?;
            let unit = match args.get("unit") {
                Some(Value::String(value)) => value.trim(),
                _ => return Err("restart_service requires a string unit".into()),
            };
            if !valid_service_name(unit) {
                return Err("invalid systemd unit name".into());
            }
            Ok(format!(
                "systemctl restart {unit} 2>&1 && systemctl is-active {unit} 2>&1"
            ))
        }
        _ => unreachable!(),
    }
}

pub fn build_tool_command(name: &str, args: &Value) -> Result<String, String> {
    if !is_readonly_tool(name) {
        return Err(format!("unknown or non-read-only tool: {name}"));
    }
    match name {
        "get_system_info" => {
            reject_unknown_fields(args, &[])?;
            Ok("cat /etc/os-release 2>/dev/null; echo '---'; uname -a; echo '---'; nproc 2>/dev/null; echo '---'; free -b 2>/dev/null; echo '---'; df -klP 2>/dev/null".into())
        }
        "get_metrics" => {
            reject_unknown_fields(args, &[])?;
            Ok("top -bn1 2>/dev/null | sed -n '3p'; echo ---; free -b 2>/dev/null | sed -n '2p'; echo ---; df -klP 2>/dev/null; echo ---; awk 'NR>2 {rx+=$2;tx+=$10} END {print rx, tx}' /proc/net/dev 2>/dev/null; echo ---; awk 'FNR>1 {n++} END {print n+0}' /proc/net/tcp /proc/net/tcp6 2>/dev/null; echo ---; head -n1 /proc/uptime 2>/dev/null; echo ---; head -n1 /proc/loadavg 2>/dev/null".into())
        }
        "list_processes" => {
            reject_unknown_fields(args, &["limit"])?;
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20);
            if !(1..=50).contains(&limit) {
                return Err("limit must be between 1 and 50".into());
            }
            Ok(format!("ps aux --sort=-%cpu | head -n {}", limit + 1))
        }
        "inspect_services" => {
            reject_unknown_fields(args, &[])?;
            Ok("if command -v systemctl >/dev/null 2>&1; then systemctl --failed --no-pager 2>&1 | head -n 40; echo '---'; systemctl list-units --type=service --state=running --no-pager 2>&1 | head -n 40; else echo 'systemctl unavailable'; fi; echo '---'; if command -v docker >/dev/null 2>&1; then docker ps --format '{{.Names}}|{{.Status}}|{{.Image}}' 2>&1 | head -n 30; else echo 'docker unavailable'; fi".into())
        }
        "inspect_ports" => {
            reject_unknown_fields(args, &[])?;
            Ok("if command -v ss >/dev/null 2>&1; then ss -lntup 2>&1 | head -n 80; elif command -v netstat >/dev/null 2>&1; then netstat -lntup 2>&1 | head -n 80; else echo 'ss/netstat unavailable'; fi".into())
        }
        "read_journal" => {
            reject_unknown_fields(args, &["unit", "lines"])?;
            let lines = args.get("lines").and_then(Value::as_u64).unwrap_or(80);
            if !(1..=200).contains(&lines) {
                return Err("lines must be between 1 and 200".into());
            }
            let unit = match args.get("unit") {
                None | Some(Value::Null) => "",
                Some(Value::String(value)) => value.trim(),
                Some(_) => return Err("unit must be a string".into()),
            };
            if !unit.is_empty() && !valid_journal_unit(unit) {
                return Err("invalid journal unit name".into());
            }
            if unit.is_empty() {
                Ok(format!(
                    "journalctl -p err -n {lines} --no-pager 2>/dev/null"
                ))
            } else {
                Ok(format!(
                    "journalctl -u {unit} -n {lines} --no-pager 2>/dev/null"
                ))
            }
        }
        _ => unreachable!(),
    }
}

pub async fn execute_tool(
    ssh: &SshManager,
    connection_id: &str,
    name: &str,
    args: &Value,
    cancel: watch::Receiver<bool>,
) -> ToolExecution {
    let command = match build_tool_command(name, args) {
        Ok(command) => command,
        Err(error) => {
            return ToolExecution {
                ok: false,
                output: error,
                exit_code: None,
                truncated: false,
                timed_out: false,
                cancelled: false,
                cleanup_mode: ExecCleanupMode::NotNeeded,
            };
        }
    };

    let result = execute_command_tool(ssh, connection_id, &command, cancel).await;
    if result.cancelled || result.timed_out || result.truncated {
        log::warn!(
            "harness tool={name} conn={connection_id} cancelled={} timed_out={} truncated={} cleanup_mode={:?}",
            result.cancelled,
            result.timed_out,
            result.truncated,
            result.cleanup_mode
        );
    }
    result
}

/// 执行一条已经过固定模板构造与校验的命令。
///
/// 只读工具通过 `execute_tool` 进入；写工具经审批闸门校验后也走这里。
/// 命令始终由 Rust 侧模板生成，不接受模型提供的 shell 片段。
pub async fn execute_command_tool(
    ssh: &SshManager,
    connection_id: &str,
    command: &str,
    cancel: watch::Receiver<bool>,
) -> ToolExecution {

    match ssh
        .exec_command_capture_with_cancel(
            connection_id,
            command,
            TOOL_TIMEOUT,
            MAX_TOOL_OUTPUT_BYTES,
            cancel,
        )
        .await
    {
        Ok(capture) => {
            let mut output = String::new();
            if let Some(code) = capture.exit_code {
                output.push_str(&format!("exit_code: {code}\n"));
            }
            if capture.cancelled {
                output.push_str("cancelled: true\n");
            }
            if capture.timed_out {
                output.push_str("timed_out: true\n");
            }
            if capture.truncated {
                output.push_str("truncated: true\n");
            }
            if !capture.stdout.is_empty() {
                output.push_str(&capture.stdout);
            }
            if !capture.stderr.is_empty() {
                if !output.is_empty() && !output.ends_with('\n') {
                    output.push('\n');
                }
                output.push_str("[stderr]\n");
                output.push_str(&capture.stderr);
            }
            if output.trim().is_empty() {
                output.push_str("(no output)");
            }
            let ok = !capture.cancelled
                && !capture.timed_out
                && capture.exit_code.map(|code| code == 0).unwrap_or(true);
            ToolExecution {
                ok,
                output: truncate_for_model(&redact_sensitive_output(&output)),
                exit_code: capture.exit_code,
                truncated: capture.truncated,
                timed_out: capture.timed_out,
                cancelled: capture.cancelled,
                cleanup_mode: capture.cleanup_mode,
            }
        }
        Err(error) => ToolExecution {
            ok: false,
            output: format!("command failed: {error}"),
            exit_code: None,
            truncated: false,
            timed_out: false,
            cancelled: false,
            cleanup_mode: ExecCleanupMode::Unavailable,
        },
    }
}

pub fn truncate_for_model(text: &str) -> String {
    if text.chars().count() <= MAX_TOOL_OUTPUT_FOR_MODEL_CHARS {
        return text.to_string();
    }
    let mut out: String = text.chars().take(MAX_TOOL_OUTPUT_FOR_MODEL_CHARS).collect();
    out.push_str("\n...[output truncated]");
    out
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(next) = chars.next() {
                    if next == '\u{7}' {
                        break;
                    }
                    if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some(_) | None => {}
        }
    }
    out
}

fn redact_connection_credentials(line: &str) -> String {
    let mut result = line.to_string();
    let mut search_from = 0;
    while let Some(relative) = result[search_from..].find('@') {
        let at = search_from + relative;
        let token_start = result[..at]
            .rfind(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';'))
            .map(|idx| idx + 1)
            .unwrap_or(0);
        let authority_start = result[token_start..at]
            .rfind("://")
            .map(|idx| token_start + idx + 3)
            .unwrap_or(token_start);
        let Some(colon_offset) = result[authority_start..at].find(':') else {
            search_from = at + 1;
            continue;
        };
        let colon = authority_start + colon_offset;
        if colon + 1 >= at {
            search_from = at + 1;
            continue;
        }
        if &result[colon + 1..at] != "***" {
            result.replace_range(colon + 1..at, "***");
        }
        search_from = colon + 1 + "***".len() + 1;
    }
    result
}

fn contains_cloud_access_key(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() >= 20
        && (token.starts_with("AKIA") || token.starts_with("ASIA"))
        && bytes[4..20]
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

fn redact_cloud_keys(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if word.is_empty() {
            return;
        }
        let trimmed =
            word.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | ')' | ']' | '}'));
        if contains_cloud_access_key(trimmed) {
            out.push_str("[redacted cloud access key]");
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for ch in line.chars() {
        if ch.is_whitespace() {
            flush(&mut word, &mut out);
            out.push(ch);
        } else {
            word.push(ch);
        }
    }
    flush(&mut word, &mut out);
    out
}

fn redact_line(line: &str) -> String {
    let mut redacted = redact_connection_credentials(line);
    let lower = redacted.to_ascii_lowercase();
    let sensitive = [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "authorization",
        "private_key",
        "access_key",
    ];
    if sensitive.iter().any(|key| lower.contains(key)) {
        if let Some(pos) = redacted.find('=').or_else(|| redacted.find(':')) {
            let prefix_end = pos + 1;
            if prefix_end <= 160 {
                let suffix = &redacted[prefix_end..];
                if suffix.trim().is_empty() {
                    redacted.push_str(" ***");
                } else {
                    redacted.replace_range(prefix_end.., " ***");
                }
            } else {
                redacted = "[redacted sensitive line]".to_string();
            }
        } else {
            redacted = "[redacted sensitive line]".to_string();
        }
    }
    let lower = redacted.to_ascii_lowercase();
    if let Some(pos) = lower.find("bearer ") {
        let start = pos + "bearer ".len();
        let end = redacted[start..]
            .find(char::is_whitespace)
            .map(|offset| start + offset)
            .unwrap_or(redacted.len());
        if end > start {
            redacted.replace_range(start..end, "***");
        }
    }
    redact_cloud_keys(&redacted)
}

pub fn redact_sensitive_output(text: &str) -> String {
    let cleaned = strip_ansi(text);
    let mut out = Vec::new();
    let mut in_pem = false;
    for line in cleaned.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("-----BEGIN ") && trimmed.contains("PRIVATE KEY-----") {
            in_pem = true;
            out.push("[redacted private key]".to_string());
            continue;
        }
        if in_pem {
            if trimmed.contains("-----END ") && trimmed.contains("PRIVATE KEY-----") {
                in_pem = false;
            }
            continue;
        }
        out.push(redact_line(line));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_only_readonly_fixed_tools() {
        assert!(is_readonly_tool("inspect_ports"));
        assert!(!is_readonly_tool("exec_command"));
        assert!(!is_readonly_tool("write_file"));
        let definitions = tool_definitions();
        assert_eq!(definitions.len(), READONLY_TOOL_NAMES.len());
        for tool in definitions {
            assert_eq!(tool["annotations"]["readOnlyHint"], true);
            assert_eq!(tool["annotations"]["destructiveHint"], false);
            assert_eq!(tool["annotations"]["openWorldHint"], false);
        }
    }

    #[test]
    fn validates_tool_arguments_and_journal_units() {
        assert!(build_tool_command("list_processes", &json!({})).is_ok());
        assert!(build_tool_command("list_processes", &json!({"limit": 20})).is_ok());
        assert!(build_tool_command("list_processes", &json!({"limit": 0})).is_err());
        assert!(build_tool_command("list_processes", &json!({"limit": 51})).is_err());
        assert!(build_tool_command("read_journal", &json!({"unit": "nginx.service"})).is_ok());
        assert!(build_tool_command("read_journal", &json!({"unit": "nginx; rm -rf /"})).is_err());
        assert!(build_tool_command("inspect_ports", &json!({"command": "id"})).is_err());
        assert!(build_tool_command("exec_command", &json!({})).is_err());
    }

    #[test]
    fn write_tool_is_fixed_template_and_rejects_shell_injection() {
        assert!(is_write_tool("restart_service"));
        assert!(!is_readonly_tool("restart_service"));
        let command = build_write_tool_command("restart_service", &json!({"unit": "nginx.service"}))
            .expect("valid unit");
        assert_eq!(
            command,
            "systemctl restart nginx.service 2>&1 && systemctl is-active nginx.service 2>&1"
        );
        for injected in [
            "nginx; rm -rf /",
            "nginx && id",
            "nginx | sh",
            "$(id)",
            "nginx\nreboot",
            "../nginx",
        ] {
            assert!(
                build_write_tool_command("restart_service", &json!({"unit": injected})).is_err(),
                "shell fragment must be rejected: {injected}"
            );
        }
        assert!(build_write_tool_command("restart_service", &json!({})).is_err());
        assert!(build_write_tool_command("restart_service", &json!({"unit": 42})).is_err());
        assert!(build_write_tool_command("restart_service", &json!({"unit": "nginx", "x": 1})).is_err());
        assert!(build_write_tool_command("exec_command", &json!({})).is_err());
    }

    #[test]
    fn redacts_private_keys_tokens_and_cloud_keys() {
        let input = "password=abc123\nAuthorization: Bearer xyz\napi_key = sk-secret\nAKIAABCDEFGHIJKLMNOP normal\n-----BEGIN OPENSSH PRIVATE KEY-----\nsecret-body\n-----END OPENSSH PRIVATE KEY-----\nvisible";
        let output = redact_sensitive_output(input);
        assert!(!output.contains("abc123"));
        assert!(!output.contains("xyz"));
        assert!(!output.contains("sk-secret"));
        assert!(!output.contains("AKIAABCDEFGHIJKLMNOP"));
        assert!(!output.contains("secret-body"));
        assert!(output.contains("visible"));
    }

    #[test]
    fn redacts_connection_strings_and_ansi() {
        let input = "\u{1b}[31mERROR\u{1b}[0m postgres://admin:topsecret@db.internal:5432/app";
        let output = redact_sensitive_output(input);
        assert!(!output.contains('\u{1b}'));
        assert!(output.contains("ERROR"));
        assert!(!output.contains("topsecret"));
        assert!(output.contains("postgres://admin:***@db.internal:5432/app"));
    }

    #[test]
    fn truncation_counts_characters_not_bytes() {
        let input = "总".repeat(MAX_TOOL_OUTPUT_FOR_MODEL_CHARS + 5);
        let output = truncate_for_model(&input);
        assert!(output.ends_with("[output truncated]"));
    }
}

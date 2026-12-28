use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_type: String,
    pub password: Option<String>,
    pub private_key_path: Option<String>,
    pub private_key_passphrase: Option<String>,
    pub group_id: Option<String>,
    pub memo: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    pub encoding: String,
    /// 跳板机：复用另一已保存会话先连跳板，再经 direct-tcpip 到目标
    #[serde(default)]
    pub jump_session_id: Option<String>,
    /// 转发本地 SSH Agent 到远端（ssh -A 等价能力）
    #[serde(default)]
    pub agent_forward: bool,
    pub created_at: i64,
    pub last_connected_at: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInput {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_type: String,
    pub password: Option<String>,
    pub private_key_path: Option<String>,
    pub private_key_passphrase: Option<String>,
    pub group_id: Option<String>,
    pub memo: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    pub encoding: Option<String>,
    pub jump_session_id: Option<String>,
    pub agent_forward: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSession {
    pub connection_id: String,
    pub shell_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub ord: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupInput {
    pub name: String,
    pub parent_id: Option<String>,
}

// ---- 会话导入 / 导出 ----

/// 会话备份文件顶层结构（JSON）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionExport {
    pub app: String,
    pub version: u32,
    pub exported_at: i64,
    pub groups: Vec<Group>,
    pub sessions: Vec<Session>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionImportResult {
    pub groups_created: usize,
    pub sessions_created: usize,
    pub sessions_skipped: usize,
    /// 因密文无法用当前主密钥解密而被清空的密码字段数量
    pub secrets_cleared: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandHistory {
    pub id: String,
    pub session_id: String,
    pub command: String,
    pub executed_at: i64,
}

// ---- v0.3: 命令片段 ----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snippet {
    pub id: String,
    pub title: String,
    pub command: String,
    pub variables: String,
    pub group_ids: Vec<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnippetInput {
    pub title: String,
    pub command: String,
    pub variables: Option<String>,
    pub group_ids: Option<Vec<String>>,
}

// ---- v0.3: 端口转发 ----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForwardRule {
    pub id: String,
    pub rtype: String,
    pub name: String,
    pub local_host: String,
    pub local_port: u32,
    pub remote_host: String,
    pub remote_port: u32,
    pub session_id: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForwardRuleInput {
    pub rtype: String,
    pub name: String,
    pub local_host: Option<String>,
    pub local_port: u32,
    pub remote_host: Option<String>,
    pub remote_port: u32,
    pub session_id: Option<String>,
}

// ---- v0.3: 系统监控 ----

/// 主密码状态（安全设置）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MasterStatus {
    pub has_master: bool,
    pub unlocked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskInfo {
    pub mount: String,
    pub total: u64,
    pub used: u64,
    pub pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metrics {
    pub cpu: f64,
    pub mem_used: u64,
    pub mem_total: u64,
    pub disk_used_pct: f64,
    pub net_rx: u64,
    pub net_tx: u64,
    pub net_conns: u32,
    pub disks: Vec<DiskInfo>,
    /// 系统已运行时间（秒，/proc/uptime）
    pub uptime: f64,
    /// 系统负载（1/5/15 分钟，/proc/loadavg）
    pub load1: f64,
    pub load5: f64,
    pub load15: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcInfo {
    pub pid: u32,
    pub user: String,
    pub cpu: f64,
    pub mem: f64,
    pub cmd: String,
}

/// 服务器系统信息（系统信息模块）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SysInfo {
    pub os_name: String,
    pub os_version: String,
    pub kernel: String,
    pub arch: String,
    pub cpu_cores: u32,
    pub cpu_model: String,
    pub mem_total: u64,
    pub mem_used: u64,
    pub disks: Vec<DiskInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerIpInfo {
    pub address: String,
    pub family: String,
    pub interface: String,
    pub scope: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerIpAddresses {
    pub private: Vec<ServerIpInfo>,
    pub public: Vec<ServerIpInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerRegion {
    pub region: String,
    pub public_ip: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentHistorySession {
    pub id: String,
    pub connection_id: String,
    pub harness_id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub message_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentHistoryMessage {
    pub role: String,
    pub content: String,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentHistoryToolCall {
    #[serde(default)]
    pub turn_id: String,
    #[serde(default)]
    pub call_id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
    #[serde(default = "default_history_status")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn default_history_status() -> String {
    "ok".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentHistoryRecord {
    pub id: String,
    pub connection_id: String,
    pub harness_id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub message_count: usize,
    pub messages: Vec<AgentHistoryMessage>,
    #[serde(default)]
    pub tool_calls: Vec<AgentHistoryToolCall>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentHistoryMessageInput {
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub created_at: Option<i64>,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentHistorySaveInput {
    pub id: String,
    pub connection_id: String,
    pub harness_id: String,
    pub title: String,
    #[serde(default)]
    pub messages: Vec<AgentHistoryMessageInput>,
    #[serde(default)]
    pub tool_calls: Vec<AgentHistoryToolCall>,
}

/// Agent 写操作审计记录。
///
/// `arguments` 与 `output` 由调用方保证已脱敏 / 截断，本结构不做二次处理；
/// 持久化层只负责如实落库，避免把凭证原文写入数据库。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentAuditEntry {
    #[serde(default)]
    pub id: Option<i64>,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub tool_name: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
    pub decision: String,
    pub result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub created_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_session() -> Session {
        Session {
            id: "s1".into(),
            name: "prod".into(),
            host: "1.2.3.4".into(),
            port: 22,
            username: "root".into(),
            auth_type: "password".into(),
            password: Some("secret".into()),
            private_key_path: None,
            private_key_passphrase: None,
            group_id: Some("g1".into()),
            memo: None,
            region: None,
            encoding: "utf-8".into(),
            jump_session_id: None,
            agent_forward: false,
            created_at: 123,
            last_connected_at: None,
        }
    }

    /// 会话备份 JSON 序列化 / 反序列化回环（导出 -> 导入互通）。
    #[test]
    fn session_export_json_roundtrip() {
        let exp = SessionExport {
            app: "termix".into(),
            version: 1,
            exported_at: 123,
            groups: vec![Group {
                id: "g1".into(),
                name: "生产".into(),
                parent_id: None,
                ord: 0,
            }],
            sessions: vec![sample_session()],
        };
        let json = serde_json::to_string(&exp).expect("serialize");
        // camelCase 命名
        assert!(json.contains("\"exportedAt\""));
        let back: SessionExport = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.app, "termix");
        assert_eq!(back.version, 1);
        assert_eq!(back.groups.len(), 1);
        assert_eq!(back.groups[0].name, "生产");
        assert_eq!(back.sessions.len(), 1);
        assert_eq!(back.sessions[0].name, "prod");
        assert_eq!(back.sessions[0].password.as_deref(), Some("secret"));
        assert_eq!(back.sessions[0].group_id.as_deref(), Some("g1"));
    }

    /// 非 Termix 备份文件应缺少 app 标识（导入侧据此拒绝）。
    #[test]
    fn foreign_backup_rejected_by_app_field() {
        let foreign = r#"{"app":"other","version":1,"exportedAt":0,"groups":[],"sessions":[]}"#;
        let parsed: SessionExport = serde_json::from_str(foreign).expect("parse");
        assert_ne!(parsed.app, "termix");
    }
}

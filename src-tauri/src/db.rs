use rusqlite::{params, Connection};
use std::path::Path;
use std::sync::Mutex;

use crate::models::{
    CommandHistory, ForwardRule, ForwardRuleInput, Group, GroupInput, Session, SessionInput,
    Snippet, SnippetInput,
};

pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &str) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS groups (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, parent_id TEXT, ord INTEGER DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, host TEXT NOT NULL, port INTEGER,
                username TEXT, auth_type TEXT, password TEXT, private_key_path TEXT,
                private_key_passphrase TEXT, group_id TEXT, memo TEXT, encoding TEXT,
                created_at INTEGER, last_connected_at INTEGER,
                jump_session_id TEXT, agent_forward INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS command_history (
                id TEXT PRIMARY KEY, session_id TEXT, command TEXT, executed_at INTEGER
            );
            CREATE TABLE IF NOT EXISTS snippets (
                id TEXT PRIMARY KEY, title TEXT, command TEXT, variables TEXT,
                group_id TEXT, created_at INTEGER
            );
            CREATE TABLE IF NOT EXISTS snippet_groups (
                snippet_id TEXT NOT NULL, group_id TEXT NOT NULL,
                PRIMARY KEY (snippet_id, group_id)
            );
            CREATE INDEX IF NOT EXISTS idx_snippet_groups_group
                ON snippet_groups(group_id);
            CREATE TABLE IF NOT EXISTS forward_rules (
                id TEXT PRIMARY KEY, rtype TEXT, name TEXT, local_host TEXT, local_port INTEGER,
                remote_host TEXT, remote_port INTEGER, session_id TEXT, enabled INTEGER DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS app_settings (
                key TEXT PRIMARY KEY, value TEXT
            );
            CREATE TABLE IF NOT EXISTS host_keys (
                host_port TEXT PRIMARY KEY, host TEXT NOT NULL, port INTEGER NOT NULL,
                fingerprint TEXT NOT NULL, trusted_at INTEGER
            );",
        )
        .map_err(|e| e.to_string())?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        // 存量库兼容：为旧版本建的 sessions 表补认证三件套字段
        db.ensure_session_auth_columns()?;
        // 旧版 snippets.group_id 迁移到多对多关系表，保留原列以兼容降级使用。
        db.migrate_snippet_groups()?;
        db.deduplicate_snippet_groups()?;
        db.deduplicate_snippets()?;
        Ok(db)
    }

    /// 通过 SQLite VACUUM INTO 生成一致性快照，供切换数据目录使用。
    pub fn backup_to(&self, target: &Path) -> Result<(), String> {
        if target.exists() {
            return Err("目标数据库已存在".into());
        }
        let c = self.conn.lock().unwrap();
        c.execute("VACUUM INTO ?1", params![target.to_string_lossy()])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 存量数据库迁移：sessions 缺列时补列（新库建表已包含，走个空循环）。
    /// SQLite 不支持 ADD COLUMN IF NOT EXISTS，故先查 PRAGMA 再补。
    fn ensure_session_auth_columns(&self) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c
            .prepare("PRAGMA table_info(sessions)")
            .map_err(|e| e.to_string())?;
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        drop(stmt);
        if !cols.iter().any(|c| c == "jump_session_id") {
            c.execute("ALTER TABLE sessions ADD COLUMN jump_session_id TEXT", [])
                .map_err(|e| e.to_string())?;
        }
        if !cols.iter().any(|c| c == "agent_forward") {
            c.execute(
                "ALTER TABLE sessions ADD COLUMN agent_forward INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .map_err(|e| e.to_string())?;
        }
        drop(c);
        Ok(())
    }

    fn migrate_snippet_groups(&self) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT OR IGNORE INTO snippet_groups (snippet_id, group_id)
             SELECT id, group_id FROM snippets
             WHERE group_id IS NOT NULL AND trim(group_id) <> ''",
            [],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn deduplicate_snippet_groups(&self) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "DELETE FROM snippet_groups
             WHERE rowid NOT IN (
               SELECT MIN(rowid)
               FROM snippet_groups
               GROUP BY snippet_id, group_id
             )",
            [],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 历史版本允许同一命令保存多条；启动时按命令合并重复项并保留一条。
    fn deduplicate_snippets(&self) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "DELETE FROM snippets
             WHERE id IN (
               SELECT s.id
               FROM snippets s
               JOIN (
                 SELECT trim(command) AS command_key, MIN(created_at) AS oldest, MIN(id) AS keep_id
                 FROM snippets
                 GROUP BY trim(command)
               ) first ON first.command_key = trim(s.command)
               WHERE s.id != first.keep_id
                 AND (s.created_at > first.oldest
                   OR (s.created_at = first.oldest AND s.id > first.keep_id))
             )",
            [],
        )
        .map_err(|e| e.to_string())?;
        c.execute(
            "DELETE FROM snippet_groups
             WHERE snippet_id NOT IN (SELECT id FROM snippets)",
            [],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_sessions(&self) -> Result<Vec<Session>, String> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c
            .prepare(
                "SELECT id,name,host,port,username,auth_type,password,private_key_path,private_key_passphrase,group_id,memo,encoding,jump_session_id,agent_forward,created_at,last_connected_at FROM sessions ORDER BY (last_connected_at IS NULL), last_connected_at DESC, name",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt.query_map([], |r| {
            Ok(Session {
                id: r.get(0)?,
                name: r.get(1)?,
                host: r.get(2)?,
                port: r.get(3)?,
                username: r.get(4)?,
                auth_type: r.get(5)?,
                password: r.get(6)?,
                private_key_path: r.get(7)?,
                private_key_passphrase: r.get(8)?,
                group_id: r.get(9)?,
                memo: r.get(10)?,
                encoding: r.get(11)?,
                jump_session_id: r.get(12)?,
                agent_forward: r.get::<_, i64>(13).map(|v| v != 0)?,
                created_at: r.get(14)?,
                last_connected_at: r.get(15)?,
            })
        })
        .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    pub fn create_session(&self, input: SessionInput) -> Result<String, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        let encoding = input.encoding.unwrap_or_else(|| "utf-8".into());
        let agent_forward: i64 = if input.agent_forward.unwrap_or(false) { 1 } else { 0 };
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO sessions (id,name,host,port,username,auth_type,password,private_key_path,private_key_passphrase,group_id,memo,encoding,jump_session_id,agent_forward,created_at,last_connected_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,NULL)",
            params![
                id, input.name, input.host, input.port, input.username, input.auth_type,
                input.password, input.private_key_path, input.private_key_passphrase,
                input.group_id, input.memo, encoding, input.jump_session_id, agent_forward, now
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(id)
    }

    pub fn update_session(&self, id: &str, input: SessionInput) -> Result<(), String> {
        let encoding = input.encoding.unwrap_or_else(|| "utf-8".into());
        let agent_forward: i64 = if input.agent_forward.unwrap_or(false) { 1 } else { 0 };
        let c = self.conn.lock().unwrap();
        c.execute(
            "UPDATE sessions SET name=?,host=?,port=?,username=?,auth_type=?,password=?,private_key_path=?,private_key_passphrase=?,group_id=?,memo=?,encoding=?,jump_session_id=?,agent_forward=? WHERE id=?",
            params![
                input.name, input.host, input.port, input.username, input.auth_type,
                input.password, input.private_key_path, input.private_key_passphrase,
                input.group_id, input.memo, encoding, input.jump_session_id, agent_forward, id
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 在单个事务中批量更新会话：任意一条失败整体回滚。
    pub fn update_sessions_atomic(
        &self,
        updates: Vec<(String, SessionInput)>,
    ) -> Result<(), String> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction().map_err(|e| e.to_string())?;
        apply_session_updates(&tx, updates)?;
        tx.commit().map_err(|e| e.to_string())
    }

    /// 轮换主密码：会话密文与新的 salt/verify 在同一个事务里提交。
    /// 任一步失败整体回滚，绝不会出现「密文已换、salt 没换」的不可解密状态。
    pub fn rotate_master_key(
        &self,
        updates: Vec<(String, SessionInput)>,
        salt_hex: &str,
        verify_ct: &str,
    ) -> Result<(), String> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction().map_err(|e| e.to_string())?;
        apply_session_updates(&tx, updates)?;
        upsert_setting(&tx, "master_salt", salt_hex)?;
        upsert_setting(&tx, "master_verify", verify_ct)?;
        tx.commit().map_err(|e| e.to_string())
    }

    /// 清除主密码：会话解密回明文与删除 salt/verify 在同一个事务里提交。
    pub fn clear_master_key(
        &self,
        updates: Vec<(String, SessionInput)>,
    ) -> Result<(), String> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction().map_err(|e| e.to_string())?;
        apply_session_updates(&tx, updates)?;
        tx.execute(
            "DELETE FROM app_settings WHERE key IN ('master_salt','master_verify')",
            [],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    /// 仅调整会话所属分组，不触碰密码等加密字段。
    pub fn move_session(&self, id: &str, group_id: Option<&str>) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "UPDATE sessions SET group_id=? WHERE id=?",
            params![group_id, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_session(&self, id: &str) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute("DELETE FROM sessions WHERE id=?", params![id])
            .map_err(|e| e.to_string())?;
        c.execute("DELETE FROM command_history WHERE session_id=?", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn touch_session(&self, id: &str) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "UPDATE sessions SET last_connected_at=? WHERE id=?",
            params![now_ms(), id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_groups(&self) -> Result<Vec<Group>, String> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c
            .prepare("SELECT id,name,parent_id,ord FROM groups ORDER BY ord,name")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Group {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    parent_id: r.get(2)?,
                    ord: r.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    pub fn create_group(&self, input: GroupInput) -> Result<String, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO groups (id,name,parent_id,ord) VALUES (?,?,?,0)",
            params![id, input.name, input.parent_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(id)
    }

    pub fn update_group(&self, id: &str, input: GroupInput) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "UPDATE groups SET name=?, parent_id=? WHERE id=?",
            params![input.name, input.parent_id, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_group(&self, id: &str) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute("DELETE FROM snippet_groups WHERE group_id=?", params![id])
            .map_err(|e| e.to_string())?;
        c.execute(
            "UPDATE snippets SET group_id=NULL WHERE group_id=?",
            params![id],
        )
        .map_err(|e| e.to_string())?;
        c.execute("DELETE FROM groups WHERE id=?", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_history(&self, session_id: &str, limit: u32) -> Result<Vec<CommandHistory>, String> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c
            .prepare(
                "SELECT id,session_id,command,executed_at FROM command_history WHERE session_id=? ORDER BY executed_at DESC LIMIT ?",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![session_id, limit], |r| {
                Ok(CommandHistory {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    command: r.get(2)?,
                    executed_at: r.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    pub fn add_history(&self, session_id: &str, command: &str) -> Result<String, String> {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return Ok(String::new());
        }
        let id = uuid::Uuid::new_v4().to_string();
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO command_history (id,session_id,command,executed_at) VALUES (?,?,?,?)",
            params![id, session_id, trimmed, now_ms()],
        )
        .map_err(|e| e.to_string())?;
        // 限制每个会话最多保留最新的 50 条历史记录
        let _ = c.execute(
            "DELETE FROM command_history WHERE session_id=? AND id NOT IN (
                SELECT id FROM command_history WHERE session_id=? ORDER BY executed_at DESC LIMIT 50
            )",
            params![session_id, session_id],
        );
        Ok(id)
    }

    pub fn clear_history(&self, session_id: &str) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "DELETE FROM command_history WHERE session_id=?",
            params![session_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    // ---- v0.3: 命令片段 ----

    pub fn list_snippets(&self) -> Result<Vec<Snippet>, String> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c
            .prepare(
                "SELECT s.id,s.title,s.command,s.variables,
                        COALESCE(GROUP_CONCAT(sg.group_id, '|'), ''),s.created_at
                 FROM snippets s
                 LEFT JOIN snippet_groups sg ON sg.snippet_id=s.id
                 GROUP BY s.id
                 ORDER BY s.created_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                let mut group_ids: Vec<String> = r
                    .get::<_, String>(4)?
                    .split('|')
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
                    .collect();
                group_ids.sort();
                Ok(Snippet {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    command: r.get(2)?,
                    variables: r.get(3)?,
                    group_ids,
                    created_at: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    pub fn create_snippet(&self, input: SnippetInput) -> Result<String, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        let variables = input.variables.unwrap_or_else(|| "[]".into());
        let mut group_ids = input.group_ids.unwrap_or_default();
        group_ids.sort();
        group_ids.dedup();
        let legacy_group_id = group_ids.first().cloned();
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO snippets (id,title,command,variables,group_id,created_at) VALUES (?,?,?,?,?,?)",
            params![
                id,
                input.title,
                input.command,
                variables,
                legacy_group_id,
                now
            ],
        )
        .map_err(|e| e.to_string())?;
        for group_id in &group_ids {
            tx.execute(
                "INSERT OR IGNORE INTO snippet_groups (snippet_id,group_id) VALUES (?,?)",
                params![id, group_id],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(id)
    }

    pub fn update_snippet(&self, id: &str, input: SnippetInput) -> Result<(), String> {
        let variables = input.variables.unwrap_or_else(|| "[]".into());
        let mut group_ids = input.group_ids.unwrap_or_default();
        group_ids.sort();
        group_ids.dedup();
        let legacy_group_id = group_ids.first().cloned();
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE snippets SET title=?,command=?,variables=?,group_id=? WHERE id=?",
            params![input.title, input.command, variables, legacy_group_id, id],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM snippet_groups WHERE snippet_id=?",
            params![id],
        )
        .map_err(|e| e.to_string())?;
        for group_id in &group_ids {
            tx.execute(
                "INSERT OR IGNORE INTO snippet_groups (snippet_id,group_id) VALUES (?,?)",
                params![id, group_id],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_snippet(&self, id: &str) -> Result<(), String> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction().map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM snippet_groups WHERE snippet_id=?", params![id])
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM snippets WHERE id=?", params![id])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_snippets(&self, ids: &[String]) -> Result<(), String> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction().map_err(|e| e.to_string())?;
        for id in ids {
            tx.execute("DELETE FROM snippet_groups WHERE snippet_id=?", params![id])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM snippets WHERE id=?", params![id])
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    // ---- v0.3: 端口转发规则 ----

    pub fn list_forwards(&self) -> Result<Vec<ForwardRule>, String> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c
            .prepare(
                "SELECT id,rtype,name,local_host,local_port,remote_host,remote_port,session_id,enabled FROM forward_rules ORDER BY name",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ForwardRule {
                    id: r.get(0)?,
                    rtype: r.get(1)?,
                    name: r.get(2)?,
                    local_host: r.get(3)?,
                    local_port: r.get(4)?,
                    remote_host: r.get(5)?,
                    remote_port: r.get(6)?,
                    session_id: r.get(7)?,
                    enabled: r.get::<_, i64>(8)? != 0,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    pub fn create_forward(&self, input: ForwardRuleInput) -> Result<String, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let local_host = input.local_host.unwrap_or_else(|| "127.0.0.1".into());
        let remote_host = input.remote_host.unwrap_or_default();
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO forward_rules (id,rtype,name,local_host,local_port,remote_host,remote_port,session_id,enabled) VALUES (?,?,?,?,?,?,?,?,0)",
            params![id, input.rtype, input.name, local_host, input.local_port, remote_host, input.remote_port, input.session_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(id)
    }

    pub fn update_forward(&self, id: &str, input: ForwardRuleInput) -> Result<(), String> {
        let local_host = input.local_host.unwrap_or_else(|| "127.0.0.1".into());
        let remote_host = input.remote_host.unwrap_or_default();
        let c = self.conn.lock().unwrap();
        c.execute(
            "UPDATE forward_rules SET rtype=?,name=?,local_host=?,local_port=?,remote_host=?,remote_port=?,session_id=? WHERE id=?",
            params![input.rtype, input.name, local_host, input.local_port, remote_host, input.remote_port, input.session_id, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_forward(&self, id: &str) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute("DELETE FROM forward_rules WHERE id=?", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn set_forward_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "UPDATE forward_rules SET enabled=? WHERE id=?",
            params![if enabled { 1 } else { 0 }, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    // ---- 应用级设置（主密码盐/校验等） ----

    pub fn get_setting(&self, key: &str) -> Option<String> {
        let c = self.conn.lock().unwrap();
        c.query_row("SELECT value FROM app_settings WHERE key=?", params![key], |r| {
            r.get(0)
        })
        .ok()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO app_settings (key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn remove_setting(&self, key: &str) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        c.execute("DELETE FROM app_settings WHERE key=?", params![key])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // ---- 主机密钥（TOFU：首次信任后校验指纹） ----

    /// 查询已信任的主机密钥指纹；未信任返回 None。
    pub fn get_host_key(&self, host: &str, port: u16) -> Result<Option<String>, String> {
        let c = self.conn.lock().unwrap();
        c.query_row(
            "SELECT fingerprint FROM host_keys WHERE host=? AND port=?",
            params![host, port],
            |r| r.get(0),
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            _ => Err(e.to_string()),
        })
    }

    /// 记录信任的主机密钥指纹（首次连接确认后写入）。
    pub fn set_host_key(&self, host: &str, port: u16, fingerprint: &str) -> Result<(), String> {
        let c = self.conn.lock().unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        c.execute(
            "INSERT INTO host_keys (host_port,host,port,fingerprint,trusted_at)
             VALUES (?,?,?,?,?)
             ON CONFLICT(host_port) DO UPDATE SET fingerprint=excluded.fingerprint, trusted_at=excluded.trusted_at",
            params![format!("{host}:{port}"), host, port, fingerprint, now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// 在事务里批量写入会话更新；调用方负责 commit/rollback。
fn apply_session_updates(
    tx: &rusqlite::Transaction<'_>,
    updates: Vec<(String, SessionInput)>,
) -> Result<(), String> {
    for (id, input) in updates {
        let encoding = input.encoding.unwrap_or_else(|| "utf-8".into());
        let agent_forward: i64 = if input.agent_forward.unwrap_or(false) { 1 } else { 0 };
        tx.execute(
            "UPDATE sessions SET name=?,host=?,port=?,username=?,auth_type=?,password=?,private_key_path=?,private_key_passphrase=?,group_id=?,memo=?,encoding=?,jump_session_id=?,agent_forward=? WHERE id=?",
            params![
                input.name, input.host, input.port, input.username, input.auth_type,
                input.password, input.private_key_path, input.private_key_passphrase,
                input.group_id, input.memo, encoding, input.jump_session_id, agent_forward, id
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 在事务里写入 app_settings（存在则更新）。
fn upsert_setting(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    value: &str,
) -> Result<(), String> {
    tx.execute(
        "INSERT INTO app_settings(key,value) VALUES(?,?)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_db() -> Db {
        Db::open(":memory:").unwrap()
    }

    #[test]
    fn backup_to_creates_consistent_snapshot() {
        let db = test_db();
        db.create_group(GroupInput {
            name: "生产".into(),
            parent_id: None,
        })
        .unwrap();
        let target = std::env::temp_dir().join(format!(
            "termix-db-backup-{}-{}.db",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_file(&target);
        db.backup_to(&target).unwrap();
        let copy = Db::open(target.to_str().unwrap()).unwrap();
        assert_eq!(copy.list_groups().unwrap()[0].name, "生产");
        let _ = std::fs::remove_file(&target);
    }

    fn session_input(name: &str) -> SessionInput {
        SessionInput {
            name: name.into(),
            host: "192.168.1.10".into(),
            port: 22,
            username: "root".into(),
            auth_type: "password".into(),
            password: Some("secret".into()),
            private_key_path: None,
            private_key_passphrase: None,
            group_id: None,
            memo: None,
            encoding: None,
            jump_session_id: None,
            agent_forward: None,
        }
    }

    #[test]
    fn update_sessions_atomic_updates_all_rows() {
        let db = test_db();
        let a = db.create_session(session_input("a")).unwrap();
        let b = db.create_session(session_input("b")).unwrap();

        let mut ia = session_input("a2");
        ia.password = Some("p2".into());
        let ib = session_input("b2");
        db.update_sessions_atomic(vec![(a.clone(), ia), (b.clone(), ib)])
            .unwrap();

        let list = db.list_sessions().unwrap();
        let na = list.iter().find(|s| s.id == a).unwrap();
        let nb = list.iter().find(|s| s.id == b).unwrap();
        assert_eq!(na.name, "a2");
        assert_eq!(na.password.as_deref(), Some("p2"));
        assert_eq!(nb.name, "b2");
    }

    #[test]
    fn update_sessions_atomic_accepts_empty_batch() {
        let db = test_db();
        db.update_sessions_atomic(vec![]).unwrap();
    }

    #[test]
    fn rotate_master_key_commits_settings_with_sessions() {
        let db = test_db();
        let id = db.create_session(session_input("a")).unwrap();
        db.rotate_master_key(
            vec![(id.clone(), session_input("a2"))],
            "salt-hex",
            "verify-ct",
        )
        .unwrap();

        assert_eq!(db.get_setting("master_salt").as_deref(), Some("salt-hex"));
        assert_eq!(db.get_setting("master_verify").as_deref(), Some("verify-ct"));
        assert_eq!(db.list_sessions().unwrap()[0].name, "a2");
    }

    #[test]
    fn clear_master_key_removes_settings_with_sessions() {
        let db = test_db();
        let id = db.create_session(session_input("a")).unwrap();
        db.set_setting("master_salt", "s").unwrap();
        db.set_setting("master_verify", "v").unwrap();

        db.clear_master_key(vec![(id.clone(), session_input("a2"))])
            .unwrap();

        assert!(db.get_setting("master_salt").is_none());
        assert!(db.get_setting("master_verify").is_none());
        assert_eq!(db.list_sessions().unwrap()[0].name, "a2");
    }

    #[test]
    fn session_crud_roundtrip() {
        let db = test_db();
        assert!(db.list_sessions().unwrap().is_empty());

        let id = db.create_session(session_input("prod")).unwrap();
        let list = db.list_sessions().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "prod");
        assert_eq!(list[0].host, "192.168.1.10");
        assert_eq!(list[0].port, 22);
        assert_eq!(list[0].encoding, "utf-8");
        assert!(list[0].last_connected_at.is_none());

        // update
        let mut input = session_input("prod-renamed");
        input.encoding = Some("gbk".into());
        db.update_session(&id, input).unwrap();
        let list = db.list_sessions().unwrap();
        assert_eq!(list[0].name, "prod-renamed");
        assert_eq!(list[0].encoding, "gbk");

        // touch
        db.touch_session(&id).unwrap();
        assert!(db.list_sessions().unwrap()[0].last_connected_at.is_some());

        // move group without touching other fields
        let gid = db
            .create_group(GroupInput {
                name: "测试".into(),
                parent_id: None,
            })
            .unwrap();
        db.move_session(&id, Some(&gid)).unwrap();
        let moved = db.list_sessions().unwrap();
        assert_eq!(moved[0].group_id.as_deref(), Some(gid.as_str()));
        assert_eq!(moved[0].password.as_deref(), Some("secret"));
        db.move_session(&id, None).unwrap();
        assert!(db.list_sessions().unwrap()[0].group_id.is_none());

        // delete
        db.delete_session(&id).unwrap();
        assert!(db.list_sessions().unwrap().is_empty());
    }

    #[test]
    fn session_auth_fields_roundtrip() {
        let db = test_db();
        let mut input = session_input("jump-prod");
        input.auth_type = "keyboard".into();
        input.jump_session_id = Some("jump-id".into());
        input.agent_forward = Some(true);
        let id = db.create_session(input).unwrap();
        let list = db.list_sessions().unwrap();
        assert_eq!(list[0].auth_type, "keyboard");
        assert_eq!(list[0].jump_session_id.as_deref(), Some("jump-id"));
        assert!(list[0].agent_forward);

        let mut input = session_input("jump-prod");
        input.agent_forward = Some(false);
        db.update_session(&id, input).unwrap();
        let list = db.list_sessions().unwrap();
        assert!(list[0].jump_session_id.is_none());
        assert!(!list[0].agent_forward);
    }

    #[test]
    fn legacy_sessions_table_migrates_auth_columns() {
        // 模拟旧版本建的表（无认证三件套字段）：open 应自动补列且读写正常
        let path = std::env::temp_dir().join(format!(
            "termix-migrate-test-{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, host TEXT NOT NULL, port INTEGER,
                username TEXT, auth_type TEXT, password TEXT, private_key_path TEXT,
                private_key_passphrase TEXT, group_id TEXT, memo TEXT, encoding TEXT,
                created_at INTEGER, last_connected_at INTEGER
            );",
        )
        .unwrap();
        drop(conn);
        let db = Db::open(path.to_str().unwrap()).unwrap();
        let mut input = session_input("migrated");
        input.jump_session_id = Some("j".into());
        input.agent_forward = Some(true);
        let id = db.create_session(input).unwrap();
        let list = db.list_sessions().unwrap();
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].jump_session_id.as_deref(), Some("j"));
        assert!(list[0].agent_forward);
        drop(db);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn list_sessions_orders_recent_connections_first() {
        let db = test_db();
        let older = db.create_session(session_input("zeta")).unwrap();
        db.create_session(session_input("alpha")).unwrap();
        let recent = db.create_session(session_input("beta")).unwrap();

        db.touch_session(&older).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        db.touch_session(&recent).unwrap();

        let names: Vec<String> = db
            .list_sessions()
            .unwrap()
            .into_iter()
            .map(|session| session.name)
            .collect();
        assert_eq!(names, vec!["beta", "zeta", "alpha"]);
    }

    #[test]
    fn group_crud() {
        let db = test_db();
        let id = db.create_group(GroupInput { name: "生产".into(), parent_id: None }).unwrap();
        let groups = db.list_groups().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "生产");
        assert!(groups[0].parent_id.is_none());
        assert_eq!(groups[0].ord, 0);

        db.update_group(&id, GroupInput { name: "生产环境".into(), parent_id: None })
            .unwrap();
        assert_eq!(db.list_groups().unwrap()[0].name, "生产环境");

        db.delete_group(&id).unwrap();
        assert!(db.list_groups().unwrap().is_empty());
    }

    #[test]
    fn history_add_list_clear() {
        let db = test_db();
        let sid = db.create_session(session_input("h")).unwrap();

        db.add_history(&sid, "ls -la").unwrap();
        db.add_history(&sid, "df -h").unwrap();
        db.add_history(&sid, "free -m").unwrap();

        let all = db.list_history(&sid, 50).unwrap();
        assert_eq!(all.len(), 3);
        // 毫秒级时间戳下同批插入可能执行时间相同，因此只校验内容集合
        let mut cmds: Vec<&str> = all.iter().map(|h| h.command.as_str()).collect();
        cmds.sort();
        assert_eq!(cmds, vec!["df -h", "free -m", "ls -la"]);

        // limit 生效
        let two = db.list_history(&sid, 2).unwrap();
        assert_eq!(two.len(), 2);

        // 其他会话的历史不影响
        let other = db.create_session(session_input("other")).unwrap();
        assert!(db.list_history(&other, 50).unwrap().is_empty());

        // 验证超过 50 条时自动淘汰旧记录，最多保留 50 条
        for i in 0..60 {
            db.add_history(&sid, &format!("cmd_{i}")).unwrap();
        }
        let capped = db.list_history(&sid, 100).unwrap();
        assert_eq!(capped.len(), 50);

        db.clear_history(&sid).unwrap();
        assert!(db.list_history(&sid, 50).unwrap().is_empty());
    }

    #[test]
    fn delete_session_cascades_history() {
        let db = test_db();
        let sid = db.create_session(session_input("h")).unwrap();
        db.add_history(&sid, "top").unwrap();
        db.delete_session(&sid).unwrap();
        assert!(db.list_history(&sid, 50).unwrap().is_empty());
    }

    #[test]
    fn snippet_crud() {
        let db = test_db();
        let g1 = db
            .create_group(GroupInput {
                name: "生产".into(),
                parent_id: None,
            })
            .unwrap();
        let g2 = db
            .create_group(GroupInput {
                name: "测试".into(),
                parent_id: None,
            })
            .unwrap();
        let id = db
            .create_snippet(SnippetInput {
                title: "重启服务".into(),
                command: "sudo systemctl restart nginx".into(),
                variables: None,
                group_ids: Some(vec![g1.clone(), g2.clone()]),
            })
            .unwrap();
        let list = db.list_snippets().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "重启服务");
        assert_eq!(list[0].group_ids.len(), 2);
        // variables 默认存 "[]"
        assert_eq!(list[0].variables, "[]");

        db.update_snippet(
            &id,
            SnippetInput {
                title: "重启服务v2".into(),
                command: "sudo systemctl restart nginx && echo done".into(),
                variables: Some("[{\"k\":\"port\",\"v\":\"8080\"}]".into()),
                group_ids: Some(vec![g2.clone()]),
            },
        )
        .unwrap();
        let list = db.list_snippets().unwrap();
        assert_eq!(list[0].title, "重启服务v2");
        assert_eq!(list[0].group_ids, vec![g2.clone()]);
        assert!(list[0].variables.contains("8080"));

        db.delete_group(&g2).unwrap();
        assert!(db.list_snippets().unwrap()[0].group_ids.is_empty());

        db.delete_snippet(&id).unwrap();
        assert!(db.list_snippets().unwrap().is_empty());
    }

    #[test]
    fn legacy_snippet_group_is_migrated() {
        let db = test_db();
        let group_id = db
            .create_group(GroupInput {
                name: "历史分组".into(),
                parent_id: None,
            })
            .unwrap();
        let snippet_id = db
            .create_snippet(SnippetInput {
                title: "legacy".into(),
                command: "echo legacy".into(),
                variables: None,
                group_ids: Some(vec![group_id.clone()]),
            })
            .unwrap();
        {
            let c = db.conn.lock().unwrap();
            c.execute("DELETE FROM snippet_groups", []).unwrap();
            c.execute(
                "UPDATE snippets SET group_id=? WHERE id=?",
                params![group_id, snippet_id],
            )
            .unwrap();
        }
        db.migrate_snippet_groups().unwrap();
        assert_eq!(
            db.list_snippets().unwrap()[0].group_ids,
            vec![group_id]
        );
    }

    #[test]
    fn duplicate_snippet_group_links_are_deduplicated() {
        let db = test_db();
        let group_id = db
            .create_group(GroupInput {
                name: "生产".into(),
                parent_id: None,
            })
            .unwrap();
        let snippet_id = db
            .create_snippet(SnippetInput {
                title: "重复关联".into(),
                command: "echo dup".into(),
                variables: None,
                group_ids: Some(vec![group_id.clone()]),
            })
            .unwrap();
        {
            let c = db.conn.lock().unwrap();
            // 当前 schema 已有复合主键；只有模拟旧库的无主键结构，
            // 才能真实复现同一对关联被写入两次的历史脏数据。
            c.execute("DROP TABLE snippet_groups", []).unwrap();
            c.execute(
                "CREATE TABLE snippet_groups (
                   snippet_id TEXT NOT NULL,
                   group_id TEXT NOT NULL
                 )",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO snippet_groups (snippet_id,group_id) VALUES (?,?)",
                params![snippet_id, group_id],
            )
            .unwrap();
            c.execute(
                "INSERT OR IGNORE INTO snippet_groups (snippet_id,group_id) VALUES (?,?)",
                params![snippet_id, group_id],
            )
            .unwrap();
        }
        db.deduplicate_snippet_groups().unwrap();
        assert_eq!(db.list_snippets().unwrap()[0].group_ids, vec![group_id]);
    }

    #[test]
    fn duplicate_snippets_with_the_same_command_are_removed() {
        let db = test_db();
        let group_id = db
            .create_group(GroupInput {
                name: "生产".into(),
                parent_id: None,
            })
            .unwrap();
        let created_at = 1_000;
        let mut ids = Vec::new();
        for title in ["a", "b", "c"] {
            let id = uuid::Uuid::new_v4().to_string();
            {
                let c = db.conn.lock().unwrap();
                c.execute(
                    "INSERT INTO snippets
                       (id,title,command,variables,group_id,created_at)
                     VALUES (?,?,?,'[]',NULL,?)",
                    params![id, title, "echo duplicate", created_at],
                )
                .unwrap();
                c.execute(
                    "INSERT INTO snippet_groups (snippet_id,group_id) VALUES (?,?)",
                    params![id, group_id],
                )
                .unwrap();
            }
            ids.push(id);
        }
        db.deduplicate_snippets().unwrap();

        let list = db.list_snippets().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].command, "echo duplicate");
        assert_eq!(list[0].group_ids, vec![group_id]);
    }

    #[test]
    fn batch_delete_snippets_removes_group_links() {
        let db = test_db();
        let group_id = db
            .create_group(GroupInput {
                name: "生产".into(),
                parent_id: None,
            })
            .unwrap();
        let a = db
            .create_snippet(SnippetInput {
                title: "a".into(),
                command: "echo a".into(),
                variables: None,
                group_ids: Some(vec![group_id]),
            })
            .unwrap();
        let b = db
            .create_snippet(SnippetInput {
                title: "b".into(),
                command: "echo b".into(),
                variables: None,
                group_ids: None,
            })
            .unwrap();
        db.delete_snippets(&[a, b]).unwrap();
        assert!(db.list_snippets().unwrap().is_empty());
        let c = db.conn.lock().unwrap();
        let links: i64 = c
            .query_row("SELECT COUNT(*) FROM snippet_groups", [], |r| r.get(0))
            .unwrap();
        assert_eq!(links, 0);
    }

    #[test]
    fn forward_crud_and_enabled() {
        let db = test_db();
        let id = db
            .create_forward(ForwardRuleInput {
                rtype: "local".into(),
                name: "pg 转发".into(),
                local_host: None,
                local_port: 5432,
                remote_host: Some("db.internal".into()),
                remote_port: 5432,
                session_id: None,
            })
            .unwrap();
        let list = db.list_forwards().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "pg 转发");
        // 默认 host 与 enabled
        assert_eq!(list[0].local_host, "127.0.0.1");
        assert!(!list[0].enabled);

        db.set_forward_enabled(&id, true).unwrap();
        assert!(db.list_forwards().unwrap()[0].enabled);

        db.set_forward_enabled(&id, false).unwrap();
        assert!(!db.list_forwards().unwrap()[0].enabled);

        db.delete_forward(&id).unwrap();
        assert!(db.list_forwards().unwrap().is_empty());
    }
}

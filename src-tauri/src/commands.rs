use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::Mutex;

use crate::crypto;
use crate::db::Db;
use crate::forward::ForwardService;
use crate::harness::{
    AgentApproveInput, AgentPromptInput, AgentSessionStartInput, HarnessService,
    HarnessSetPathInput, HarnessSetVersionInput, HarnessSettings, HarnessSettingsInput,
};
use crate::models::{
    AgentAuditEntry, AgentHistoryRecord, AgentHistorySaveInput, AgentHistorySession,
    CommandHistory, DiskInfo, ForwardRule, ForwardRuleInput, Group, GroupInput, MasterStatus,
    Metrics, ProcInfo, ServerIpAddresses, ServerIpInfo, ServerRegion, Session, SessionExport,
    SessionImportResult, SessionInput, Snippet, SnippetInput, SysInfo, TerminalSession,
};
use crate::sftp::{SftpItem, SftpService, TransferTask};
use crate::ssh::{HostKeyStatus, SshManager};
use crate::storage;

/// 用户已在关闭确认弹窗中确认退出，后续关闭/退出事件不再拦截。
pub static EXIT_CONFIRMED: AtomicBool = AtomicBool::new(false);

#[tauri::command]
pub async fn confirm_exit(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.harness.shutdown_all().await;
    EXIT_CONFIRMED.store(true, Ordering::SeqCst);
    app.exit(0);
    Ok(())
}

/// 主密码解锁状态（密钥仅在内存中，不落盘）。
pub struct MasterService {
    key: std::sync::Mutex<Option<crypto::MasterKey>>,
}

impl MasterService {
    pub fn new() -> Self {
        Self {
            key: std::sync::Mutex::new(None),
        }
    }
    pub fn set_key(&self, k: crypto::MasterKey) {
        *self.key.lock().unwrap() = Some(k);
    }
    pub fn clear_key(&self) {
        *self.key.lock().unwrap() = None;
    }
    pub fn key(&self) -> Option<crypto::MasterKey> {
        *self.key.lock().unwrap()
    }
}

pub struct AppState {
    pub db: Db,
    pub ssh: Arc<SshManager>,
    pub sftp: SftpService,
    pub forward: ForwardService,
    pub harness: Arc<HarnessService>,
    pub master: MasterService,
    /// 应用数据目录：自动备份（backups/）落盘位置
    pub data_dir: std::path::PathBuf,
    /// 默认下载目录：Windows 安装版位于安装目录下的 downloads
    pub default_download_dir: std::path::PathBuf,
    /// 当前数据目录是否位于安装目录（Windows 便携模式）
    pub portable: bool,
}

impl AppState {
    pub fn new(
        db: Db,
        data_dir: std::path::PathBuf,
        default_download_dir: std::path::PathBuf,
        portable: bool,
    ) -> Self {
        let ssh = Arc::new(SshManager::new());
        let sftp = SftpService::new(ssh.clone());
        let forward = ForwardService::new(ssh.clone());
        Self {
            db,
            ssh,
            sftp,
            forward,
            harness: Arc::new(HarnessService::new()),
            master: MasterService::new(),
            data_dir,
            default_download_dir,
            portable,
        }
    }

    fn has_dot_components(path: &std::path::Path) -> bool {
        path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    }

    fn validate_download_dir(value: &str) -> Result<PathBuf, String> {
        let path = PathBuf::from(value);
        if !path.is_absolute() {
            return Err("下载目录必须是绝对路径".into());
        }
        if Self::has_dot_components(&path) {
            return Err("下载目录不能包含 . 或 .. 路径跳转".into());
        }
        Ok(path)
    }

    fn validate_data_dir(value: &str) -> Result<PathBuf, String> {
        let path = PathBuf::from(value);
        if !path.is_absolute() {
            return Err("数据目录必须是绝对路径".into());
        }
        if Self::has_dot_components(&path) {
            return Err("数据目录不能包含 . 或 .. 路径跳转".into());
        }
        Ok(path)
    }

    pub fn app_paths(&self) -> AppPaths {
        let configured = self
            .db
            .get_setting("download_dir")
            .filter(|path| !path.trim().is_empty())
            .filter(|path| {
                let p = std::path::Path::new(path);
                p.is_absolute() && !Self::has_dot_components(p)
            });
        let download_dir = configured
            .map(PathBuf::from)
            .unwrap_or_else(|| self.default_download_dir.clone());
        let _ = std::fs::create_dir_all(&download_dir);
        self.write_download_marker(&download_dir);
        AppPaths {
            data_dir: self.data_dir.to_string_lossy().into_owned(),
            default_download_dir: self.default_download_dir.to_string_lossy().into_owned(),
            download_dir: download_dir.to_string_lossy().into_owned(),
            portable: self.portable,
        }
    }

    /// 卸载器无法读取 SQLite，这里把自定义下载目录写成 UTF-16LE 标记文件，
    /// 供 NSIS 在卸载时判断是否需要清理安装目录之外的用户下载目录。
    fn write_download_marker(&self, download_dir: &std::path::Path) {
        let marker = self.data_dir.join("download_dir.txt");
        if download_dir == self.default_download_dir {
            let _ = std::fs::remove_file(marker);
            return;
        }
        let text = download_dir.to_string_lossy().to_string();
        let mut bytes = Vec::with_capacity(text.len() * 2);
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        if let Err(e) = std::fs::write(&marker, bytes) {
            log::warn!("write download dir marker failed: {e}");
        }
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AppPaths {
    pub data_dir: String,
    pub default_download_dir: String,
    pub download_dir: String,
    pub portable: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataDirChange {
    pub data_dir: String,
    pub restart_required: bool,
}

fn copy_dir_if_missing(src: &Path, dst: &Path) -> Result<(), String> {
    if !src.exists() {
        return Ok(());
    }
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let target = dst.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_dir_if_missing(&entry.path(), &target)?;
        } else if entry.file_type().map_err(|e| e.to_string())?.is_file()
            && !target.exists()
        {
            fs::copy(entry.path(), target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn session_to_input(s: &Session) -> SessionInput {
    SessionInput {
        name: s.name.clone(),
        host: s.host.clone(),
        port: s.port,
        username: s.username.clone(),
        auth_type: s.auth_type.clone(),
        password: s.password.clone(),
        private_key_path: s.private_key_path.clone(),
        private_key_passphrase: s.private_key_passphrase.clone(),
        group_id: s.group_id.clone(),
        memo: s.memo.clone(),
        region: s.region.clone(),
        encoding: Some(s.encoding.clone()),
        jump_session_id: s.jump_session_id.clone(),
        agent_forward: Some(s.agent_forward),
    }
}

/// 使用主密钥加密会话的密码字段（已加密的跳过）。
fn encrypt_session_fields(input: &mut SessionInput, key: &crypto::MasterKey) {
    if let Some(p) = &input.password {
        if !crypto::is_encrypted(p) {
            input.password = Some(crypto::encrypt(key, p));
        }
    }
    if let Some(p) = &input.private_key_passphrase {
        if !crypto::is_encrypted(p) {
            input.private_key_passphrase = Some(crypto::encrypt(key, p));
        }
    }
}

/// 在内存中解密会话的密码字段（不写库）；任一条失败则整体报错。
fn decrypt_session_fields(input: &mut SessionInput, key: &crypto::MasterKey) -> Result<(), String> {
    if let Some(p) = &input.password {
        if crypto::is_encrypted(p) {
            input.password = Some(crypto::decrypt(key, p)?);
        }
    }
    if let Some(p) = &input.private_key_passphrase {
        if crypto::is_encrypted(p) {
            input.private_key_passphrase = Some(crypto::decrypt(key, p)?);
        }
    }
    Ok(())
}

/// 在内存中解密 Session 的密码字段（导出/连接时对完整会话对象使用）。
fn decrypt_session_secrets(s: &mut Session, key: &crypto::MasterKey) -> Result<(), String> {
    if let Some(p) = &s.password {
        if crypto::is_encrypted(p) {
            s.password = Some(
                crypto::decrypt(key, p).map_err(|e| format!("会话「{}」密码解密失败：{e}", s.name))?,
            );
        }
    }
    if let Some(p) = &s.private_key_passphrase {
        if crypto::is_encrypted(p) {
            s.private_key_passphrase = Some(
                crypto::decrypt(key, p)
                    .map_err(|e| format!("会话「{}」私钥密码解密失败：{e}", s.name))?,
            );
        }
    }
    Ok(())
}

/// 在内存中对全部会话字段执行转换（不写库）；任一条失败则整体报错。
/// 返回 (会话 id, 转换后的输入) 列表，调用方确认全部成功后再统一写库，
/// 避免「边转换边落盘」导致解密失败时部分会话已变为明文。
fn transform_all_sessions(
    db: &Db,
    f: impl Fn(&mut SessionInput) -> Result<(), String>,
) -> Result<Vec<(String, SessionInput)>, String> {
    db.list_sessions()?
        .into_iter()
        .map(|s| {
            let mut input = session_to_input(&s);
            f(&mut input)?;
            Ok((s.id, input))
        })
        .collect()
}

/// 对所有会话执行转换并统一写库：先在内存中全部转换成功，再一次性落盘。
/// 转换（如解密）任一条失败则整体报错、不写库，保证原子性。
#[cfg(test)]
fn transform_and_persist(
    db: &Db,
    f: impl Fn(&mut SessionInput) -> Result<(), String>,
) -> Result<(), String> {
    let inputs = transform_all_sessions(db, f)?;
    // 全部转换成功后再一次性提交；任意一条失败整体回滚
    db.update_sessions_atomic(inputs)
}

/// 校验导入的会话密文：无法用当前主密钥解密的密文（来自其他设备）清空该字段，
/// 避免导入后永远无法解密。key 为 None（未设置主密码）时，任何密文都无法解密，
/// 全部清空。返回被清空的字段数量。
fn sanitize_import_secrets(input: &mut SessionInput, key: Option<&crypto::MasterKey>) -> usize {
    let mut cleared = 0;
    if let Some(p) = &input.password {
        let usable = match key {
            Some(k) => !crypto::is_encrypted(p) || crypto::decrypt(k, p).is_ok(),
            None => !crypto::is_encrypted(p),
        };
        if !usable {
            input.password = None;
            cleared += 1;
        }
    }
    if let Some(p) = &input.private_key_passphrase {
        let usable = match key {
            Some(k) => !crypto::is_encrypted(p) || crypto::decrypt(k, p).is_ok(),
            None => !crypto::is_encrypted(p),
        };
        if !usable {
            input.private_key_passphrase = None;
            cleared += 1;
        }
    }
    cleared
}

/// 构建导入分组映射（旧分组 id -> 新分组 id）：同名复用（含备份文件内部重名），
/// 否则新建分组。返回映射与新建分组数量。
fn resolve_import_groups(
    db: &Db,
    parsed_groups: &[Group],
    existing_groups: &[Group],
) -> Result<(std::collections::HashMap<String, String>, usize), String> {
    let mut group_map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut group_name_to_id: std::collections::HashMap<String, String> = existing_groups
        .iter()
        .map(|g| (g.name.clone(), g.id.clone()))
        .collect();
    let mut groups_created = 0;
    for g in parsed_groups {
        if let Some(existing) = group_name_to_id.get(&g.name) {
            group_map.insert(g.id.clone(), existing.clone());
            continue;
        }
        let new_id = db.create_group(GroupInput {
            name: g.name.clone(),
            parent_id: None,
        })?;
        group_map.insert(g.id.clone(), new_id.clone());
        group_name_to_id.insert(g.name.clone(), new_id.clone());
        groups_created += 1;
    }
    Ok((group_map, groups_created))
}

// ---- 主密码（安全设置） ----

#[tauri::command]
pub fn master_status(state: State<'_, AppState>) -> Result<MasterStatus, String> {
    Ok(MasterStatus {
        has_master: state.db.get_setting("master_salt").is_some(),
        unlocked: state.master.key().is_some(),
    })
}

/// 设置或修改主密码，并立即加密全部会话密码字段。
#[tauri::command]
pub fn master_set(
    master: String,
    old_master: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    if master.len() < 4 {
        return Err("主密码至少 4 位".into());
    }
    // 已设置过：验证旧密码并先在内存中解密全部会话（失败不落盘）
    let old_key = if let Some(hex) = state.db.get_setting("master_salt") {
        let old = old_master.ok_or_else(|| "请提供当前主密码".to_string())?;
        let salt = crypto::from_hex(&hex).map_err(|e| e.to_string())?;
        let old_key = crypto::derive_key(&old, &salt);
        let verify = state.db.get_setting("master_verify").unwrap_or_default();
        if !crypto::verify_master(&old_key, &verify) {
            return Err("当前主密码错误".into());
        }
        Some(old_key)
    } else {
        None
    };
    // 新盐 + 新密钥
    let salt = crypto::gen_salt();
    let key = crypto::derive_key(&master, &salt);
    // 全部转换在内存中完成；会话密文与新的 salt/verify 在同一事务里提交
    let inputs = transform_all_sessions(&state.db, |input| {
        if let Some(ok) = &old_key {
            decrypt_session_fields(input, ok)?;
        }
        encrypt_session_fields(input, &key);
        Ok(())
    })?;
    state.db.rotate_master_key(
        inputs,
        &crypto::to_hex(&salt),
        &crypto::make_verify(&key),
    )?;
    state.master.set_key(key);
    log::info!("master: password set/changed");
    Ok(())
}

/// 解锁：校验主密码后将派生密钥保存在内存中。
#[tauri::command]
pub fn master_unlock(master: String, state: State<'_, AppState>) -> Result<(), String> {
    let salt_hex = state
        .db
        .get_setting("master_salt")
        .ok_or_else(|| "尚未设置主密码".to_string())?;
    let salt = crypto::from_hex(&salt_hex).map_err(|e| e.to_string())?;
    let key = crypto::derive_key(&master, &salt);
    let verify = state.db.get_setting("master_verify").unwrap_or_default();
    if !crypto::verify_master(&key, &verify) {
        return Err("主密码错误".into());
    }
    state.master.set_key(key);
    log::info!("master: unlocked");
    Ok(())
}

/// 锁定：清除内存中的密钥。
#[tauri::command]
pub fn master_lock(state: State<'_, AppState>) -> Result<(), String> {
    state.master.clear_key();
    log::info!("master: locked");
    Ok(())
}

/// 清除主密码：验证后解密所有会话回明文并删除盐与校验。
#[tauri::command]
pub fn master_clear(master: String, state: State<'_, AppState>) -> Result<(), String> {
    let salt_hex = state
        .db
        .get_setting("master_salt")
        .ok_or_else(|| "尚未设置主密码".to_string())?;
    let salt = crypto::from_hex(&salt_hex).map_err(|e| e.to_string())?;
    let key = crypto::derive_key(&master, &salt);
    let verify = state.db.get_setting("master_verify").unwrap_or_default();
    if !crypto::verify_master(&key, &verify) {
        return Err("主密码错误".into());
    }
    // 先在内存中全部解密成功，再与删除 salt/verify 一起原子提交
    let inputs =
        transform_all_sessions(&state.db, |input| decrypt_session_fields(input, &key))?;
    state.db.clear_master_key(inputs)?;
    state.master.clear_key();
    log::info!("master: cleared");
    Ok(())
}

#[tauri::command]
pub async fn session_list(state: State<'_, AppState>) -> Result<Vec<Session>, String> {
    let sessions = state.db.list_sessions()?;
    Ok(sessions_for_ui(sessions))
}

/// 同一分组（无分组视为同一组）内连接名称唯一性校验。
fn ensure_session_name_unique(
    db: &Db,
    name: &str,
    group_id: Option<&str>,
    exclude_id: Option<&str>,
) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("连接名称不能为空".to_string());
    }
    for s in db.list_sessions()? {
        if let Some(id) = exclude_id {
            if s.id == id {
                continue;
            }
        }
        if s.name == name && s.group_id.as_deref() == group_id {
            return Err(format!("同一分组下已存在名为「{name}」的连接"));
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn session_create(
    mut input: SessionInput,
    state: State<'_, AppState>,
) -> Result<String, String> {
    ensure_session_name_unique(&state.db, &input.name, input.group_id.as_deref(), None)?;
    // 已设置主密码：未解锁时拒绝保存明文密码
    if state.db.get_setting("master_salt").is_some() {
        let key = state.master.key().ok_or_else(|| "已设置主密码，请先在设置中解锁".to_string())?;
        encrypt_session_fields(&mut input, &key);
    }
    let id = state.db.create_session(input)?;
    snapshot_sessions(&state);
    Ok(id)
}

#[tauri::command]
pub async fn session_update(
    id: String,
    mut input: SessionInput,
    state: State<'_, AppState>,
) -> Result<(), String> {
    ensure_session_name_unique(&state.db, &input.name, input.group_id.as_deref(), Some(&id))?;
    preserve_blank_update_secrets(&state.db, &id, &mut input)?;
    if state.db.get_setting("master_salt").is_some() {
        match state.master.key() {
            Some(key) => encrypt_session_fields(&mut input, &key),
            None => {
                // 锁定状态：允许改名称/端口等字段，但不允许改写或清空密码
                if has_plaintext_secret(&input) {
                    return Err(
                        "已设置主密码，请先在设置中解锁后再修改密码".to_string()
                    );
                }
                let existing = state
                    .db
                    .list_sessions()?
                    .into_iter()
                    .find(|s| s.id == id)
                    .ok_or_else(|| "session not found".to_string())?;
                preserve_locked_secrets(&existing, &mut input);
            }
        }
    }
    state.db.update_session(&id, input)?;
    snapshot_sessions(&state);
    Ok(())
}

#[tauri::command]
pub async fn session_move(
    id: String,
    group_id: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.db.move_session(&id, group_id.as_deref())?;
    snapshot_sessions(&state);
    Ok(())
}

#[tauri::command]
pub async fn session_delete(id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.db.delete_session(&id)?;
    snapshot_sessions(&state);
    Ok(())
}

/// 导出全部会话与分组为 JSON 备份字符串。
/// 主密码已解锁时，密码字段会解密为明文（便于迁移到其他设备）；
/// 未解锁或未设置主密码时，导出数据库中当前存储的值。
#[tauri::command]
pub async fn sessions_export(state: State<'_, AppState>) -> Result<String, String> {
    let out = build_session_export(&state.db, &state.master)?;
    log::info!("export: {} sessions, {} groups", out.sessions.len(), out.groups.len());
    serde_json::to_string_pretty(&out).map_err(|e| e.to_string())
}

/// 组装数据库中的分组与会话，不做任何解密（自动备份只能用它）。
fn build_session_export_raw(db: &Db) -> Result<SessionExport, String> {
    let groups = db.list_groups()?;
    let sessions = db.list_sessions()?;
    let exported_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    Ok(SessionExport {
        app: "termix".into(),
        version: 1,
        exported_at,
        groups,
        sessions,
    })
}

/// 用户主动导出：主密码已解锁时密码字段解密为明文，否则保留数据库当前存储值。
fn build_session_export(db: &Db, master: &MasterService) -> Result<SessionExport, String> {
    let mut out = build_session_export_raw(db)?;
    if let Some(key) = master.key() {
        for s in out.sessions.iter_mut() {
            decrypt_session_secrets(s, &key)?;
        }
    }
    Ok(out)
}

/// 会话列表返回给 UI 前统一清空敏感字段（明文与密文都不下发）。
/// 连接与导出均直接读取 `db.list_sessions()`，不走本函数。
fn sessions_for_ui(mut sessions: Vec<Session>) -> Vec<Session> {
    for s in sessions.iter_mut() {
        s.password = None;
        s.private_key_passphrase = None;
    }
    sessions
}

/// 编辑保存时密码框留空（None 或纯空白）表示沿用数据库原密码/私钥密码，
/// 避免把原密码更新为 NULL，或在主密码解锁态把空字符串加密覆盖。
fn preserve_blank_update_secrets(
    db: &Db,
    id: &str,
    input: &mut SessionInput,
) -> Result<(), String> {
    let existing = db
        .list_sessions()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| "session not found".to_string())?;
    let is_blank = |v: &Option<String>| v.as_deref().map(str::trim).unwrap_or("").is_empty();
    let has_stored = |v: &Option<String>| v.as_deref().map(str::trim).unwrap_or("").len() > 0;
    if is_blank(&input.password) && has_stored(&existing.password) {
        input.password = existing.password.clone();
    }
    if is_blank(&input.private_key_passphrase) && has_stored(&existing.private_key_passphrase) {
        input.private_key_passphrase = existing.private_key_passphrase.clone();
    }
    Ok(())
}

/// 输入里是否带新的明文密码（锁定状态下不允许，需先解锁）。
fn has_plaintext_secret(input: &SessionInput) -> bool {
    [input.password.as_deref(), input.private_key_passphrase.as_deref()]
        .into_iter()
        .flatten()
        .any(|v| !v.is_empty() && !crypto::is_encrypted(v))
}

/// 锁定状态下更新会话时保留数据库中的密码字段：
/// 不允许在未解锁时改写或清空密钥。
fn preserve_locked_secrets(existing: &Session, input: &mut SessionInput) {
    input.password = existing.password.clone();
    input.private_key_passphrase = existing.private_key_passphrase.clone();
}

/// 从 JSON 备份导入会话与分组。
/// 分组按名称去重（同名复用），会话按名称去重（同名跳过）。
/// 密码字段：已是密文则原样保留；明文且已设置主密码时需先解锁（按现有加密策略加密存储）。
#[tauri::command]
pub async fn sessions_import(
    content: String,
    state: State<'_, AppState>,
) -> Result<SessionImportResult, String> {
    let parsed: SessionExport =
        serde_json::from_str(&content).map_err(|e| format!("JSON 格式错误: {e}"))?;
    if parsed.app != "termix" {
        return Err("不是 Termix 会话备份文件（缺少 app 标识）".into());
    }
    if parsed.version != 1 {
        return Err(format!("暂不支持备份版本 v{}", parsed.version));
    }
    let existing_groups = state.db.list_groups()?;
    let existing_sessions = state.db.list_sessions()?;

    // 分组：同名复用（含备份文件内部重名），否则新建，记录旧 id -> 新 id 映射
    let (group_map, groups_created) = resolve_import_groups(&state.db, &parsed.groups, &existing_groups)?;

    // 会话：同名跳过（含备份文件内部重名），否则创建（group_id 映射到新分组）
    // 校验密文是否可用：已设置主密码且解锁时用当前密钥校验（其他设备导出的密文无法解密则清空）；
    // 未设置主密码时任何密文都无法解密，同样清空，避免留下永远不可用的数据（连接必然失败）。
    let master_key = state.master.key();
    let mut sessions_created = 0;
    let mut sessions_skipped = 0;
    let mut secrets_cleared = 0;
    let mut used_session_names: std::collections::HashSet<String> =
        existing_sessions.iter().map(|s| s.name.clone()).collect();
    for s in &parsed.sessions {
        let mut input = session_to_input(s);
        input.group_id = s.group_id.as_ref().and_then(|old| group_map.get(old).cloned());
        let has_salt = state.db.get_setting("master_salt").is_some();
        match insert_imported_session(
            &state.db,
            master_key.as_ref(),
            has_salt,
            input,
            &mut used_session_names,
        )? {
            ImportInsert::Created(cleared) => {
                sessions_created += 1;
                secrets_cleared += cleared;
            }
            ImportInsert::Skipped => sessions_skipped += 1,
        }
    }
    log::info!(
        "import: groups_created={groups_created}, sessions_created={sessions_created}, sessions_skipped={sessions_skipped}, secrets_cleared={secrets_cleared}"
    );
    // 导入是批量变更：落一次自动备份
    snapshot_sessions(&state);
    Ok(SessionImportResult {
        groups_created,
        sessions_created,
        sessions_skipped,
        secrets_cleared,
    })
}

/// 导入单条会话的落库结果
enum ImportInsert {
    Created(usize),
    Skipped,
}

/// 导入落库共用：同名跳过；密文不可用则清空；
/// 已设置主密码时必须先解锁（明文按现有策略加密存储）。
/// 返回落库结果（新建附带被清空的秘密字段数）。
fn insert_imported_session(
    db: &Db,
    master_key: Option<&crypto::MasterKey>,
    has_master_salt: bool,
    mut input: SessionInput,
    used_session_names: &mut std::collections::HashSet<String>,
) -> Result<ImportInsert, String> {
    if !used_session_names.insert(input.name.clone()) {
        return Ok(ImportInsert::Skipped);
    }
    let cleared = if has_master_salt {
        let key = master_key.ok_or_else(|| "已设置主密码，请先在设置中解锁".to_string())?;
        let n = sanitize_import_secrets(&mut input, Some(key));
        encrypt_session_fields(&mut input, key);
        n
    } else {
        sanitize_import_secrets(&mut input, None)
    };
    db.create_session(input)?;
    Ok(ImportInsert::Created(cleared))
}

/// ---- 会话自动备份 ----
///
/// 每次会话/分组变更后落一次 JSON 快照到 `<data_dir>/backups/`，
/// 文件名 `sessions-<毫秒时间戳>-<原因>.json`，仅保留最新 BACKUP_KEEP 份。
/// 内容与手动导出一致（主密码未解锁时密码字段保持加密存储值）。
const BACKUP_KEEP: usize = 10;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFile {
    pub name: String,
    pub size: u64,
    /// 文件修改时间（毫秒时间戳，前端格式化展示）
    pub modified_ms: i64,
}

fn backup_dir(state: &State<'_, AppState>) -> std::path::PathBuf {
    state.data_dir.join("backups")
}

/// 备份保留：已按新到旧排序的文件名中，超出保留数的待删列表（纯函数，可测试）。
fn select_backup_prune(sorted_desc: &[String], keep: usize) -> Vec<String> {
    sorted_desc.iter().skip(keep).cloned().collect()
}

/// 会话变更后调用：失败只记日志，不阻断主流程。
fn snapshot_sessions(state: &State<'_, AppState>) {
    if let Err(e) = snapshot_sessions_inner(state, "auto") {
        log::warn!("auto backup failed: {e}");
    }
}

fn snapshot_sessions_inner(state: &State<'_, AppState>, reason: &str) -> Result<(), String> {
    // 自动备份绝不写入明文密码：始终导出数据库存储值（密文）
    let out = build_session_export_raw(&state.db)?;
    write_backup_snapshot(&backup_dir(state), &out, reason, BACKUP_KEEP).map(|_| ())
}

/// 落一份备份快照并按保留数滚动清理（纯文件操作，便于单元测试）。
fn write_backup_snapshot(
    dir: &std::path::Path,
    out: &SessionExport,
    reason: &str,
    keep: usize,
) -> Result<String, String> {
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // 备份可能含会话敏感字段：目录 0700、文件 0600，且创建时即收紧权限
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let name = format!("sessions-{millis:015}-{reason}.json");
    let json = serde_json::to_string_pretty(out).map_err(|e| e.to_string())?;
    let file_path = dir.join(&name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    {
        use std::io::Write;
        let mut file = options.open(&file_path).map_err(|e| e.to_string())?;
        file.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
    }
    // 滚动保留：按文件名倒序（毫秒时间戳同序）删超出的
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("sessions-") && n.ends_with(".json"))
        .collect();
    names.sort();
    names.reverse();
    for stale in select_backup_prune(&names, keep) {
        if let Err(e) = std::fs::remove_file(dir.join(&stale)) {
            log::warn!("prune backup {stale} failed: {e}");
        }
    }
    log::info!("backup snapshot saved: {name}");
    Ok(name)
}

/// 列出本地自动/手动备份（新到旧）。
#[tauri::command]
pub async fn backup_list(state: State<'_, AppState>) -> Result<Vec<BackupFile>, String> {
    let dir = backup_dir(&state);
    let entries = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.to_string()),
    };
    let mut out: Vec<BackupFile> = entries
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name().to_string_lossy().starts_with("sessions-")
                && e.path().extension().is_some_and(|x| x == "json")
        })
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some(BackupFile {
                name: e.file_name().to_string_lossy().into_owned(),
                size: meta.len(),
                modified_ms: meta
                    .modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0),
            })
        })
        .collect();
    out.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(out)
}

/// 从指定备份恢复（与导入同一套去重/加密规则；恢复前先落一次当前快照兜底）。
#[tauri::command]
pub async fn backup_restore(
    name: String,
    state: State<'_, AppState>,
) -> Result<SessionImportResult, String> {
    if name.contains('/') || name.contains('\\') || !name.starts_with("sessions-") {
        return Err("非法备份文件名".to_string());
    }
    let path = backup_dir(&state).join(&name);
    if !path.starts_with(backup_dir(&state)) {
        return Err("非法备份路径".to_string());
    }
    let content = std::fs::read_to_string(&path).map_err(|e| format!("读取备份失败：{e}"))?;
    // 先给当前数据落快照，恢复出错/反悔可回滚
    if let Err(e) = snapshot_sessions_inner(&state, "before-restore") {
        log::warn!("pre-restore snapshot failed: {e}");
    }
    sessions_import(content, state).await
}

/// 手动立即备份一次。
#[tauri::command]
pub async fn backup_now(state: State<'_, AppState>) -> Result<String, String> {
    snapshot_sessions_inner(&state, "manual")?;
    Ok("已备份当前会话配置".to_string())
}

/// 读取本机默认 `~/.ssh/config` 内容（不存在则报错，前端引导改用文件选择）。
#[tauri::command]
pub async fn ssh_config_read_default() -> Result<String, String> {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map_err(|_| "无法定位用户主目录".to_string())?;
    let path = std::path::Path::new(&home).join(".ssh").join("config");
    std::fs::read_to_string(&path)
        .map_err(|_| "未找到 ~/.ssh/config（可改用文件选择导入）".to_string())
}

/// 导入 ssh config 文本：解析 Host 块批量建会话（同名跳过），
/// 有 IdentityFile 的走私钥认证，否则走密码认证（密码留空，连接时填写）。
/// 成功导入的会话统一归入「SSH 导入」分组，方便辨认整理。
#[tauri::command]
pub async fn ssh_config_import(
    content: String,
    state: State<'_, AppState>,
) -> Result<SessionImportResult, String> {
    use crate::sshconfig::parse_ssh_config;
    let hosts = parse_ssh_config(&content);
    if hosts.is_empty() {
        return Err("未解析到可用主机（仅支持 Host/HostName/User/Port/IdentityFile）".to_string());
    }
    let existing_sessions = state.db.list_sessions()?;
    let mut used_session_names: std::collections::HashSet<String> =
        existing_sessions.iter().map(|s| s.name.clone()).collect();
    let master_key = state.master.key();
    let has_salt = state.db.get_setting("master_salt").is_some();
    let mut sessions_created = 0;
    let mut sessions_skipped = 0;
    let mut group_id: Option<String> = None;
    for h in &hosts {
        if used_session_names.contains(&h.name) {
            sessions_skipped += 1;
            continue;
        }
        let (auth_type, private_key_path) = match &h.identity_file {
            Some(p) => ("key".to_string(), Some(p.clone())),
            None => ("password".to_string(), None),
        };
        // 首个待建会话触发分组准备（同名复用，不存在则创建）
        let gid = match group_id.clone() {
            Some(g) => Some(g),
            None => {
                let existing = state.db.list_groups()?;
                let g = match existing.iter().find(|g| g.name == "SSH 导入") {
                    Some(g) => g.id.clone(),
                    None => state.db.create_group(crate::models::GroupInput {
                        name: "SSH 导入".into(),
                        parent_id: None,
                    })?,
                };
                group_id = Some(g.clone());
                Some(g)
            }
        };
        let input = crate::models::SessionInput {
            name: h.name.clone(),
            host: h.hostname.clone(),
            port: h.port,
            username: h.user.clone().unwrap_or_default(),
            auth_type,
            password: None,
            private_key_path,
            private_key_passphrase: None,
            group_id: gid,
            memo: Some("从 ssh config 导入".into()),
            region: None,
            encoding: Some("utf-8".into()),
            jump_session_id: None,
            agent_forward: None,
        };
        match insert_imported_session(
            &state.db,
            master_key.as_ref(),
            has_salt,
            input,
            &mut used_session_names,
        )? {
            ImportInsert::Created(_) => sessions_created += 1,
            ImportInsert::Skipped => sessions_skipped += 1,
        }
    }
    log::info!("ssh-config import: created={sessions_created}, skipped={sessions_skipped}");
    snapshot_sessions(&state);
    Ok(SessionImportResult {
        groups_created: if sessions_created > 0 { 1 } else { 0 },
        sessions_created,
        sessions_skipped,
        secrets_cleared: 0,
    })
}

#[tauri::command]
pub async fn group_list(state: State<'_, AppState>) -> Result<Vec<Group>, String> {
    state.db.list_groups()
}

#[tauri::command]
pub async fn group_create(
    input: GroupInput,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let id = state.db.create_group(input)?;
    snapshot_sessions(&state);
    Ok(id)
}

#[tauri::command]
pub async fn group_update(
    id: String,
    input: GroupInput,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.db.update_group(&id, input)?;
    snapshot_sessions(&state);
    Ok(())
}

#[tauri::command]
pub async fn group_delete(id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.db.delete_group(&id)?;
    snapshot_sessions(&state);
    Ok(())
}

#[tauri::command]
pub async fn session_connect(id: String, state: State<'_, AppState>) -> Result<String, String> {
    let mut session = state
        .db
        .list_sessions()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| "session not found".to_string())?;
    // 解密会话密码字段
    if let Some(key) = state.master.key() {
        decrypt_session_secrets(&mut session, &key)?;
    } else if session.password.as_deref().map(crypto::is_encrypted).unwrap_or(false)
        || session
            .private_key_passphrase
            .as_deref()
            .map(crypto::is_encrypted)
            .unwrap_or(false)
    {
        return Err("会话已加密，请在「设置 → 安全」中输入主密码解锁后重试".into());
    }
    let known_fingerprint = state.db.get_host_key(&session.host, session.port)?;
    // 跳板机：解析为另一已保存会话（同样走主密码解密与主机密钥查询）
    let jump = match session.jump_session_id.as_deref().filter(|v| !v.is_empty()) {
        None => None,
        Some(jump_id) => {
            let mut jump_session = state
                .db
                .list_sessions()?
                .into_iter()
                .find(|s| s.id == jump_id)
                .ok_or_else(|| "跳板机会话不存在（可能已被删除）".to_string())?;
            if let Some(key) = state.master.key() {
                decrypt_session_secrets(&mut jump_session, &key)?;
            } else if jump_session.password.as_deref().map(crypto::is_encrypted).unwrap_or(false)
                || jump_session
                    .private_key_passphrase
                    .as_deref()
                    .map(crypto::is_encrypted)
                    .unwrap_or(false)
            {
                return Err("跳板机会话已加密，请先在「设置 → 安全」中输入主密码解锁后重试".into());
            }
            if jump_session.id == id {
                return Err("跳板机不能是自身".to_string());
            }
            let jump_fp = state
                .db
                .get_host_key(&jump_session.host, jump_session.port)?;
            Some(crate::ssh::JumpTarget {
                session: jump_session,
                known_fingerprint: jump_fp,
            })
        }
    };
    // 本次连接独立的主机密钥校验容器：并发连接互不干扰
    let pending = Arc::new(Mutex::new(None));
    match state
        .ssh
        .connect(session.clone(), jump, known_fingerprint, pending.clone())
        .await
    {
        Ok(connection_id) => {
            state.db.touch_session(&id)?;
            Ok(connection_id)
        }
        Err(e) => {
            // 主机密钥校验被拒：区分「首次未信任」与「密钥变更」
            if let Some(status) = pending.lock().await.take() {
                return Err(match status {
                    HostKeyStatus::Unverified { fingerprint } => {
                        format!("HOST_KEY_UNVERIFIED:{fingerprint}")
                    }
                    HostKeyStatus::Mismatch { fingerprint, expected } => {
                        format!("HOST_KEY_CHANGED:{fingerprint}:{expected}")
                    }
                });
            }
            Err(e)
        }
    }
}

#[tauri::command]
pub async fn session_connect_terminal(
    id: String,
    tab_id: String,
    cols: u32,
    rows: u32,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TerminalSession, String> {
    let connection_id = session_connect(id, state.clone()).await?;
    let shell_id = state
        .ssh
        .terminal_create(app, &connection_id, tab_id, cols, rows)
        .await?;
    let sftp_service = state.sftp.clone();
    let warmup_connection_id = connection_id.clone();
    tokio::spawn(async move {
        if let Err(e) = sftp_service.warmup(&warmup_connection_id).await {
            log::warn!("sftp: warmup failed conn={warmup_connection_id}: {e}");
        }
    });
    Ok(TerminalSession {
        connection_id,
        shell_id,
    })
}

/// 前端回填键盘交互认证（2FA）的应答
#[tauri::command]
pub async fn auth_respond(
    auth_id: String,
    responses: Vec<String>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.ssh.auth_respond(&auth_id, responses).await
}

/// 前端取消键盘交互认证（2FA）
#[tauri::command]
pub async fn auth_cancel(auth_id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.ssh.auth_cancel(&auth_id).await
}

/// 信任并保存指定主机的主机密钥指纹（TOFU 首次确认）。
#[tauri::command]
pub async fn host_key_accept(
    host: String,
    port: u32,
    fingerprint: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.db.set_host_key(&host, port as u16, &fingerprint)
}

#[tauri::command]
pub async fn session_disconnect(
    connection_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.harness.close_for_connection(&connection_id).await;
    state.forward.stop_all().await;
    state.sftp.drop_session(&connection_id).await;
    state.ssh.disconnect(&connection_id).await
}

// ---- Agent Harness ----

#[tauri::command]
pub fn harness_settings_get(state: State<'_, AppState>) -> Result<HarnessSettings, String> {
    Ok(crate::harness::get_settings(&state.db, &state.data_dir))
}

#[tauri::command]
pub fn harness_settings_set(
    input: HarnessSettingsInput,
    state: State<'_, AppState>,
) -> Result<HarnessSettings, String> {
    crate::harness::set_settings(&state.db, &state.data_dir, input)
}

async fn list_harness_views(
    app: &AppHandle,
    state: &State<'_, AppState>,
) -> Result<Vec<crate::harness::HarnessPluginView>, String> {
    let resource_dir = app.path().resource_dir().ok();
    crate::harness::list_plugins_with_bundled(
        &state.db,
        &state.data_dir,
        resource_dir.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn harness_list(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<crate::harness::HarnessPluginView>, String> {
    list_harness_views(&app, &state).await
}

#[tauri::command]
pub async fn harness_models_list(
    harness_id: String,
    state: State<'_, AppState>,
) -> Result<Vec<crate::harness::HarnessModelOption>, String> {
    state
        .harness
        .models_list(&state.db, &state.data_dir, &harness_id)
        .await
}

#[tauri::command]
pub async fn harness_refresh(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<crate::harness::HarnessPluginView>, String> {
    list_harness_views(&app, &state).await
}

#[tauri::command]
pub async fn harness_set_path(
    input: HarnessSetPathInput,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<crate::harness::HarnessPluginView>, String> {
    crate::harness::set_manual_path(&state.db, input)?;
    list_harness_views(&app, &state).await
}

#[tauri::command]
pub async fn harness_set_version(
    input: HarnessSetVersionInput,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<crate::harness::HarnessPluginView>, String> {
    crate::harness::set_fixed_version(&state.db, &state.data_dir, input)?;
    list_harness_views(&app, &state).await
}

#[tauri::command]
pub async fn harness_install(
    app: AppHandle,
    plugin_id: String,
    proxy: Option<String>,
    mirror: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state
        .harness
        .install_harness(
            app,
            &state.db,
            &state.data_dir,
            &plugin_id,
            proxy,
            mirror,
        )
        .await
        .map(|path| {
            log::info!("harness: installed {plugin_id} at {}", path.display());
        })
}

#[tauri::command]
pub fn harness_install_cancel(
    plugin_id: String,
    state: State<'_, AppState>,
) -> bool {
    state.harness.cancel_install(&plugin_id)
}

#[tauri::command]
pub async fn harness_check_update(
    plugin_id: String,
    proxy: Option<String>,
    mirror: Option<String>,
    state: State<'_, AppState>,
) -> Result<crate::harness::HarnessUpdateInfo, String> {
    crate::harness::check_update(&state.db, &state.data_dir, &plugin_id, proxy, mirror).await
}

#[tauri::command]
pub async fn harness_plugin_import(
    source_dir: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<crate::harness::HarnessPluginView>, String> {
    crate::harness::import_plugin_package(&state.data_dir, Path::new(source_dir.trim()))?;
    list_harness_views(&app, &state).await
}

#[tauri::command]
pub async fn harness_plugin_import_zip(
    zip_path: String,
    expected_sha256: Option<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<crate::harness::HarnessPluginView>, String> {
    crate::harness::import_plugin_package_zip(
        &state.data_dir,
        Path::new(zip_path.trim()),
        expected_sha256.as_deref(),
    )?;
    list_harness_views(&app, &state).await
}

#[tauri::command]
pub async fn harness_plugin_install_bundled(
    plugin_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<crate::harness::HarnessPluginView>, String> {
    let resource_dir = app
        .path()
        .resource_dir()
        .map_err(|e| format!("无法定位应用资源目录：{e}"))?;
    crate::harness::install_bundled_plugin(&state.data_dir, &resource_dir, &plugin_id)?;
    list_harness_views(&app, &state).await
}

#[tauri::command]
pub async fn harness_plugin_rollback(
    plugin_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<crate::harness::HarnessPluginView>, String> {
    crate::harness::rollback_plugin_package(&state.data_dir, &plugin_id)?;
    list_harness_views(&app, &state).await
}

#[tauri::command]
pub fn harness_remove(
    plugin_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    crate::harness::remove_plugin(&state.db, &state.data_dir, &plugin_id)
}

#[tauri::command]
pub async fn agent_session_start(
    app: AppHandle,
    input: AgentSessionStartInput,
    state: State<'_, AppState>,
) -> Result<crate::harness::AgentSessionInfo, String> {
    state
        .harness
        .start(
            app,
            &state.db,
            &state.data_dir,
            state.ssh.clone(),
            input,
        )
        .await
}

#[tauri::command]
pub async fn agent_prompt(
    input: AgentPromptInput,
    state: State<'_, AppState>,
) -> Result<crate::harness::protocol::PromptResult, String> {
    state.harness.prompt(&state.db, input).await
}

#[tauri::command]
pub async fn agent_cancel(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    state.harness.cancel(&session_id).await
}

#[tauri::command]
pub async fn agent_approve(
    input: AgentApproveInput,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    state.harness.approve(input).await
}

#[tauri::command]
pub async fn agent_session_close(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.harness.close(&session_id).await
}

#[tauri::command]
pub fn agent_history_list(
    limit: Option<usize>,
    state: State<'_, AppState>,
) -> Result<Vec<AgentHistorySession>, String> {
    state.db.list_agent_history(limit.unwrap_or(30))
}

#[tauri::command]
pub fn agent_history_load(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<Option<AgentHistoryRecord>, String> {
    state.db.load_agent_history(&session_id)
}

#[tauri::command]
pub fn agent_history_save(
    mut input: AgentHistorySaveInput,
    state: State<'_, AppState>,
) -> Result<(), String> {
    if input.id.trim().is_empty() {
        return Err("Agent 历史 ID 不能为空".into());
    }
    if input.title.trim().is_empty() {
        input.title = "未命名对话".into();
    }
    input
        .messages
        .retain(|message| matches!(message.role.as_str(), "user" | "assistant"));
    for message in &mut input.messages {
        if message.content.chars().count() > 200_000 {
            message.content = message.content.chars().take(200_000).collect();
        }
    }
    if input.messages.len() > 200 {
        let keep_from = input.messages.len() - 200;
        input.messages = input.messages.split_off(keep_from);
    }
    if input.tool_calls.len() > 200 {
        let keep_from = input.tool_calls.len() - 200;
        input.tool_calls = input.tool_calls.split_off(keep_from);
    }
    for tool_call in &mut input.tool_calls {
        if let Some(output) = tool_call.output.take() {
            tool_call.output = Some(crate::harness::tools::truncate_for_model(
                &crate::harness::tools::redact_sensitive_output(&output),
            ));
        }
    }
    state.db.save_agent_history(&input)
}

#[tauri::command]
pub fn agent_history_delete(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.db.delete_agent_history(&session_id)
}

#[tauri::command]
pub fn agent_audit_list(
    session_id: String,
    limit: Option<usize>,
    state: State<'_, AppState>,
) -> Result<Vec<AgentAuditEntry>, String> {
    state.db.list_agent_audit(&session_id, limit.unwrap_or(100))
}

#[tauri::command]
pub async fn terminal_create(
    app: AppHandle,
    connection_id: String,
    tab_id: String,
    cols: u32,
    rows: u32,
    state: State<'_, AppState>,
) -> Result<String, String> {
    state
        .ssh
        .terminal_create(app, &connection_id, tab_id, cols, rows)
        .await
}

#[tauri::command]
pub async fn terminal_write(
    connection_id: String,
    shell_id: String,
    data: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state
        .ssh
        .terminal_write(&connection_id, &shell_id, data.into_bytes())
        .await
}

#[tauri::command]
pub async fn terminal_resize(
    connection_id: String,
    shell_id: String,
    cols: u32,
    rows: u32,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state
        .ssh
        .terminal_resize(&connection_id, &shell_id, cols, rows)
        .await
}

#[tauri::command]
pub async fn terminal_destroy(
    connection_id: String,
    shell_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.ssh.terminal_destroy(&connection_id, &shell_id).await
}

#[tauri::command]
pub fn clipboard_read_text() -> Result<String, String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    clipboard.get_text().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn history_list(
    session_id: String,
    limit: Option<u32>,
    state: State<'_, AppState>,
) -> Result<Vec<CommandHistory>, String> {
    state.db.list_history(&session_id, limit.unwrap_or(50))
}

#[tauri::command]
pub async fn history_add(
    session_id: String,
    command: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    state.db.add_history(&session_id, &command)
}

#[tauri::command]
pub async fn history_clear(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.db.clear_history(&session_id)
}

// ---- SFTP ----

#[tauri::command]
pub async fn sftp_list(
    connection_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<Vec<SftpItem>, String> {
    state.sftp.list(&connection_id, &path).await
}

#[tauri::command]
pub async fn sftp_list_enriched(
    connection_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<Vec<SftpItem>, String> {
    state.sftp.list_enriched(&connection_id, &path).await
}

#[tauri::command]
pub async fn sftp_cwd(
    connection_id: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    state.sftp.cwd(&connection_id).await
}

#[tauri::command]
pub async fn sftp_canonical_dir(
    connection_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    state.sftp.canonical_dir(&connection_id, &path).await
}

#[tauri::command]
pub async fn sftp_mkdir(
    connection_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.sftp.mkdir(&connection_id, &path).await
}

#[tauri::command]
pub async fn sftp_create_file(
    connection_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.sftp.create_file(&connection_id, &path).await
}

#[tauri::command]
pub async fn sftp_remove(
    connection_id: String,
    path: String,
    is_dir: bool,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.sftp.remove(&connection_id, &path, is_dir).await
}

#[tauri::command]
pub async fn sftp_rename(
    connection_id: String,
    old_path: String,
    new_path: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state
        .sftp
        .rename(&connection_id, &old_path, &new_path)
        .await
}

#[tauri::command]
pub async fn sftp_chmod(
    connection_id: String,
    path: String,
    mode: u32,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.sftp.chmod(&connection_id, &path, mode).await
}

#[tauri::command]
pub async fn sftp_upload(
    app: AppHandle,
    connection_id: String,
    session_id: String,
    local_path: String,
    remote_path: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    state
        .sftp
        .upload(app, &connection_id, &session_id, &local_path, &remote_path)
        .await
}

#[tauri::command]
pub async fn sftp_download(
    app: AppHandle,
    connection_id: String,
    session_id: String,
    remote_path: String,
    local_path: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    state
        .sftp
        .download(app, &connection_id, &session_id, &remote_path, &local_path)
        .await
}

#[tauri::command]
pub async fn sftp_upload_dir(
    app: AppHandle,
    connection_id: String,
    session_id: String,
    local_path: String,
    remote_path: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    state
        .sftp
        .upload_dir(app, &connection_id, &session_id, &local_path, &remote_path)
        .await
}

#[tauri::command]
pub async fn sftp_download_dir(
    app: AppHandle,
    connection_id: String,
    session_id: String,
    remote_path: String,
    local_path: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    state
        .sftp
        .download_dir(app, &connection_id, &session_id, &remote_path, &local_path)
        .await
}

#[tauri::command]
pub async fn transfer_list(state: State<'_, AppState>) -> Result<Vec<TransferTask>, String> {
    state.sftp.transfer_list().await
}

#[tauri::command]
pub async fn transfer_cancel(task_id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.sftp.transfer_cancel(&task_id).await
}

#[tauri::command]
pub async fn transfer_pause(task_id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.sftp.transfer_pause(&task_id).await
}

#[tauri::command]
pub async fn transfer_resume(
    app: AppHandle,
    task_id: String,
    connection_id: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state
        .sftp
        .transfer_resume(app, &task_id, connection_id)
        .await
}

#[tauri::command]
pub async fn transfer_delete(
    app: AppHandle,
    task_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.sftp.transfer_delete(&task_id).await?;
    let _ = app.emit(
        "transfer-progress",
        serde_json::json!({ "taskId": task_id, "removed": true }),
    );
    Ok(())
}

#[tauri::command]
pub async fn transfer_clear(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.sftp.transfer_clear().await?;
    let _ = app.emit(
        "transfer-progress",
        serde_json::json!({ "taskId": "", "removedAll": true }),
    );
    Ok(())
}

// ---- 本地文件系统（SFTP 双栏本地侧） ----

#[tauri::command]
pub fn local_list(path: String) -> Result<Vec<SftpItem>, String> {
    crate::sftp::local_list(&path)
}

#[tauri::command]
pub fn local_home() -> Result<String, String> {
    crate::sftp::local_home()
}

#[tauri::command]
pub fn local_ensure_dir(path: String) -> Result<(), String> {
    crate::sftp::local_ensure_dir(&path)
}

#[tauri::command]
pub fn local_mkdir(path: String) -> Result<(), String> {
    crate::sftp::local_mkdir(&path)
}

#[tauri::command]
pub fn local_rename(old_path: String, new_path: String) -> Result<(), String> {
    crate::sftp::local_rename(&old_path, &new_path)
}

#[tauri::command]
pub fn local_delete(path: String, is_dir: bool) -> Result<(), String> {
    crate::sftp::local_delete(&path, is_dir)
}

#[tauri::command]
pub fn local_open_path(path: String) -> Result<(), String> {
    crate::sftp::local_open_path(&path)
}

#[tauri::command]
pub fn local_reveal_path(path: String) -> Result<(), String> {
    crate::sftp::local_reveal_path(&path)
}

#[tauri::command]
pub fn app_paths(state: State<'_, AppState>) -> AppPaths {
    state.app_paths()
}

#[tauri::command]
pub async fn pick_directory(initial: Option<String>) -> Result<Option<String>, String> {
    let mut dialog = rfd::AsyncFileDialog::new();
    if let Some(value) = initial.filter(|value| !value.trim().is_empty()) {
        let path = PathBuf::from(value);
        if path.is_dir() {
            dialog = dialog.set_directory(path);
        }
    }
    Ok(dialog
        .pick_folder()
        .await
        .map(|folder| folder.path().to_string_lossy().into_owned()))
}

#[tauri::command]
pub async fn pick_file(initial: Option<String>) -> Result<Option<String>, String> {
    let mut dialog = rfd::AsyncFileDialog::new().add_filter("ZIP", &["zip"]);
    if let Some(value) = initial.filter(|value| !value.trim().is_empty()) {
        let path = PathBuf::from(value);
        let directory = if path.is_dir() {
            Some(path)
        } else {
            path.parent().map(Path::to_path_buf)
        };
        if let Some(directory) = directory.filter(|directory| directory.is_dir()) {
            dialog = dialog.set_directory(directory);
        }
    }
    Ok(dialog
        .pick_file()
        .await
        .map(|file| file.path().to_string_lossy().into_owned()))
}

#[tauri::command]
pub fn data_dir_set(
    path: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<DataDirChange, String> {
    let target = AppState::validate_data_dir(path.trim())?;
    if target == state.data_dir {
        return Ok(DataDirChange {
            data_dir: target.to_string_lossy().into_owned(),
            restart_required: false,
        });
    }
    fs::create_dir_all(&target).map_err(|e| format!("创建数据目录失败：{e}"))?;
    let probe = target.join(format!(".termix-write-test-{}", std::process::id()));
    fs::File::create(&probe).map_err(|e| format!("数据目录不可写：{e}"))?;
    let _ = fs::remove_file(&probe);

    let target_db = target.join("termix.db");
    if target_db.exists() {
        return Err("目标目录已有 termix.db，请选择空目录或手动迁移数据".into());
    }
    let tmp_db = target.join("termix.db.switching");
    let _ = fs::remove_file(&tmp_db);
    state.db.backup_to(&tmp_db)?;

    let copy_result = (|| -> Result<(), String> {
        copy_dir_if_missing(&state.data_dir.join("backups"), &target.join("backups"))?;
        let marker = state.data_dir.join("download_dir.txt");
        if marker.exists() {
            fs::copy(&marker, target.join("download_dir.txt")).map_err(|e| e.to_string())?;
        }
        fs::rename(&tmp_db, &target_db).map_err(|e| e.to_string())
    })();
    if let Err(e) = copy_result {
        let _ = fs::remove_file(&tmp_db);
        let _ = fs::remove_file(&target_db);
        return Err(format!("复制数据目录失败：{e}"));
    }

    let config_dir = app
        .path()
        .app_config_dir()
        .map_err(|e| format!("解析配置目录失败：{e}"))?;
    if let Err(e) = storage::save_custom_data_dir(&config_dir, Some(&target)) {
        let _ = fs::remove_file(&target_db);
        return Err(e);
    }
    Ok(DataDirChange {
        data_dir: target.to_string_lossy().into_owned(),
        restart_required: true,
    })
}

#[tauri::command]
pub fn download_dir_set(
    path: Option<String>,
    state: State<'_, AppState>,
) -> Result<AppPaths, String> {
    let trimmed = path
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if let Some(value) = trimmed {
        let path = AppState::validate_download_dir(&value)?;
        std::fs::create_dir_all(&path).map_err(|e| format!("创建下载目录失败：{e}"))?;
        let probe = path.join(format!(".termix-write-test-{}", std::process::id()));
        std::fs::File::create(&probe).map_err(|e| format!("下载目录不可写：{e}"))?;
        let _ = std::fs::remove_file(&probe);
        state
            .db
            .set_setting("download_dir", &path.to_string_lossy())?;
    } else {
        state.db.remove_setting("download_dir")?;
    }
    Ok(state.app_paths())
}

// ---- v0.3: 命令片段 ----

#[tauri::command]
pub async fn snippet_list(state: State<'_, AppState>) -> Result<Vec<Snippet>, String> {
    state.db.list_snippets()
}

#[tauri::command]
pub async fn snippet_create(
    input: SnippetInput,
    state: State<'_, AppState>,
) -> Result<String, String> {
    state.db.create_snippet(input)
}

#[tauri::command]
pub async fn snippet_update(
    id: String,
    input: SnippetInput,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.db.update_snippet(&id, input)
}

#[tauri::command]
pub async fn snippet_delete(id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.db.delete_snippet(&id)
}

#[tauri::command]
pub async fn snippet_delete_many(
    ids: Vec<String>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.db.delete_snippets(&ids)
}

// ---- v0.3: 端口转发 ----

#[tauri::command]
pub async fn forward_list(state: State<'_, AppState>) -> Result<Vec<ForwardRule>, String> {
    state.db.list_forwards()
}

#[tauri::command]
pub async fn forward_create(
    input: ForwardRuleInput,
    state: State<'_, AppState>,
) -> Result<String, String> {
    state.db.create_forward(input)
}

#[tauri::command]
pub async fn forward_update(
    id: String,
    input: ForwardRuleInput,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.db.update_forward(&id, input)
}

#[tauri::command]
pub async fn forward_delete(id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.forward.stop(&id).await?;
    state.db.delete_forward(&id)
}

#[tauri::command]
pub async fn forward_start(id: String, state: State<'_, AppState>) -> Result<(), String> {
    let rule = state
        .db
        .list_forwards()?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| "rule not found".to_string())?;
    state.forward.start(&rule).await?;
    state.db.set_forward_enabled(&id, true)?;
    Ok(())
}

#[tauri::command]
pub async fn forward_stop(id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.forward.stop(&id).await?;
    state.db.set_forward_enabled(&id, false)?;
    Ok(())
}

// ---- v0.3: 系统监控 ----

#[tauri::command]
pub async fn monitor_metrics(
    connection_id: String,
    state: State<'_, AppState>,
) -> Result<Metrics, String> {
    let out = state
        .ssh
        .exec_command(
            &connection_id,
            // df 默认遍历所有挂载点，访问不可达的网络文件系统（NFS）会长时间卡住，
            // 导致命令整体超时、磁盘数据缺失。加 -l（仅本地）避免访问网络挂载点。
            // 连接数：/proc/net/tcp（IPv4）+ /proc/net/tcp6（IPv6）中除表头外的行数，
            // 即系统当前全部 TCP socket 表项总数（含 LISTEN/ESTABLISHED/TIME_WAIT 等所有状态）。
            // 注意：不是文件句柄/进程句柄数，也不含 UDP 与 Unix socket；如按状态过滤可用
            // 'awk "NR>1 && $4==\"01\" {n++}"' 统计 ESTABLISHED 活跃连接。
            "top -bn1 | sed -n '3p'; echo ---; free -b | sed -n '2p'; echo ---; df -klP 2>/dev/null; echo ---; awk 'NR>2 {rx+=$2;tx+=$10} END {print rx, tx}' /proc/net/dev; echo ---; awk 'FNR>1 {n++} END {print n+0}' /proc/net/tcp /proc/net/tcp6 2>/dev/null; echo ---; head -n1 /proc/uptime 2>/dev/null; echo ---; head -n1 /proc/loadavg 2>/dev/null",
        )
        .await?;
    log::debug!(
        "monitor: conn={connection_id} raw output ({} bytes): {}",
        out.len(),
        out.chars().take(2000).collect::<String>()
    );
    let parts: Vec<&str> = out.split("---").collect();
    let cpu = parts.first().and_then(|s| parse_first_f64(s)).unwrap_or(0.0);
    let (mem_used, mem_total) = parse_mem(parts.get(1).unwrap_or(&""));
    let disks = parse_disks(parts.get(2).unwrap_or(&""));
    let disk_used_pct = disks
        .iter()
        .find(|d| d.mount == "/")
        .map(|d| d.pct)
        .or_else(|| disks.first().map(|d| d.pct))
        .unwrap_or(0.0);
    let (net_rx, net_tx) = parse_net(parts.get(3).unwrap_or(&""));
    let net_conns = parse_conns(parts.get(4).unwrap_or(&""));
    let uptime = parts
        .get(5)
        .and_then(|s| parse_first_f64(s))
        .unwrap_or(0.0);
    let (load1, load5, load15) = parse_loadavg(parts.get(6).unwrap_or(&""));
    Ok(Metrics {
        cpu,
        mem_used,
        mem_total,
        disk_used_pct,
        net_rx,
        net_tx,
        net_conns,
        disks,
        uptime,
        load1,
        load5,
        load15,
    })
}

#[tauri::command]
pub async fn monitor_processes(
    connection_id: String,
    limit: Option<u32>,
    state: State<'_, AppState>,
) -> Result<Vec<ProcInfo>, String> {
    let n = limit.unwrap_or(20);
    let out = state
        .ssh
        .exec_command(
            &connection_id,
            &format!("ps aux --sort=-%cpu | head -n {}", n + 1),
        )
        .await?;
    let mut procs = Vec::new();
    for line in out.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 11 {
            continue;
        }
        procs.push(ProcInfo {
            pid: f[1].parse().unwrap_or(0),
            user: f[0].to_string(),
            cpu: f[2].parse().unwrap_or(0.0),
            mem: f[3].parse().unwrap_or(0.0),
            cmd: f[10..].join(" "),
        });
    }
    Ok(procs)
}

/// 服务器系统信息：OS / 内核 / 架构 / CPU / 内存 / 磁盘。
#[tauri::command]
pub async fn system_info(
    connection_id: String,
    state: State<'_, AppState>,
) -> Result<SysInfo, String> {
    let out = state
        .ssh
        .exec_command(
            &connection_id,
            // df -l 仅本地文件系统，避免网络挂载点卡住
            "cat /etc/os-release 2>/dev/null | grep -E '^(PRETTY_NAME|VERSION_ID)='; echo ---; uname -r; echo ---; uname -m; echo ---; nproc 2>/dev/null; echo ---; grep -m1 -E 'model name|Processor|Hardware' /proc/cpuinfo 2>/dev/null; echo ---; free -b 2>/dev/null | sed -n '2p'; echo ---; df -klP 2>/dev/null",
        )
        .await?;
    let parts: Vec<&str> = out.split("---").collect();
    let mut os_name = String::new();
    let mut os_version = String::new();
    for line in parts.first().unwrap_or(&"").lines() {
        if let Some(v) = line.strip_prefix("PRETTY_NAME=") {
            os_name = v.trim_matches('"').to_string();
        } else if let Some(v) = line.strip_prefix("VERSION_ID=") {
            os_version = v.trim_matches('"').to_string();
        }
    }
    let (mem_used, mem_total) = parse_mem(parts.get(5).unwrap_or(&""));
    Ok(SysInfo {
        os_name,
        os_version,
        kernel: parts.get(1).unwrap_or(&"").trim().to_string(),
        arch: parts.get(2).unwrap_or(&"").trim().to_string(),
        cpu_cores: parts.get(3).unwrap_or(&"").trim().parse().unwrap_or(0),
        cpu_model: parts.get(4).unwrap_or(&"").trim().to_string(),
        mem_total,
        mem_used,
        disks: parse_disks(parts.get(6).unwrap_or(&"")),
    })
}

fn parse_first_f64(s: &str) -> Option<f64> {
    s.split(|c: char| !c.is_ascii_digit() && c != '.')
        .find(|t| !t.is_empty())
        .and_then(|t| t.parse().ok())
}

fn parse_server_ips(output: &str) -> (Vec<ServerIpInfo>, Vec<ServerIpInfo>) {
    let mut private_ips = Vec::new();
    let mut public_ips = Vec::new();
    let mut section = "";

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed == "PRIVATE" || trimmed == "PUBLIC" {
            section = trimmed;
            continue;
        }
        let fields: Vec<&str> = trimmed.split_whitespace().collect();
        if fields.len() < 2 {
            continue;
        }
        let interface = fields[0].to_string();
        let address = fields[1].to_string();
        if address == "-" || address.is_empty() {
            continue;
        }
        let family = if address.contains(':') { "IPv6" } else { "IPv4" };
        let is_private = address.starts_with("10.")
            || address.starts_with("192.168.")
            || address.starts_with("172.16.")
            || address.starts_with("172.17.")
            || address.starts_with("172.18.")
            || address.starts_with("172.19.")
            || address.starts_with("172.20.")
            || address.starts_with("172.21.")
            || address.starts_with("172.22.")
            || address.starts_with("172.23.")
            || address.starts_with("172.24.")
            || address.starts_with("172.25.")
            || address.starts_with("172.26.")
            || address.starts_with("172.27.")
            || address.starts_with("172.28.")
            || address.starts_with("172.29.")
            || address.starts_with("172.30.")
            || address.starts_with("172.31.")
            || address.starts_with("127.")
            || address.starts_with("169.254.")
            || address.starts_with("fc00:")
            || address.starts_with("fd")
            || address.starts_with("fe80:");
        let item = ServerIpInfo {
            address,
            family: family.to_string(),
            interface,
            scope: if section == "PUBLIC" { "public" } else { "private" }.to_string(),
        };
        if is_private || section != "PUBLIC" {
            private_ips.push(item);
        } else {
            public_ips.push(item);
        }
    }

    let mut seen = std::collections::HashSet::new();
    private_ips.retain(|item| seen.insert(item.address.clone()));
    let mut public_seen = std::collections::HashSet::new();
    public_ips.retain(|item| public_seen.insert(item.address.clone()));
    (private_ips, public_ips)
}

#[tauri::command]
pub async fn server_ip_addresses(
    connection_id: String,
    state: State<'_, AppState>,
) -> Result<ServerIpAddresses, String> {
    query_server_ips(&state.ssh, &connection_id).await
}

async fn query_server_ips(
    ssh: &SshManager,
    connection_id: &str,
) -> Result<ServerIpAddresses, String> {
    let script = r#"
echo PRIVATE
(ip -o -4 addr show scope global 2>/dev/null || true) | awk '{print $2, $4}' | cut -d/ -f1
(ip -o -6 addr show scope global 2>/dev/null || true) | awk '{print $2, $4}' | cut -d/ -f1
echo PUBLIC
for cmd in \
  "command -v curl >/dev/null && curl -4 -sS --max-time 3 https://api.ipify.org" \
  "command -v curl >/dev/null && curl -4 -sS --max-time 3 https://ifconfig.me/ip" \
  "command -v curl >/dev/null && curl -4 -sS --max-time 3 https://icanhazip.com" \
  "command -v curl >/dev/null && curl -4 -sS --max-time 3 https://checkip.amazonaws.com" \
  "command -v curl >/dev/null && curl -4 -sS --max-time 3 https://ipinfo.io/ip" \
  "command -v wget >/dev/null && wget -4 -qO- --timeout=3 https://api.ipify.org" \
  "command -v wget >/dev/null && wget -4 -qO- --timeout=3 https://ifconfig.me/ip"; do
  [ -z "$cmd" ] && continue
  value=$(eval "$cmd" 2>/dev/null | head -n 1 | tr -d '\r\n\t ')
  case "$value" in
    [0-9]*.[0-9]*.[0-9]*.[0-9]*) echo "wan $value"; break ;;
  esac
done
"#;
    let out = ssh.exec_command(connection_id, script).await?;
    let (private_ips, public_ips) = parse_server_ips(&out);
    Ok(ServerIpAddresses {
        private: private_ips,
        public: public_ips,
    })
}

/// 把归属地接口返回的国家/省州/城市拼成简洁展示文本（去重）。
fn format_region_label(country: &str, region: &str, city: &str) -> String {
    let country = country.trim();
    let region = region.trim();
    let city = city.trim();
    let place = if !city.is_empty() {
        city
    } else if !region.is_empty() {
        region
    } else {
        ""
    };
    let place = strip_region_suffix(place);
    if country.is_empty() {
        return place.to_string();
    }
    if place.is_empty() || place == country || place.contains(country) || country.contains(place) {
        return country.to_string();
    }
    format!("{country} · {place}")
}

/// 去掉行政区划末尾的「市」（保留「城市」等两字词）。
fn strip_region_suffix(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.chars().count() >= 3 {
        trimmed.strip_suffix('市').unwrap_or(trimmed)
    } else {
        trimmed
    }
}

fn normalize_region_label(label: &str) -> String {
    label
        .split(" · ")
        .map(strip_region_suffix)
        .collect::<Vec<_>>()
        .join(" · ")
}

/// 解析常见 IP 归属地接口返回的 JSON。
fn parse_region_payload(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    if value.get("success").and_then(serde_json::Value::as_bool) == Some(false) {
        return None;
    }
    if value.get("status").and_then(serde_json::Value::as_str) == Some("fail") {
        return None;
    }
    if value.get("error").is_some() {
        return None;
    }
    let pick = |keys: &[&str]| -> String {
        keys.iter()
            .find_map(|key| value.get(*key).and_then(serde_json::Value::as_str))
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let country = pick(&["country", "country_name"]);
    let region = pick(&["region", "regionName", "region_name"]);
    let city = pick(&["city"]);
    let label = format_region_label(&country, &region, &city);
    (!label.is_empty()).then_some(label)
}

fn translate_region_token(token: &str) -> &str {
    match token.trim().to_ascii_lowercase().as_str() {
        "china" => "中国",
        "singapore" => "新加坡",
        "japan" => "日本",
        "south korea" | "korea" => "韩国",
        "united states" | "usa" | "us" => "美国",
        "germany" => "德国",
        "united kingdom" | "uk" => "英国",
        "france" => "法国",
        "hong kong" => "中国香港",
        "taiwan" => "中国台湾",
        "australia" => "澳大利亚",
        "canada" => "加拿大",
        "netherlands" => "荷兰",
        "russia" => "俄罗斯",
        "india" => "印度",
        "indonesia" => "印度尼西亚",
        "malaysia" => "马来西亚",
        "thailand" => "泰国",
        "vietnam" => "越南",
        "chongqing" => "重庆",
        "shanghai" => "上海",
        "beijing" => "北京",
        "shenzhen" => "深圳",
        "guangzhou" => "广州",
        "hangzhou" => "杭州",
        "chengdu" => "成都",
        "tokyo" => "东京",
        _ => token,
    }
}

/// 中文界面下，如果上游接口返回英文，按常见国家/城市词表做兜底翻译。
fn localize_region_label(label: &str, lang: &str) -> String {
    if !lang.starts_with("zh") {
        return normalize_region_label(label);
    }
    let parts: Vec<&str> = label
        .split(" · ")
        .map(|part| strip_region_suffix(translate_region_token(part)))
        .collect();
    parts.join(" · ")
}

fn region_endpoints(ip: &str, lang: &str) -> Vec<String> {
    if lang.starts_with("zh") {
        vec![
            format!("http://ip-api.com/json/{ip}?lang=zh-CN&fields=status,country,regionName,city"),
            format!("https://ipwho.is/{ip}"),
            format!("https://ipinfo.io/{ip}/json"),
            format!("https://ipapi.co/{ip}/json/"),
        ]
    } else {
        vec![
            format!("https://ipwho.is/{ip}"),
            format!("https://ipinfo.io/{ip}/json"),
            format!("https://ipapi.co/{ip}/json/"),
            format!("http://ip-api.com/json/{ip}?lang=en&fields=status,country,regionName,city"),
        ]
    }
}

async fn lookup_region_by_ip(ip: &str, lang: &str) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(6))
        .user_agent(concat!("Termix/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("初始化归属地查询客户端失败：{e}"))?;
    for endpoint in region_endpoints(ip, lang) {
        let response = match client.get(&endpoint).send().await {
            Ok(response) => response,
            Err(_) => continue,
        };
        if !response.status().is_success() {
            continue;
        }
        let body = response.text().await.unwrap_or_default();
        if let Some(label) = parse_region_payload(&body) {
            return Ok(localize_region_label(&label, lang));
        }
    }
    Err("无法通过归属地服务识别主机区域".to_string())
}

#[tauri::command]
pub async fn server_region(
    connection_id: String,
    session_id: Option<String>,
    lang: Option<String>,
    force: Option<bool>,
    state: State<'_, AppState>,
) -> Result<ServerRegion, String> {
    let lang = if lang.as_deref().unwrap_or("zh").starts_with("zh") {
        "zh"
    } else {
        "en"
    };
    let ips = query_server_ips(&state.ssh, &connection_id).await?;
    let public_ip = ips
        .public
        .first()
        .map(|item| item.address.clone())
        .ok_or_else(|| "该主机没有可用的公网 IP，无法识别区域".to_string())?;
    let cached = if force.unwrap_or(false) {
        None
    } else {
        state.db.get_cached_server_region(&public_ip, lang)?
    };
    let region = match cached {
        Some(cached) => normalize_region_label(&cached),
        None => {
            let detected = normalize_region_label(&lookup_region_by_ip(&public_ip, lang).await?);
            state.db.save_cached_server_region(&public_ip, lang, &detected)?;
            detected
        }
    };
    if let Some(id) = session_id.as_deref() {
        let _ = state.db.update_session_region(id, &region);
    }
    Ok(ServerRegion { region, public_ip })
}

fn parse_mem(s: &str) -> (u64, u64) {
    let f: Vec<&str> = s.split_whitespace().collect();
    if f.len() >= 3 && f.first().copied() == Some("Mem:") {
        (
            f[2].parse().unwrap_or(0),
            f[1].parse().unwrap_or(0),
        )
    } else {
        (0, 0)
    }
}

/// 解析 `df -k` 多行输出，返回真实磁盘分区（排除 tmpfs 等非块设备）。
fn parse_disks(s: &str) -> Vec<DiskInfo> {
    s.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 6 || f[0] == "Filesystem" || !f[0].starts_with('/') {
                return None;
            }
            let total: u64 = f[1].parse().ok()?;
            let used: u64 = f[2].parse().ok()?;
            let pct: f64 = f[4].trim_end_matches('%').parse().ok()?;
            Some(DiskInfo {
                mount: f[5..].join(" "),
                total: total * 1024, // df -k 单位为 KB
                used: used * 1024,
                pct,
            })
        })
        .collect()
}

fn parse_conns(s: &str) -> u32 {
    s.split_whitespace()
        .next()
        .and_then(|t| t.parse().ok())
        .unwrap_or(0)
}

/// 解析 /proc/loadavg：前三个字段为 1/5/15 分钟负载。
fn parse_loadavg(s: &str) -> (f64, f64, f64) {
    let f: Vec<&str> = s.split_whitespace().collect();
    if f.len() >= 3 {
        (
            f[0].parse().unwrap_or(0.0),
            f[1].parse().unwrap_or(0.0),
            f[2].parse().unwrap_or(0.0),
        )
    } else {
        (0.0, 0.0, 0.0)
    }
}

fn parse_net(s: &str) -> (u64, u64) {
    let f: Vec<&str> = s.split_whitespace().collect();
    if f.len() >= 2 {
        (
            f[0].parse().unwrap_or(0),
            f[1].parse().unwrap_or(0),
        )
    } else {
        (0, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session_input_with_password(password: &str) -> SessionInput {
        SessionInput {
            name: "prod".into(),
            host: "10.0.0.1".into(),
            port: 22,
            username: "root".into(),
            auth_type: "password".into(),
            password: Some(password.into()),
            private_key_path: None,
            private_key_passphrase: None,
            group_id: None,
            memo: None,
            region: None,
            encoding: None,
            jump_session_id: None,
            agent_forward: None,
        }
    }

    #[test]
    fn backup_snapshot_keeps_secrets_encrypted() {
        let db = Db::open(":memory:").unwrap();
        let key = crypto::derive_key("master-pass", b"0123456789abcdef");
        let ciphertext = crypto::encrypt(&key, "secret-pass");
        db.create_session(session_input_with_password(&ciphertext))
            .unwrap();

        let master = MasterService::new();
        master.set_key(key);

        // 自动备份用 raw 导出：密码必须保持密文
        let raw = build_session_export_raw(&db).unwrap();
        assert_eq!(
            raw.sessions[0].password.as_deref(),
            Some(ciphertext.as_str())
        );

        // 用户主动导出仍解密为明文
        let exported = build_session_export(&db, &master).unwrap();
        assert_eq!(
            exported.sessions[0].password.as_deref(),
            Some("secret-pass")
        );
    }

    #[test]
    fn has_plaintext_secret_detects_new_secret() {
        let mut input = session_input_with_password("plain");
        assert!(has_plaintext_secret(&input));
        input.password = Some("enc:v1:aa:bb".into());
        assert!(!has_plaintext_secret(&input));
        input.password = Some(String::new());
        assert!(!has_plaintext_secret(&input));
        input.password = None;
        assert!(!has_plaintext_secret(&input));
    }

    #[test]
    fn preserve_locked_secrets_keeps_stored_ciphertext() {
        let db = Db::open(":memory:").unwrap();
        db.create_session(session_input_with_password("enc:v1:a:b"))
            .unwrap();
        let existing = db.list_sessions().unwrap().remove(0);

        let mut input = session_input_with_password("typed-new");
        input.private_key_passphrase = Some("typed-pass".into());
        preserve_locked_secrets(&existing, &mut input);

        assert_eq!(input.password.as_deref(), Some("enc:v1:a:b"));
        assert_eq!(
            input.private_key_passphrase,
            existing.private_key_passphrase
        );
    }

    #[test]
    fn sessions_for_ui_strips_passwords_and_passphrases() {
        let db = Db::open(":memory:").unwrap();
        let key = crypto::derive_key("master-pass", b"0123456789abcdef");
        let ciphertext = crypto::encrypt(&key, "secret");
        let mut input = session_input_with_password(&ciphertext);
        input.private_key_passphrase = Some("plain-passphrase".into());
        db.create_session(input).unwrap();
        db.create_session(session_input_with_password("plain-stored-password"))
            .unwrap();

        // 即使持有解锁密钥，也不能把解密后的明文或原始密文下发给前端
        let sessions = sessions_for_ui(db.list_sessions().unwrap());
        assert_eq!(sessions.len(), 2);
        for s in &sessions {
            assert_eq!(s.password, None);
            assert_eq!(s.private_key_passphrase, None);
        }
        // 数据库内原始凭证未被破坏，内部连接仍可使用
        let stored = db.list_sessions().unwrap();
        assert!(stored
            .iter()
            .any(|s| s.password.as_deref() == Some(ciphertext.as_str())));
    }

    #[test]
    fn preserve_blank_update_secrets_keeps_stored_password() {
        let db = Db::open(":memory:").unwrap();
        let mut input = session_input_with_password("plain-secret");
        input.private_key_passphrase = Some("key-secret".into());
        let id = db.create_session(input).unwrap();

        let mut keep = session_input_with_password("");
        keep.private_key_passphrase = None;
        preserve_blank_update_secrets(&db, &id, &mut keep).unwrap();
        assert_eq!(keep.password.as_deref(), Some("plain-secret"));
        assert_eq!(keep.private_key_passphrase.as_deref(), Some("key-secret"));

        let mut missing = session_input_with_password("new-secret");
        missing.private_key_passphrase = Some("new-key-secret".into());
        preserve_blank_update_secrets(&db, &id, &mut missing).unwrap();
        assert_eq!(missing.password.as_deref(), Some("new-secret"));
        assert_eq!(missing.private_key_passphrase.as_deref(), Some("new-key-secret"));

        let mut ws = session_input_with_password("   ");
        preserve_blank_update_secrets(&db, &id, &mut ws).unwrap();
        assert_eq!(ws.password.as_deref(), Some("plain-secret"));

        let key = crypto::derive_key("master-pass", b"0123456789abcdef");
        let ciphertext = crypto::encrypt(&key, "secret");
        let ct_id = db
            .create_session(session_input_with_password(&ciphertext))
            .unwrap();
        let mut locked = session_input_with_password("");
        preserve_blank_update_secrets(&db, &ct_id, &mut locked).unwrap();
        assert_eq!(locked.password.as_deref(), Some(ciphertext.as_str()));

        let mut orphan = session_input_with_password("");
        assert!(preserve_blank_update_secrets(&db, "missing-id", &mut orphan).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn backup_snapshot_uses_private_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("termix-bak-{}", uuid::Uuid::new_v4()));
        let out = SessionExport {
            app: "termix".into(),
            version: 1,
            exported_at: 0,
            groups: vec![],
            sessions: vec![],
        };
        let name = write_backup_snapshot(&dir, &out, "test", 5).unwrap();
        let file_mode = std::fs::metadata(dir.join(&name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        assert_eq!(dir_mode, 0o700);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parse_first_f64_basic() {
        assert_eq!(parse_first_f64("%Cpu(s):  12.5 us"), Some(12.5));
        assert_eq!(parse_first_f64("12.5"), Some(12.5));
    }

    #[test]
    fn parse_first_f64_edge() {
        // 空串、无数字返回 None
        assert_eq!(parse_first_f64(""), None);
        assert_eq!(parse_first_f64("no digits here"), None);
        // 已知行为：`-` 被当作分隔符，负号被丢弃，返回绝对值
        assert_eq!(parse_first_f64("-1.5"), Some(1.5));
        // 非法数字片段
        assert_eq!(parse_first_f64("abc 1.2.3 def"), None);
    }

    #[test]
    fn parse_server_ips_separates_private_and_public() {
        let output = "PRIVATE\neth0 10.0.8.15\ndocker0 172.17.0.1\nPUBLIC\nwan 47.98.123.45\n";
        let (private_ips, public_ips) = parse_server_ips(output);
        assert_eq!(private_ips.len(), 2);
        assert_eq!(private_ips[0].address, "10.0.8.15");
        assert_eq!(private_ips[1].address, "172.17.0.1");
        assert_eq!(public_ips.len(), 1);
        assert_eq!(public_ips[0].address, "47.98.123.45");
        assert_eq!(public_ips[0].interface, "wan");
    }

    #[test]
    fn parse_server_ips_keeps_public_ip_with_private_duplicate() {
        let output = "PRIVATE\ndocker0 47.98.123.45\nPUBLIC\nwan 47.98.123.45\n";
        let (private_ips, public_ips) = parse_server_ips(output);
        assert_eq!(private_ips.len(), 1);
        assert_eq!(public_ips.len(), 1);
        assert_eq!(public_ips[0].address, "47.98.123.45");
    }

    #[test]
    fn format_region_label_dedupes_country_and_place() {
        assert_eq!(format_region_label("中国", "重庆市", "重庆"), "中国 · 重庆");
        assert_eq!(format_region_label("中国", "重庆市", ""), "中国 · 重庆");
        assert_eq!(format_region_label("新加坡", "新加坡", "新加坡"), "新加坡");
        assert_eq!(format_region_label("", "重庆市", "重庆"), "重庆");
        assert_eq!(format_region_label("中国", "", ""), "中国");
        assert_eq!(format_region_label("", "", ""), "");
    }

    #[test]
    fn parse_region_payload_supports_common_providers() {
        let whois = r#"{"success":true,"country":"中国","region":"重庆市","city":"重庆"}"#;
        assert_eq!(parse_region_payload(whois).as_deref(), Some("中国 · 重庆"));
        let ipinfo = r#"{"city":"Singapore","region":"Singapore","country":"SG"}"#;
        assert_eq!(parse_region_payload(ipinfo).as_deref(), Some("SG · Singapore"));
        let ipapi = r#"{"country_name":"Japan","region":"Tokyo","city":"Tokyo"}"#;
        assert_eq!(parse_region_payload(ipapi).as_deref(), Some("Japan · Tokyo"));
        assert_eq!(parse_region_payload(r#"{"success":false}"#), None);
        assert_eq!(parse_region_payload(r#"{"error":true}"#), None);
        assert_eq!(parse_region_payload("not json"), None);
    }

    #[test]
    fn localize_region_label_translates_english_for_chinese_ui() {
        assert_eq!(localize_region_label("China · Chongqing", "zh"), "中国 · 重庆");
        assert_eq!(localize_region_label("Singapore", "zh"), "新加坡");
        assert_eq!(localize_region_label("中国 · 重庆", "zh"), "中国 · 重庆");
        assert_eq!(localize_region_label("中国 · 重庆市", "zh"), "中国 · 重庆");
        assert_eq!(localize_region_label("China · Chongqing", "en"), "China · Chongqing");
    }

    #[test]
    fn region_endpoints_prefer_chinese_provider_when_lang_zh() {
        let zh = region_endpoints("47.98.123.45", "zh");
        assert!(zh[0].contains("ip-api.com"));
        assert!(zh[0].contains("lang=zh-CN"));
        let en = region_endpoints("47.98.123.45", "en");
        assert!(en[0].contains("ipwho.is"));
    }

    #[test]
    fn parse_mem_basic() {
        let out = "Mem:  8388608 4194304 4194304 0 0 0";
        assert_eq!(parse_mem(out), (4194304, 8388608));
    }

    #[test]
    fn parse_mem_malformed() {
        assert_eq!(parse_mem(""), (0, 0));
        // 首字段不是 Mem: 时不解析
        assert_eq!(parse_mem("Swap: 100 50"), (0, 0));
        // 字段数不足
        assert_eq!(parse_mem("Mem: 10"), (0, 0));
    }

    #[test]
    fn parse_disks_basic() {
        let out = "\
Filesystem     1K-blocks    Used Available Use% Mounted on
/dev/disk1s1 1024000000 300000000 700000000 31% /
/dev/disk1s2  512000000  200000000 300000000 45% /data
tmpfs           1000000    100000     900000  10% /run";
        let disks = parse_disks(out);
        // 排除 tmpfs（非 / 开头设备）与表头
        assert_eq!(disks.len(), 2);
        assert_eq!(disks[0].mount, "/");
        assert_eq!(disks[0].pct, 31.0);
        assert_eq!(disks[0].total, 1024000000 * 1024);
        assert_eq!(disks[0].used, 300000000 * 1024);
        assert_eq!(disks[1].mount, "/data");
    }

    #[test]
    fn parse_disks_mount_with_spaces() {
        let out = "/dev/sdb1 100 50 50 50% /mnt/my data";
        let disks = parse_disks(out);
        assert_eq!(disks.len(), 1);
        assert_eq!(disks[0].mount, "/mnt/my data");
    }

    #[test]
    fn parse_disks_empty() {
        assert!(parse_disks("").is_empty());
        assert!(parse_disks("Filesystem 1K-blocks Used Available Use% Mounted on").is_empty());
    }

    #[test]
    fn parse_conns_basic() {
        assert_eq!(parse_conns("42"), 42);
        assert_eq!(parse_conns(" 7 "), 7);
    }

    #[test]
    fn parse_conns_malformed() {
        assert_eq!(parse_conns(""), 0);
        assert_eq!(parse_conns("abc"), 0);
    }

    #[test]
    fn parse_net_basic() {
        assert_eq!(parse_net("1024 2048"), (1024, 2048));
    }

    #[test]
    fn parse_net_malformed() {
        assert_eq!(parse_net(""), (0, 0));
        assert_eq!(parse_net("only-one"), (0, 0));
        // 非法数字按 0 处理
        assert_eq!(parse_net("abc def"), (0, 0));
    }

    #[test]
    fn parse_loadavg_basic() {
        assert_eq!(parse_loadavg("0.52 0.58 0.59 1/123 456"), (0.52, 0.58, 0.59));
        assert_eq!(parse_loadavg(""), (0.0, 0.0, 0.0));
        assert_eq!(parse_loadavg("0.1 0.2"), (0.0, 0.0, 0.0));
    }

    // ---- 主密码核心逻辑（master_set / master_clear / 导入导出共用） ----

    fn test_db() -> crate::db::Db {
        crate::db::Db::open(":memory:").unwrap()
    }

    #[test]
    fn app_paths_uses_configured_download_dir() {
        let root = std::env::temp_dir().join(format!(
            "termix-app-paths-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let data_dir = root.join("data");
        let default_download_dir = root.join("downloads");
        std::fs::create_dir_all(&data_dir).unwrap();
        let state = AppState::new(
            test_db(),
            data_dir.clone(),
            default_download_dir.clone(),
            true,
        );

        let paths = state.app_paths();
        assert_eq!(paths.data_dir, data_dir.to_string_lossy().to_string());
        assert_eq!(
            paths.default_download_dir,
            default_download_dir.to_string_lossy().to_string()
        );
        assert_eq!(
            paths.download_dir,
            default_download_dir.to_string_lossy().to_string()
        );
        assert!(paths.portable);

        let custom = root.join("custom-downloads");
        state
            .db
            .set_setting("download_dir", &custom.to_string_lossy())
            .unwrap();
        assert_eq!(
            state.app_paths().download_dir,
            custom.to_string_lossy().to_string()
        );
        let marker = data_dir.join("download_dir.txt");
        let bytes = std::fs::read(&marker).unwrap();
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
            .collect();
        assert_eq!(
            String::from_utf16(&units).unwrap(),
            custom.to_string_lossy().to_string()
        );

        state
            .db
            .set_setting("download_dir", "relative/path")
            .unwrap();
        assert_eq!(
            state.app_paths().download_dir,
            default_download_dir.to_string_lossy().to_string()
        );
        assert!(!marker.exists());

        let dotted = root.join("..").join("evil");
        state
            .db
            .set_setting("download_dir", &dotted.to_string_lossy())
            .unwrap();
        assert_eq!(
            state.app_paths().download_dir,
            default_download_dir.to_string_lossy().to_string()
        );
        assert!(AppState::validate_download_dir(&dotted.to_string_lossy()).is_err());
        assert!(AppState::validate_download_dir("relative/path").is_err());
        assert!(AppState::validate_download_dir(&custom.to_string_lossy()).is_ok());
        assert!(AppState::validate_data_dir(&dotted.to_string_lossy()).is_err());
        assert!(AppState::validate_data_dir("relative/path").is_err());
        assert!(AppState::validate_data_dir(&custom.to_string_lossy()).is_ok());

        let _ = std::fs::remove_dir_all(root);
    }

    fn sess(name: &str, password: Option<&str>) -> crate::models::SessionInput {
        crate::models::SessionInput {
            name: name.into(),
            host: "192.168.1.10".into(),
            port: 22,
            username: "root".into(),
            auth_type: "password".into(),
            password: password.map(|p| p.to_string()),
            private_key_path: None,
            private_key_passphrase: None,
            group_id: None,
            memo: None,
            region: None,
            encoding: None,
            jump_session_id: None,
            agent_forward: None,
        }
    }

    /// master_set 的核心：全部会话先在内存中解密/加密成功，再统一写库；
    /// 任一条解密失败则整体报错，且库中数据保持原状（不出现部分明文落盘）。
    #[test]
    fn transform_and_persist_is_atomic_on_decrypt_failure() {
        let db = test_db();
        let key = crypto::derive_key("pw", b"salt");
        // 会话 A 用当前密钥正常加密
        let a_id = db.create_session(sess("a", Some("secret-a"))).unwrap();
        // 会话 B 混入「其他设备导出」的密文（用别的密钥加密，本机无法解密）
        let foreign_key = crypto::derive_key("other", b"salt");
        let foreign_ct = crypto::encrypt(&foreign_key, "secret-b");
        let b_id = db.create_session(sess("b", Some(&foreign_ct))).unwrap();

        // 首次加密：全部明文 → 密文
        transform_and_persist(&db, |input| {
            encrypt_session_fields(input, &key);
            Ok(())
        })
        .unwrap();
        let stored_a = db.list_sessions().unwrap().into_iter().find(|s| s.id == a_id).unwrap();
        assert!(crypto::is_encrypted(stored_a.password.as_deref().unwrap()));

        // 解密：B 的密文无法用当前密钥解密 → 整体失败
        let err = transform_and_persist(&db, |input| decrypt_session_fields(input, &key));
        assert!(err.is_err());

        // 原子性验证：A 仍为密文（未被解密落盘为明文）
        let stored_after = db.list_sessions().unwrap();
        let a_after = stored_after.iter().find(|s| s.id == a_id).unwrap();
        let b_after = stored_after.iter().find(|s| s.id == b_id).unwrap();
        assert!(crypto::is_encrypted(a_after.password.as_deref().unwrap()));
        assert!(crypto::is_encrypted(b_after.password.as_deref().unwrap()));
        // A 的密文仍可用原密钥解开
        let pt = crypto::decrypt(&key, a_after.password.as_deref().unwrap()).unwrap();
        assert_eq!(pt, "secret-a");
    }

    /// master_set 的改密核心：旧密钥解密 + 新密钥加密后，旧密钥不可解、新密钥可解。
    #[test]
    fn transform_and_persist_reencrypt_roundtrip() {
        let db = test_db();
        let old_key = crypto::derive_key("old", b"s");
        let new_key = crypto::derive_key("new", b"s");
        db.create_session(sess("a", Some("plain-a"))).unwrap();
        db.create_session(sess("b", Some("plain-b"))).unwrap();

        // 首次加密
        transform_and_persist(&db, |input| {
            encrypt_session_fields(input, &old_key);
            Ok(())
        })
        .unwrap();
        // 改密：解密（旧）→ 加密（新）
        transform_and_persist(&db, |input| {
            decrypt_session_fields(input, &old_key)?;
            encrypt_session_fields(input, &new_key);
            Ok(())
        })
        .unwrap();

        for s in db.list_sessions().unwrap() {
            let ct = s.password.unwrap();
            assert!(crypto::is_encrypted(&ct));
            assert!(crypto::decrypt(&new_key, &ct).is_ok(), "新密钥应能解密");
            assert!(crypto::decrypt(&old_key, &ct).is_err(), "旧密钥不应再能解密");
        }
    }

    /// 字段级加解密：明文→密文、已加密跳过、明文不变、错误密钥报错。
    #[test]
    fn session_fields_encrypt_decrypt() {
        let key = crypto::derive_key("pw", b"s");
        let mut input = sess("a", Some("secret"));
        encrypt_session_fields(&mut input, &key);
        assert!(crypto::is_encrypted(input.password.as_deref().unwrap()));
        assert_eq!(crypto::decrypt(&key, input.password.as_deref().unwrap()).unwrap(), "secret");

        // 已加密的字段加密时跳过（不重复加密）
        let ct_before = input.password.clone();
        encrypt_session_fields(&mut input, &key);
        assert_eq!(input.password, ct_before);

        // 解密回明文
        decrypt_session_fields(&mut input, &key).unwrap();
        assert_eq!(input.password.as_deref(), Some("secret"));
        assert!(!crypto::is_encrypted(input.password.as_deref().unwrap()));

        // 明文字段解密时保持不变
        let mut plain = sess("b", Some("raw"));
        decrypt_session_fields(&mut plain, &key).unwrap();
        assert_eq!(plain.password.as_deref(), Some("raw"));

        // 错误密钥解密报错
        let wrong = crypto::derive_key("bad", b"s");
        let mut again = sess("c", Some("x"));
        encrypt_session_fields(&mut again, &key);
        assert!(decrypt_session_fields(&mut again, &wrong).is_err());
    }

    /// 导入分组映射：备份文件内部同名分组只建一次；库内已有同名分组直接复用。
    #[test]
    fn resolve_import_groups_dedup_within_backup() {
        let db = test_db();
        // 库内已有分组「生产」
        let existing_id = db
            .create_group(crate::models::GroupInput {
                name: "生产".into(),
                parent_id: None,
            })
            .unwrap();
        let existing_groups = db.list_groups().unwrap();

        // 备份内：g1/g2 同名「生产」（复用已有），g3「测试」、g4「测试」（备份内重名只建一次）
        let parsed = vec![
            crate::models::Group { id: "g1".into(), name: "生产".into(), parent_id: None, ord: 0 },
            crate::models::Group { id: "g2".into(), name: "生产".into(), parent_id: None, ord: 0 },
            crate::models::Group { id: "g3".into(), name: "测试".into(), parent_id: None, ord: 0 },
            crate::models::Group { id: "g4".into(), name: "测试".into(), parent_id: None, ord: 0 },
        ];
        let (map, created) = resolve_import_groups(&db, &parsed, &existing_groups).unwrap();

        assert_eq!(created, 1, "仅「测试」需新建一次");
        assert_eq!(map.get("g1").unwrap(), &existing_id);
        assert_eq!(map.get("g2").unwrap(), &existing_id);
        assert_eq!(map.get("g3").unwrap(), map.get("g4").unwrap(), "备份内部重名映射到同一分组");
        // 库中最终只有两个分组
        assert_eq!(db.list_groups().unwrap().len(), 2);
    }

    /// 导入密文校验：无法用当前主密钥解密的密文被清空并计数，可解密的保留。
    #[test]
    fn sanitize_import_secrets_clears_foreign_ciphertext() {
        let key = crypto::derive_key("local", b"s");
        let foreign_key = crypto::derive_key("foreign", b"s");

        // 本机密文：可解密，保留
        let local_ct = crypto::encrypt(&key, "local-secret");
        // 外部密文：无法解密，清空
        let foreign_ct = crypto::encrypt(&foreign_key, "foreign-secret");
        // 明文：不受影响
        let mut input = sess("a", Some(&foreign_ct));
        input.private_key_passphrase = Some(local_ct.clone());

        let cleared = sanitize_import_secrets(&mut input, Some(&key));

        assert_eq!(cleared, 1, "仅外部密码密文被清空");
        assert!(input.password.is_none());
        // 本机私钥密码密文保留且仍可解密
        let pt = crypto::decrypt(&key, input.private_key_passphrase.as_deref().unwrap()).unwrap();
        assert_eq!(pt, "local-secret");
    }

    /// 未设置主密码（key=None）时，任何密文都无法解密，应全部清空并计数。
    #[test]
    fn sanitize_import_secrets_clears_all_without_master() {
        let foreign_key = crypto::derive_key("foreign", b"s");
        let foreign_ct = crypto::encrypt(&foreign_key, "secret");

        let mut input = sess("a", Some(&foreign_ct));
        input.private_key_passphrase = Some(foreign_ct.clone());

        let cleared = sanitize_import_secrets(&mut input, None);

        assert_eq!(cleared, 2, "无主密码时密码与私钥密码密文均被清空");
        assert!(input.password.is_none());
        assert!(input.private_key_passphrase.is_none());
    }

    /// 连接名称唯一性：同一分组（含无分组）内不允许重名，跨分组允许。
    #[test]
    fn session_name_unique_within_group() {
        let db = test_db();
        let g1 = db
            .create_group(crate::models::GroupInput { name: "测试".into(), parent_id: None })
            .unwrap();
        let g2 = db
            .create_group(crate::models::GroupInput { name: "生产".into(), parent_id: None })
            .unwrap();

        // 预置：分组 g1 下已有「web」，无分组下已有「web」
        let mut s1 = sess("web", None);
        s1.group_id = Some(g1.clone());
        let mut s2 = sess("web", None);
        s2.group_id = None;
        db.create_session(s1).unwrap();
        db.create_session(s2).unwrap();

        // 同分组 g1 内重名 → 报错
        assert!(
            ensure_session_name_unique(&db, "web", Some(&g1), None).is_err(),
            "同分组内重名应被拒绝"
        );
        // 不同分组 g2 内同名 → 允许
        assert!(
            ensure_session_name_unique(&db, "web", Some(&g2), None).is_ok(),
            "跨分组同名应被允许"
        );
        // 无分组内重名 → 报错
        assert!(
            ensure_session_name_unique(&db, "web", None, None).is_err(),
            "无分组内重名应被拒绝"
        );
        // 编辑时排除自身 → 允许（名称未变）
        let s1_id = db
            .list_sessions()
            .unwrap()
            .iter()
            .find(|s| s.group_id.as_deref() == Some(g1.as_str()))
            .unwrap()
            .id
            .clone();
        assert!(
            ensure_session_name_unique(&db, "web", Some(&g1), Some(&s1_id)).is_ok(),
            "编辑自身重名应被排除"
        );
        // 名称空白 → 报错
        assert!(ensure_session_name_unique(&db, "   ", None, None).is_err());
    }

    /// 主机密钥 TOFU 存储：写入后可读回，覆盖更新生效，不同端口互不影响。
    #[test]
    fn host_key_crud() {
        let db = test_db();
        // 未信任时返回 None
        assert_eq!(db.get_host_key("192.168.1.1", 22).unwrap(), None);
        // 首次信任
        db.set_host_key("192.168.1.1", 22, "SHA256:abc").unwrap();
        assert_eq!(
            db.get_host_key("192.168.1.1", 22).unwrap(),
            Some("SHA256:abc".to_string())
        );
        // 覆盖更新（密钥变更后重新信任）
        db.set_host_key("192.168.1.1", 22, "SHA256:def").unwrap();
        assert_eq!(
            db.get_host_key("192.168.1.1", 22).unwrap(),
            Some("SHA256:def".to_string())
        );
        // 不同端口独立
        assert_eq!(db.get_host_key("192.168.1.1", 2222).unwrap(), None);
    }

    /// 备份滚动保留：只删超出保留数的新到旧尾部
    #[test]
    fn backup_prune_keeps_newest() {
        let names: Vec<String> = (1..=12)
            .rev()
            .map(|i| format!("sessions-{i:015}-auto.json"))
            .collect();
        let stale = select_backup_prune(&names, 10);
        assert_eq!(stale.len(), 2);
        assert!(stale.contains(&"sessions-000000000000002-auto.json".to_string()));
        assert!(stale.contains(&"sessions-000000000000001-auto.json".to_string()));
        // 不足保留数时不删
        assert!(select_backup_prune(&names[..5].to_vec(), 10).is_empty());
    }

    /// 快照落盘：文件名带原因、内容可反序列化回会话，超保留数自动删除最旧。
    #[test]
    fn backup_snapshot_writes_and_prunes() {
        let dir = std::env::temp_dir().join(format!(
            "termix-backup-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let out = SessionExport {
            app: "termix".into(),
            version: 1,
            exported_at: 1,
            groups: vec![],
            sessions: vec![],
        };
        // 首份：文件名带原因，内容可读回
        let name = write_backup_snapshot(&dir, &out, "manual", 3).expect("write snapshot");
        assert!(name.starts_with("sessions-"), "unexpected name: {name}");
        assert!(name.ends_with("-manual.json"), "unexpected name: {name}");
        let raw = std::fs::read_to_string(dir.join(&name)).unwrap();
        let parsed: SessionExport = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed.app, "termix");
        assert_eq!(parsed.version, 1);

        // 再写 4 份（同一毫秒可能同名，先等待确保时间戳推进）
        for i in 0..4 {
            std::thread::sleep(std::time::Duration::from_millis(3));
            write_backup_snapshot(&dir, &out, &format!("auto{i}"), 3).unwrap();
        }
        let count = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
            .count();
        assert_eq!(count, 3, "should keep only newest 3 snapshots");
        std::fs::remove_dir_all(&dir).ok();
    }
}

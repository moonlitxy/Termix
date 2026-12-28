pub mod acp;
pub mod detect;
pub mod direct_api;
pub mod host;
pub mod installer;
pub mod mcp_bridge;
pub mod model_sources;
pub mod protocol;
pub mod registry;
pub mod tools;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use self::acp::{AcpHost, AcpSpawnConfig};
use self::direct_api::DirectApiHost;
use self::detect::{
    detect_harness, version_compatible, DetectionRequest, ExecutableKind, HarnessSource, SemVer,
};
use self::host::{PluginHost, PluginSpawnConfig};
use self::installer::{
    current_platform_key, fetch_version_index, install_harness_from_asset_with_options,
    HarnessVersionEntry, InstallProgressStage,
};
use self::mcp_bridge::{ApprovalCoordinator, ApprovalEmitter, McpBridgeServer};
use self::protocol::{
    AgentEvent, AgentMode, ApproveDecision, ApproveParams, DoneEvent, DoneStatus, ErrorEvent,
    HarnessRuntimeSelection, McpServerConnection, PromptMessage, PromptParams, PromptResult,
    PromptRole, ERR_TIMEOUT,
};
use self::registry::{
    builtin_plugin_descriptors, default_plugin_id, scan_plugins, validate_plugin_id, LoadedPlugin,
    HARNESS_PROTOCOL_V1,
};
use crate::db::{Db, StoredHarnessInstallation, StoredHarnessPlugin};
use crate::ssh::SshManager;

const SETTING_INSTALL_DIR: &str = "harness_install_dir";
const SETTING_DEFAULT_PLUGIN: &str = "harness_default_plugin";
const SETTING_PATH_PREFIX: &str = "harness_path_";
const SETTING_FIXED_VERSION_PREFIX: &str = "harness_fixed_version_";
const SETTING_LAST_VERSION_PREFIX: &str = "harness_last_version_";
const SETTING_HARNESS_PROMPTS: &str = "harness_prompts";
const PLUGIN_ROOT_NAME: &str = "harness-plugins";
const MAX_HARNESS_PROMPT_CHARS: usize = 12_000;
const MAX_HARNESS_PROMPTS: usize = 64;
const DEFAULT_TURN_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const TURN_IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const PLUGIN_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
const TURN_IDLE_TIMEOUT_ENV: &str = "TERMIX_HARNESS_TURN_IDLE_TIMEOUT_SECS";

fn normalize_reasoning_effort(raw: Option<&str>) -> Option<String> {
    let value = raw?.trim().to_ascii_lowercase();
    matches!(
        value.as_str(),
        "low" | "medium" | "high" | "xhigh" | "max"
    )
    .then_some(value)
}

fn configured_turn_idle_timeout() -> Duration {
    std::env::var(TURN_IDLE_TIMEOUT_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_TURN_IDLE_TIMEOUT)
}

fn turn_is_idle(
    status: AgentSessionStatus,
    has_active_turn: bool,
    elapsed: Duration,
    timeout: Duration,
) -> bool {
    status == AgentSessionStatus::Running && has_active_turn && elapsed >= timeout
}
const WORKSPACE_PREFIX: &str = "termix-agent-";
const STALE_WORKSPACE_AGE: Duration = Duration::from_secs(24 * 60 * 60);

pub const HARNESS_EVENT_NAME: &str = "agent-event";
pub const HARNESS_INSTALL_PROGRESS_EVENT: &str = "harness-install-progress";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessInstallProgressEvent {
    pub plugin_id: String,
    pub phase: String,
    pub downloaded: u64,
    pub total: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HarnessSettings {
    pub install_dir: String,
    pub default_plugin: String,
    pub direct_api: DirectApiSettingsView,
    pub prompts: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessSettingsInput {
    pub install_dir: String,
    #[serde(default)]
    pub direct_api: Option<DirectApiSettingsInput>,
    #[serde(default)]
    pub prompts: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DirectApiSettingsView {
    pub protocol: String,
    pub base_url: String,
    pub model: String,
    pub models: Vec<String>,
    pub has_api_key: bool,
    pub api_key_hint: String,
    pub configured: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DirectApiSettingsInput {
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HarnessModelOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessSetPathInput {
    pub plugin_id: String,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessSetVersionInput {
    pub plugin_id: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessPluginView {
    pub id: String,
    pub name: String,
    pub plugin_version: String,
    pub protocol: String,
    pub license: String,
    pub installed: bool,
    pub enabled: bool,
    pub adapter_path: Option<String>,
    pub harness_name: String,
    pub reuse_local: bool,
    pub min_version: String,
    pub supported_version_range: String,
    pub detected_path: Option<String>,
    pub detected_version: Option<String>,
    pub source: Option<HarnessSource>,
    pub compatible: bool,
    pub install_hint: Option<String>,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub download_supported: bool,
    pub managed_versions: Vec<String>,
    pub active_version: Option<String>,
    pub fixed_version: Option<String>,
    pub can_rollback: bool,
}

/// Harness 底层二进制更新检查结果（Phase 4 更新通知）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HarnessUpdateInfo {
    pub plugin_id: String,
    pub current_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub download_supported: bool,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSessionStatus {
    Idle,
    Starting,
    Running,
    Stopping,
    Stopped,
    Error,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionStartInput {
    pub connection_id: String,
    pub harness_id: String,
    pub mode: AgentMode,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionInfo {
    pub session_id: String,
    pub harness_id: String,
    pub connection_id: String,
    pub status: AgentSessionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_info: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<HarnessModelOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentPromptRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPromptMessage {
    pub role: AgentPromptRole,
    pub content: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPromptInput {
    pub session_id: String,
    pub turn_id: String,
    pub mode: AgentMode,
    pub messages: Vec<AgentPromptMessage>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentApproveInput {
    pub session_id: String,
    pub turn_id: String,
    pub request_id: String,
    pub decision: ApproveDecision,
}

struct ActiveSession {
    session_id: String,
    harness_id: String,
    connection_id: String,
    host: StdMutex<SessionHost>,
    app: AppHandle,
    acp_template: Option<AcpSpawnConfig>,
    acp_mode: StdMutex<Option<AgentMode>>,
    bridge: Arc<McpBridgeServer>,
    workspace_dir: PathBuf,
    status: StdMutex<AgentSessionStatus>,
    model_info: Option<String>,
    models: Vec<HarnessModelOption>,
    model_id: Option<String>,
    reasoning_effort: Option<String>,
    active_turn: StdMutex<Option<String>>,
    last_activity: StdMutex<Instant>,
}

#[derive(Clone)]
enum SessionHost {
    Plugin(Arc<PluginHost>),
    Acp(Arc<AcpHost>),
    DirectApi(Arc<DirectApiHost>),
}

impl ActiveSession {
    fn info(&self) -> AgentSessionInfo {
        AgentSessionInfo {
            session_id: self.session_id.clone(),
            harness_id: self.harness_id.clone(),
            connection_id: self.connection_id.clone(),
            status: *self.status.lock().unwrap(),
            model_info: self.model_info.clone(),
            models: self.models.clone(),
            model_id: self.model_id.clone(),
        }
    }

    fn set_status(&self, status: AgentSessionStatus) {
        *self.status.lock().unwrap() = status;
    }

    fn host(&self) -> SessionHost {
        self.host.lock().unwrap().clone()
    }

    fn replace_host(&self, next: SessionHost) -> SessionHost {
        std::mem::replace(&mut *self.host.lock().unwrap(), next)
    }

    fn begin_turn(&self, turn_id: String) {
        *self.active_turn.lock().unwrap() = Some(turn_id);
        self.touch();
        self.set_status(AgentSessionStatus::Running);
    }

    fn finish_turn(&self, turn_id: &str) {
        let mut guard = self.active_turn.lock().unwrap();
        if guard.as_deref() == Some(turn_id) {
            *guard = None;
        }
    }

    fn touch(&self) {
        *self.last_activity.lock().unwrap() = Instant::now();
    }
}

pub struct HarnessService {
    sessions: StdMutex<HashMap<String, Arc<ActiveSession>>>,
    installs: StdMutex<HashMap<String, tokio::sync::watch::Sender<bool>>>,
    models_probe: tokio::sync::Mutex<()>,
    turn_idle_timeout: Duration,
}

impl HarnessService {
    pub fn new() -> Self {
        cleanup_stale_workspaces();
        Self {
            sessions: StdMutex::new(HashMap::new()),
            installs: StdMutex::new(HashMap::new()),
            models_probe: tokio::sync::Mutex::new(()),
            turn_idle_timeout: configured_turn_idle_timeout(),
        }
    }

    pub async fn models_list(
        &self,
        db: &Db,
        data_dir: &Path,
        harness_id: &str,
    ) -> Result<Vec<HarnessModelOption>, String> {
        let harness_id = harness_id.trim();
        if harness_id.is_empty() {
            return Err("harnessId 不能为空".into());
        }
        if harness_id == direct_api::DIRECT_API_HARNESS_ID {
            return direct_api::fetch_models(db).await;
        }

        let cached_from_sessions = |id: &str| -> Option<Vec<HarnessModelOption>> {
            let sessions = self.sessions.lock().unwrap();
            sessions.values().find_map(|session| {
                (session.harness_id == id && !session.models.is_empty())
                    .then(|| session.models.clone())
            })
        };
        // CLI Harness（codex / opencode / claude-code / pi）不通过协议返回模型列表，
        // 直接读取它们自己的模型配置文件/缓存文件。
        if let Some(home) = model_sources::home_dir() {
            let local = model_sources::read_local_models(harness_id, &home);
            if !local.is_empty() {
                let session_models =
                    cached_from_sessions(harness_id).unwrap_or_default();
                return Ok(merge_model_options(local, session_models));
            }
        }

        if let Some(models) = cached_from_sessions(harness_id) {
            return Ok(models);
        }

        let _guard = self.models_probe.lock().await;
        if let Some(models) = cached_from_sessions(harness_id) {
            return Ok(models);
        }

        let (loaded, harness_selection) =
            load_installed_plugin(db, data_dir, harness_id).await?;
        if loaded.manifest.protocol != "acp" {
            return Ok(Vec::new());
        }
        let acp = loaded
            .manifest
            .acp
            .as_ref()
            .ok_or_else(|| "插件清单缺少 acp 配置".to_string())?;
        let command = loaded
            .manifest
            .acp_command_path(&loaded.root_dir, Path::new(&harness_selection.path))
            .map_err(|e| format!("ACP 命令路径无效：{e}"))?;
        let mut env = loaded
            .manifest
            .acp_env(&loaded.root_dir)
            .map_err(|e| format!("ACP 环境配置无效：{e}"))?;
        for key in &loaded.manifest.env_passthrough {
            if let Some(value) = std::env::var_os(key) {
                if let Some(value) = value.to_str() {
                    if !value.is_empty() {
                        env.insert(key.clone(), value.to_string());
                    }
                }
            }
        }
        let workspace_dir = create_workspace_dir()?;
        let session_id = format!("agent-models-probe-{}", uuid::Uuid::new_v4());
        let mut config = AcpSpawnConfig::new(
            command,
            acp.args.clone(),
            &workspace_dir,
            session_id.clone(),
        );
        config.env = env;
        config.mcp = None;

        let probe = async {
            let host = AcpHost::start(config).await.ok()?;
            let models = host.models();
            let _ = host.close_session(&session_id).await;
            host.terminate().await;
            Some(models)
        };
        let models = tokio::time::timeout(Duration::from_secs(20), probe)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        cleanup_workspace_dir(&workspace_dir);
        Ok(models)
    }

    pub async fn install_harness(
        &self,
        app: AppHandle,
        db: &Db,
        data_dir: &Path,
        plugin_id: &str,
        proxy: Option<String>,
        mirror: Option<String>,
    ) -> Result<PathBuf, String> {
        validate_plugin_id(plugin_id)?;
        let (install_root, index_url, min_version, supported_range) =
            resolve_install_source(db, data_dir, plugin_id)?;
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        {
            let mut installs = self.installs.lock().unwrap();
            if installs.contains_key(plugin_id) {
                return Err(format!("Harness {plugin_id} 已有一个安装任务在进行"));
            }
            installs.insert(plugin_id.to_string(), cancel_tx);
        }

        let (progress_tx, mut progress_rx) =
            tokio::sync::mpsc::unbounded_channel::<self::installer::InstallProgress>();
        let progress_app = app.clone();
        let progress_plugin_id = plugin_id.to_string();
        let progress_task = tokio::spawn(async move {
            while let Some(event) = progress_rx.recv().await {
                let phase = match event.stage {
                    InstallProgressStage::Downloading => "downloading",
                    InstallProgressStage::Verifying => "verifying",
                    InstallProgressStage::Extracting => "extracting",
                    InstallProgressStage::Done => "done",
                };
                let _ = progress_app.emit(
                    HARNESS_INSTALL_PROGRESS_EVENT,
                    HarnessInstallProgressEvent {
                        plugin_id: progress_plugin_id.clone(),
                        phase: phase.to_string(),
                        downloaded: event.downloaded,
                        total: event.total,
                        message: None,
                    },
                );
            }
        });

        let result: Result<PathBuf, String> = async {
            let index =
                fetch_version_index(
                    &index_url,
                    proxy.as_deref(),
                    mirror.as_deref(),
                    Duration::from_secs(20),
                )
                .await?;
            let platform = current_platform_key()?;
            let (selected_version, selected_entry) = select_compatible_version(
                &index.versions,
                platform,
                &min_version,
                &supported_range,
            )?;
            let asset = selected_entry.platforms.get(platform).ok_or_else(|| {
                format!("版本 {} 缺少平台 {platform} 的资产", selected_entry.version)
            })?;
            let binary_path = install_harness_from_asset_with_options(
                &install_root,
                plugin_id,
                &selected_entry.version,
                asset,
                proxy.as_deref(),
                mirror.as_deref(),
                cancel_rx,
                Some(progress_tx),
            )
            .await?;
            db.set_setting(
                &format!("{SETTING_LAST_VERSION_PREFIX}{plugin_id}"),
                &selected_version.to_string(),
            )?;
            let installed_at = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0);
            let installation = StoredHarnessInstallation {
                id: format!("{plugin_id}:{platform}:{}", selected_entry.version),
                plugin_id: plugin_id.to_string(),
                harness_version: selected_entry.version.clone(),
                platform: platform.to_string(),
                absolute_path: binary_path.to_string_lossy().to_string(),
                sha256: asset.sha256.clone(),
                active: true,
                installed_at,
            };
            if let Err(error) = db.upsert_harness_installation(&installation) {
                log::warn!("harness: failed to persist installation for {plugin_id}: {error}");
            }
            Ok(binary_path)
        }
        .await;
        let _ = progress_task.await;
        if let Err(error) = &result {
            let _ = app.emit(
                HARNESS_INSTALL_PROGRESS_EVENT,
                HarnessInstallProgressEvent {
                    plugin_id: plugin_id.to_string(),
                    phase: "error".into(),
                    downloaded: 0,
                    total: 0,
                    message: Some(error.clone()),
                },
            );
        }
        self.installs.lock().unwrap().remove(plugin_id);
        result
    }

    pub fn cancel_install(&self, plugin_id: &str) -> bool {
        self.installs
            .lock()
            .unwrap()
            .get(plugin_id)
            .map(|sender| sender.send(true).is_ok())
            .unwrap_or(false)
    }

    pub async fn start(
        self: &Arc<Self>,
        app: AppHandle,
        db: &Db,
        data_dir: &Path,
        ssh: Arc<SshManager>,
        input: AgentSessionStartInput,
    ) -> Result<AgentSessionInfo, String> {
        if ssh.get_handle(&input.connection_id).await.is_none() {
            return Err("connection not found; connect to the server first".into());
        }
        let reasoning_effort = normalize_reasoning_effort(input.reasoning_effort.as_deref());
        let is_direct_api = input.harness_id == direct_api::DIRECT_API_HARNESS_ID;
        let loaded_pair = if is_direct_api {
            None
        } else {
            Some(load_installed_plugin(db, data_dir, &input.harness_id).await?)
        };
        let harness_id = if is_direct_api {
            direct_api::DIRECT_API_HARNESS_ID.to_string()
        } else {
            loaded_pair
                .as_ref()
                .map(|(loaded, _)| loaded.manifest.id.clone())
                .unwrap_or_default()
        };
        let session_id = format!("agent-session-{}", uuid::Uuid::new_v4());
        let workspace_dir = create_workspace_dir()?;
        let approval_app = app.clone();
        let approval_emitter: ApprovalEmitter = Arc::new(move |event| {
            if let Err(error) = approval_app.emit(HARNESS_EVENT_NAME, &event) {
                log::warn!("harness: emit write approval event failed: {error}");
            }
        });
        let approval = Arc::new(ApprovalCoordinator::new(
            db.clone(),
            session_id.clone(),
            approval_emitter,
        ));
        let bridge = match McpBridgeServer::start_with_approval(
            ssh,
            input.connection_id.clone(),
            session_id.clone(),
            approval,
        )
        .await
        {
            Ok(bridge) => bridge,
            Err(error) => {
                cleanup_workspace_dir(&workspace_dir);
                return Err(error);
            }
        };
        bridge.set_tools_enabled(matches!(input.mode, AgentMode::Agent));
        let mut env_overrides = std::collections::BTreeMap::new();
        if let Some((loaded, _)) = loaded_pair.as_ref() {
            for key in &loaded.manifest.env_passthrough {
                if let Some(value) = std::env::var_os(key) {
                    if let Some(value) = value.to_str() {
                        env_overrides.insert(key.clone(), value.to_string());
                    }
                }
            }
        }
        if let Some(model_id) = input
            .model_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            env_overrides.insert("TERMIX_SELECTED_MODEL".into(), model_id.to_string());
        }
        if let Some(effort) = reasoning_effort.as_deref() {
            env_overrides.insert("TERMIX_REASONING_EFFORT".into(), effort.to_string());
        }
        let mcp_enabled = loaded_pair
            .as_ref()
            .and_then(|(loaded, _)| loaded.manifest.mcp.as_ref())
            .map(|mcp| mcp.enabled)
            .unwrap_or(true);
        let mcp = mcp_enabled.then(|| McpServerConnection {
            server_name: "termix".into(),
            url: bridge.url(),
            token: bridge.token(),
        });

        let (
            host,
            events,
            acp_template,
            acp_mode,
            model_info,
            models,
            model_id,
            approvals_supported,
        ) = if is_direct_api {
            let config = match direct_api::load_config(db) {
                Ok(config) => config,
                Err(error) => {
                    bridge.stop().await;
                    cleanup_workspace_dir(&workspace_dir);
                    return Err(error);
                }
            };
            let selected_model = input
                .model_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| config.model.clone());
            if selected_model.is_empty() || selected_model.len() > 200 {
                bridge.stop().await;
                cleanup_workspace_dir(&workspace_dir);
                return Err("模型名称无效".into());
            }
            let mut runtime = config;
            runtime.model = selected_model.clone();
            runtime.reasoning_effort = reasoning_effort.clone();
            let host = match DirectApiHost::start(session_id.clone(), runtime, mcp.clone()).await {
                Ok(host) => host,
                Err(error) => {
                    bridge.stop().await;
                    cleanup_workspace_dir(&workspace_dir);
                    return Err(error);
                }
            };
            let Some(events) = host.event_receiver() else {
                let _ = host.shutdown().await;
                bridge.stop().await;
                cleanup_workspace_dir(&workspace_dir);
                return Err("direct API event receiver is unavailable".into());
            };
            let models = host.models();
            (
                SessionHost::DirectApi(Arc::new(host)),
                events,
                None,
                None,
                Some(selected_model.clone()),
                models,
                Some(selected_model),
                true,
            )
        } else {
            let (loaded, harness_selection) = loaded_pair
                .expect("plugin must be loaded when direct API is disabled");
            match loaded.manifest.protocol.as_str() {
                "termix-harness-v1" => {
                    let adapter_path = loaded
                        .manifest
                        .adapter_path(&loaded.root_dir)
                        .map_err(|e| format!("插件适配器路径无效：{e}"))?;
                    if !adapter_path.is_file() {
                        bridge.stop().await;
                        cleanup_workspace_dir(&workspace_dir);
                        return Err(format!("插件适配器不存在：{}", adapter_path.display()));
                    }
                    let adapter = loaded
                        .manifest
                        .adapter
                        .as_ref()
                        .ok_or_else(|| "插件清单缺少 adapter".to_string())?;
                    let mut config = PluginSpawnConfig::new(
                        adapter_path,
                        adapter.args.clone(),
                        &workspace_dir,
                        session_id.clone(),
                    );
                    config.env = env_overrides;
                    config.harness = Some(harness_selection);
                    config.mcp = mcp;
                    let host = match PluginHost::spawn(config).await {
                        Ok(host) => host,
                        Err(error) => {
                            bridge.stop().await;
                            cleanup_workspace_dir(&workspace_dir);
                            return Err(error.to_string());
                        }
                    };
                    if let Some(init) = host.initialize_result() {
                        if init.plugin.id != loaded.manifest.id {
                            host.terminate().await;
                            bridge.stop().await;
                            cleanup_workspace_dir(&workspace_dir);
                            return Err("plugin adapter returned a mismatched plugin id".into());
                        }
                    }
                    let approvals_supported = host
                        .initialize_result()
                        .map(|result| result.capabilities.approvals)
                        .unwrap_or(false);
                    let model_id = input
                        .model_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string);
                    let model_info = host.model_info().or_else(|| model_id.clone());
                    let Some(events) = host.event_receiver() else {
                        host.terminate().await;
                        bridge.stop().await;
                        cleanup_workspace_dir(&workspace_dir);
                        return Err("plugin event receiver is unavailable".into());
                    };
                    (
                        SessionHost::Plugin(Arc::new(host)),
                        events,
                        None,
                        None,
                        model_info,
                        Vec::new(),
                        model_id,
                        approvals_supported,
                    )
                }
                "acp" => {
                    let acp = loaded
                        .manifest
                        .acp
                        .as_ref()
                        .ok_or_else(|| "插件清单缺少 acp 配置".to_string())?;
                    let command = loaded
                        .manifest
                        .acp_command_path(&loaded.root_dir, Path::new(&harness_selection.path))
                        .map_err(|e| format!("ACP 命令路径无效：{e}"))?;
                    let mut config = AcpSpawnConfig::new(
                        command,
                        acp.args.clone(),
                        &workspace_dir,
                        session_id.clone(),
                    );
                    config.env = loaded
                        .manifest
                        .acp_env(&loaded.root_dir)
                        .map_err(|e| format!("ACP 环境配置无效：{e}"))?;
                    config.env.extend(env_overrides);
                    config.mcp = if input.mode == AgentMode::Agent {
                        mcp.clone()
                    } else {
                        None
                    };
                    let mut template = config.clone();
                    template.mcp = mcp;
                    let host = match AcpHost::start(config).await {
                        Ok(host) => host,
                        Err(error) => {
                            bridge.stop().await;
                            cleanup_workspace_dir(&workspace_dir);
                            return Err(error.to_string());
                        }
                    };
                    if let Some(model_id) = input
                        .model_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                    {
                        if let Err(error) = host.set_model(model_id).await {
                            host.terminate().await;
                            bridge.stop().await;
                            cleanup_workspace_dir(&workspace_dir);
                            return Err(format!("切换 ACP 模型失败：{error}"));
                        }
                    }
                    if let Some(effort) = reasoning_effort.as_deref() {
                        if let Err(error) = host.set_effort(effort).await {
                            log::debug!("harness: ACP effort is unavailable: {error}");
                        }
                    }
                    let model_info = host.model_info();
                    let models = host.models();
                    let model_id = host.model_id().or_else(|| {
                        input
                            .model_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_string)
                    });
                    let approvals_supported = loaded
                        .manifest
                        .capabilities
                        .iter()
                        .any(|capability| capability == "approvals");
                    let Some(events) = host.event_receiver() else {
                        host.terminate().await;
                        bridge.stop().await;
                        cleanup_workspace_dir(&workspace_dir);
                        return Err("ACP event receiver is unavailable".into());
                    };
                    (
                        SessionHost::Acp(Arc::new(host)),
                        events,
                        Some(template),
                        Some(input.mode),
                        model_info,
                        models,
                        model_id,
                        approvals_supported,
                    )
                }
                other => {
                    bridge.stop().await;
                    cleanup_workspace_dir(&workspace_dir);
                    return Err(format!("不支持的 Harness 插件协议：{other}"));
                }
            }
        };

        if !mcp_enabled || !approvals_supported {
            if let Some(approval) = bridge.approval() {
                approval.set_write_enabled(false);
            }
        }
        let active = Arc::new(ActiveSession {
            session_id: session_id.clone(),
            harness_id,
            connection_id: input.connection_id.clone(),
            host: StdMutex::new(host),
            app: app.clone(),
            acp_template,
            acp_mode: StdMutex::new(acp_mode),
            bridge: Arc::new(bridge),
            workspace_dir,
            status: StdMutex::new(AgentSessionStatus::Idle),
            model_info,
            models,
            model_id,
            reasoning_effort,
            active_turn: StdMutex::new(None),
            last_activity: StdMutex::new(Instant::now()),
        });
        self.sessions
            .lock()
            .unwrap()
            .insert(session_id.clone(), active.clone());
        self.spawn_event_forwarder(app, session_id.clone(), events);

        let info = active.info();
        Ok(info)
    }

    fn spawn_event_forwarder(
        self: &Arc<Self>,
        app: AppHandle,
        session_id: String,
        mut events: tokio::sync::mpsc::UnboundedReceiver<AgentEvent>,
    ) {
        let harness = Arc::clone(self);
        let idle_timeout = self.turn_idle_timeout;
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(TURN_IDLE_CHECK_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut last_heartbeat = Instant::now();
            loop {
                tokio::select! {
                    maybe_event = events.recv() => {
                        let Some(event) = maybe_event else { break; };
                        harness.observe_event(&session_id, &event);
                        if let Err(error) = app.emit(HARNESS_EVENT_NAME, &event) {
                            log::warn!("harness: emit agent-event failed: {error}");
                        }
                    }
                    _ = ticker.tick() => {
                        for event in harness.check_turn_idle(&session_id, idle_timeout) {
                            harness.observe_event(&session_id, &event);
                            if let Err(error) = app.emit(HARNESS_EVENT_NAME, &event) {
                                log::warn!("harness: emit idle-timeout event failed: {error}");
                            }
                        }
                        if last_heartbeat.elapsed() >= PLUGIN_HEARTBEAT_INTERVAL {
                            last_heartbeat = Instant::now();
                            harness.send_plugin_heartbeat(&session_id);
                        }
                    }
                }
            }
        });
    }

    fn observe_event(&self, session_id: &str, event: &AgentEvent) {
        let Some(session) = self.sessions.lock().unwrap().get(session_id).cloned() else {
            return;
        };
        session.touch();
        let status = match event {
            AgentEvent::Done(done) => {
                session.bridge.set_active_turn(None);
                session.finish_turn(&done.turn_id);
                match done.status {
                    DoneStatus::Completed => AgentSessionStatus::Idle,
                    DoneStatus::Cancelled => AgentSessionStatus::Stopped,
                    DoneStatus::Error => AgentSessionStatus::Error,
                }
            }
            AgentEvent::Error(error) => {
                if let Some(turn_id) = error.turn_id.as_deref() {
                    session.bridge.set_active_turn(None);
                    session.finish_turn(turn_id);
                }
                AgentSessionStatus::Error
            }
            _ => AgentSessionStatus::Running,
        };
        session.set_status(status);
    }

    fn check_turn_idle(&self, session_id: &str, timeout: Duration) -> Vec<AgentEvent> {
        let Some(session) = self.sessions.lock().unwrap().get(session_id).cloned() else {
            return Vec::new();
        };
        let status = *session.status.lock().unwrap();
        let turn_id = session.active_turn.lock().unwrap().clone();
        let elapsed = session.last_activity.lock().unwrap().elapsed();
        if !turn_is_idle(status, turn_id.is_some(), elapsed, timeout) {
            return Vec::new();
        }
        let Some(turn_id) = turn_id else {
            return Vec::new();
        };
        let Some(removed) = self.sessions.lock().unwrap().remove(session_id) else {
            return Vec::new();
        };
        removed.set_status(AgentSessionStatus::Error);
        removed.finish_turn(&turn_id);
        let error = AgentEvent::Error(ErrorEvent {
            session_id: removed.session_id.clone(),
            turn_id: Some(turn_id.clone()),
            code: ERR_TIMEOUT.to_string(),
            message: format!(
                "turn idle timeout after {}s; session cancelled",
                timeout.as_secs()
            ),
            retryable: true,
        });
        let done = AgentEvent::Done(DoneEvent {
            session_id: removed.session_id.clone(),
            turn_id,
            status: DoneStatus::Error,
            finish_reason: Some("timeout".into()),
        });
        let cleanup_session_id = removed.session_id.clone();
        let host = removed.host();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(3), async {
                match host {
                    SessionHost::Plugin(host) => {
                        let _ = host.cancel(&cleanup_session_id).await;
                    }
                    SessionHost::Acp(host) => {
                        let _ = host.cancel(&cleanup_session_id).await;
                    }
                    SessionHost::DirectApi(host) => {
                        let _ = host.cancel(&cleanup_session_id).await;
                    }
                }
            })
            .await;
            close_active_session(removed).await;
        });
        vec![error, done]
    }

    fn send_plugin_heartbeat(&self, session_id: &str) {
        let plugin = {
            let sessions = self.sessions.lock().unwrap();
            sessions.get(session_id).and_then(|session| match session.host() {
                SessionHost::Plugin(host) => Some(host),
                SessionHost::Acp(_) | SessionHost::DirectApi(_) => None,
            })
        };
        if let Some(host) = plugin {
            tokio::spawn(async move {
                if let Err(error) = host.ping().await {
                    log::warn!("harness: host/ping failed: {error}");
                }
            });
        }
    }

    pub async fn prompt(
        self: &Arc<Self>,
        db: &Db,
        input: AgentPromptInput,
    ) -> Result<PromptResult, String> {
        let session = self.session(&input.session_id)?;
        session
            .bridge
            .set_tools_enabled(matches!(input.mode, AgentMode::Agent));
        let mut messages: Vec<PromptMessage> = input
            .messages
            .into_iter()
            .map(|message| PromptMessage {
                role: match message.role {
                    AgentPromptRole::User => PromptRole::User,
                    AgentPromptRole::Assistant => PromptRole::Assistant,
                },
                content: message.content,
            })
            .collect();
        let custom_prompt = load_harness_prompts(db).remove(&session.harness_id);
        let mut host = session.host();
        if let Some(prompt) = custom_prompt.as_deref() {
            apply_harness_prompt(
                matches!(&host, SessionHost::DirectApi(_)),
                &mut messages,
                prompt,
            );
        }
        let turn_id = input.turn_id.clone();
        let params = PromptParams {
            session_id: input.session_id,
            turn_id: turn_id.clone(),
            mode: input.mode,
            messages,
        };
        if matches!(host, SessionHost::Acp(_)) {
            let mode_changed = session
                .acp_mode
                .lock()
                .unwrap()
                .map(|current| current != input.mode)
                .unwrap_or(false);
            if mode_changed {
                if let Some(template) = session.acp_template.clone() {
                    let mut config = template.clone();
                    config.mcp = if input.mode == AgentMode::Agent {
                        template.mcp.clone()
                    } else {
                        None
                    };
                    let next = AcpHost::start(config)
                        .await
                        .map_err(|error| error.to_string())?;
                    if let Some(model_id) = session.model_id.as_deref() {
                        if let Err(error) = next.set_model(model_id).await {
                            next.terminate().await;
                            return Err(format!("切换 ACP 模型失败：{error}"));
                        }
                    }
                    if let Some(effort) = session.reasoning_effort.as_deref() {
                        if let Err(error) = next.set_effort(effort).await {
                            log::debug!("harness: ACP effort is unavailable: {error}");
                        }
                    }
                    let Some(events) = next.event_receiver() else {
                        next.terminate().await;
                        return Err("ACP event receiver is unavailable".into());
                    };
                    let previous = session.replace_host(SessionHost::Acp(Arc::new(next)));
                    *session.acp_mode.lock().unwrap() = Some(input.mode);
                    self.spawn_event_forwarder(
                        session.app.clone(),
                        session.session_id.clone(),
                        events,
                    );
                    if let SessionHost::Acp(old) = previous {
                        tokio::spawn(async move {
                            let _ = old.shutdown().await;
                        });
                    }
                    host = session.host();
                }
            }
        }
        let previous_status = *session.status.lock().unwrap();
        session.begin_turn(turn_id.clone());
        session.bridge.set_active_turn(Some(turn_id.clone()));
        let result = match match host {
            SessionHost::Plugin(host) => host.prompt(params).await,
            SessionHost::Acp(host) => host.prompt(params).await,
            SessionHost::DirectApi(host) => host.prompt(params).await,
        } {
            Ok(result) => result,
            Err(error) => {
                session.finish_turn(&turn_id);
                session.set_status(previous_status);
                session.bridge.set_active_turn(None);
                return Err(error.to_string());
            }
        };
        if !result.accepted {
            session.finish_turn(&turn_id);
            session.set_status(previous_status);
            session.bridge.set_active_turn(None);
        }
        Ok(result)
    }

    pub async fn cancel(&self, session_id: &str) -> Result<bool, String> {
        let session = self.session(session_id)?;
        session.set_status(AgentSessionStatus::Stopping);
        let host = session.host();
        let result = match host {
            SessionHost::Plugin(host) => host.cancel(session_id).await,
            SessionHost::Acp(host) => host.cancel(session_id).await,
            SessionHost::DirectApi(host) => host.cancel(session_id).await,
        }
        .map_err(|e| e.to_string())?;
        if !result.cancelled {
            session.set_status(AgentSessionStatus::Stopped);
        }
        Ok(result.cancelled)
    }

    pub async fn approve(&self, input: AgentApproveInput) -> Result<bool, String> {
        let session = self.session(&input.session_id)?;
        if let Some(approval) = session.bridge.approval() {
            if approval.resolve(&input.request_id, input.decision) {
                return Ok(true);
            }
        }
        let params = ApproveParams {
            session_id: input.session_id,
            turn_id: input.turn_id,
            request_id: input.request_id,
            decision: input.decision,
        };
        let host = session.host();
        let result = match host {
            SessionHost::Plugin(host) => host.approve(params).await,
            SessionHost::Acp(host) => host.approve(params).await,
            SessionHost::DirectApi(_) => return Ok(false),
        }
        .map_err(|e| e.to_string())?;
        Ok(result.accepted)
    }

    pub async fn close(&self, session_id: &str) -> Result<(), String> {
        let Some(session) = self.sessions.lock().unwrap().remove(session_id) else {
            return Ok(());
        };
        close_active_session(session).await;
        Ok(())
    }

    pub async fn close_for_connection(&self, connection_id: &str) {
        let sessions = {
            let mut map = self.sessions.lock().unwrap();
            let ids: Vec<String> = map
                .iter()
                .filter_map(|(id, session)| {
                    (session.connection_id == connection_id).then(|| id.clone())
                })
                .collect();
            ids.into_iter()
                .filter_map(|id| map.remove(&id))
                .collect::<Vec<_>>()
        };
        for session in sessions {
            close_active_session(session).await;
        }
    }

    pub async fn shutdown_all(&self) {
        let sessions = {
            let mut map = self.sessions.lock().unwrap();
            map.drain().map(|(_, session)| session).collect::<Vec<_>>()
        };
        for session in sessions {
            close_active_session(session).await;
        }
    }

    fn session(&self, session_id: &str) -> Result<Arc<ActiveSession>, String> {
        self.sessions
            .lock()
            .unwrap()
            .get(session_id)
            .cloned()
            .ok_or_else(|| "agent session not found".to_string())
    }
}

fn merge_model_options(
    primary: Vec<HarnessModelOption>,
    extra: Vec<HarnessModelOption>,
) -> Vec<HarnessModelOption> {
    let mut merged = primary;
    for item in extra {
        if let Some(existing) = merged.iter_mut().find(|existing| existing.id == item.id) {
            if existing.context_window.is_none() {
                existing.context_window = item.context_window;
            }
        } else {
            merged.push(item);
        }
    }
    merged
}

fn apply_harness_prompt(
    is_direct_api: bool,
    messages: &mut Vec<PromptMessage>,
    prompt: &str,
) {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return;
    }
    let block = format!("<termix_custom_instructions>\n{prompt}\n</termix_custom_instructions>");
    if is_direct_api {
        if let Some(system) = messages
            .iter_mut()
            .find(|message| message.role == PromptRole::System)
        {
            system.content = format!("{block}\n\n{}", system.content);
        } else {
            messages.insert(
                0,
                PromptMessage {
                    role: PromptRole::System,
                    content: block,
                },
            );
        }
        return;
    }
    if let Some(user) = messages
        .iter_mut()
        .rev()
        .find(|message| message.role == PromptRole::User)
    {
        user.content = format!("{block}\n\n{}", user.content);
    } else {
        messages.push(PromptMessage {
            role: PromptRole::User,
            content: block,
        });
    }
}

async fn close_active_session(session: Arc<ActiveSession>) {
    session.bridge.stop().await;
    let host = session.host();
    match host {
        SessionHost::Plugin(host) => {
            let _ = host.close_session(&session.session_id).await;
            if host.shutdown().await.is_err() {
                host.terminate().await;
            }
        }
        SessionHost::Acp(host) => {
            let _ = host.close_session(&session.session_id).await;
            let _ = host.shutdown().await;
        }
        SessionHost::DirectApi(host) => {
            let _ = host.close_session(&session.session_id).await;
            let _ = host.shutdown().await;
        }
    }
    cleanup_workspace_dir(&session.workspace_dir);
}

pub fn plugin_root(data_dir: &Path) -> PathBuf {
    data_dir.join(PLUGIN_ROOT_NAME)
}

pub fn default_install_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("harnesses")
}

pub fn get_settings(db: &Db, data_dir: &Path) -> HarnessSettings {
    let install_dir = db
        .get_setting(SETTING_INSTALL_DIR)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default_install_dir(data_dir).to_string_lossy().to_string());
    let default_plugin = db
        .get_setting(SETTING_DEFAULT_PLUGIN)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default_plugin_id().to_string());
    HarnessSettings {
        install_dir,
        default_plugin,
        direct_api: direct_api::settings_view(db),
        prompts: load_harness_prompts(db),
    }
}

fn load_harness_prompts(db: &Db) -> BTreeMap<String, String> {
    db.get_setting(SETTING_HARNESS_PROMPTS)
        .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(&raw).ok())
        .unwrap_or_default()
}

fn save_harness_prompts(
    db: &Db,
    prompts: BTreeMap<String, String>,
) -> Result<(), String> {
    let mut cleaned = BTreeMap::new();
    for (harness_id, prompt) in prompts {
        let harness_id = harness_id.trim();
        if harness_id.is_empty() || harness_id.chars().count() > 80 {
            return Err("Harness ID 不合法".into());
        }
        let prompt = prompt.trim();
        if prompt.is_empty() {
            continue;
        }
        if prompt.chars().count() > MAX_HARNESS_PROMPT_CHARS {
            return Err(format!(
                "自定义提示词不能超过 {MAX_HARNESS_PROMPT_CHARS} 个字符"
            ));
        }
        if cleaned.len() >= MAX_HARNESS_PROMPTS {
            return Err(format!(
                "最多只能保存 {MAX_HARNESS_PROMPTS} 个 Harness 的提示词"
            ));
        }
        cleaned.insert(harness_id.to_string(), prompt.to_string());
    }
    let encoded = serde_json::to_string(&cleaned)
        .map_err(|error| format!("保存自定义提示词失败：{error}"))?;
    db.set_setting(SETTING_HARNESS_PROMPTS, &encoded)
}

pub fn set_settings(
    db: &Db,
    data_dir: &Path,
    input: HarnessSettingsInput,
) -> Result<HarnessSettings, String> {
    let HarnessSettingsInput {
        install_dir: install_dir_input,
        direct_api: direct_api_input,
        prompts,
    } = input;
    let install_dir = validate_install_dir(&install_dir_input)?;
    let current = get_settings(db, data_dir);
    let old_dir = PathBuf::from(&current.install_dir);
    if old_dir != install_dir {
        migrate_managed_harnesses(db, &old_dir, &install_dir)?;
    }
    db.set_setting(SETTING_INSTALL_DIR, &install_dir.to_string_lossy())?;
    if let Some(direct_api_input) = direct_api_input {
        direct_api::save_settings(db, direct_api_input)?;
    }
    if let Some(prompts) = prompts {
        save_harness_prompts(db, prompts)?;
    }
    Ok(get_settings(db, data_dir))
}

fn validate_install_dir(value: &str) -> Result<PathBuf, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("Harness 安装目录不能为空".into());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err("Harness 安装目录必须是绝对路径".into());
    }
    if path
        .components()
        .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
    {
        return Err("Harness 安装目录不能包含 . 或 .. 路径跳转".into());
    }
    fs::create_dir_all(&path).map_err(|e| format!("创建 Harness 安装目录失败：{e}"))?;
    let probe = path.join(format!(".termix-write-test-{}", uuid::Uuid::new_v4()));
    fs::write(&probe, b"ok").map_err(|e| format!("Harness 安装目录不可写：{e}"))?;
    let _ = fs::remove_file(&probe);
    Ok(path)
}

fn migrate_managed_harnesses(db: &Db, old_dir: &Path, new_dir: &Path) -> Result<(), String> {
    if old_dir == new_dir || !old_dir.exists() {
        return Ok(());
    }
    if new_dir.starts_with(old_dir) || old_dir.starts_with(new_dir) {
        return Err("Harness 安装目录不能嵌套原目录".into());
    }
    let mut known_ids: HashSet<String> = builtin_plugin_descriptors()
        .into_iter()
        .map(|descriptor| descriptor.id)
        .collect();
    if let Ok(records) = db.list_harness_plugins() {
        known_ids.extend(records.into_iter().map(|record| record.id));
    }

    let mut moves = Vec::new();
    for entry in fs::read_dir(old_dir).map_err(|e| format!("读取原 Harness 目录失败：{e}"))?
    {
        let entry = entry.map_err(|e| e.to_string())?;
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !known_ids.contains(&name) || !entry.path().is_dir() {
            continue;
        }
        let destination = new_dir.join(&name);
        if destination.exists() {
            return Err(format!(
                "目标目录已存在同名 Harness：{}",
                destination.display()
            ));
        }
        moves.push((entry.path(), destination));
    }
    let mut moved = Vec::new();
    for (source, destination) in moves {
        if let Err(error) = fs::rename(&source, &destination) {
            for (moved_source, moved_destination) in moved.into_iter().rev() {
                let _ = fs::rename(moved_destination, moved_source);
            }
            return Err(format!("迁移 Harness 目录失败，已保留原目录：{error}"));
        }
        moved.push((source, destination));
    }
    Ok(())
}

pub async fn list_plugins(db: &Db, data_dir: &Path) -> Result<Vec<HarnessPluginView>, String> {
    list_plugins_with_bundled(db, data_dir, None).await
}

fn bundled_plugin_root(resource_dir: &Path) -> Option<PathBuf> {
    [
        resource_dir
            .join("resources")
            .join("harness-plugins"),
        resource_dir.join("harness-plugins"),
    ]
    .into_iter()
    .find(|path| path.is_dir())
}

pub async fn list_plugins_with_bundled(
    db: &Db,
    data_dir: &Path,
    resource_dir: Option<&Path>,
) -> Result<Vec<HarnessPluginView>, String> {
    let settings = get_settings(db, data_dir);
    let install_dir = PathBuf::from(&settings.install_dir);
    let root = plugin_root(data_dir);
    fs::create_dir_all(&root).map_err(|e| format!("创建 Harness 插件目录失败：{e}"))?;
    let scan = scan_plugins(&root)?;
    let mut issue_by_id = HashMap::new();
    for issue in &scan.issues {
        log::warn!(
            "harness: plugin manifest issue at {}: {}",
            issue.path.display(),
            issue.message
        );
        let id = issue.plugin_id.clone().or_else(|| {
            issue
                .path
                .parent()
                .and_then(|path| path.file_name())
                .and_then(|name| name.to_str())
                .filter(|name| validate_plugin_id(name).is_ok())
                .map(str::to_string)
        });
        if let Some(id) = id {
            issue_by_id
                .entry(id)
                .or_insert_with(|| issue.message.clone());
        }
    }

    let stored: HashMap<String, StoredHarnessPlugin> = db
        .list_harness_plugins()
        .unwrap_or_default()
        .into_iter()
        .map(|record| (record.id.clone(), record))
        .collect();
    let loaded: HashMap<String, LoadedPlugin> = scan
        .plugins
        .into_iter()
        .map(|plugin| (plugin.manifest.id.clone(), plugin))
        .collect();
    let mut bundled: HashMap<String, LoadedPlugin> = HashMap::new();
    if let Some(resource_dir) = resource_dir {
        if let Some(bundle_root) = bundled_plugin_root(resource_dir) {
            match scan_plugins(&bundle_root) {
                Ok(bundle_scan) => {
                    for issue in &bundle_scan.issues {
                        log::warn!(
                            "harness: bundled plugin manifest issue at {}: {}",
                            issue.path.display(),
                            issue.message
                        );
                    }
                    for plugin in bundle_scan.plugins {
                        bundled
                            .entry(plugin.manifest.id.clone())
                            .or_insert(plugin);
                    }
                }
                Err(error) => {
                    log::warn!("harness: failed to scan bundled plugins: {error}");
                }
            }
        }
    }

    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
    for plugin in loaded.values() {
        let adapter_path = plugin
            .manifest
            .adapter_path(&plugin.root_dir)
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_default();
        let record = StoredHarnessPlugin {
            id: plugin.manifest.id.clone(),
            plugin_version: plugin.manifest.plugin_version.clone(),
            protocol: plugin.manifest.protocol.clone(),
            adapter_path,
            source: "managed".into(),
            enabled: true,
            installed_at: stored
                .get(&plugin.manifest.id)
                .map(|record| record.installed_at)
                .unwrap_or(now),
        };
        if let Err(error) = db.upsert_harness_plugin(&record) {
            log::warn!("harness: failed to persist plugin {}: {error}", record.id);
        }
    }

    let mut views = Vec::new();
    let mut seen = HashSet::new();
    for descriptor in builtin_plugin_descriptors() {
        seen.insert(descriptor.id.clone());
        if let Some(plugin) = loaded.get(&descriptor.id) {
            views.push(
                build_loaded_view(db, &install_dir, plugin, stored.get(&descriptor.id)).await,
            );
        } else if let Some(plugin) = bundled.get(&descriptor.id) {
            views.push(build_bundled_available_view(db, &install_dir, plugin).await);
        } else {
            let mut view = HarnessPluginView {
                id: descriptor.id.clone(),
                name: descriptor.name.clone(),
                plugin_version: "1.0.0".into(),
                protocol: HARNESS_PROTOCOL_V1.into(),
                license: descriptor.license.clone(),
                installed: false,
                enabled: true,
                adapter_path: None,
                harness_name: descriptor.harness_name.clone(),
                reuse_local: true,
                min_version: descriptor.min_version.clone(),
                supported_version_range: descriptor.supported_version_range.clone(),
                detected_path: None,
                detected_version: None,
                source: None,
                compatible: false,
                install_hint: Some(format!(
                    "安装独立的 {} 插件包（含 harness.json 与协议适配器）到 {}",
                    descriptor.name,
                    root.join(&descriptor.id).display()
                )),
                error: issue_by_id.get(&descriptor.id).cloned(),
                warning: None,
                download_supported: descriptor.version_index.is_some(),
                managed_versions: Vec::new(),
                active_version: None,
                fixed_version: None,
                can_rollback: false,
            };
            apply_detection(db, &install_dir, &mut view).await;
            views.push(view);
        }
    }
    for plugin in loaded.values() {
        if seen.contains(&plugin.manifest.id) {
            continue;
        }
        views.push(
            build_loaded_view(db, &install_dir, plugin, stored.get(&plugin.manifest.id)).await,
        );
    }
    for plugin in bundled.values() {
        if seen.contains(&plugin.manifest.id) {
            continue;
        }
        seen.insert(plugin.manifest.id.clone());
        views.push(build_bundled_available_view(db, &install_dir, plugin).await);
    }
    for view in &mut views {
        view.can_rollback = !list_plugin_backups(data_dir, &view.id).is_empty();
    }
    views.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(views)
}

/// 检查插件对应的底层 Harness 是否有可用的兼容版本更新。
pub async fn check_update(
    db: &Db,
    data_dir: &Path,
    plugin_id: &str,
    proxy: Option<String>,
    mirror: Option<String>,
) -> Result<HarnessUpdateInfo, String> {
    validate_plugin_id(plugin_id)?;
    let (_, index_url, min_version, supported_range) =
        resolve_install_source(db, data_dir, plugin_id)?;
    let index = fetch_version_index(
        &index_url,
        proxy.as_deref(),
        mirror.as_deref(),
        Duration::from_secs(20),
    )
    .await?;
    let platform = current_platform_key()?;
    let latest = select_compatible_version(
        &index.versions,
        platform,
        &min_version,
        &supported_range,
    )
    .ok()
    .map(|(version, entry)| (version, entry.version.clone()));
    let views = list_plugins(db, data_dir).await?;
    let current = views
        .into_iter()
        .find(|view| view.id == plugin_id)
        .and_then(|view| view.active_version.or(view.detected_version));
    let latest_version = latest.as_ref().map(|(_, raw)| raw.clone());
    let update_available = is_update_available(current.as_deref(), latest.as_ref().map(|(v, _)| v));
    Ok(HarnessUpdateInfo {
        plugin_id: plugin_id.to_string(),
        current_version: current,
        latest_version,
        update_available,
        download_supported: true,
        message: None,
    })
}

fn is_update_available(current: Option<&str>, latest: Option<&SemVer>) -> bool {
    match (current, latest) {
        (Some(current), Some(latest)) => SemVer::parse(current)
            .map(|current| *latest > current)
            .unwrap_or(false),
        _ => false,
    }
}

async fn build_bundled_available_view(
    db: &Db,
    install_dir: &Path,
    plugin: &LoadedPlugin,
) -> HarnessPluginView {
    let manifest = &plugin.manifest;
    let mut view = HarnessPluginView {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        plugin_version: manifest.plugin_version.clone(),
        protocol: manifest.protocol.clone(),
        license: manifest.license.clone(),
        installed: false,
        enabled: true,
        adapter_path: None,
        harness_name: manifest.harness.name.clone(),
        reuse_local: manifest.harness.reuse_local,
        min_version: manifest.harness.min_version.clone(),
        supported_version_range: manifest.harness.supported_version_range.clone(),
        detected_path: None,
        detected_version: None,
        source: None,
        compatible: false,
        install_hint: Some(format!("点击“安装插件”即可安装 {}", manifest.name)),
        error: None,
        warning: None,
        download_supported: manifest.harness.version_index.is_some(),
        managed_versions: Vec::new(),
        active_version: None,
        fixed_version: None,
        can_rollback: false,
    };
    apply_detection(db, install_dir, &mut view).await;
    view
}

async fn build_loaded_view(
    db: &Db,
    install_dir: &Path,
    plugin: &LoadedPlugin,
    stored: Option<&StoredHarnessPlugin>,
) -> HarnessPluginView {
    let (adapter, package_error) = match plugin.manifest.protocol.as_str() {
        "termix-harness-v1" => {
            let adapter = plugin.manifest.adapter_path(&plugin.root_dir).ok();
            let error = if adapter.as_ref().map(|path| path.is_file()).unwrap_or(false) {
                None
            } else {
                let name = plugin
                    .manifest
                    .adapter
                    .as_ref()
                    .map(|adapter| adapter.command.as_str())
                    .unwrap_or("<missing>");
                Some(format!("插件适配器不存在或无法解析：{name}"))
            };
            (adapter, error)
        }
        "acp" => {
            let error = if plugin.manifest.acp.is_none() {
                Some("插件清单缺少 acp 配置".to_string())
            } else {
                plugin
                    .manifest
                    .acp_env(&plugin.root_dir)
                    .ok()
                    .and_then(|env| {
                        env.into_iter().find_map(|(key, value)| {
                            (key.ends_with("_CONFIG")
                                && !Path::new(&value).is_absolute()
                                && !plugin.root_dir.join(&value).is_file())
                            .then(|| format!("ACP 配置文件不存在：{value}"))
                        })
                    })
            };
            (None, error)
        }
        other => (
            None,
            Some(format!("不支持的插件协议：{other}")),
        ),
    };
    let mut view = HarnessPluginView {
        id: plugin.manifest.id.clone(),
        name: plugin.manifest.name.clone(),
        plugin_version: plugin.manifest.plugin_version.clone(),
        protocol: plugin.manifest.protocol.clone(),
        license: plugin.manifest.license.clone(),
        installed: true,
        enabled: stored.map(|record| record.enabled).unwrap_or(true),
        adapter_path: adapter.map(|path| path.to_string_lossy().to_string()),
        harness_name: plugin.manifest.harness.name.clone(),
        reuse_local: plugin.manifest.harness.reuse_local,
        min_version: plugin.manifest.harness.min_version.clone(),
        supported_version_range: plugin.manifest.harness.supported_version_range.clone(),
        detected_path: None,
        detected_version: None,
        source: None,
        compatible: false,
        install_hint: None,
        error: None,
        warning: None,
        download_supported: plugin.manifest.harness.version_index.is_some(),
        managed_versions: Vec::new(),
        active_version: None,
        fixed_version: None,
        can_rollback: false,
    };
    if let Some(error) = package_error {
        view.error = Some(error);
        return view;
    }
    if !view.enabled {
        view.error = Some("插件已停用".into());
        return view;
    }
    apply_detection(db, install_dir, &mut view).await;
    view
}

async fn apply_detection(db: &Db, install_dir: &Path, view: &mut HarnessPluginView) {
    if !view.reuse_local {
        view.compatible = view.installed && view.error.is_none();
        return;
    }
    let manual_key = format!("{SETTING_PATH_PREFIX}{}", view.id);
    let manual_path = db
        .get_setting(&manual_key)
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from);
    let fixed_version = db.get_setting(&format!("{SETTING_FIXED_VERSION_PREFIX}{}", view.id));
    let last_version = db.get_setting(&format!("{SETTING_LAST_VERSION_PREFIX}{}", view.id));
    let managed_versions = list_managed_versions(&install_dir.join(&view.id), &view.harness_name);
    view.managed_versions = managed_versions;
    view.fixed_version = fixed_version.clone();
    let request = DetectionRequest::new(&view.harness_name)
        .with_manual_path(manual_path)
        .with_managed_dir(
            Some(install_dir.join(&view.id)),
            fixed_version,
            last_version,
        )
        .with_version_constraints(
            Some(view.min_version.clone()),
            Some(view.supported_version_range.clone()),
        );
    let outcome = detect_harness(&request).await;
    let detection_warning = if outcome.warnings.is_empty() {
        None
    } else {
        Some(outcome.warnings.join("；"))
    };
    view.warning = detection_warning.clone();
    if let Some(chosen) = outcome.chosen {
        view.detected_path = Some(chosen.path.to_string_lossy().to_string());
        view.detected_version = chosen.version.clone();
        view.source = Some(chosen.source);
        view.active_version = chosen.version.clone();
        let binary_ready = chosen.compatible && chosen.executable_kind == ExecutableKind::Native;
        view.compatible = view.installed && view.enabled && view.error.is_none() && binary_ready;
        if !binary_ready && view.installed {
            view.error = Some(
                chosen
                    .warning
                    .unwrap_or_else(|| "检测到的 Harness 版本或入口不兼容".into()),
            );
        }
    } else {
        view.compatible = false;
        if view.installed {
            view.error = Some(match detection_warning {
                Some(warning) => warning,
                None => format!(
                    "未检测到底层 {}，请安装或手动指定绝对路径",
                    view.harness_name
                ),
            });
        }
        if view.install_hint.is_none() {
            view.install_hint = Some(format!(
                "安装底层 {} 或在设置中手动指定绝对路径",
                view.harness_name
            ));
        }
    }
}

fn list_managed_versions(plugin_dir: &Path, harness_name: &str) -> Vec<String> {
    let mut versions: Vec<(SemVer, String)> = Vec::new();
    let Ok(entries) = fs::read_dir(plugin_dir) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Ok(version) = SemVer::parse(&name) else {
            continue;
        };
        let candidates = [
            entry.path().join("bin").join("native"),
            entry.path().join("bin"),
            entry.path().to_path_buf(),
        ];
        let has_binary = candidates.iter().any(|dir| {
            dir.join(harness_name).is_file() || dir.join(format!("{harness_name}.exe")).is_file()
        });
        if has_binary {
            versions.push((version, name));
        }
    }
    versions.sort_by(|a, b| b.0.cmp(&a.0));
    versions.into_iter().map(|(_, name)| name).collect()
}

fn version_dir_has_binary(version_dir: &Path) -> bool {
    [
        version_dir.join("bin").join("native"),
        version_dir.join("bin"),
        version_dir.to_path_buf(),
    ]
    .iter()
    .any(|dir| {
        fs::read_dir(dir)
            .map(|entries| entries.flatten().any(|entry| entry.path().is_file()))
            .unwrap_or(false)
    })
}

fn resolve_install_source(
    db: &Db,
    data_dir: &Path,
    plugin_id: &str,
) -> Result<(PathBuf, String, String, String), String> {
    let settings = get_settings(db, data_dir);
    let install_root = PathBuf::from(&settings.install_dir);
    if !install_root.is_absolute() {
        return Err("Harness 安装目录必须是绝对路径".into());
    }
    if let Ok(scan) = scan_plugins(&plugin_root(data_dir)) {
        if let Some(plugin) = scan
            .plugins
            .iter()
            .find(|plugin| plugin.manifest.id == plugin_id)
        {
            if let Some(index_url) = plugin.manifest.harness.version_index.as_deref() {
                return Ok((
                    install_root,
                    index_url.to_string(),
                    plugin.manifest.harness.min_version.clone(),
                    plugin.manifest.harness.supported_version_range.clone(),
                ));
            }
        }
    }
    if let Some(descriptor) = builtin_plugin_descriptors()
        .into_iter()
        .find(|descriptor| descriptor.id == plugin_id)
    {
        if let Some(index_url) = descriptor.version_index {
            return Ok((
                install_root,
                index_url,
                descriptor.min_version,
                descriptor.supported_version_range,
            ));
        }
    }
    Err(format!(
        "Harness {plugin_id} 没有可用的官方版本索引，暂不支持自动下载"
    ))
}

fn select_compatible_version<'a>(
    versions: &'a [HarnessVersionEntry],
    platform: &str,
    min_version: &str,
    supported_range: &str,
) -> Result<(SemVer, &'a HarnessVersionEntry), String> {
    let mut candidates = Vec::new();
    for entry in versions {
        let Ok(version) = SemVer::parse(&entry.version) else {
            continue;
        };
        if !entry.platforms.contains_key(platform) {
            continue;
        }
        if version_compatible(version, Some(min_version), Some(supported_range))? {
            candidates.push((version, entry));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates
        .into_iter()
        .next()
        .ok_or_else(|| format!("版本索引中没有兼容当前平台 {platform} 的版本"))
}

async fn load_installed_plugin(
    db: &Db,
    data_dir: &Path,
    harness_id: &str,
) -> Result<(LoadedPlugin, HarnessRuntimeSelection), String> {
    validate_plugin_id(harness_id)?;
    let views = list_plugins(db, data_dir).await?;
    let view = views
        .into_iter()
        .find(|plugin| plugin.id == harness_id)
        .ok_or_else(|| format!("unknown Harness plugin: {harness_id}"))?;
    if !view.installed {
        return Err(format!(
            "Harness 插件 {} 尚未安装；请先安装独立插件包",
            view.name
        ));
    }
    if !view.enabled {
        return Err(format!("Harness 插件 {} 已停用", view.name));
    }
    if !view.compatible {
        return Err(view
            .error
            .unwrap_or_else(|| format!("Harness 插件 {} 或底层 Harness 未就绪", view.name)));
    }
    let selected_path = view
        .detected_path
        .clone()
        .ok_or_else(|| format!("底层 {} 可执行文件路径不可用", view.harness_name))?;
    let selection = HarnessRuntimeSelection {
        name: view.harness_name.clone(),
        path: selected_path,
        version: view.detected_version.clone(),
    };
    let scan = scan_plugins(&plugin_root(data_dir))?;
    let plugin = scan
        .plugins
        .into_iter()
        .find(|plugin| plugin.manifest.id == harness_id)
        .ok_or_else(|| format!("plugin package not found for {harness_id}"))?;
    Ok((plugin, selection))
}

pub fn set_manual_path(db: &Db, input: HarnessSetPathInput) -> Result<(), String> {
    validate_plugin_id(&input.plugin_id)?;
    let key = format!("{SETTING_PATH_PREFIX}{}", input.plugin_id);
    let Some(raw) = input.path else {
        return db.remove_setting(&key);
    };
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return db.remove_setting(&key);
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err("Harness 可执行文件路径必须是绝对路径".into());
    }
    if trimmed.contains('\0') {
        return Err("Harness 路径包含非法字符".into());
    }
    if !path.is_file() {
        return Err(format!("Harness 可执行文件不存在：{}", path.display()));
    }
    db.set_setting(&key, &path.to_string_lossy())
}

pub fn set_fixed_version(
    db: &Db,
    data_dir: &Path,
    input: HarnessSetVersionInput,
) -> Result<(), String> {
    validate_plugin_id(&input.plugin_id)?;
    let key = format!("{SETTING_FIXED_VERSION_PREFIX}{}", input.plugin_id);
    let Some(raw) = input.version else {
        return db.remove_setting(&key);
    };
    let version = raw.trim().trim_start_matches(['v', 'V']);
    if version.is_empty() {
        return db.remove_setting(&key);
    }
    SemVer::parse(version)?;
    let settings = get_settings(db, data_dir);
    let plugin_dir = PathBuf::from(settings.install_dir).join(&input.plugin_id);
    if !version_dir_has_binary(&plugin_dir.join(version)) {
        return Err(format!("未找到已安装的 Harness 版本：{version}"));
    }
    db.set_setting(&key, version)
}

pub fn remove_plugin(db: &Db, data_dir: &Path, plugin_id: &str) -> Result<(), String> {
    validate_plugin_id(plugin_id)?;
    let root = plugin_root(data_dir);
    let plugin_dir = root.join(plugin_id);
    if plugin_dir.exists() {
        let metadata =
            fs::symlink_metadata(&plugin_dir).map_err(|e| format!("读取插件目录失败：{e}"))?;
        if metadata.file_type().is_symlink() {
            fs::remove_file(&plugin_dir).map_err(|e| format!("删除插件链接失败：{e}"))?;
        } else if metadata.is_dir() {
            fs::remove_dir_all(&plugin_dir).map_err(|e| format!("删除插件目录失败：{e}"))?;
        }
    }
    db.remove_harness_plugin(plugin_id)
}

/// 从当前安装包内置资源目录安装 Harness 插件。
pub fn install_bundled_plugin(
    data_dir: &Path,
    resource_dir: &Path,
    plugin_id: &str,
) -> Result<String, String> {
    validate_plugin_id(plugin_id)?;
    let root = bundled_plugin_root(resource_dir).ok_or_else(|| {
        format!(
            "当前平台的安装包未内置 {plugin_id} 插件，请重新安装完整版本或手动导入插件包"
        )
    })?;
    let source = root.join(plugin_id);
    if !source.join(registry::PLUGIN_MANIFEST_NAME).is_file() {
        return Err(format!(
            "当前平台的安装包未内置 {plugin_id} 插件，请重新安装完整版本或手动导入插件包"
        ));
    }
    import_plugin_package(data_dir, &source)
}

/// 从 ZIP 包导入独立 Harness 插件包。
///
/// 必填校验和来源：显式传入的 `expected_sha256`，或与 ZIP 同名的
/// `<zip>.sha256` 旁路文件（取首个空白分隔的十六进制摘要）。
pub fn import_plugin_package_zip(
    data_dir: &Path,
    zip_path: &Path,
    expected_sha256: Option<&str>,
) -> Result<String, String> {
    if !zip_path.is_absolute() {
        return Err("插件包 ZIP 路径必须是绝对路径".into());
    }
    let metadata = fs::metadata(zip_path).map_err(|e| format!("无法读取插件包 ZIP：{e}"))?;
    if !metadata.is_file() {
        return Err("插件包 ZIP 路径必须是文件".into());
    }
    if metadata.len() > installer::MAX_EXTRACTED_BYTES {
        return Err("插件包 ZIP 文件过大".into());
    }

    let mut expected: Option<String> = expected_sha256
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(installer::normalize_sha256)
        .transpose()?;
    if expected.is_none() {
        let sidecar = PathBuf::from(format!("{}.sha256", zip_path.display()));
        if sidecar.is_file() {
            let text = fs::read_to_string(&sidecar)
                .map_err(|e| format!("读取插件包校验文件失败：{e}"))?;
            let token = text
                .split_whitespace()
                .next()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "插件包校验文件为空".to_string())?;
            expected = Some(installer::normalize_sha256(token)?);
        }
    }
    if let Some(expected) = expected {
        let actual = installer::normalize_sha256(&installer::sha256_file_hex(zip_path)?)?;
        if actual != expected {
            return Err("插件包 SHA-256 校验失败，已中止导入".into());
        }
    } else {
        return Err(
            "插件包缺少 SHA-256 校验：请提供同名的 .sha256 文件或在导入时指定摘要".into(),
        );
    }

    let files = installer::inspect_plugin_zip_archive(zip_path)?;
    let root = plugin_root(data_dir);
    fs::create_dir_all(&root).map_err(|e| format!("创建 Harness 插件目录失败：{e}"))?;
    let temp_root = root
        .join(".tmp")
        .join(format!("zip-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&temp_root).map_err(|e| format!("创建插件导入暂存目录失败：{e}"))?;
    let result = (|| -> Result<String, String> {
        installer::extract_zip(zip_path, &temp_root)?;
        installer::validate_extracted_tree(&temp_root, &files)?;
        let source = find_plugin_manifest_dir(&temp_root)?;
        import_plugin_package(data_dir, &source)
    })();
    let _ = fs::remove_dir_all(&temp_root);
    let _ = fs::remove_dir(&root.join(".tmp"));
    result
}

fn find_plugin_manifest_dir(temp_root: &Path) -> Result<PathBuf, String> {
    let mut found = Vec::new();
    collect_manifest_dirs(temp_root, 0, &mut found);
    match found.len() {
        0 => Err("插件包 ZIP 中未找到 harness.json".into()),
        1 => found
            .remove(0)
            .canonicalize()
            .map_err(|e| format!("解析插件目录失败：{e}")),
        _ => Err("插件包 ZIP 中包含多个 harness.json，无法确定入口".into()),
    }
}

fn collect_manifest_dirs(root: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if depth > 4 || found.len() > 1 {
        return;
    }
    if root.join(registry::PLUGIN_MANIFEST_NAME).is_file() {
        found.push(root.to_path_buf());
        return;
    }
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_manifest_dirs(&path, depth + 1, found);
            }
        }
    }
}

pub fn import_plugin_package(data_dir: &Path, source_dir: &Path) -> Result<String, String> {
    if !source_dir.is_absolute() {
        return Err("插件包目录必须是绝对路径".into());
    }
    let source_root = source_dir
        .canonicalize()
        .map_err(|e| format!("无法打开插件包目录：{e}"))?;
    if !source_root.is_dir() {
        return Err("插件包路径必须是目录".into());
    }
    let manifest = registry::load_manifest(&source_root)?;
    let _ = validate_plugin_package_files(&manifest, &source_root)?;

    let root = plugin_root(data_dir);
    fs::create_dir_all(&root).map_err(|e| format!("创建 Harness 插件目录失败：{e}"))?;
    let temp_root =
        root.join(".tmp")
            .join(format!("{}-{}", manifest.id, uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&temp_root).map_err(|e| format!("创建插件导入暂存目录失败：{e}"))?;
    let copy_result = copy_plugin_tree(&source_root, &temp_root);
    if let Err(error) = copy_result {
        let _ = fs::remove_dir_all(&temp_root);
        return Err(error);
    }

    let copied_manifest = match registry::load_manifest(&temp_root) {
        Ok(manifest) => manifest,
        Err(error) => {
            let _ = fs::remove_dir_all(&temp_root);
            return Err(format!("导入后的插件清单无效：{error}"));
        }
    };
    let copied_adapter = match validate_plugin_package_files(&copied_manifest, &temp_root) {
        Ok(adapter) => adapter,
        Err(error) => {
            let _ = fs::remove_dir_all(&temp_root);
            return Err(error);
        }
    };
    if let Some(copied_adapter) = copied_adapter {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&copied_adapter, fs::Permissions::from_mode(0o755));
        }
        #[cfg(not(unix))]
        let _ = copied_adapter;
    }

    let destination = root.join(&copied_manifest.id);
    let had_existing = destination.exists();
    let backup = if had_existing {
        match backup_plugin_package(data_dir, &copied_manifest.id, &destination) {
            Ok(path) => Some(path),
            Err(error) => {
                let _ = fs::remove_dir_all(&temp_root);
                return Err(error);
            }
        }
    } else {
        None
    };
    if let Err(error) = fs::rename(&temp_root, &destination) {
        if let Some(backup) = backup.as_ref() {
            let _ = fs::rename(backup, &destination);
        }
        let _ = fs::remove_dir_all(&temp_root);
        return Err(format!("导入插件包失败：{error}"));
    }
    prune_plugin_backups(data_dir, &copied_manifest.id);
    let _ = fs::remove_dir(&root.join(".tmp"));
    Ok(copied_manifest.id)
}

fn validate_plugin_package_files(
    manifest: &registry::PluginManifest,
    root: &Path,
) -> Result<Option<PathBuf>, String> {
    match manifest.protocol.as_str() {
        "termix-harness-v1" => {
            let adapter = manifest.adapter_path(root)?;
            if !adapter.is_file() {
                return Err(format!(
                    "插件适配器不存在：{}。请先按插件 README 构建适配器",
                    adapter.display()
                ));
            }
            Ok(Some(adapter))
        }
        "acp" => {
            let acp = manifest
                .acp
                .as_ref()
                .ok_or_else(|| "插件清单缺少 acp 配置".to_string())?;
            if acp.command != "$HARNESS_PATH" {
                let command = manifest.acp_command_path(root, Path::new(""))?;
                if !command.is_file() {
                    return Err(format!("ACP 命令不存在：{}", command.display()));
                }
            }
            for (key, value) in &acp.env {
                if key.ends_with("_CONFIG")
                    && Path::new(value).is_relative()
                    && !root.join(value).is_file()
                {
                    return Err(format!("ACP 配置文件不存在：{value}"));
                }
            }
            Ok(None)
        }
        other => Err(format!("不支持的插件协议：{other}")),
    }
}

pub fn rollback_plugin_package(data_dir: &Path, plugin_id: &str) -> Result<String, String> {
    validate_plugin_id(plugin_id)?;
    let backups = list_plugin_backups(data_dir, plugin_id);
    let backup = backups
        .into_iter()
        .next()
        .ok_or_else(|| format!("插件 {plugin_id} 没有可回退的历史版本"))?;
    let destination = plugin_root(data_dir).join(plugin_id);
    let current_backup = if destination.exists() {
        Some(backup_plugin_package(data_dir, plugin_id, &destination)?)
    } else {
        None
    };
    if let Err(error) = fs::rename(&backup, &destination) {
        if let Some(current_backup) = current_backup.as_ref() {
            let _ = fs::rename(current_backup, &destination);
        }
        return Err(format!("回退插件失败：{error}"));
    }
    prune_plugin_backups(data_dir, plugin_id);
    let manifest = registry::load_manifest(&destination)?;
    Ok(manifest.plugin_version)
}

fn plugin_backups_root(data_dir: &Path, plugin_id: &str) -> PathBuf {
    data_dir.join("harness-plugin-backups").join(plugin_id)
}

fn list_plugin_backups(data_dir: &Path, plugin_id: &str) -> Vec<PathBuf> {
    let root = plugin_backups_root(data_dir, plugin_id);
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.path())
        .collect();
    paths.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    paths
}

fn backup_plugin_package(
    data_dir: &Path,
    plugin_id: &str,
    source: &Path,
) -> Result<PathBuf, String> {
    let version = registry::load_manifest(source)
        .map(|manifest| manifest.plugin_version)
        .unwrap_or_else(|_| "unknown".into());
    let root = plugin_backups_root(data_dir, plugin_id);
    fs::create_dir_all(&root).map_err(|e| format!("创建插件备份目录失败：{e}"))?;
    let timestamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let destination = root.join(format!(
        "{timestamp:020}-{version}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::rename(source, &destination).map_err(|e| format!("备份已安装插件失败：{e}"))?;
    Ok(destination)
}

fn prune_plugin_backups(data_dir: &Path, plugin_id: &str) {
    let backups = list_plugin_backups(data_dir, plugin_id);
    for path in backups.into_iter().skip(5) {
        let _ = fs::remove_dir_all(path);
    }
}

fn copy_plugin_tree(source: &Path, destination: &Path) -> Result<(), String> {
    const MAX_PLUGIN_FILES: usize = 2048;
    const MAX_PLUGIN_BYTES: u64 = 128 * 1024 * 1024;
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    copy_plugin_dir_inner(
        source,
        destination,
        &mut file_count,
        &mut total_bytes,
        MAX_PLUGIN_FILES,
        MAX_PLUGIN_BYTES,
    )
}

fn copy_plugin_dir_inner(
    source: &Path,
    destination: &Path,
    file_count: &mut usize,
    total_bytes: &mut u64,
    max_files: usize,
    max_bytes: u64,
) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(|e| format!("创建插件暂存目录失败：{e}"))?;
    for entry in fs::read_dir(source).map_err(|e| format!("读取插件包目录失败：{e}"))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        if matches!(name_text.as_ref(), "target" | ".git" | "node_modules") {
            continue;
        }
        let metadata = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if metadata.file_type().is_symlink() {
            return Err(format!("插件包不能包含符号链接：{}", path.display()));
        }
        let target = destination.join(&name);
        if metadata.is_dir() {
            copy_plugin_dir_inner(
                &path,
                &target,
                file_count,
                total_bytes,
                max_files,
                max_bytes,
            )?;
        } else if metadata.is_file() {
            *file_count += 1;
            *total_bytes = total_bytes.saturating_add(metadata.len());
            if *file_count > max_files {
                return Err("插件包文件数量超过限制".into());
            }
            if *total_bytes > max_bytes {
                return Err("插件包总大小超过 128 MiB 限制".into());
            }
            fs::copy(&path, &target)
                .map_err(|e| format!("复制插件文件 {} 失败：{e}", path.display()))?;
        }
    }
    Ok(())
}

pub fn create_workspace_dir() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!(
        "{WORKSPACE_PREFIX}{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).map_err(|e| format!("create agent workspace failed: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("set agent workspace permissions failed: {e}"))?;
    }
    Ok(dir)
}

fn cleanup_workspace_dir(path: &Path) {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    if !name.starts_with(WORKSPACE_PREFIX) {
        return;
    }
    if let Some(parent) = path.parent() {
        if parent == std::env::temp_dir() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn cleanup_stale_workspaces() {
    let Ok(entries) = fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !name.starts_with(WORKSPACE_PREFIX) || !entry.path().is_dir() {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .map(|age| age >= STALE_WORKSPACE_AGE)
            .unwrap_or(false);
        if stale {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_model_lists_without_duplicates() {
        let primary = vec![
            HarnessModelOption {
                id: "auto/glm-5.3".into(),
                name: "GLM-5.3".into(),
                context_window: None,
            },
            HarnessModelOption {
                id: "opencode-go/deepseek-v4.1-flash".into(),
                name: "DeepSeek V4.1 Flash".into(),
                context_window: None,
            },
        ];
        let extra = vec![
            HarnessModelOption {
                id: "auto/glm-5.3".into(),
                name: "GLM-5.3 duplicate".into(),
                context_window: Some(200_000),
            },
            HarnessModelOption {
                id: "session-only/model".into(),
                name: "Session model".into(),
                context_window: None,
            },
        ];

        let merged = merge_model_options(primary, extra);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].name, "GLM-5.3");
        assert_eq!(merged[0].context_window, Some(200_000));
        assert_eq!(merged[2].id, "session-only/model");
    }

    #[test]
    fn applies_custom_prompt_for_direct_api_and_cli_harnesses() {
        let mut messages = vec![PromptMessage {
            role: PromptRole::User,
            content: "检查磁盘".into(),
        }];
        apply_harness_prompt(true, &mut messages, "只回答关键结论");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, PromptRole::System);
        assert!(messages[0].content.contains("只回答关键结论"));

        let mut cli_messages = vec![
            PromptMessage {
                role: PromptRole::Assistant,
                content: "上一次回答".into(),
            },
            PromptMessage {
                role: PromptRole::User,
                content: "继续检查".into(),
            },
        ];
        apply_harness_prompt(false, &mut cli_messages, "回答必须使用中文");
        assert_eq!(cli_messages.len(), 2);
        assert!(cli_messages[1].content.contains("回答必须使用中文"));
        assert!(cli_messages[1].content.contains("继续检查"));
        assert_eq!(cli_messages[0].content, "上一次回答");
    }

    #[test]
    fn persists_harness_prompts_and_removes_empty_values() {
        let db = Db::open(":memory:").unwrap();
        let data = temp_dir("harness-prompts");
        let install_dir = data.to_string_lossy().to_string();
        let prompts = BTreeMap::from([
            ("codex".to_string(), "回答保持简洁".to_string()),
            ("opencode".to_string(), "  ".to_string()),
        ]);
        let settings = set_settings(
            &db,
            &data,
            HarnessSettingsInput {
                install_dir,
                direct_api: None,
                prompts: Some(prompts),
            },
        )
        .unwrap();
        assert_eq!(
            settings.prompts.get("codex").map(String::as_str),
            Some("回答保持简洁")
        );
        assert!(!settings.prompts.contains_key("opencode"));
        let _ = fs::remove_dir_all(data);
    }

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "termix-harness-test-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn crc32_ieee(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFF_u32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
                crc = (crc >> 1) ^ mask;
            }
        }
        !crc
    }

    /// 构建 stored（无压缩）ZIP 归档，供插件包导入测试使用。
    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let name_bytes = name.as_bytes();
            let crc = crc32_ieee(data);
            let local_offset = out.len() as u32;
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn settings_default_to_app_data_harnesses() {
        let db = Db::open(":memory:").unwrap();
        let data = temp_dir("settings-default");
        let settings = get_settings(&db, &data);
        assert_eq!(PathBuf::from(settings.install_dir), data.join("harnesses"));
        assert_eq!(settings.default_plugin, "opencode");
        let _ = fs::remove_dir_all(data);
    }

    #[test]
    fn update_available_only_when_latest_is_newer() {
        let latest = SemVer::parse("2.7.0").unwrap();
        assert!(is_update_available(Some("2.6.0"), Some(&latest)));
        assert!(!is_update_available(Some("2.7.0"), Some(&latest)));
        assert!(!is_update_available(Some("2.8.0"), Some(&latest)));
        assert!(!is_update_available(None, Some(&latest)));
        assert!(!is_update_available(Some("2.6.0"), None));
        assert!(!is_update_available(Some("not-a-version"), Some(&latest)));
    }

    #[test]
    fn turn_idle_requires_running_status_active_turn_and_timeout() {
        let timeout = Duration::from_secs(60);
        assert!(turn_is_idle(
            AgentSessionStatus::Running,
            true,
            Duration::from_secs(60),
            timeout
        ));
        assert!(!turn_is_idle(
            AgentSessionStatus::Running,
            true,
            Duration::from_secs(59),
            timeout
        ));
        assert!(!turn_is_idle(
            AgentSessionStatus::Running,
            false,
            Duration::from_secs(120),
            timeout
        ));
        assert!(!turn_is_idle(
            AgentSessionStatus::Idle,
            true,
            Duration::from_secs(120),
            timeout
        ));
    }

    #[test]
    fn settings_reject_relative_or_dot_paths() {
        assert!(validate_install_dir("relative/path").is_err());
        assert!(validate_install_dir("").is_err());
        let root = temp_dir("settings-dot");
        let invalid = root.join("nested").join("..").join("target");
        assert!(validate_install_dir(&invalid.to_string_lossy()).is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn workspace_dirs_are_private_and_stale_dirs_are_cleaned() {
        use std::os::unix::fs::PermissionsExt;
        let fresh = create_workspace_dir().unwrap();
        let mode = fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);

        let stale = create_workspace_dir().unwrap();
        let old = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
        let handle = fs::File::open(&stale).unwrap();
        handle
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        drop(handle);

        cleanup_stale_workspaces();
        assert!(!stale.exists(), "stale workspace should be removed");
        assert!(fresh.exists(), "fresh workspace should be kept");
        let _ = fs::remove_dir_all(fresh);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn manual_path_fallback_surfaces_warning() {
        use std::os::unix::fs::PermissionsExt;

        let db = Db::open(":memory:").unwrap();
        let data = temp_dir("manual-fallback-warning");
        let install_dir = data.join("installed");
        fs::create_dir_all(&install_dir).unwrap();
        let plugin_dir = plugin_root(&data).join("opencode");
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::write(
            plugin_dir.join("harness.json"),
            r#"{
              "id":"opencode",
              "kind":"harness-plugin",
              "name":"OpenCode",
              "pluginVersion":"1.0.0",
              "license":"MIT",
              "protocol":"termix-harness-v1",
              "adapter":{"command":"adapter.sh","args":[]},
              "harness":{"name":"opencode","reuseLocal":true,"minVersion":"2.0.0","supportedVersionRange":">=2.0.0 <3.0.0"},
              "mcp":{"enabled":true},
              "disableLocalTools":true,
              "capabilities":["streaming","tools","cancel","session"]
            }"#,
        )
        .unwrap();
        let adapter = plugin_dir.join("adapter.sh");
        fs::write(&adapter, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&adapter, fs::Permissions::from_mode(0o755)).unwrap();

        let managed_bin = install_dir
            .join("opencode")
            .join("2.6.0")
            .join("bin")
            .join("opencode");
        fs::create_dir_all(managed_bin.parent().unwrap()).unwrap();
        fs::write(&managed_bin, b"#!/bin/sh\necho 'opencode 2.6.0'\n").unwrap();
        fs::set_permissions(&managed_bin, fs::Permissions::from_mode(0o755)).unwrap();

        let manual = data.join("manual-opencode");
        fs::write(&manual, b"#!/bin/sh\necho 'opencode 2.6.0'\n").unwrap();
        fs::set_permissions(&manual, fs::Permissions::from_mode(0o755)).unwrap();
        set_manual_path(
            &db,
            HarnessSetPathInput {
                plugin_id: "opencode".into(),
                path: Some(manual.to_string_lossy().to_string()),
            },
        )
        .unwrap();
        fs::remove_file(&manual).unwrap();
        set_settings(
            &db,
            &data,
            HarnessSettingsInput {
                install_dir: install_dir.to_string_lossy().to_string(),
                direct_api: None,
                prompts: None,
            },
        )
        .unwrap();

        let views = list_plugins(&db, &data).await.unwrap();
        let opencode = views.iter().find(|view| view.id == "opencode").unwrap();
        assert_eq!(opencode.source, Some(HarnessSource::Managed));
        assert!(opencode.compatible);
        assert!(
            opencode
                .warning
                .as_deref()
                .unwrap_or_default()
                .contains("已回退"),
            "expected fallback warning, got {:?}",
            opencode.warning
        );
        let _ = fs::remove_dir_all(data);
    }

    #[tokio::test]
    async fn imports_plugin_zip_with_checksum_and_rejects_mismatch() {
        let db = Db::open(":memory:").unwrap();
        let data = temp_dir("plugin-zip");
        let zip_bytes = stored_zip(&[
            (
                "opencode-darwin-arm64/harness.json",
                br#"{
                  "id":"opencode",
                  "kind":"harness-plugin",
                  "name":"OpenCode",
                  "pluginVersion":"1.0.0",
                  "license":"MIT",
                  "protocol":"termix-harness-v1",
                  "adapter":{"command":"bin/termix-harness-opencode","args":[]},
                  "harness":{"name":"opencode","reuseLocal":true,"minVersion":"2.0.0","supportedVersionRange":">=2.0.0 <3.0.0"},
                  "mcp":{"enabled":true},
                  "disableLocalTools":true,
                  "capabilities":["streaming","tools","cancel","session"]
                }"#,
            ),
            (
                "opencode-darwin-arm64/bin/termix-harness-opencode",
                b"#!/bin/sh\nexit 0\n",
            ),
        ]);
        let zip_path = data.join("opencode-plugin.zip");
        fs::write(&zip_path, &zip_bytes).unwrap();
        let hex = installer::sha256_file_hex(&zip_path).unwrap();

        let mismatch = import_plugin_package_zip(&data, &zip_path, Some(&"0".repeat(64)));
        assert!(
            mismatch.unwrap_err().contains("校验失败"),
            "checksum mismatch should fail"
        );
        assert!(
            import_plugin_package_zip(&data, &zip_path, None)
                .unwrap_err()
                .contains("缺少 SHA-256"),
            "missing checksum must be rejected"
        );

        let sidecar = PathBuf::from(format!("{}.sha256", zip_path.display()));
        fs::write(
            &sidecar,
            format!("{}  {}\n", "0".repeat(64), zip_path.display()),
        )
        .unwrap();
        assert!(
            import_plugin_package_zip(&data, &zip_path, None)
                .unwrap_err()
                .contains("校验失败"),
            "sidecar checksum mismatch should fail"
        );
        fs::write(&sidecar, format!("{hex}  {}\n", zip_path.display())).unwrap();
        assert_eq!(
            import_plugin_package_zip(&data, &zip_path, None).unwrap(),
            "opencode"
        );

        let id = import_plugin_package_zip(&data, &zip_path, Some(&hex)).unwrap();
        assert_eq!(id, "opencode");
        let views = list_plugins(&db, &data).await.unwrap();
        let opencode = views.iter().find(|view| view.id == "opencode").unwrap();
        assert!(opencode.installed);
        let _ = fs::remove_dir_all(data);
    }

    #[tokio::test]
    async fn plugin_zip_rejects_path_traversal() {
        let data = temp_dir("plugin-zip-evil");
        let zip_path = data.join("evil.zip");
        fs::write(&zip_path, stored_zip(&[("../evil.txt", b"x")])).unwrap();
        let hex = installer::sha256_file_hex(&zip_path).unwrap();
        let error = import_plugin_package_zip(&data, &zip_path, Some(&hex)).unwrap_err();
        assert!(
            error.contains("非法路径") || error.contains(".."),
            "unexpected error: {error}"
        );
        assert!(!data.join("evil.txt").exists());
        let _ = fs::remove_dir_all(data);
    }

    #[test]
    fn changing_install_dir_migrates_only_managed_plugin_dirs() {
        let db = Db::open(":memory:").unwrap();
        let data = temp_dir("settings-migration");
        let old = data.join("old");
        let new = data.join("new");
        fs::create_dir_all(old.join("opencode").join("2.0.0")).unwrap();
        fs::write(old.join("opencode").join("2.0.0").join("bin"), b"x").unwrap();
        fs::create_dir_all(old.join("user-files")).unwrap();
        fs::write(old.join("user-files").join("keep.txt"), b"keep").unwrap();
        db.set_setting(SETTING_INSTALL_DIR, &old.to_string_lossy())
            .unwrap();

        let settings = set_settings(
            &db,
            &data,
            HarnessSettingsInput {
                install_dir: new.to_string_lossy().to_string(),
                direct_api: None,
                prompts: None,
            },
        )
        .unwrap();
        assert_eq!(PathBuf::from(settings.install_dir), new);
        assert!(new.join("opencode").join("2.0.0").join("bin").is_file());
        assert!(old.join("user-files").join("keep.txt").is_file());
        let _ = fs::remove_dir_all(data);
    }

    #[test]
    fn manual_path_requires_absolute_existing_file() {
        let db = Db::open(":memory:").unwrap();
        assert!(set_manual_path(
            &db,
            HarnessSetPathInput {
                plugin_id: "opencode".into(),
                path: Some("relative".into()),
            }
        )
        .is_err());
        let dir = temp_dir("manual-path");
        let file = dir.join("opencode");
        fs::write(&file, b"#!/bin/sh\n").unwrap();
        set_manual_path(
            &db,
            HarnessSetPathInput {
                plugin_id: "opencode".into(),
                path: Some(file.to_string_lossy().to_string()),
            },
        )
        .unwrap();
        assert_eq!(
            db.get_setting("harness_path_opencode").as_deref(),
            Some(file.to_string_lossy().as_ref())
        );
        set_manual_path(
            &db,
            HarnessSetPathInput {
                plugin_id: "opencode".into(),
                path: None,
            },
        )
        .unwrap();
        assert!(db.get_setting("harness_path_opencode").is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn list_plugins_returns_builtin_descriptors_without_downloading() {
        let db = Db::open(":memory:").unwrap();
        let data = temp_dir("list-builtins");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let views = runtime.block_on(list_plugins(&db, &data)).unwrap();
        for id in ["opencode", "codex", "pi", "claude-code"] {
            assert!(views.iter().any(|view| view.id == id), "missing {id}");
        }
        let opencode = views.iter().find(|view| view.id == "opencode").unwrap();
        assert!(!opencode.installed);
        assert!(opencode.install_hint.is_some());
        let _ = fs::remove_dir_all(data);
    }

    #[cfg(unix)]
    #[test]
    fn installed_plugin_reuses_manual_local_harness() {
        use std::os::unix::fs::PermissionsExt;

        let db = Db::open(":memory:").unwrap();
        let data = temp_dir("installed-plugin");
        let plugin_dir = plugin_root(&data).join("opencode");
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::write(
            plugin_dir.join("harness.json"),
            r#"{
              "id":"opencode",
              "kind":"harness-plugin",
              "name":"OpenCode",
              "pluginVersion":"1.0.0",
              "license":"MIT",
              "homepage":"https://opencode.ai",
              "protocol":"termix-harness-v1",
              "adapter":{"command":"adapter.sh","args":[]},
              "harness":{
                "name":"opencode",
                "reuseLocal":true,
                "minVersion":"2.0.0",
                "supportedVersionRange":">=2.0.0 <3.0.0"
              },
              "mcp":{"enabled":true},
              "disableLocalTools":true,
              "capabilities":["streaming","tools","cancel","session"]
            }"#,
        )
        .unwrap();
        let adapter = plugin_dir.join("adapter.sh");
        fs::write(&adapter, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&adapter, fs::Permissions::from_mode(0o755)).unwrap();

        let local = data.join("opencode");
        fs::write(&local, b"#!/bin/sh\necho 'opencode 2.6.0'\n").unwrap();
        fs::set_permissions(&local, fs::Permissions::from_mode(0o755)).unwrap();
        set_manual_path(
            &db,
            HarnessSetPathInput {
                plugin_id: "opencode".into(),
                path: Some(local.to_string_lossy().to_string()),
            },
        )
        .unwrap();

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let views = runtime.block_on(list_plugins(&db, &data)).unwrap();
        let opencode = views.iter().find(|view| view.id == "opencode").unwrap();
        assert!(opencode.installed);
        assert!(opencode.enabled);
        assert!(opencode.compatible);
        assert_eq!(opencode.detected_version.as_deref(), Some("2.6.0"));
        assert_eq!(
            opencode.detected_path.as_deref(),
            Some(local.to_string_lossy().as_ref())
        );
        assert_eq!(opencode.source, Some(HarnessSource::Manual));
        let expected_adapter = adapter.canonicalize().unwrap();
        assert_eq!(
            opencode.adapter_path.as_deref(),
            Some(expected_adapter.to_string_lossy().as_ref())
        );
        assert_eq!(db.list_harness_plugins().unwrap().len(), 1);
        remove_plugin(&db, &data, "opencode").unwrap();
        assert!(!plugin_dir.exists());
        assert!(db.list_harness_plugins().unwrap().is_empty());
        let _ = fs::remove_dir_all(data);
    }

    #[test]
    fn selects_highest_compatible_version_for_platform() {
        let mut platforms = std::collections::BTreeMap::new();
        platforms.insert(
            "darwin-arm64".into(),
            installer::HarnessPlatformAsset {
                url: "https://example.com/opencode.zip".into(),
                sha256: format!("sha256:{}", "a".repeat(64)),
                size: 10,
                archive: "zip".into(),
                binary: Some("opencode".into()),
                files: vec!["opencode".into()],
            },
        );
        let entries = vec![
            HarnessVersionEntry {
                version: "2.5.0".into(),
                platforms: platforms.clone(),
            },
            HarnessVersionEntry {
                version: "3.0.0".into(),
                platforms: platforms.clone(),
            },
            HarnessVersionEntry {
                version: "2.6.0".into(),
                platforms,
            },
        ];
        let (version, entry) =
            select_compatible_version(&entries, "darwin-arm64", "2.0.0", ">=2.0.0 <3.0.0").unwrap();
        assert_eq!(version.to_string(), "2.6.0");
        assert_eq!(entry.version, "2.6.0");
    }

    #[test]
    fn managed_versions_are_sorted_and_fixed_version_is_validated() {
        let db = Db::open(":memory:").unwrap();
        let data = temp_dir("managed-versions");
        let plugin_dir = data.join("harnesses").join("opencode");
        for version in ["2.5.0", "2.6.0"] {
            let bin = plugin_dir.join(version).join("bin");
            fs::create_dir_all(&bin).unwrap();
            fs::write(bin.join("opencode"), b"#!/bin/sh\n").unwrap();
        }
        assert_eq!(
            list_managed_versions(&plugin_dir, "opencode"),
            vec!["2.6.0".to_string(), "2.5.0".to_string()]
        );
        set_fixed_version(
            &db,
            &data,
            HarnessSetVersionInput {
                plugin_id: "opencode".into(),
                version: Some("2.5.0".into()),
            },
        )
        .unwrap();
        assert_eq!(
            db.get_setting("harness_fixed_version_opencode").as_deref(),
            Some("2.5.0")
        );
        assert!(set_fixed_version(
            &db,
            &data,
            HarnessSetVersionInput {
                plugin_id: "opencode".into(),
                version: Some("9.9.9".into()),
            },
        )
        .is_err());
        set_fixed_version(
            &db,
            &data,
            HarnessSetVersionInput {
                plugin_id: "opencode".into(),
                version: None,
            },
        )
        .unwrap();
        assert!(db.get_setting("harness_fixed_version_opencode").is_none());
        let _ = fs::remove_dir_all(data);
    }

    #[cfg(unix)]
    #[test]
    fn imports_plugin_package_and_rejects_symlinks() {
        use std::os::unix::fs::symlink;
        use std::os::unix::fs::PermissionsExt;

        let data = temp_dir("import-plugin-data");
        let source = temp_dir("import-plugin-source");
        fs::write(
            source.join("harness.json"),
            r#"{
              "id":"opencode",
              "kind":"harness-plugin",
              "name":"OpenCode",
              "pluginVersion":"1.0.0",
              "license":"MIT",
              "homepage":"https://opencode.ai",
              "protocol":"termix-harness-v1",
              "adapter":{"command":"bin/opencode-adapter","args":[]},
              "harness":{
                "name":"opencode",
                "reuseLocal":true,
                "minVersion":"2.0.0",
                "supportedVersionRange":">=2.0.0 <3.0.0"
              },
              "mcp":{"enabled":true},
              "disableLocalTools":true,
              "capabilities":["streaming","tools","cancel","session"]
            }"#,
        )
        .unwrap();
        fs::create_dir_all(source.join("bin")).unwrap();
        let adapter = source.join("bin").join("opencode-adapter");
        fs::write(&adapter, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&adapter, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(import_plugin_package(&data, &source).unwrap(), "opencode");
        let imported_adapter = plugin_root(&data)
            .join("opencode")
            .join("bin")
            .join("opencode-adapter");
        assert!(imported_adapter.is_file());
        assert_ne!(
            fs::metadata(&imported_adapter)
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        let manifest_text = fs::read_to_string(source.join("harness.json"))
            .unwrap()
            .replace("\"pluginVersion\":\"1.0.0\"", "\"pluginVersion\":\"1.0.1\"");
        fs::write(source.join("harness.json"), manifest_text).unwrap();
        assert_eq!(import_plugin_package(&data, &source).unwrap(), "opencode");
        assert_eq!(
            registry::load_manifest(&plugin_root(&data).join("opencode"))
                .unwrap()
                .plugin_version,
            "1.0.1"
        );
        assert_eq!(rollback_plugin_package(&data, "opencode").unwrap(), "1.0.0");
        assert_eq!(
            registry::load_manifest(&plugin_root(&data).join("opencode"))
                .unwrap()
                .plugin_version,
            "1.0.0"
        );

        let bad_source = temp_dir("import-plugin-symlink");
        fs::copy(source.join("harness.json"), bad_source.join("harness.json")).unwrap();
        fs::create_dir_all(bad_source.join("bin")).unwrap();
        let bad_adapter = bad_source.join("bin").join("opencode-adapter");
        fs::copy(&adapter, &bad_adapter).unwrap();
        fs::set_permissions(&bad_adapter, fs::Permissions::from_mode(0o755)).unwrap();
        symlink("/etc/hosts", bad_source.join("link")).unwrap();
        let error = import_plugin_package(&data, &bad_source).unwrap_err();
        assert!(error.contains("符号链接"), "unexpected error: {error}");
        let _ = fs::remove_dir_all(data);
        let _ = fs::remove_dir_all(source);
        let _ = fs::remove_dir_all(bad_source);
    }

    #[test]
    fn imports_opencode_acp_plugin_package() {
        let data = temp_dir("import-acp");
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("plugins")
            .join("harnesses")
            .join("opencode-acp");
        assert_eq!(
            import_plugin_package(&data, &source).unwrap(),
            "opencode-acp"
        );
        let installed = plugin_root(&data).join("opencode-acp");
        assert!(installed.join("harness.json").is_file());
        assert!(installed.join("acp-config.json").is_file());
        let manifest = registry::load_manifest(&installed).unwrap();
        assert_eq!(manifest.protocol, "acp");
        assert!(manifest.acp.is_some());
        let _ = fs::remove_dir_all(data);
    }

    #[test]
    fn installs_bundled_plugin_from_resource_dir() {
        let data = temp_dir("bundled-plugin-data");
        let resources = temp_dir("bundled-plugin-resources");
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("plugins")
            .join("harnesses")
            .join("opencode-acp");
        let bundled = resources
            .join("resources")
            .join("harness-plugins")
            .join("opencode-acp");
        fs::create_dir_all(&bundled).unwrap();
        for file in ["harness.json", "acp-config.json"] {
            fs::copy(source.join(file), bundled.join(file)).unwrap();
        }
        assert_eq!(
            install_bundled_plugin(&data, &resources, "opencode-acp").unwrap(),
            "opencode-acp"
        );
        assert!(plugin_root(&data)
            .join("opencode-acp")
            .join("harness.json")
            .is_file());
        assert!(install_bundled_plugin(&data, &resources, "../escape").is_err());
        let _ = fs::remove_dir_all(data);
        let _ = fs::remove_dir_all(resources);
    }

    #[tokio::test]
    async fn discovers_bundled_plugin_without_builtin_descriptor() {
        let db = Db::open(":memory:").unwrap();
        let data = temp_dir("bundled-discover-data");
        let resources = temp_dir("bundled-discover-resources");
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("plugins")
            .join("harnesses")
            .join("opencode-acp");
        let bundled = resources
            .join("resources")
            .join("harness-plugins")
            .join("opencode-acp");
        fs::create_dir_all(&bundled).unwrap();
        for file in ["harness.json", "acp-config.json"] {
            fs::copy(source.join(file), bundled.join(file)).unwrap();
        }

        let without_bundle = list_plugins(&db, &data).await.unwrap();
        assert!(!without_bundle.iter().any(|view| view.id == "opencode-acp"));
        let with_bundle = list_plugins_with_bundled(&db, &data, Some(&resources))
            .await
            .unwrap();
        let discovered = with_bundle
            .iter()
            .find(|view| view.id == "opencode-acp")
            .expect("bundled plugin should be discovered without app code changes");
        assert!(!discovered.installed);
        assert_eq!(discovered.harness_name, "opencode");
        assert_eq!(discovered.protocol, "acp");
        let _ = fs::remove_dir_all(data);
        let _ = fs::remove_dir_all(resources);
    }

    #[cfg(unix)]
    #[test]
    fn acp_plugin_view_is_compatible_with_local_opencode() {
        use std::os::unix::fs::PermissionsExt;

        let db = Db::open(":memory:").unwrap();
        let data = temp_dir("acp-view");
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("plugins")
            .join("harnesses")
            .join("opencode-acp");
        import_plugin_package(&data, &source).unwrap();
        let local = data.join("opencode");
        fs::write(&local, b"#!/bin/sh\necho 'opencode 2.6.0'\n").unwrap();
        fs::set_permissions(&local, fs::Permissions::from_mode(0o755)).unwrap();
        set_manual_path(
            &db,
            HarnessSetPathInput {
                plugin_id: "opencode-acp".into(),
                path: Some(local.to_string_lossy().to_string()),
            },
        )
        .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let views = runtime.block_on(list_plugins(&db, &data)).unwrap();
        let view = views
            .iter()
            .find(|view| view.id == "opencode-acp")
            .unwrap();
        assert_eq!(view.protocol, "acp");
        assert!(view.compatible);
        assert!(view.adapter_path.is_none());
        assert_eq!(view.detected_version.as_deref(), Some("2.6.0"));
        let _ = fs::remove_dir_all(data);
    }
}

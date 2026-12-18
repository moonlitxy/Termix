use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};

use super::detect::{SemVer, VersionRange};

pub const HARNESS_PROTOCOL_V1: &str = "termix-harness-v1";
pub const DEFAULT_PLUGIN_ID: &str = "opencode";
pub const PLUGIN_MANIFEST_NAME: &str = "harness.json";

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginAdapter {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginHarness {
    pub name: String,
    #[serde(default = "default_true")]
    pub reuse_local: bool,
    pub min_version: String,
    pub supported_version_range: String,
    #[serde(default)]
    pub version_index: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginMcp {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub server_command: Option<String>,
}

/// 独立 Harness 插件的 `harness.json` 清单。
///
/// 清单只描述协议和元数据，不包含底层 Harness 的专用适配逻辑。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub plugin_version: String,
    pub license: String,
    #[serde(default)]
    pub homepage: Option<String>,
    pub protocol: String,
    #[serde(default)]
    pub adapter: Option<PluginAdapter>,
    #[serde(default)]
    pub acp: Option<PluginAcp>,
    pub harness: PluginHarness,
    #[serde(default)]
    pub mcp: Option<PluginMcp>,
    pub disable_local_tools: bool,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub env_passthrough: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginAcp {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ManifestIssue {
    pub path: PathBuf,
    pub plugin_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LoadedPlugin {
    pub root_dir: PathBuf,
    pub manifest: PluginManifest,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginScanResult {
    pub plugins: Vec<LoadedPlugin>,
    pub issues: Vec<ManifestIssue>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinPluginDescriptor {
    pub id: String,
    pub name: String,
    pub harness_name: String,
    pub default_plugin: bool,
    pub license: String,
    pub min_version: String,
    pub supported_version_range: String,
    pub version_index: Option<String>,
}

/// 默认选中的插件 id。OpenCode 只是默认项的元数据来源，不是主程序特例。
pub fn default_plugin_id() -> &'static str {
    DEFAULT_PLUGIN_ID
}

/// 第一版内置插件目录描述。适配器由独立插件包提供，不链接进主程序。
pub fn builtin_plugin_descriptors() -> Vec<BuiltinPluginDescriptor> {
    vec![
        BuiltinPluginDescriptor {
            id: "opencode".into(),
            name: "OpenCode".into(),
            harness_name: "opencode".into(),
            default_plugin: true,
            license: "MIT".into(),
            min_version: "2.0.0".into(),
            supported_version_range: ">=2.0.0 <3.0.0".into(),
            version_index: Some(
                "https://raw.githubusercontent.com/moonlitxy/Termix/main/plugins/harnesses/opencode/versions.json"
                    .into(),
            ),
        },
        BuiltinPluginDescriptor {
            id: "codex".into(),
            name: "Codex".into(),
            harness_name: "codex".into(),
            default_plugin: false,
            license: "Apache-2.0".into(),
            min_version: "0.0.0".into(),
            supported_version_range: ">=0.0.0".into(),
            version_index: None,
        },
        BuiltinPluginDescriptor {
            id: "pi".into(),
            name: "Pi".into(),
            harness_name: "pi".into(),
            default_plugin: false,
            license: "MIT".into(),
            min_version: "0.0.0".into(),
            supported_version_range: ">=0.0.0".into(),
            version_index: None,
        },
        BuiltinPluginDescriptor {
            id: "claude-code".into(),
            name: "Claude Code".into(),
            harness_name: "claude".into(),
            default_plugin: false,
            license: "Commercial".into(),
            min_version: "0.0.0".into(),
            supported_version_range: ">=0.0.0".into(),
            version_index: None,
        },
    ]
}

impl PluginManifest {
    pub fn validate(&self) -> Result<(), String> {
        validate_manifest(self)
    }

    /// 解析插件目录内适配器可执行文件的绝对路径。
    pub fn adapter_path(&self, plugin_dir: &Path) -> Result<PathBuf, String> {
        let adapter = self
            .adapter
            .as_ref()
            .ok_or_else(|| "插件清单没有 adapter 字段".to_string())?;
        validate_relative_plugin_path(&adapter.command)?;
        let root = plugin_dir
            .canonicalize()
            .or_else(|_| std::path::absolute(plugin_dir))
            .map_err(|e| format!("无法解析插件目录：{e}"))?;
        let mut candidate = root.join(&adapter.command);
        if !candidate.exists() && cfg!(windows) && candidate.extension().is_none() {
            let with_exe = candidate.with_extension("exe");
            if with_exe.exists() {
                candidate = with_exe;
            }
        }
        if candidate.exists() {
            let canonical = candidate
                .canonicalize()
                .map_err(|e| format!("无法解析插件适配器路径：{e}"))?;
            if !canonical.starts_with(&root) {
                return Err("插件适配器路径不能逃逸插件目录".into());
            }
            return Ok(canonical);
        }
        Ok(candidate)
    }

    pub fn acp_command_path(
        &self,
        plugin_dir: &Path,
        harness_path: &Path,
    ) -> Result<PathBuf, String> {
        let acp = self
            .acp
            .as_ref()
            .ok_or_else(|| "插件清单没有 acp 字段".to_string())?;
        if acp.command == "$HARNESS_PATH" {
            return Ok(harness_path.to_path_buf());
        }
        validate_relative_plugin_path(&acp.command)?;
        let root = plugin_dir
            .canonicalize()
            .or_else(|_| std::path::absolute(plugin_dir))
            .map_err(|e| format!("无法解析插件目录：{e}"))?;
        let candidate = root.join(&acp.command);
        if candidate.exists() {
            let canonical = candidate
                .canonicalize()
                .map_err(|e| format!("无法解析 ACP 命令路径：{e}"))?;
            if !canonical.starts_with(&root) {
                return Err("ACP 命令路径不能逃逸插件目录".into());
            }
            return Ok(canonical);
        }
        Ok(candidate)
    }

    pub fn acp_env(&self, plugin_dir: &Path) -> Result<BTreeMap<String, String>, String> {
        let acp = self
            .acp
            .as_ref()
            .ok_or_else(|| "插件清单没有 acp 字段".to_string())?;
        let root = plugin_dir
            .canonicalize()
            .or_else(|_| std::path::absolute(plugin_dir))
            .map_err(|e| format!("无法解析插件目录：{e}"))?;
        let mut out = BTreeMap::new();
        for (key, value) in &acp.env {
            let path = Path::new(value);
            let resolved = if !path.is_absolute()
                && !value.contains('\0')
                && root.join(path).is_file()
            {
                let canonical = root
                    .join(path)
                    .canonicalize()
                    .map_err(|e| format!("无法解析 ACP 配置文件路径：{e}"))?;
                if !canonical.starts_with(&root) {
                    return Err("ACP 配置文件不能逃逸插件目录".into());
                }
                canonical.to_string_lossy().to_string()
            } else {
                value.clone()
            };
            out.insert(key.clone(), resolved);
        }
        Ok(out)
    }
}

pub fn load_manifest(plugin_dir: &Path) -> Result<PluginManifest, String> {
    let path = plugin_dir.join(PLUGIN_MANIFEST_NAME);
    load_manifest_file(&path)
}

pub fn load_manifest_file(path: &Path) -> Result<PluginManifest, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("读取插件清单 {} 失败：{e}", path.display()))?;
    let manifest: PluginManifest = serde_json::from_str(&text)
        .map_err(|e| format!("解析插件清单 {} 失败：{e}", path.display()))?;
    manifest.validate()?;
    Ok(manifest)
}

/// 扫描插件安装目录。单个损坏清单不会阻断其余插件，重复 id 会整体拒绝。
pub fn scan_plugins(root: &Path) -> Result<PluginScanResult, String> {
    if !root.exists() {
        return Ok(PluginScanResult {
            plugins: Vec::new(),
            issues: Vec::new(),
        });
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(root)
        .map_err(|e| format!("读取插件目录 {} 失败：{e}", root.display()))?
        .filter_map(|entry| entry.ok().map(|item| item.path()))
        .filter(|path| path.is_dir())
        .collect();
    entries.sort();

    let mut issues = Vec::new();
    let mut parsed: Vec<LoadedPlugin> = Vec::new();
    let mut counts: HashMap<String, usize> = HashMap::new();

    for plugin_dir in entries {
        let manifest_path = plugin_dir.join(PLUGIN_MANIFEST_NAME);
        if !manifest_path.is_file() {
            issues.push(ManifestIssue {
                path: manifest_path,
                plugin_id: None,
                message: "缺少 harness.json 清单".into(),
            });
            continue;
        }
        match load_manifest_file(&manifest_path) {
            Ok(manifest) => {
                *counts.entry(manifest.id.clone()).or_insert(0) += 1;
                parsed.push(LoadedPlugin {
                    root_dir: plugin_dir,
                    manifest,
                });
            }
            Err(message) => {
                let id = fs::read_to_string(&manifest_path)
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                    .and_then(|value| value.get("id")?.as_str().map(str::to_string));
                issues.push(ManifestIssue {
                    path: manifest_path,
                    plugin_id: id,
                    message,
                });
            }
        }
    }

    let mut plugins = Vec::new();
    for plugin in parsed {
        if counts.get(&plugin.manifest.id).copied().unwrap_or(0) > 1 {
            issues.push(ManifestIssue {
                path: plugin.root_dir.join(PLUGIN_MANIFEST_NAME),
                plugin_id: Some(plugin.manifest.id.clone()),
                message: format!("插件 id 重复，已拒绝：{}", plugin.manifest.id),
            });
            continue;
        }
        plugins.push(plugin);
    }
    plugins.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    issues.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.message.cmp(&b.message)));
    Ok(PluginScanResult { plugins, issues })
}

pub fn validate_manifest(manifest: &PluginManifest) -> Result<(), String> {
    validate_plugin_id(&manifest.id)?;
    if manifest.kind != "harness-plugin" {
        return Err("插件 kind 必须是 harness-plugin".into());
    }
    if manifest.name.trim().is_empty() {
        return Err("插件 name 不能为空".into());
    }
    if manifest.license.trim().is_empty() {
        return Err("插件 license 不能为空".into());
    }
    SemVer::parse(&manifest.plugin_version).map_err(|e| format!("插件 pluginVersion 无效：{e}"))?;
    match manifest.protocol.as_str() {
        HARNESS_PROTOCOL_V1 => {
            let adapter = manifest
                .adapter
                .as_ref()
                .ok_or_else(|| "termix-harness-v1 插件必须声明 adapter".to_string())?;
            validate_relative_plugin_path(&adapter.command)?;
            if adapter.args.iter().any(|arg| arg.contains('\0')) {
                return Err("插件 adapter.args 不能包含 NUL 字符".into());
            }
        }
        "acp" => {
            let acp = manifest
                .acp
                .as_ref()
                .ok_or_else(|| "acp 插件必须声明 acp 字段".to_string())?;
            if acp.command != "$HARNESS_PATH" {
                validate_relative_plugin_path(&acp.command)?;
            }
            if acp.args.iter().any(|arg| arg.contains('\0')) {
                return Err("插件 acp.args 不能包含 NUL 字符".into());
            }
            for (key, value) in &acp.env {
                if key.is_empty()
                    || key.len() > 128
                    || !key
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                    || matches!(
                        key.as_str(),
                        "HOME"
                            | "USERPROFILE"
                            | "PATH"
                            | "PATHEXT"
                            | "TEMP"
                            | "TMP"
                            | "LANG"
                            | "LC_ALL"
                    )
                    || key.starts_with("TERMIX_")
                    || key.starts_with("SSH_")
                    || value.contains('\0')
                {
                    return Err(format!("插件 acp.env 包含不安全变量：{key}"));
                }
            }
        }
        other => {
            return Err(format!(
                "不支持的插件协议：{other}（仅支持 {HARNESS_PROTOCOL_V1} 或 acp）"
            ));
        }
    }
    validate_plugin_id(&manifest.harness.name)
        .map_err(|e| format!("插件 harness.name 无效：{e}"))?;
    SemVer::parse(&manifest.harness.min_version)
        .map_err(|e| format!("插件 harness.minVersion 无效：{e}"))?;
    VersionRange::parse(&manifest.harness.supported_version_range)
        .map_err(|e| format!("插件 harness.supportedVersionRange 无效：{e}"))?;
    if let Some(index) = manifest.harness.version_index.as_deref() {
        let trimmed = index.trim();
        if !trimmed.starts_with("https://")
            || trimmed.contains(char::is_whitespace)
            || trimmed.contains('<')
            || trimmed.contains('>')
            || trimmed.len() <= "https://".len()
        {
            return Err("harness.versionIndex 必须是已确定的 https:// 地址，不能使用占位符".into());
        }
    }
    if !manifest.disable_local_tools {
        return Err("插件必须声明 disableLocalTools=true，禁止使用本地 shell/文件工具".into());
    }
    if manifest.capabilities.is_empty() {
        return Err("插件 capabilities 不能为空".into());
    }
    if manifest
        .capabilities
        .iter()
        .any(|capability| capability.trim().is_empty())
    {
        return Err("插件 capabilities 不能包含空项".into());
    }
    if manifest.env_passthrough.len() > 32 {
        return Err("插件 envPassthrough 最多声明 32 个环境变量".into());
    }
    let mut seen_env = std::collections::BTreeSet::new();
    for key in &manifest.env_passthrough {
        let reserved = matches!(
            key.as_str(),
            "HOME" | "USERPROFILE" | "PATH" | "PATHEXT" | "TEMP" | "TMP" | "LANG" | "LC_ALL"
        ) || key.starts_with("TERMIX_")
            || key.starts_with("SSH_");
        if key.is_empty()
            || key.len() > 128
            || !key
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            || reserved
        {
            return Err(format!("插件 envPassthrough 包含不安全变量名：{key}"));
        }
        if !seen_env.insert(key) {
            return Err(format!("插件 envPassthrough 包含重复变量：{key}"));
        }
    }
    if let Some(mcp) = manifest.mcp.as_ref() {
        if let Some(command) = mcp.server_command.as_deref() {
            validate_relative_plugin_path(command)?;
        }
    }
    if let Some(homepage) = manifest.homepage.as_deref() {
        validate_https_url("homepage", homepage)?;
    }
    Ok(())
}

pub fn validate_plugin_id(value: &str) -> Result<(), String> {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return Err("插件 id 不能为空".into());
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return Err("插件 id 必须以小写字母或数字开头".into());
    }
    if value.len() > 64 {
        return Err("插件 id 长度不能超过 64".into());
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
        return Err("插件 id 只允许小写字母、数字、- 和 _".into());
    }
    Ok(())
}

fn validate_relative_plugin_path(value: &str) -> Result<(), String> {
    if value.trim().is_empty() || value.contains('\0') {
        return Err("插件相对路径不能为空或包含 NUL".into());
    }
    let path = Path::new(value);
    if path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err("插件文件路径必须是包内相对路径，不能包含 .. 或绝对路径".into());
    }
    Ok(())
}

fn validate_https_url(field: &str, value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if !trimmed.starts_with("https://")
        || trimmed.len() <= "https://".len()
        || trimmed.contains(char::is_whitespace)
    {
        return Err(format!("{field} 必须是 https:// 地址"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::io::Write;

    fn temp_root(label: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("termix-registry-{label}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn valid_manifest(id: &str) -> PluginManifest {
        PluginManifest {
            id: id.into(),
            kind: "harness-plugin".into(),
            name: "Test Harness".into(),
            plugin_version: "1.0.0".into(),
            license: "MIT".into(),
            homepage: Some("https://example.com".into()),
            protocol: HARNESS_PROTOCOL_V1.into(),
            adapter: Some(PluginAdapter {
                command: "bin/termix-harness-test".into(),
                args: vec![],
            }),
            acp: None,
            harness: PluginHarness {
                name: "test".into(),
                reuse_local: true,
                min_version: "1.0.0".into(),
                supported_version_range: ">=1.0.0 <2.0.0".into(),
                version_index: None,
            },
            mcp: Some(PluginMcp {
                enabled: true,
                server_command: Some("termix-mcp-bridge".into()),
            }),
            disable_local_tools: true,
            capabilities: vec!["streaming".into(), "tools".into(), "cancel".into()],
            env_passthrough: Vec::new(),
        }
    }

    fn write_manifest(root: &Path, dir: &str, manifest: &PluginManifest) {
        let plugin_dir = root.join(dir);
        fs::create_dir_all(&plugin_dir).unwrap();
        let mut file = fs::File::create(plugin_dir.join(PLUGIN_MANIFEST_NAME)).unwrap();
        serde_json::to_writer_pretty(&mut file, manifest).unwrap();
        file.flush().unwrap();
    }

    #[test]
    fn parses_and_validates_manifest() {
        let manifest = valid_manifest("test-harness");
        manifest.validate().unwrap();
        let json = serde_json::to_string(&manifest).unwrap();
        assert!(json.contains("\"disableLocalTools\":true"));
        assert!(json.contains("\"supportedVersionRange\":\">=1.0.0 <2.0.0\""));
    }

    #[test]
    fn env_passthrough_only_allows_safe_provider_keys() {
        let mut manifest = valid_manifest("test-harness");
        manifest.env_passthrough = vec!["OPENAI_API_KEY".into(), "AWS_REGION".into()];
        manifest.validate().unwrap();
        for reserved in ["SSH_AUTH_SOCK", "TERMIX_BRIDGE_TOKEN", "HOME", "path"] {
            manifest.env_passthrough = vec![reserved.into()];
            assert!(
                manifest.validate().is_err(),
                "{reserved} should be rejected"
            );
        }
    }

    #[test]
    fn bundled_plugin_manifests_pass_host_validation() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("src-tauri parent")
            .join("plugins")
            .join("harnesses");
        let entries = fs::read_dir(&root)
            .unwrap_or_else(|e| panic!("read {} failed: {e}", root.display()));
        let mut checked = 0usize;
        for entry in entries.flatten() {
            let manifest_path = entry.path().join(PLUGIN_MANIFEST_NAME);
            if !manifest_path.is_file() {
                continue;
            }
            load_manifest_file(&manifest_path).unwrap_or_else(|e| {
                panic!("{} failed host validation: {e}", manifest_path.display())
            });
            checked += 1;
        }
        assert!(
            checked >= 2,
            "expected bundled plugin manifests, found {checked}"
        );
    }

    #[test]
    fn acp_manifest_validates_command_and_env() {
        let mut manifest = valid_manifest("acp-harness");
        manifest.protocol = "acp".into();
        manifest.adapter = None;
        manifest.acp = Some(PluginAcp {
            command: "$HARNESS_PATH".into(),
            args: vec!["acp".into()],
            env: BTreeMap::from([("OPENCODE_CONFIG".into(), "acp-config.json".into())]),
        });
        manifest.validate().unwrap();

        manifest.acp.as_mut().unwrap().env =
            BTreeMap::from([("SSH_AUTH_SOCK".into(), "/tmp/sock".into())]);
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn rejects_unsupported_protocol_and_unsafe_id() {
        let mut manifest = valid_manifest("bad-plugin");
        manifest.protocol = "termix-harness-v2".into();
        assert!(manifest
            .validate()
            .unwrap_err()
            .contains("不支持的插件协议"));

        let manifest = valid_manifest("../evil");
        assert!(manifest.validate().is_err());

        let mut manifest = valid_manifest("bad-local-tools");
        manifest.disable_local_tools = false;
        assert!(manifest
            .validate()
            .unwrap_err()
            .contains("disableLocalTools"));
    }

    #[test]
    fn rejects_placeholder_or_insecure_version_index() {
        let mut manifest = valid_manifest("bad-index");
        manifest.harness.version_index =
            Some("https://<official-harness-index-host>/opencode/versions.json".into());
        assert!(manifest.validate().unwrap_err().contains("占位符"));

        manifest.harness.version_index = Some("http://example.com/versions.json".into());
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn adapter_path_cannot_escape_plugin_root() {
        let root = temp_root("adapter");
        let mut manifest = valid_manifest("safe-plugin");
        manifest.adapter.as_mut().unwrap().command = "../outside".into();
        assert!(manifest.adapter_path(&root).is_err());
        manifest.adapter.as_mut().unwrap().command = "bin/terminal harness".into();
        let path = manifest.adapter_path(&root).unwrap();
        assert!(path.ends_with("bin/terminal harness"));
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn scans_plugins_reports_issues_and_rejects_duplicate_ids() {
        let root = temp_root("scan");
        write_manifest(&root, "alpha", &valid_manifest("alpha"));
        write_manifest(&root, "beta-1", &valid_manifest("beta"));
        write_manifest(&root, "beta-2", &valid_manifest("beta"));
        let broken = root.join("broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join(PLUGIN_MANIFEST_NAME), "{not json").unwrap();
        fs::create_dir_all(root.join("empty-dir")).unwrap();

        let result = scan_plugins(&root).unwrap();
        assert_eq!(result.plugins.len(), 1);
        assert_eq!(result.plugins[0].manifest.id, "alpha");
        assert!(result
            .issues
            .iter()
            .any(|issue| issue.message.contains("重复")));
        assert!(result
            .issues
            .iter()
            .any(|issue| issue.message.contains("缺少 harness.json")));
        assert!(result
            .issues
            .iter()
            .any(|issue| issue.message.contains("解析插件清单")));
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn builtin_catalog_uses_opencode_as_default_without_adapter_code() {
        let descriptors = builtin_plugin_descriptors();
        assert_eq!(default_plugin_id(), "opencode");
        let default: Vec<_> = descriptors
            .iter()
            .filter(|item| item.default_plugin)
            .collect();
        assert_eq!(default.len(), 1);
        assert_eq!(default[0].id, "opencode");
        assert!(descriptors.iter().all(|item| item.id != "../evil"));

        let mut by_id = BTreeMap::new();
        for item in &descriptors {
            by_id.insert(item.id.as_str(), item);
        }
        assert!(by_id.contains_key("codex"));
        assert!(by_id.contains_key("pi"));
        assert!(by_id.contains_key("claude-code"));
    }
}

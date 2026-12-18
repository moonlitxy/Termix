use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use ring::digest::{Context as DigestContext, SHA256};
use ring::signature::{self, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, watch};

use super::detect::SemVer;
use super::registry::validate_plugin_id;

pub const MAX_VERSION_INDEX_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_EXTRACTED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 4096;
const MAX_CENTRAL_DIRECTORY_BYTES: u64 = 4 * 1024 * 1024;
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TOTAL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const USER_AGENT: &str = "Termix-Harness-Installer";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallProgressStage {
    Downloading,
    Verifying,
    Extracting,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallProgress {
    pub stage: InstallProgressStage,
    pub downloaded: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HarnessVersionIndex {
    pub harness: String,
    pub versions: Vec<HarnessVersionEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HarnessVersionEntry {
    pub version: String,
    pub platforms: BTreeMap<String, HarnessPlatformAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HarnessPlatformAsset {
    pub url: String,
    pub sha256: String,
    pub size: u64,
    #[serde(default)]
    pub archive: String,
    #[serde(default)]
    pub binary: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

impl HarnessVersionIndex {
    pub fn validate(&self) -> Result<(), String> {
        validate_plugin_id(&self.harness)?;
        if self.versions.is_empty() {
            return Err("版本索引不能为空".into());
        }
        let mut seen_versions = BTreeSet::new();
        for entry in &self.versions {
            let version = SemVer::parse(&entry.version)
                .map_err(|e| format!("版本索引中的版本号无效：{e}"))?;
            if !seen_versions.insert(version) {
                return Err(format!("版本索引包含重复版本：{}", entry.version));
            }
            if entry.platforms.is_empty() {
                return Err(format!("版本 {} 缺少平台资产", entry.version));
            }
            for (platform, asset) in &entry.platforms {
                if platform.trim().is_empty()
                    || platform.contains(char::is_whitespace)
                    || platform.contains('/')
                    || platform.contains('\\')
                {
                    return Err(format!("平台标识无效：{platform}"));
                }
                asset.validate().map_err(|e| {
                    format!("版本 {} 平台 {} 资产无效：{e}", entry.version, platform)
                })?;
            }
        }
        Ok(())
    }

    pub fn asset_for(
        &self,
        version: &str,
        platform: &str,
    ) -> Result<&HarnessPlatformAsset, String> {
        let version = version.trim().trim_start_matches(['v', 'V']);
        let entry = self
            .versions
            .iter()
            .find(|entry| entry.version.trim_start_matches(['v', 'V']) == version)
            .ok_or_else(|| format!("版本索引中没有版本 {version}"))?;
        entry
            .platforms
            .get(platform)
            .ok_or_else(|| format!("版本 {version} 没有平台 {platform} 的资产"))
    }
}

impl HarnessPlatformAsset {
    pub fn validate(&self) -> Result<(), String> {
        validate_https_url(&self.url)?;
        parse_sha256_hex(&self.sha256)?;
        if self.size == 0 || self.size > MAX_ARCHIVE_BYTES {
            return Err(format!(
                "资产大小超出允许范围（1..={MAX_ARCHIVE_BYTES} 字节）"
            ));
        }
        if !self.archive.is_empty() && self.archive != "zip" {
            return Err(format!("暂不支持压缩格式：{}", self.archive));
        }
        if self.files.is_empty() {
            return Err("资产必须声明至少一个白名单文件".into());
        }
        let mut files = BTreeSet::new();
        for file in &self.files {
            let normalized = normalize_relative_path(file)?;
            if normalized != *file {
                return Err(format!("白名单路径必须使用规范化相对路径：{file}"));
            }
            if !files.insert(normalized) {
                return Err(format!("白名单包含重复文件：{file}"));
            }
        }
        if let Some(binary) = self.binary.as_deref() {
            let normalized = normalize_relative_path(binary)?;
            if !files.contains(&normalized) {
                return Err(format!("binary 必须位于白名单文件内：{binary}"));
            }
        }
        Ok(())
    }

    fn binary_file(&self) -> Result<&str, String> {
        self.binary
            .as_deref()
            .or_else(|| self.files.first().map(String::as_str))
            .ok_or_else(|| "资产缺少 binary 与 files".to_string())
    }
}

/// 把 `sha256:<hex>` 或裸 hex 归一化为带 `sha256:` 前缀的小写形式。
pub fn normalize_sha256(raw: &str) -> Result<String, String> {
    Ok(format!("sha256:{}", parse_sha256_hex(raw)?))
}

pub fn apply_mirror_url(url: &str, mirror: Option<&str>) -> Result<String, String> {
    let Some(base) = mirror.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(url.to_string());
    };
    let min_len = if base.starts_with("http://") { 7 } else { 8 };
    if !(base.starts_with("https://") || base.starts_with("http://"))
        || base.contains(char::is_whitespace)
        || base.len() <= min_len
    {
        return Err("Harness 镜像地址必须是 http(s):// 且不能包含空白".into());
    }
    let normalized = if base.ends_with('/') {
        base.to_string()
    } else {
        format!("{base}/")
    };
    Ok(format!("{normalized}{url}"))
}

fn parse_sha256_hex(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix("sha256:").unwrap_or(trimmed);
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("SHA-256 摘要必须是 64 位十六进制字符串".into());
    }
    Ok(hex.to_ascii_lowercase())
}

pub fn parse_version_index(bytes: &[u8]) -> Result<HarnessVersionIndex, String> {
    let index: HarnessVersionIndex =
        serde_json::from_slice(bytes).map_err(|e| format!("解析 Harness 版本索引失败：{e}"))?;
    index.validate()?;
    Ok(index)
}

/// 版本索引验签公钥（32 字节 Ed25519）。
///
/// 默认是仅用于本地开发的占位公钥；发布时必须通过环境变量
/// `TERMIX_HARNESS_PUBLIC_KEY`（64 位十六进制）注入真实官方公钥，
/// 否则所有带签名的索引都会验签失败（fail-closed）。
pub const HARNESS_INDEX_PUBLIC_KEY_PLACEHOLDER: [u8; 32] = [0x01; 32];
pub const HARNESS_INDEX_PUBLIC_KEY_ENV: &str = "TERMIX_HARNESS_PUBLIC_KEY";

/// 解析 32 字节 Ed25519 公钥：优先使用环境变量覆盖，回退到占位开发公钥。
pub fn harness_index_public_key() -> Result<[u8; 32], String> {
    let raw = std::env::var(HARNESS_INDEX_PUBLIC_KEY_ENV).unwrap_or_default();
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(HARNESS_INDEX_PUBLIC_KEY_PLACEHOLDER);
    }
    let bytes = crate::crypto::from_hex(raw)
        .map_err(|e| format!("{HARNESS_INDEX_PUBLIC_KEY_ENV} 不是合法十六进制：{e}"))?;
    bytes.as_slice().try_into().map_err(|_| {
        format!("{HARNESS_INDEX_PUBLIC_KEY_ENV} 必须是 32 字节（64 位十六进制）")
    })
}

/// 解码签名：支持 64 字节十六进制（首选），避免引入新依赖。
fn decode_signature(raw: &str) -> Result<Vec<u8>, String> {
    let trimmed = raw.trim();
    let bytes = crate::crypto::from_hex(trimmed)
        .map_err(|e| format!("版本索引签名不是合法十六进制：{e}"))?;
    const ED25519_SIGNATURE_LEN: usize = 64;
    if bytes.len() != ED25519_SIGNATURE_LEN {
        return Err(format!(
            "版本索引签名长度无效（需要 {} 字节）",
            ED25519_SIGNATURE_LEN
        ));
    }
    Ok(bytes)
}

/// 用 Ed25519 验证版本索引签名。
pub fn verify_ed25519_signature(
    message: &[u8],
    signature_hex: &[u8],
    public_key: &[u8],
) -> Result<(), String> {
    let signature_raw = std::str::from_utf8(signature_hex)
        .map_err(|_| "版本索引签名必须是 UTF-8 十六进制文本".to_string())?;
    let signature_bytes = decode_signature(signature_raw)?;
    if public_key.len() != 32 {
        return Err("版本索引验签公钥必须是 32 字节".into());
    }
    let key = UnparsedPublicKey::new(&signature::ED25519, public_key);
    key.verify(message, &signature_bytes)
        .map_err(|_| "版本索引签名验证失败：内容可能被篡改或签名无效".into())
}

/// 依据签名状态决定是否允许使用该版本索引。
///
/// - 签名存在且有效：允许。
/// - 签名存在但无效：拒绝（fail-closed，防止镜像改写）。
/// - 签名缺失：仅在开发占位公钥下兼容；注入真实公钥后拒绝（防止通过删签名绕过校验）。
pub fn index_signature_decision(
    body: &[u8],
    signature: Option<&str>,
    public_key: &[u8],
) -> Result<(), String> {
    match signature.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => verify_ed25519_signature(body, value.as_bytes(), public_key),
        None if public_key == HARNESS_INDEX_PUBLIC_KEY_PLACEHOLDER => {
            log::warn!("Harness 版本索引未附带签名，仅依赖 HTTPS + SHA256 摘要校验");
            Ok(())
        }
        None => Err("版本索引缺少签名：已配置真实验签公钥，拒绝未签名索引".into()),
    }
}

pub fn select_asset<'a>(
    index: &'a HarnessVersionIndex,
    version: &str,
    platform: &str,
) -> Result<&'a HarnessPlatformAsset, String> {
    index.validate()?;
    index.asset_for(version, platform)
}

pub fn current_platform_key() -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("darwin-arm64"),
        ("macos", "x86_64") => Ok("darwin-x64"),
        ("windows", "x86_64") => Ok("windows-x64"),
        ("windows", "aarch64") => Ok("windows-arm64"),
        (os, arch) => Err(format!("当前平台暂不支持 Harness 自动安装：{os}-{arch}")),
    }
}

fn validate_https_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return Err("下载地址不能为空或包含空白字符".into());
    }
    let url = reqwest::Url::parse(trimmed).map_err(|e| format!("下载地址无效：{e}"))?;
    if url.scheme() != "https" {
        return Err("下载地址必须使用 https://".into());
    }
    if url.host_str().is_none() {
        return Err("下载地址缺少主机名".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("下载地址不能包含用户名或密码".into());
    }
    Ok(trimmed.to_string())
}

fn normalize_relative_path(raw: &str) -> Result<String, String> {
    if raw.is_empty()
        || raw.contains('\0')
        || raw.contains('\\')
        || raw.starts_with('/')
        || raw.chars().any(char::is_control)
    {
        return Err(format!("非法路径：{raw}"));
    }
    let parts: Vec<&str> = raw.split('/').collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return Err(format!("路径不能包含空段、. 或 ..：{raw}"));
    }
    if parts[0].as_bytes().get(1) == Some(&b':') {
        return Err(format!("路径不能包含盘符：{raw}"));
    }
    Ok(parts.join("/"))
}

fn build_http_client(
    proxy: Option<&str>,
    total_timeout: Duration,
) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(DOWNLOAD_CONNECT_TIMEOUT)
        .timeout(total_timeout)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.url().scheme() == "https" {
                attempt.follow()
            } else {
                attempt.error("redirect to non-https URL rejected")
            }
        }));
    if let Some(proxy) = proxy.map(str::trim).filter(|value| !value.is_empty()) {
        let proxy =
            reqwest::Proxy::all(proxy).map_err(|e| format!("代理地址无效（{proxy}）：{e}"))?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|e| format!("HTTP 客户端初始化失败：{e}"))
}

pub async fn fetch_version_index(
    url: &str,
    proxy: Option<&str>,
    mirror: Option<&str>,
    timeout: Duration,
) -> Result<HarnessVersionIndex, String> {
    let url = validate_https_url(url)?;
    let fetch_url = apply_mirror_url(&url, mirror)?;
    let client = build_http_client(proxy, timeout)?;
    let mut response = client
        .get(&fetch_url)
        .send()
        .await
        .map_err(|e| format!("获取 Harness 版本索引失败：{e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "获取 Harness 版本索引失败（HTTP {}）",
            response.status()
        ));
    }
    if response
        .content_length()
        .map(|len| len as usize > MAX_VERSION_INDEX_BYTES)
        .unwrap_or(false)
    {
        return Err("Harness 版本索引超过 2 MiB 限制".into());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("读取 Harness 版本索引失败：{e}"))?
    {
        if body.len().saturating_add(chunk.len()) > MAX_VERSION_INDEX_BYTES {
            return Err("Harness 版本索引超过 2 MiB 限制".into());
        }
        body.extend_from_slice(&chunk);
    }

    let signature_url = apply_mirror_url(&format!("{url}.sig"), mirror)?;
    let signature = match client.get(&signature_url).send().await {
        Ok(response) if response.status().is_success() => {
            let bytes = response
                .bytes()
                .await
                .map_err(|e| format!("读取 Harness 版本索引签名失败：{e}"))?;
            let text = String::from_utf8(bytes.to_vec())
                .map_err(|e| format!("版本索引签名不是 UTF-8 文本：{e}"))?;
            Some(text)
        }
        Ok(response) => {
            log::warn!(
                "Harness 版本索引签名不可用（HTTP {}），仅依赖 HTTPS + SHA256 摘要校验",
                response.status()
            );
            None
        }
        Err(error) => {
            log::warn!("获取 Harness 版本索引签名失败（{error}），仅依赖 HTTPS + SHA256 摘要校验");
            None
        }
    };
    let public_key = harness_index_public_key()?;
    index_signature_decision(&body, signature.as_deref(), &public_key)?;

    parse_version_index(&body)
}

pub async fn install_harness_from_asset(
    install_root: &Path,
    harness_id: &str,
    version: &str,
    asset: &HarnessPlatformAsset,
    proxy: Option<&str>,
    cancel: watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    install_harness_from_asset_with_progress(
        install_root,
        harness_id,
        version,
        asset,
        proxy,
        cancel,
        None,
    )
    .await
}

pub async fn install_harness_from_asset_with_progress(
    install_root: &Path,
    harness_id: &str,
    version: &str,
    asset: &HarnessPlatformAsset,
    proxy: Option<&str>,
    cancel: watch::Receiver<bool>,
    progress: Option<mpsc::UnboundedSender<InstallProgress>>,
) -> Result<PathBuf, String> {
    install_harness_from_asset_with_options(
        install_root,
        harness_id,
        version,
        asset,
        proxy,
        None,
        cancel,
        progress,
    )
    .await
}

pub async fn install_harness_from_asset_with_options(
    install_root: &Path,
    harness_id: &str,
    version: &str,
    asset: &HarnessPlatformAsset,
    proxy: Option<&str>,
    mirror: Option<&str>,
    cancel: watch::Receiver<bool>,
    progress: Option<mpsc::UnboundedSender<InstallProgress>>,
) -> Result<PathBuf, String> {
    let url = apply_mirror_url(&asset.url, mirror)?;
    install_harness_from_asset_impl(
        install_root,
        harness_id,
        version,
        asset,
        proxy,
        cancel,
        progress,
        Some(&url),
    )
    .await
}

async fn install_harness_from_asset_impl(
    install_root: &Path,
    harness_id: &str,
    version: &str,
    asset: &HarnessPlatformAsset,
    proxy: Option<&str>,
    cancel: watch::Receiver<bool>,
    progress: Option<mpsc::UnboundedSender<InstallProgress>>,
    url_override: Option<&str>,
) -> Result<PathBuf, String> {
    if !install_root.is_absolute() {
        return Err("Harness 安装目录必须是绝对路径".into());
    }
    validate_plugin_id(harness_id)?;
    SemVer::parse(version).map_err(|e| format!("版本号无效：{e}"))?;
    asset.validate()?;

    let target_bin = target_binary_path(install_root, harness_id, version, asset)?;
    if installed_binary_is_valid(&target_bin) {
        return Ok(target_bin);
    }

    let temp_root = install_root
        .join(".tmp")
        .join(format!("{harness_id}-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&temp_root).map_err(|e| format!("创建 Harness 临时目录失败：{e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&temp_root, fs::Permissions::from_mode(0o700));
    }
    let archive_path = temp_root.join("download.zip");

    let download_result = download_asset_file(
        url_override.unwrap_or(&asset.url),
        asset.size,
        &archive_path,
        proxy,
        cancel,
        progress.clone(),
    )
    .await;
    if let Err(error) = download_result {
        let _ = fs::remove_dir_all(&temp_root);
        return Err(error);
    }

    let install_root_owned = install_root.to_path_buf();
    let harness_id_owned = harness_id.to_string();
    let version_owned = version.to_string();
    let asset_owned = asset.clone();
    let archive_owned = archive_path.clone();
    let work_dir = temp_root.clone();
    let finalize_progress = progress.clone();
    let install_result = tokio::task::spawn_blocking(move || {
        finalize_installed_archive_with_progress(
            &install_root_owned,
            &harness_id_owned,
            &version_owned,
            &asset_owned,
            &archive_owned,
            &work_dir,
            finalize_progress.as_ref(),
        )
    })
    .await
    .map_err(|e| format!("Harness 安装任务异常退出：{e}"));
    let _ = fs::remove_dir_all(&temp_root);
    let path = install_result??;
    if let Some(progress) = progress {
        send_progress(
            &Some(progress),
            InstallProgress {
                stage: InstallProgressStage::Done,
                downloaded: asset.size,
                total: asset.size,
            },
        );
    }
    Ok(path)
}

async fn download_asset_file(
    url: &str,
    expected_size: u64,
    destination: &Path,
    proxy: Option<&str>,
    mut cancel: watch::Receiver<bool>,
    progress: Option<mpsc::UnboundedSender<InstallProgress>>,
) -> Result<(), String> {
    let client = build_http_client(proxy, DOWNLOAD_TOTAL_TIMEOUT)?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("下载 Harness 失败：{e}"))?;
    if !response.status().is_success() {
        return Err(format!("下载 Harness 失败（HTTP {}）", response.status()));
    }
    if response
        .content_length()
        .map(|len| len > expected_size)
        .unwrap_or(false)
    {
        return Err("下载内容超过版本索引声明的文件大小".into());
    }

    let mut file = tokio::fs::File::create(destination)
        .await
        .map_err(|e| format!("创建下载文件失败：{e}"))?;
    let mut received = 0u64;
    loop {
        if *cancel.borrow() {
            drop(file);
            let _ = tokio::fs::remove_file(destination).await;
            return Err("Harness 下载已取消".into());
        }
        let next = tokio::select! {
            _ = wait_for_cancel(&mut cancel) => {
                drop(file);
                let _ = tokio::fs::remove_file(destination).await;
                return Err("Harness 下载已取消".into());
            }
            chunk = response.chunk() => chunk,
        };
        match next {
            Ok(Some(chunk)) => {
                let next_size = received.saturating_add(chunk.len() as u64);
                if next_size > expected_size {
                    drop(file);
                    let _ = tokio::fs::remove_file(destination).await;
                    return Err("下载内容超过版本索引声明的文件大小".into());
                }
                file.write_all(&chunk)
                    .await
                    .map_err(|e| format!("写入下载文件失败：{e}"))?;
                received = next_size;
                send_progress(
                    &progress,
                    InstallProgress {
                        stage: InstallProgressStage::Downloading,
                        downloaded: received,
                        total: expected_size,
                    },
                );
            }
            Ok(None) => break,
            Err(error) => {
                drop(file);
                let _ = tokio::fs::remove_file(destination).await;
                return Err(format!("下载 Harness 中断：{error}"));
            }
        }
    }
    file.flush()
        .await
        .map_err(|e| format!("刷新下载文件失败：{e}"))?;
    drop(file);
    if received != expected_size {
        let _ = fs::remove_file(destination);
        return Err(format!(
            "Harness 下载大小不匹配（期望 {expected_size}，实际 {received}）"
        ));
    }
    Ok(())
}

fn send_progress(
    progress: &Option<mpsc::UnboundedSender<InstallProgress>>,
    event: InstallProgress,
) {
    if let Some(sender) = progress {
        let _ = sender.send(event);
    }
}

async fn wait_for_cancel(cancel: &mut watch::Receiver<bool>) {
    if *cancel.borrow() {
        return;
    }
    loop {
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        if *cancel.borrow() {
            return;
        }
    }
}

fn target_binary_path(
    install_root: &Path,
    harness_id: &str,
    version: &str,
    asset: &HarnessPlatformAsset,
) -> Result<PathBuf, String> {
    let binary = asset.binary_file()?;
    let file_name = Path::new(binary)
        .file_name()
        .ok_or_else(|| format!("binary 文件名无效：{binary}"))?;
    Ok(install_root
        .join(harness_id)
        .join(version)
        .join("bin")
        .join(file_name))
}

fn installed_binary_is_valid(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    true
}

#[cfg(test)]
fn finalize_installed_archive(
    install_root: &Path,
    harness_id: &str,
    version: &str,
    asset: &HarnessPlatformAsset,
    archive_path: &Path,
    work_dir: &Path,
) -> Result<PathBuf, String> {
    finalize_installed_archive_with_progress(
        install_root,
        harness_id,
        version,
        asset,
        archive_path,
        work_dir,
        None,
    )
}

fn finalize_installed_archive_with_progress(
    install_root: &Path,
    harness_id: &str,
    version: &str,
    asset: &HarnessPlatformAsset,
    archive_path: &Path,
    work_dir: &Path,
    progress: Option<&mpsc::UnboundedSender<InstallProgress>>,
) -> Result<PathBuf, String> {
    if !install_root.is_absolute() {
        return Err("Harness 安装目录必须是绝对路径".into());
    }
    validate_plugin_id(harness_id)?;
    SemVer::parse(version).map_err(|e| format!("版本号无效：{e}"))?;
    asset.validate()?;
    let metadata = fs::metadata(archive_path).map_err(|e| format!("读取下载文件信息失败：{e}"))?;
    if metadata.len() != asset.size {
        return Err(format!(
            "Harness 下载大小不匹配（期望 {}，实际 {}）",
            asset.size,
            metadata.len()
        ));
    }
    if let Some(progress) = progress {
        let _ = progress.send(InstallProgress {
            stage: InstallProgressStage::Verifying,
            downloaded: asset.size,
            total: asset.size,
        });
    }
    let expected_hex = parse_sha256_hex(&asset.sha256)?;
    let actual_hex = sha256_file_hex(archive_path)?;
    if actual_hex != expected_hex {
        return Err(format!(
            "Harness 摘要校验失败（期望 {expected_hex}，实际 {actual_hex}）"
        ));
    }

    if let Some(progress) = progress {
        let _ = progress.send(InstallProgress {
            stage: InstallProgressStage::Extracting,
            downloaded: asset.size,
            total: asset.size,
        });
    }
    let file_names = inspect_zip_archive(archive_path, asset)?;
    let extract_dir = work_dir.join("extract");
    fs::create_dir_all(&extract_dir).map_err(|e| format!("创建解压目录失败：{e}"))?;
    extract_zip(archive_path, &extract_dir)?;
    validate_extracted_tree(&extract_dir, &file_names)?;

    let binary = asset.binary_file()?;
    let binary_source = extract_dir.join(binary);
    if !binary_source.is_file() {
        return Err(format!("压缩包缺少白名单二进制：{binary}"));
    }
    let binary_name = binary_source
        .file_name()
        .ok_or_else(|| format!("binary 文件名无效：{binary}"))?;

    let stage_version_dir = work_dir.join("stage-version");
    let stage_bin_dir = stage_version_dir.join("bin");
    fs::create_dir_all(&stage_bin_dir).map_err(|e| format!("创建安装暂存目录失败：{e}"))?;
    let staged_binary = stage_bin_dir.join(binary_name);
    if fs::rename(&binary_source, &staged_binary).is_err() {
        fs::copy(&binary_source, &staged_binary)
            .map_err(|e| format!("复制 Harness 二进制失败：{e}"))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged_binary, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("设置 Harness 可执行权限失败：{e}"))?;
    }

    let harness_dir = install_root.join(harness_id);
    fs::create_dir_all(&harness_dir).map_err(|e| format!("创建 Harness 安装目录失败：{e}"))?;
    let target_dir = harness_dir.join(version);
    let target_bin = target_dir.join("bin").join(binary_name);
    if target_dir.exists() {
        if installed_binary_is_valid(&target_bin) {
            return Ok(target_bin);
        }
        fs::remove_dir_all(&target_dir).map_err(|e| format!("清理不完整 Harness 版本失败：{e}"))?;
    }
    fs::rename(&stage_version_dir, &target_dir)
        .map_err(|e| format!("原子安装 Harness 版本失败：{e}"))?;
    Ok(target_bin)
}

pub(crate) fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("打开下载文件失败：{e}"))?;
    let mut context = DigestContext::new(&SHA256);
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|e| format!("读取下载文件失败：{e}"))?;
        if count == 0 {
            break;
        }
        context.update(&buffer[..count]);
    }
    let digest = context.finish();
    Ok(digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn inspect_zip_archive(
    archive_path: &Path,
    asset: &HarnessPlatformAsset,
) -> Result<BTreeSet<String>, String> {
    let allowed: BTreeSet<String> = asset
        .files
        .iter()
        .map(|file| normalize_relative_path(file))
        .collect::<Result<_, _>>()?;
    inspect_zip_entries(archive_path, Some(&allowed))
}

/// 检查插件包 ZIP 的结构安全（拒绝路径穿越、符号链接、加密、重复项等），返回文件清单。
pub fn inspect_plugin_zip_archive(archive_path: &Path) -> Result<BTreeSet<String>, String> {
    inspect_zip_entries(archive_path, None)
}

fn inspect_zip_entries(
    archive_path: &Path,
    allowed: Option<&BTreeSet<String>>,
) -> Result<BTreeSet<String>, String> {
    let mut file = File::open(archive_path).map_err(|e| format!("打开 ZIP 失败：{e}"))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("读取 ZIP 信息失败：{e}"))?
        .len();
    if file_len < 22 {
        return Err("ZIP 文件过短".into());
    }
    let tail_len = file_len.min(22 + 65_535) as usize;
    file.seek(SeekFrom::End(-(tail_len as i64)))
        .map_err(|e| format!("定位 ZIP 目录失败：{e}"))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)
        .map_err(|e| format!("读取 ZIP 目录失败：{e}"))?;
    let eocd_rel = (0..=tail.len().saturating_sub(22))
        .rev()
        .find(|offset| {
            le32(&tail, *offset) == Some(0x0605_4b50)
                && le16(&tail, *offset + 20)
                    .map(|comment| offset + 22 + comment as usize == tail.len())
                    .unwrap_or(false)
        })
        .ok_or_else(|| "ZIP 缺少有效的 End of Central Directory".to_string())?;
    let eocd = &tail[eocd_rel..];
    let disk = le16(eocd, 4).ok_or("ZIP EOCD 截断")?;
    let cd_disk = le16(eocd, 6).ok_or("ZIP EOCD 截断")?;
    let entries_disk = le16(eocd, 8).ok_or("ZIP EOCD 截断")?;
    let entries_total = le16(eocd, 10).ok_or("ZIP EOCD 截断")?;
    let cd_size = le32(eocd, 12).ok_or("ZIP EOCD 截断")?;
    let cd_offset = le32(eocd, 16).ok_or("ZIP EOCD 截断")?;
    if disk != 0 || cd_disk != 0 || entries_disk != entries_total {
        return Err("不支持多磁盘 ZIP".into());
    }
    if entries_total == u16::MAX || cd_size == u32::MAX || cd_offset == u32::MAX {
        return Err("不支持 ZIP64 归档".into());
    }
    if entries_total == 0 || entries_total as usize > MAX_ZIP_ENTRIES {
        return Err(format!("ZIP 条目数量无效：{entries_total}"));
    }
    if cd_size == 0 || cd_size as u64 > MAX_CENTRAL_DIRECTORY_BYTES {
        return Err("ZIP 中央目录大小无效或过大".into());
    }
    let eocd_abs = file_len - tail_len as u64 + eocd_rel as u64;
    if cd_offset as u64 + cd_size as u64 > eocd_abs {
        return Err("ZIP 中央目录越界".into());
    }
    file.seek(SeekFrom::Start(cd_offset as u64))
        .map_err(|e| format!("定位 ZIP 中央目录失败：{e}"))?;
    let mut cd = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd)
        .map_err(|e| format!("读取 ZIP 中央目录失败：{e}"))?;

    let mut files = BTreeSet::new();
    let mut directories = BTreeSet::new();
    let mut all_entries = BTreeSet::new();
    let mut local_entries: Vec<(String, bool, u32, u16, u32)> = Vec::new();
    let mut total_uncompressed = 0u64;
    let mut cursor = 0usize;

    for _ in 0..entries_total {
        if cursor + 46 > cd.len() || le32(&cd, cursor) != Some(0x0201_4b50) {
            return Err("ZIP 中央目录条目损坏".into());
        }
        let flags = le16(&cd, cursor + 8).ok_or("ZIP 条目截断")?;
        let method = le16(&cd, cursor + 10).ok_or("ZIP 条目截断")?;
        let compressed_size = le32(&cd, cursor + 20).ok_or("ZIP 条目截断")?;
        let uncompressed_size = le32(&cd, cursor + 24).ok_or("ZIP 条目截断")?;
        let name_len = le16(&cd, cursor + 28).ok_or("ZIP 条目截断")? as usize;
        let extra_len = le16(&cd, cursor + 30).ok_or("ZIP 条目截断")? as usize;
        let comment_len = le16(&cd, cursor + 32).ok_or("ZIP 条目截断")? as usize;
        let disk_start = le16(&cd, cursor + 34).ok_or("ZIP 条目截断")?;
        let external_attr = le32(&cd, cursor + 38).ok_or("ZIP 条目截断")?;
        let local_offset = le32(&cd, cursor + 42).ok_or("ZIP 条目截断")?;
        let fixed_end = cursor + 46;
        let name_end = fixed_end.checked_add(name_len).ok_or("ZIP 条目长度溢出")?;
        let extra_end = name_end.checked_add(extra_len).ok_or("ZIP 条目长度溢出")?;
        let entry_end = extra_end
            .checked_add(comment_len)
            .ok_or("ZIP 条目长度溢出")?;
        if entry_end > cd.len() {
            return Err("ZIP 条目越界".into());
        }
        if disk_start != 0 {
            return Err("不支持跨磁盘 ZIP 条目".into());
        }
        if flags & 0x0001 != 0 || flags & 0x0040 != 0 || flags & 0x2000 != 0 {
            return Err("不支持加密 ZIP".into());
        }
        if method != 0 && method != 8 {
            return Err(format!("不支持 ZIP 压缩方法 {method}"));
        }
        if compressed_size == u32::MAX || uncompressed_size == u32::MAX || local_offset == u32::MAX
        {
            return Err("不支持 ZIP64 条目".into());
        }
        if local_offset as u64 + 30 > file_len {
            return Err("ZIP 本地文件头偏移越界".into());
        }
        reject_zip64_extra(&cd[name_end..extra_end])?;
        let raw_name = decode_zip_name(&cd[fixed_end..name_end], flags & 0x0800 != 0)?;
        let is_directory = raw_name.ends_with('/');
        let normalized = normalize_relative_path(raw_name.strip_suffix('/').unwrap_or(raw_name))?;
        if is_directory {
            if raw_name != format!("{normalized}/") {
                return Err(format!("ZIP 目录条目路径未规范化：{raw_name}"));
            }
        } else if normalized != raw_name {
            return Err(format!("ZIP 条目路径未规范化：{raw_name}"));
        }
        let unix_type = (external_attr >> 16) & 0o170000;
        if unix_type == 0o120000 {
            return Err(format!("ZIP 包含符号链接：{normalized}"));
        }
        if unix_type != 0 && unix_type != 0o100000 && unix_type != 0o040000 {
            return Err(format!("ZIP 包含不支持的文件类型：{normalized}"));
        }
        if is_directory && unix_type == 0o100000 {
            return Err(format!("ZIP 目录条目类型冲突：{normalized}"));
        }
        if !is_directory && unix_type == 0o040000 {
            return Err(format!("ZIP 文件条目类型冲突：{normalized}"));
        }
        if !all_entries.insert(normalized.clone()) {
            return Err(format!("ZIP 包含重复路径：{normalized}"));
        }
        total_uncompressed = total_uncompressed
            .checked_add(uncompressed_size as u64)
            .ok_or("ZIP 解压大小溢出")?;
        if total_uncompressed > MAX_EXTRACTED_BYTES {
            return Err("ZIP 解压后大小超过限制".into());
        }
        if is_directory {
            if let Some(allowed) = allowed {
                if !allowed
                    .iter()
                    .any(|file| file.starts_with(&format!("{normalized}/")))
                {
                    return Err(format!("ZIP 包含白名单之外的目录：{normalized}"));
                }
            }
            directories.insert(normalized.clone());
        } else {
            if let Some(allowed) = allowed {
                if !allowed.contains(&normalized) {
                    return Err(format!("ZIP 包含白名单之外的文件：{normalized}"));
                }
            }
            files.insert(normalized.clone());
        }
        local_entries.push((
            normalized,
            is_directory,
            local_offset,
            method,
            compressed_size,
        ));
        cursor = entry_end;
    }
    if cursor != cd.len() {
        return Err("ZIP 中央目录包含未解析的尾部数据".into());
    }
    if let Some(allowed) = allowed {
        if &files != allowed {
            return Err("ZIP 缺少版本索引声明的白名单文件".into());
        }
    }
    for file in &files {
        if directories
            .iter()
            .chain(files.iter())
            .any(|other| other != file && file.starts_with(&format!("{other}/")))
        {
            return Err(format!("ZIP 文件路径存在父子冲突：{file}"));
        }
    }
    for (normalized, is_directory, local_offset, central_method, compressed_size) in local_entries {
        file.seek(SeekFrom::Start(local_offset as u64))
            .map_err(|e| format!("定位 ZIP 本地文件头失败：{e}"))?;
        let mut header = [0u8; 30];
        file.read_exact(&mut header)
            .map_err(|e| format!("读取 ZIP 本地文件头失败：{e}"))?;
        if le32(&header, 0) != Some(0x0403_4b50) {
            return Err("ZIP 本地文件头签名损坏".into());
        }
        let local_flags = le16(&header, 6).ok_or("ZIP 本地文件头截断")?;
        let local_method = le16(&header, 8).ok_or("ZIP 本地文件头截断")?;
        if local_flags & 0x0001 != 0 || local_flags & 0x0040 != 0 || local_flags & 0x2000 != 0 {
            return Err("不支持加密 ZIP".into());
        }
        if local_method != central_method {
            return Err("ZIP 本地文件头与中央目录压缩方法不一致".into());
        }
        let name_len = le16(&header, 26).ok_or("ZIP 本地文件头截断")? as usize;
        let extra_len = le16(&header, 28).ok_or("ZIP 本地文件头截断")? as usize;
        let body_end =
            local_offset as u64 + 30 + name_len as u64 + extra_len as u64 + compressed_size as u64;
        if body_end > file_len {
            return Err("ZIP 本地文件数据越界".into());
        }
        let mut variable = vec![0u8; name_len + extra_len];
        file.read_exact(&mut variable)
            .map_err(|e| format!("读取 ZIP 本地文件名失败：{e}"))?;
        reject_zip64_extra(&variable[name_len..])?;
        let raw_name = decode_zip_name(&variable[..name_len], local_flags & 0x0800 != 0)?;
        let expected_name = if is_directory {
            format!("{normalized}/")
        } else {
            normalized.clone()
        };
        if raw_name != expected_name {
            return Err(format!("ZIP 本地文件名与中央目录不一致：{raw_name}"));
        }
    }
    Ok(files)
}

fn reject_zip64_extra(extra: &[u8]) -> Result<(), String> {
    let mut cursor = 0usize;
    while cursor < extra.len() {
        if cursor + 4 > extra.len() {
            return Err("ZIP extra 字段损坏".into());
        }
        let id = le16(extra, cursor).ok_or("ZIP extra 截断")?;
        let size = le16(extra, cursor + 2).ok_or("ZIP extra 截断")? as usize;
        let next = cursor.checked_add(4 + size).ok_or("ZIP extra 长度溢出")?;
        if next > extra.len() {
            return Err("ZIP extra 字段越界".into());
        }
        if id == 0x0001 {
            return Err("不支持 ZIP64 extra 字段".into());
        }
        cursor = next;
    }
    Ok(())
}

fn decode_zip_name(bytes: &[u8], utf8: bool) -> Result<&str, String> {
    if utf8 {
        std::str::from_utf8(bytes).map_err(|_| "ZIP 文件名不是合法 UTF-8".to_string())
    } else {
        if bytes.iter().any(|byte| *byte >= 0x80) {
            return Err("ZIP 非 ASCII 文件名缺少 UTF-8 标记".into());
        }
        std::str::from_utf8(bytes).map_err(|_| "ZIP 文件名不是合法 ASCII".to_string())
    }
}

fn le16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn le32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

pub(crate) fn extract_zip(archive_path: &Path, dest: &Path) -> Result<(), String> {
    let tar_result = Command::new("tar")
        .arg("-xf")
        .arg(archive_path)
        .arg("-C")
        .arg(dest)
        .stdin(Stdio::null())
        .output();
    let tar_error = match tar_result {
        Ok(output) if output.status.success() => return Ok(()),
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            format!(
                "解压 ZIP 失败：{}",
                stderr.chars().take(500).collect::<String>()
            )
        }
        Err(error) => format!("无法启动 tar 解压：{error}"),
    };
    #[cfg(not(windows))]
    {
        let _ = fs::remove_dir_all(dest);
        fs::create_dir_all(dest).map_err(|e| format!("重建解压目录失败：{e}"))?;
        let unzip = Command::new("unzip")
            .arg("-qq")
            .arg("-o")
            .arg(archive_path)
            .arg("-d")
            .arg(dest)
            .stdin(Stdio::null())
            .output();
        return match unzip {
            Ok(output) if output.status.success() => Ok(()),
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                Err(format!(
                    "{tar_error}；unzip 失败：{}",
                    stderr.chars().take(500).collect::<String>()
                ))
            }
            Err(error) => Err(format!("{tar_error}；无法启动 unzip：{error}")),
        };
    }
    #[cfg(windows)]
    {
        Err(tar_error)
    }
}

pub(crate) fn validate_extracted_tree(root: &Path, expected: &BTreeSet<String>) -> Result<(), String> {
    let root_canonical = root
        .canonicalize()
        .map_err(|e| format!("解析解压目录失败：{e}"))?;
    let mut stack = vec![root.to_path_buf()];
    let mut files = BTreeSet::new();
    let mut total_size = 0u64;
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory).map_err(|e| format!("读取解压目录失败：{e}"))?
        {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let metadata =
                fs::symlink_metadata(&path).map_err(|e| format!("读取解压条目失败：{e}"))?;
            if metadata.file_type().is_symlink() {
                return Err(format!("解压结果包含符号链接：{}", path.display()));
            }
            let canonical = path
                .canonicalize()
                .map_err(|e| format!("解析解压条目失败：{e}"))?;
            if !canonical.starts_with(&root_canonical) {
                return Err(format!("解压条目逃逸目标目录：{}", path.display()));
            }
            if metadata.is_dir() {
                stack.push(path);
                continue;
            }
            if !metadata.is_file() {
                return Err(format!("解压结果包含不支持的文件类型：{}", path.display()));
            }
            total_size = total_size
                .checked_add(metadata.len())
                .ok_or("解压结果大小溢出")?;
            if total_size > MAX_EXTRACTED_BYTES {
                return Err("解压结果大小超过限制".into());
            }
            let relative = path
                .strip_prefix(root)
                .map_err(|_| format!("解压路径越界：{}", path.display()))?;
            let relative = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            if !files.insert(relative) {
                return Err("解压结果包含重复路径".into());
            }
        }
    }
    if &files != expected {
        return Err("解压结果与白名单文件集合不一致".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn temp_root(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "termix-installer-{label}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn asset_for(files: &[&str], binary: Option<&str>, data: &[u8]) -> HarnessPlatformAsset {
        let mut context = DigestContext::new(&SHA256);
        context.update(data);
        let digest = context.finish();
        HarnessPlatformAsset {
            url: "https://example.com/opencode.zip".into(),
            sha256: format!("sha256:{}", hex(digest.as_ref())),
            size: data.len() as u64,
            archive: "zip".into(),
            binary: binary.map(str::to_string),
            files: files.iter().map(|file| file.to_string()).collect(),
        }
    }

    fn asset_for_archive(
        files: &[&str],
        binary: Option<&str>,
        archive: &[u8],
    ) -> HarnessPlatformAsset {
        asset_for(files, binary, archive)
    }

    fn valid_index() -> HarnessVersionIndex {
        HarnessVersionIndex {
            harness: "opencode".into(),
            versions: vec![HarnessVersionEntry {
                version: "2.6.0".into(),
                platforms: BTreeMap::from([(
                    "darwin-arm64".into(),
                    HarnessPlatformAsset {
                        url: "https://github.com/anomalyco/opencode/releases/download/v2.6.0/opencode-darwin-arm64.zip".into(),
                        sha256: "sha256:e77676b026cac06f8a9866ba9dbc60faaf6146320113cffb173e966a2f4c2ea5".into(),
                        size: 111213907,
                        archive: "zip".into(),
                        binary: Some("opencode".into()),
                        files: vec!["opencode".into()],
                    },
                )]),
            }],
        }
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for byte in data {
            crc ^= *byte as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    struct ZipFixtureEntry<'a> {
        name: &'a str,
        data: &'a [u8],
        external_attr: u32,
        flags: u16,
        method: u16,
        compressed_size: Option<u32>,
        uncompressed_size: Option<u32>,
        extra: &'a [u8],
    }

    fn zip_entry<'a>(name: &'a str, data: &'a [u8]) -> ZipFixtureEntry<'a> {
        ZipFixtureEntry {
            name,
            data,
            external_attr: 0o100644 << 16,
            flags: 0,
            method: 0,
            compressed_size: None,
            uncompressed_size: None,
            extra: &[],
        }
    }

    fn build_zip(entries: &[ZipFixtureEntry<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for entry in entries {
            let local_offset = out.len() as u32;
            let name_bytes = entry.name.as_bytes();
            let crc = crc32(entry.data);
            let compressed = entry.compressed_size.unwrap_or(entry.data.len() as u32);
            let uncompressed = entry.uncompressed_size.unwrap_or(entry.data.len() as u32);
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&entry.flags.to_le_bytes());
            out.extend_from_slice(&entry.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&compressed.to_le_bytes());
            out.extend_from_slice(&uncompressed.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&(entry.extra.len() as u16).to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(entry.extra);
            out.extend_from_slice(entry.data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&0x0314u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&entry.flags.to_le_bytes());
            central.extend_from_slice(&entry.method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&compressed.to_le_bytes());
            central.extend_from_slice(&uncompressed.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&(entry.extra.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&entry.external_attr.to_le_bytes());
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
            central.extend_from_slice(entry.extra);
        }
        let central_offset = out.len() as u32;
        let central_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&central_size.to_le_bytes());
        out.extend_from_slice(&central_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    async fn serve_bytes(body: Vec<u8>, delay_before_body: Option<Duration>) -> String {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            loop {
                let count = stream.read(&mut buffer).await.unwrap();
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..count]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).await.unwrap();
            if let Some(delay) = delay_before_body {
                stream.write_all(&body[..body.len().min(8)]).await.unwrap();
                stream.flush().await.unwrap();
                tokio::time::sleep(delay).await;
                let _ = stream.write_all(&body[body.len().min(8)..]).await;
            } else {
                stream.write_all(&body).await.unwrap();
            }
            let _ = stream.shutdown().await;
        });
        format!("http://{}", address)
    }

    #[test]
    fn sha256_normalization_is_round_trip_safe() {
        let hex = "AB".repeat(32).to_ascii_lowercase();
        let prefixed = format!("sha256:{hex}");
        assert_eq!(normalize_sha256(&hex).unwrap(), prefixed);
        assert_eq!(normalize_sha256(&prefixed).unwrap(), prefixed);
        assert!(normalize_sha256("sha256:abc").is_err());
        assert!(normalize_sha256(&"z".repeat(64)).is_err());
    }

    #[test]
    fn mirror_url_prefix_is_normalized_and_validated() {
        let source = "https://github.com/anomalyco/opencode/releases/download/v2.6.0/opencode.zip";
        assert_eq!(apply_mirror_url(source, None).unwrap(), source);
        assert_eq!(
            apply_mirror_url(source, Some("https://gh-proxy.com")).unwrap(),
            format!("https://gh-proxy.com/{source}")
        );
        assert_eq!(
            apply_mirror_url(source, Some("https://gh-proxy.com/")).unwrap(),
            format!("https://gh-proxy.com/{source}")
        );
        assert!(apply_mirror_url(source, Some("ftp://mirror.example")).is_err());
        assert!(apply_mirror_url(source, Some("https://bad mirror/")).is_err());
    }

    #[test]
    fn version_index_parses_and_rejects_unsafe_assets() {
        let index = valid_index();
        index.validate().unwrap();
        let json = serde_json::to_vec(&index).unwrap();
        let parsed = parse_version_index(&json).unwrap();
        assert_eq!(parsed.harness, "opencode");
        assert_eq!(
            select_asset(&parsed, "2.6.0", "darwin-arm64")
                .unwrap()
                .binary
                .as_deref(),
            Some("opencode")
        );

        let mut http_index = valid_index();
        http_index.versions[0]
            .platforms
            .get_mut("darwin-arm64")
            .unwrap()
            .url = "http://example.com/opencode.zip".into();
        assert!(http_index.validate().is_err());

        let mut traversal = valid_index();
        traversal.versions[0]
            .platforms
            .get_mut("darwin-arm64")
            .unwrap()
            .files = vec!["../opencode".into()];
        assert!(traversal.validate().is_err());

        let mut duplicate = valid_index();
        duplicate.versions.push(duplicate.versions[0].clone());
        assert!(duplicate.validate().is_err());
        assert!(parse_version_index(b"{").is_err());
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        assert_eq!(current_platform_key().unwrap(), "darwin-arm64");
    }

    #[test]
    fn zip_parser_rejects_traversal_symlink_encryption_and_extra_files() {
        let root = temp_root("zip-reject");
        let safe_data = b"binary";
        let asset = asset_for(&["opencode"], Some("opencode"), safe_data);

        let cases: Vec<(&str, Vec<u8>, HarnessPlatformAsset)> = vec![
            (
                "traversal",
                build_zip(&[zip_entry("../evil", b"x")]),
                asset.clone(),
            ),
            (
                "symlink",
                build_zip(&[ZipFixtureEntry {
                    name: "opencode",
                    data: b"x",
                    external_attr: 0o120777 << 16,
                    flags: 0,
                    method: 0,
                    compressed_size: None,
                    uncompressed_size: None,
                    extra: &[],
                }]),
                asset.clone(),
            ),
            (
                "encrypted",
                build_zip(&[ZipFixtureEntry {
                    name: "opencode",
                    data: b"x",
                    external_attr: 0o100644 << 16,
                    flags: 1,
                    method: 0,
                    compressed_size: None,
                    uncompressed_size: None,
                    extra: &[],
                }]),
                asset.clone(),
            ),
            (
                "extra",
                build_zip(&[zip_entry("opencode", b"x"), zip_entry("notes.txt", b"x")]),
                asset.clone(),
            ),
            (
                "unknown-method",
                build_zip(&[ZipFixtureEntry {
                    name: "opencode",
                    data: b"x",
                    external_attr: 0o100644 << 16,
                    flags: 0,
                    method: 99,
                    compressed_size: None,
                    uncompressed_size: None,
                    extra: &[],
                }]),
                asset.clone(),
            ),
            (
                "zip64-extra",
                build_zip(&[ZipFixtureEntry {
                    name: "opencode",
                    data: b"x",
                    external_attr: 0o100644 << 16,
                    flags: 0,
                    method: 0,
                    compressed_size: None,
                    uncompressed_size: None,
                    extra: &[1, 0, 4, 0, 0, 0, 0, 0],
                }]),
                asset.clone(),
            ),
        ];
        for (name, bytes, asset) in cases {
            let path = root.join(format!("{name}.zip"));
            fs::write(&path, bytes).unwrap();
            assert!(
                inspect_zip_archive(&path, &asset).is_err(),
                "case {name} should be rejected"
            );
        }
        let malformed = root.join("malformed.zip");
        fs::write(&malformed, b"not a zip").unwrap();
        assert!(inspect_zip_archive(&malformed, &asset).is_err());

        let mut local_header_mismatch = build_zip(&[zip_entry("opencode", b"x")]);
        local_header_mismatch[30..38].copy_from_slice(b"../evilx");
        let local_mismatch = root.join("local-mismatch.zip");
        fs::write(&local_mismatch, local_header_mismatch).unwrap();
        assert!(inspect_zip_archive(&local_mismatch, &asset).is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn zip_parser_accepts_single_whitelisted_file() {
        let root = temp_root("zip-ok");
        let data = b"binary";
        let asset = asset_for(&["opencode"], Some("opencode"), data);
        let archive = root.join("ok.zip");
        fs::write(&archive, build_zip(&[zip_entry("opencode", b"binary")])).unwrap();
        let files = inspect_zip_archive(&archive, &asset).unwrap();
        assert_eq!(files, BTreeSet::from(["opencode".to_string()]));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn finalize_installs_atomically_and_is_idempotent() {
        let root = temp_root("安装 目录");
        let data = b"fake-opencode-binary";
        let zip_bytes = build_zip(&[zip_entry("opencode", data)]);
        let asset = asset_for_archive(&["opencode"], Some("opencode"), &zip_bytes);
        let work = root.join(".tmp/work");
        fs::create_dir_all(&work).unwrap();
        let archive = work.join("download.zip");
        fs::write(&archive, &zip_bytes).unwrap();

        let installed =
            finalize_installed_archive(&root, "opencode", "2.6.0", &asset, &archive, &work)
                .unwrap();
        assert_eq!(
            installed,
            root.join("opencode")
                .join("2.6.0")
                .join("bin")
                .join("opencode")
        );
        assert_eq!(fs::read(&installed).unwrap(), data);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(fs::metadata(&installed).unwrap().permissions().mode() & 0o111 != 0);
        }

        let second_work = root.join(".tmp/work-2");
        fs::create_dir_all(&second_work).unwrap();
        let second_archive = second_work.join("download.zip");
        fs::write(&second_archive, &zip_bytes).unwrap();
        let installed_again = finalize_installed_archive(
            &root,
            "opencode",
            "2.6.0",
            &asset,
            &second_archive,
            &second_work,
        )
        .unwrap();
        assert_eq!(installed_again, installed);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn finalize_rejects_size_and_digest_mismatch() {
        let root = temp_root("mismatch");
        let data = b"binary";
        let zip_bytes = build_zip(&[zip_entry("opencode", data)]);
        let mut wrong_size = asset_for_archive(&["opencode"], Some("opencode"), &zip_bytes);
        wrong_size.size += 1;
        let work = root.join(".tmp/work");
        fs::create_dir_all(&work).unwrap();
        let archive = work.join("download.zip");
        fs::write(&archive, &zip_bytes).unwrap();
        assert!(finalize_installed_archive(
            &root,
            "opencode",
            "2.6.0",
            &wrong_size,
            &archive,
            &root.join(".tmp/work"),
        )
        .is_err());

        let mut wrong_digest = asset_for_archive(&["opencode"], Some("opencode"), &zip_bytes);
        wrong_digest.sha256 = format!("sha256:{}", "0".repeat(64));
        assert!(finalize_installed_archive(
            &root,
            "opencode",
            "2.6.0",
            &wrong_digest,
            &archive,
            &root.join(".tmp/work"),
        )
        .is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn http_download_verifies_digest_size_and_cleans_temp() {
        let root = temp_root("download-ok");
        let data = b"fake-opencode-binary";
        let zip_bytes = build_zip(&[zip_entry("opencode", data)]);
        let asset = asset_for_archive(&["opencode"], Some("opencode"), &zip_bytes);
        let url = serve_bytes(zip_bytes.clone(), None).await;
        let (_tx, rx) = watch::channel(false);
        let installed = install_harness_from_asset_impl(
            &root,
            "opencode",
            "2.6.0",
            &asset,
            None,
            rx,
            None,
            Some(&url),
        )
        .await
        .unwrap();
        assert_eq!(fs::read(&installed).unwrap(), data);
        let temp = root.join(".tmp");
        assert_eq!(fs::read_dir(&temp).unwrap().count(), 0);

        let second = install_harness_from_asset_impl(
            &root,
            "opencode",
            "2.6.0",
            &asset,
            None,
            watch::channel(false).1,
            None,
            Some("http://127.0.0.1:1/unreachable"),
        )
        .await
        .unwrap();
        assert_eq!(second, installed);
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn http_size_overflow_removes_temp_directory() {
        let root = temp_root("download-overflow");
        let data = b"fake-opencode-binary";
        let zip_bytes = build_zip(&[zip_entry("opencode", data)]);
        let mut asset = asset_for_archive(&["opencode"], Some("opencode"), &zip_bytes);
        asset.size = 4;
        let url = serve_bytes(zip_bytes, None).await;
        let error = install_harness_from_asset_impl(
            &root,
            "opencode",
            "2.6.0",
            &asset,
            None,
            watch::channel(false).1,
            None,
            Some(&url),
        )
        .await
        .unwrap_err();
        assert!(error.contains("大小"));
        assert_eq!(fs::read_dir(root.join(".tmp")).unwrap().count(), 0);
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn http_digest_mismatch_removes_temp_directory() {
        let root = temp_root("download-digest");
        let data = b"fake-opencode-binary";
        let zip_bytes = build_zip(&[zip_entry("opencode", data)]);
        let mut asset = asset_for_archive(&["opencode"], Some("opencode"), &zip_bytes);
        asset.sha256 = format!("sha256:{}", "0".repeat(64));
        let url = serve_bytes(zip_bytes, None).await;
        let error = install_harness_from_asset_impl(
            &root,
            "opencode",
            "2.6.0",
            &asset,
            None,
            watch::channel(false).1,
            None,
            Some(&url),
        )
        .await
        .unwrap_err();
        assert!(error.contains("摘要"));
        assert_eq!(fs::read_dir(root.join(".tmp")).unwrap().count(), 0);
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn download_cancel_aborts_and_cleans_temp() {
        let root = temp_root("download-cancel");
        let data = b"fake-opencode-binary";
        let zip_bytes = build_zip(&[zip_entry("opencode", data)]);
        let asset = asset_for_archive(&["opencode"], Some("opencode"), &zip_bytes);
        let url = serve_bytes(zip_bytes, Some(Duration::from_secs(5))).await;
        let (tx, rx) = watch::channel(false);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_flag = cancelled.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            cancelled_flag.store(true, Ordering::SeqCst);
            let _ = tx.send(true);
        });
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            install_harness_from_asset_impl(
                &root,
                "opencode",
                "2.6.0",
                &asset,
                None,
                rx,
                None,
                Some(&url),
            ),
        )
        .await
        .expect("cancel should return promptly")
        .unwrap_err();
        assert!(cancelled.load(Ordering::SeqCst));
        assert!(result.contains("取消"));
        assert_eq!(fs::read_dir(root.join(".tmp")).unwrap().count(), 0);
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn version_index_fetch_rejects_non_https() {
        let error =
            fetch_version_index(
                "http://127.0.0.1/index.json",
                None,
                None,
                Duration::from_secs(1),
            )
                .await
                .unwrap_err();
        assert!(error.contains("https"));
    }

    fn test_keypair(seed_byte: u8) -> ring::signature::Ed25519KeyPair {
        let seed = [seed_byte; 32];
        ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).unwrap()
    }

    #[test]
    fn ed25519_signature_round_trip_and_tamper() {
        let keypair = test_keypair(0x42);
        let message = br#"{"harness":"opencode","versions":[]}"#;
        let signature = hex(keypair.sign(message).as_ref());
        let public_key = keypair.public_key().as_ref();

        verify_ed25519_signature(message, signature.as_bytes(), public_key).unwrap();

        let tampered = br#"{"harness":"opencode","versions":[1]}"#;
        assert!(
            verify_ed25519_signature(tampered, signature.as_bytes(), public_key).is_err(),
            "tampered message must fail verification"
        );
    }

    #[test]
    fn malformed_signatures_are_rejected() {
        let keypair = test_keypair(0x42);
        let public_key = keypair.public_key().as_ref();
        let message = b"message";
        let valid = hex(keypair.sign(message).as_ref());

        assert!(verify_ed25519_signature(message, b"not-hex", public_key).is_err());
        assert!(verify_ed25519_signature(message, b"abcd", public_key).is_err());
        let mut short = valid.clone();
        short.truncate(126);
        assert!(verify_ed25519_signature(message, short.as_bytes(), public_key).is_err());
        assert!(verify_ed25519_signature(message, valid.as_bytes(), &[0x01; 16]).is_err());
    }

    #[test]
    fn index_signature_decision_fails_closed_when_present_but_invalid() {
        let keypair = test_keypair(0x42);
        let body = br#"{"harness":"opencode","versions":[]}"#;
        let wrong_key = test_keypair(0x43);
        let signature = hex(wrong_key.sign(body).as_ref());

        assert!(
            index_signature_decision(body, Some(&signature), keypair.public_key().as_ref())
                .is_err(),
            "signature from wrong key must be rejected"
        );
    }

    #[test]
    fn index_signature_decision_allows_unsigned_index() {
        let body = br#"{"harness":"opencode","versions":[]}"#;
        assert!(index_signature_decision(body, None, &[0x01; 32]).is_ok());
        assert!(index_signature_decision(body, Some("   "), &[0x01; 32]).is_ok());
        let keypair = test_keypair(0x42);
        assert!(
            index_signature_decision(body, None, keypair.public_key().as_ref()).is_err(),
            "real public key must reject unsigned index"
        );
        assert!(
            index_signature_decision(body, Some("   "), keypair.public_key().as_ref()).is_err()
        );
    }
}

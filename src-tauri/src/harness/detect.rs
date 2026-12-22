use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const VERSION_OUTPUT_LIMIT: u64 = 64 * 1024;
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim().trim_start_matches(['v', 'V']);
        let token = trimmed
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(|c: char| matches!(c, ',' | ')' | '(' | ';'));
        let core = token.split(['-', '+']).next().unwrap_or("");
        if core.is_empty() {
            return Err(format!("无效版本号：{input}"));
        }
        let mut parts = core.split('.');
        let major = parse_version_part(parts.next().unwrap_or(""), input)?;
        let minor = match parts.next() {
            Some(value) => parse_version_part(value, input)?,
            None => 0,
        };
        let patch = match parts.next() {
            Some(value) => parse_version_part(value, input)?,
            None => 0,
        };
        if parts.next().is_some() {
            return Err(format!("无效版本号：{input}"));
        }
        Ok(Self {
            major,
            minor,
            patch,
        })
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

fn parse_version_part(value: &str, full: &str) -> Result<u64, String> {
    if value.is_empty() || !value.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("无效版本号：{full}"));
    }
    value
        .parse::<u64>()
        .map_err(|_| format!("版本号数字溢出：{full}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComparatorOp {
    GreaterOrEqual,
    Greater,
    LessOrEqual,
    Less,
    Equal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VersionComparator {
    op: ComparatorOp,
    version: SemVer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionRange {
    comparators: Vec<VersionComparator>,
}

impl VersionRange {
    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("版本范围不能为空".into());
        }
        if trimmed == "*" {
            return Ok(Self {
                comparators: Vec::new(),
            });
        }

        let mut comparators = Vec::new();
        for raw in trimmed.split(|c: char| c.is_whitespace() || c == ',') {
            let part = raw.trim();
            if part.is_empty() {
                continue;
            }
            let (op, rest) = if let Some(value) = part.strip_prefix(">=") {
                (ComparatorOp::GreaterOrEqual, value)
            } else if let Some(value) = part.strip_prefix("<=") {
                (ComparatorOp::LessOrEqual, value)
            } else if let Some(value) = part.strip_prefix("==") {
                (ComparatorOp::Equal, value)
            } else if let Some(value) = part.strip_prefix('>') {
                (ComparatorOp::Greater, value)
            } else if let Some(value) = part.strip_prefix('<') {
                (ComparatorOp::Less, value)
            } else if let Some(value) = part.strip_prefix('=') {
                (ComparatorOp::Equal, value)
            } else {
                (ComparatorOp::Equal, part)
            };
            let version =
                SemVer::parse(rest).map_err(|e| format!("版本范围项 {part} 无效：{e}"))?;
            comparators.push(VersionComparator { op, version });
        }
        if comparators.is_empty() {
            return Err("版本范围不能为空".into());
        }
        Ok(Self { comparators })
    }

    pub fn matches(&self, version: SemVer) -> bool {
        self.comparators
            .iter()
            .all(|comparator| match comparator.op {
                ComparatorOp::GreaterOrEqual => version >= comparator.version,
                ComparatorOp::Greater => version > comparator.version,
                ComparatorOp::LessOrEqual => version <= comparator.version,
                ComparatorOp::Less => version < comparator.version,
                ComparatorOp::Equal => version == comparator.version,
            })
    }
}

pub fn version_compatible(
    version: SemVer,
    min_version: Option<&str>,
    supported_range: Option<&str>,
) -> Result<bool, String> {
    if let Some(min) = min_version.filter(|value| !value.trim().is_empty()) {
        let min = SemVer::parse(min)?;
        if version < min {
            return Ok(false);
        }
    }
    if let Some(range) = supported_range.filter(|value| !value.trim().is_empty()) {
        let range = VersionRange::parse(range)?;
        if !range.matches(version) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// 版本范围写 `*` 表示不校验版本：即使读不到版本号也允许使用。
fn has_version_constraints(
    min_version: Option<&str>,
    supported_range: Option<&str>,
) -> bool {
    let range = supported_range.map(str::trim).unwrap_or("");
    if range == "*" {
        return false;
    }
    let has_min = min_version
        .map(str::trim)
        .map(|value| !value.is_empty())
        .unwrap_or(false);
    has_min || !range.is_empty()
}

pub fn extract_semver(text: &str) -> Option<SemVer> {
    for token in text.split_whitespace() {
        for piece in token.split(|c: char| matches!(c, '=' | ':' | ',' | '(' | ')' | ';')) {
            let piece = piece.trim_matches(|c: char| matches!(c, '"' | '\''));
            if piece.chars().any(|c| c.is_ascii_digit()) && piece.contains('.') {
                if let Ok(version) = SemVer::parse(piece) {
                    return Some(version);
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExecutableKind {
    Native,
    Script,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HarnessSource {
    Manual,
    Managed,
    Path,
    Common,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExecutableCandidate {
    pub path: PathBuf,
    pub source: HarnessSource,
    pub version: Option<String>,
    pub managed_version: Option<String>,
    pub compatible: bool,
    pub executable_kind: ExecutableKind,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DetectionOutcome {
    pub candidates: Vec<ExecutableCandidate>,
    pub chosen: Option<ExecutableCandidate>,
    pub reason: String,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct DetectionRequest {
    pub executable_name: String,
    pub manual_path: Option<PathBuf>,
    pub managed_dir: Option<PathBuf>,
    pub fixed_managed_version: Option<String>,
    pub last_used_version: Option<String>,
    pub min_version: Option<String>,
    pub supported_version_range: Option<String>,
    pub path_entries: Vec<PathBuf>,
    pub common_dirs: Vec<PathBuf>,
    pub pathext: Vec<String>,
    pub version_timeout: Duration,
}

impl DetectionRequest {
    pub fn new(executable_name: impl Into<String>) -> Self {
        let executable_name = executable_name.into();
        let path_entries = std::env::var_os("PATH")
            .map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|path| {
                let raw = path.to_string_lossy();
                let cleaned = raw.trim().trim_matches('"');
                (!cleaned.is_empty()).then(|| PathBuf::from(cleaned))
            })
            .collect();
        let pathext = std::env::var("PATHEXT")
            .unwrap_or_else(|_| DEFAULT_PATHEXT.to_string())
            .split(';')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .collect();
        Self {
            common_dirs: default_common_dirs(&executable_name),
            executable_name,
            manual_path: None,
            managed_dir: None,
            fixed_managed_version: None,
            last_used_version: None,
            min_version: None,
            supported_version_range: None,
            path_entries,
            pathext,
            version_timeout: VERSION_PROBE_TIMEOUT,
        }
    }

    pub fn with_manual_path(mut self, path: Option<PathBuf>) -> Self {
        self.manual_path = path;
        self
    }

    pub fn with_managed_dir(
        mut self,
        managed_dir: Option<PathBuf>,
        fixed_version: Option<String>,
        last_used_version: Option<String>,
    ) -> Self {
        self.managed_dir = managed_dir;
        self.fixed_managed_version = fixed_version;
        self.last_used_version = last_used_version;
        self
    }

    pub fn with_version_constraints(
        mut self,
        min_version: Option<String>,
        supported_version_range: Option<String>,
    ) -> Self {
        self.min_version = min_version;
        self.supported_version_range = supported_version_range;
        self
    }
}

fn default_common_dirs(executable_name: &str) -> Vec<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let app_data = std::env::var_os("APPDATA").map(PathBuf::from);
    let nvm_symlink = std::env::var_os("NVM_SYMLINK").map(PathBuf::from);
    build_common_dirs(
        executable_name,
        home.as_deref(),
        cfg!(windows),
        local_app_data.as_deref(),
        app_data.as_deref(),
        nvm_symlink.as_deref(),
    )
}

fn append_nvm_node_bins(home: &Path, dirs: &mut Vec<PathBuf>) {
    let versions_dir = home.join(".nvm").join("versions").join("node");
    let Ok(entries) = std::fs::read_dir(&versions_dir) else {
        return;
    };
    let mut bins: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path().join("bin"))
        .filter(|bin| bin.is_dir())
        .collect();
    bins.sort();
    bins.reverse();
    dirs.extend(bins);
}

fn build_common_dirs(
    executable_name: &str,
    home: Option<&Path>,
    windows: bool,
    local_app_data: Option<&Path>,
    app_data: Option<&Path>,
    nvm_symlink: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if windows {
        if let Some(local) = local_app_data {
            dirs.push(local.join("Programs"));
            dirs.push(local.join("Microsoft").join("WinGet").join("Links"));
            dirs.push(local.join("pnpm"));
        }
        if let Some(roaming) = app_data {
            dirs.push(roaming.join("npm"));
            dirs.push(roaming.join("nvm").join("current"));
        }
        if let Some(link) = nvm_symlink {
            dirs.push(link.to_path_buf());
        }
        if let Some(home) = home {
            dirs.push(home.join("scoop").join("shims"));
        }
    } else {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from(
            "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS",
        ));
        if let Some(home) = home {
            dirs.push(home.join(".volta").join("bin"));
            dirs.push(home.join(".asdf").join("shims"));
            dirs.push(
                home.join(".fnm")
                    .join("aliases")
                    .join("default")
                    .join("bin"),
            );
            dirs.push(home.join(".local").join("share").join("pnpm"));
            dirs.push(home.join("Library").join("pnpm"));
            dirs.push(home.join(".yarn").join("bin"));
            append_nvm_node_bins(home, &mut dirs);
        }
    }
    if let Some(home) = home {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".cargo").join("bin"));
        dirs.push(home.join(".npm-global").join("bin"));
        dirs.push(home.join(".bun").join("bin"));
        dirs.push(home.join("bin"));
        if !executable_name.is_empty() {
            dirs.push(home.join(format!(".{executable_name}")).join("bin"));
            dirs.push(home.join(format!(".{executable_name}")));
        }
    }
    let mut seen = HashSet::new();
    dirs.retain(|dir| seen.insert(path_key(dir, false)));
    dirs
}

#[derive(Debug, Clone)]
struct PathCandidate {
    path: PathBuf,
    source: HarnessSource,
    managed_version: Option<String>,
    kind: ExecutableKind,
    warning: Option<String>,
}

fn path_key(path: &Path, windows_rules: bool) -> String {
    let key = path.to_string_lossy().replace('\\', "/");
    if windows_rules || cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    }
}

pub fn classify_executable(path: &Path) -> ExecutableKind {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .as_deref()
    {
        Some("cmd") | Some("bat") => ExecutableKind::Script,
        _ => ExecutableKind::Native,
    }
}

fn is_executable_file(path: &Path) -> bool {
    is_executable_file_with_rules(path, false)
}

fn is_executable_file_with_rules(path: &Path, windows_rules: bool) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    if windows_rules {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub fn parse_windows_path_entries(raw: &str) -> Vec<PathBuf> {
    raw.split(';')
        .map(|entry| entry.trim().trim_matches('"'))
        .filter(|entry| !entry.is_empty())
        .map(PathBuf::from)
        .collect()
}

pub fn expand_windows_candidates(executable_name: &str, pathext: &str) -> Vec<String> {
    let name = executable_name.trim().trim_matches('"');
    if name.is_empty() {
        return Vec::new();
    }
    let extensions: Vec<String> = if pathext.trim().is_empty() {
        DEFAULT_PATHEXT.split(';').map(str::to_string).collect()
    } else {
        pathext
            .split(';')
            .map(|value| value.trim().trim_matches('"'))
            .filter(|value| !value.is_empty())
            .map(|value| {
                if value.starts_with('.') {
                    value.to_string()
                } else {
                    format!(".{value}")
                }
            })
            .collect()
    };

    let lower_name = name.to_ascii_lowercase();
    let has_known_extension = extensions.iter().any(|extension| {
        lower_name.len() > extension.len() && lower_name.ends_with(&extension.to_ascii_lowercase())
    });
    if has_known_extension {
        return vec![name.to_string()];
    }

    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    let mut push = |value: String| {
        let key = value.to_ascii_lowercase();
        if seen.insert(key) {
            candidates.push(value);
        }
    };
    push(name.to_string());
    for extension in extensions {
        push(format!("{name}{extension}"));
    }
    candidates
}

fn find_case_insensitive_in_dir(
    dir: &Path,
    file_name: &str,
    windows_rules: bool,
) -> Option<PathBuf> {
    let target = file_name.to_ascii_lowercase();
    let entries = std::fs::read_dir(dir).ok()?;
    let mut matches: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|item| item.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|value| value.to_str())
                .map(|value| value.to_ascii_lowercase() == target)
                .unwrap_or(false)
        })
        .collect();
    matches.sort();
    matches
        .into_iter()
        .find(|path| is_executable_file_with_rules(path, windows_rules))
}

fn find_in_dir_with_rules(
    dir: &Path,
    executable_name: &str,
    pathext: &str,
    windows_rules: bool,
) -> Option<PathBuf> {
    if windows_rules {
        for candidate in expand_windows_candidates(executable_name, pathext) {
            if let Some(path) = find_case_insensitive_in_dir(dir, &candidate, windows_rules) {
                return Some(path);
            }
        }
        None
    } else {
        let path = dir.join(executable_name.trim().trim_matches('"'));
        is_executable_file(&path).then_some(path)
    }
}

/// 按给定 PATH 顺序解析可执行文件；`windows_rules` 供跨平台单测显式验证 Windows 规则。
pub fn resolve_path_entries(
    path_entries: &[String],
    executable_name: &str,
    pathext: &str,
    windows_rules: bool,
) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for raw in path_entries {
        let cleaned = raw.trim().trim_matches('"');
        if cleaned.is_empty() {
            continue;
        }
        if let Some(path) =
            find_in_dir_with_rules(Path::new(cleaned), executable_name, pathext, windows_rules)
        {
            if seen.insert(path_key(&path, windows_rules)) {
                found.push(path);
            }
        }
    }
    found
}

fn managed_version_dirs(managed_dir: &Path, warnings: &mut Vec<String>) -> Vec<(SemVer, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(managed_dir) else {
        return Vec::new();
    };
    let mut versions = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        match SemVer::parse(name) {
            Ok(version) => versions.push((version, path)),
            Err(_) => warnings.push(format!("忽略无法识别的托管版本目录：{}", path.display())),
        }
    }
    versions.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    versions
}

fn find_managed_executable(
    version_dir: &Path,
    executable_name: &str,
    pathext: &str,
    windows_rules: bool,
) -> Option<PathBuf> {
    let candidates = [
        version_dir.join("bin"),
        version_dir.join("bin").join("native"),
        version_dir.to_path_buf(),
    ];
    for dir in candidates {
        if !dir.is_dir() {
            continue;
        }
        if let Some(path) = find_in_dir_with_rules(&dir, executable_name, pathext, windows_rules) {
            return Some(path);
        }
    }
    None
}

fn collect_path_candidates(
    request: &DetectionRequest,
    windows_rules: bool,
) -> (Vec<PathCandidate>, Vec<String>, Option<String>) {
    let mut warnings = Vec::new();
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let mut manual_warning = None;

    let mut push = |path: PathBuf,
                    source: HarnessSource,
                    managed_version: Option<String>,
                    warning: Option<String>,
                    candidates: &mut Vec<PathCandidate>| {
        let key = path_key(&path, windows_rules);
        if !seen.insert(key) {
            return;
        }
        let kind = classify_executable(&path);
        let kind_warning = if kind == ExecutableKind::Script {
            Some("检测到 .cmd/.bat 非原生入口，第一版拒绝自动执行".to_string())
        } else {
            None
        };
        let combined_warning = match (warning, kind_warning) {
            (Some(a), Some(b)) => Some(format!("{a}；{b}")),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        candidates.push(PathCandidate {
            path,
            source,
            managed_version,
            kind,
            warning: combined_warning,
        });
    };

    if let Some(manual) = request.manual_path.as_ref() {
        let raw = manual.to_string_lossy();
        let cleaned = raw.trim().trim_matches('"');
        let manual_path = PathBuf::from(cleaned);
        let resolved = if !manual_path.is_absolute() {
            None
        } else if is_executable_file(&manual_path) {
            Some(manual_path)
        } else if windows_rules {
            manual_path.parent().and_then(|parent| {
                manual_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .and_then(|name| {
                        find_in_dir_with_rules(parent, name, &request.pathext.join(";"), true)
                    })
            })
        } else {
            None
        };
        match resolved {
            Some(path) => push(path, HarnessSource::Manual, None, None, &mut candidates),
            None => {
                let warning = format!(
                    "手动指定的 Harness 路径不可用，已回退到后续候选：{}",
                    manual.display()
                );
                warnings.push(warning.clone());
                manual_warning = Some(warning);
            }
        }
    }

    if let Some(managed_dir) = request.managed_dir.as_ref() {
        let versions = managed_version_dirs(managed_dir, &mut warnings);
        let mut ordered: Vec<(SemVer, PathBuf)> = Vec::new();
        let mut used = HashSet::new();
        for preferred in [
            request.fixed_managed_version.as_deref(),
            request.last_used_version.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            let Ok(preferred_version) = SemVer::parse(preferred) else {
                continue;
            };
            if let Some((version, path)) = versions
                .iter()
                .find(|(version, _)| *version == preferred_version)
            {
                if used.insert(*version) {
                    ordered.push((*version, path.clone()));
                }
            } else {
                warnings.push(format!(
                    "托管版本 {preferred_version} 不存在，将按最近使用/最高版本回退"
                ));
            }
        }
        for (version, path) in &versions {
            if used.insert(*version) {
                ordered.push((*version, path.clone()));
            }
        }

        for (version, version_dir) in ordered {
            if let Some(path) = find_managed_executable(
                &version_dir,
                &request.executable_name,
                &request.pathext.join(";"),
                windows_rules,
            ) {
                push(
                    path,
                    HarnessSource::Managed,
                    Some(version.to_string()),
                    None,
                    &mut candidates,
                );
            }
        }
    }

    for dir in &request.path_entries {
        if let Some(path) = find_in_dir_with_rules(
            dir,
            &request.executable_name,
            &request.pathext.join(";"),
            windows_rules,
        ) {
            push(path, HarnessSource::Path, None, None, &mut candidates);
        }
    }

    for dir in &request.common_dirs {
        if let Some(path) = find_in_dir_with_rules(
            dir,
            &request.executable_name,
            &request.pathext.join(";"),
            windows_rules,
        ) {
            push(path, HarnessSource::Common, None, None, &mut candidates);
        }
    }

    (candidates, warnings, manual_warning)
}

fn minimal_version_env(command: &mut Command) {
    command.env_clear();
    for key in [
        "HOME",
        "USERPROFILE",
        "PATH",
        "PATHEXT",
        "TEMP",
        "TMP",
        "LANG",
        "LC_ALL",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
}

fn read_version_output(path: &Path, timeout: Duration) -> Result<String, String> {
    let mut command = Command::new(path);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    minimal_version_env(&mut command);
    let mut attempts = 0_u32;
    let mut child = loop {
        match command.spawn() {
            Ok(child) => break child,
            Err(error)
                if attempts < 3
                    && matches!(
                        error.kind(),
                        ErrorKind::WouldBlock | ErrorKind::Interrupted
                    ) =>
            {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(25 * u64::from(attempts)));
            }
            Err(error) => return Err(format!("启动版本检测失败：{error}")),
        }
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(stdout) = stdout {
            let _ = stdout.take(VERSION_OUTPUT_LIMIT).read_to_end(&mut buffer);
        }
        let _ = out_tx.send(buffer);
    });
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(stderr) = stderr {
            let _ = stderr.take(VERSION_OUTPUT_LIMIT).read_to_end(&mut buffer);
        }
        let _ = err_tx.send(buffer);
    });

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                timed_out = true;
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("读取版本检测状态失败：{e}"));
            }
        }
    }
    if timed_out {
        let _ = out_rx.recv_timeout(Duration::from_millis(100));
        let _ = err_rx.recv_timeout(Duration::from_millis(100));
        return Err("版本检测超时".into());
    }
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(500))
        .min(Duration::from_millis(2000));
    let out = out_rx.recv_timeout(remaining).unwrap_or_default();
    let err = err_rx
        .recv_timeout(Duration::from_millis(100))
        .unwrap_or_default();
    let mut text = String::from_utf8_lossy(&out).to_string();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&err));
    Ok(text)
}

async fn probe_candidate(candidate: &PathCandidate, timeout: Duration) -> Option<(SemVer, String)> {
    let path = candidate.path.clone();
    let output = tokio::task::spawn_blocking(move || read_version_output(&path, timeout))
        .await
        .ok()?
        .ok()?;
    extract_semver(&output).map(|version| (version, output))
}

fn source_label(source: &HarnessSource) -> &'static str {
    match source {
        HarnessSource::Manual => "手动指定",
        HarnessSource::Managed => "Termix 托管目录",
        HarnessSource::Path => "系统 PATH",
        HarnessSource::Common => "常见安装目录",
    }
}

pub async fn detect_harness(request: &DetectionRequest) -> DetectionOutcome {
    let windows_rules = cfg!(windows);
    detect_harness_with_rules(request, windows_rules).await
}

async fn detect_harness_with_rules(
    request: &DetectionRequest,
    windows_rules: bool,
) -> DetectionOutcome {
    let (path_candidates, mut warnings, manual_warning) =
        collect_path_candidates(request, windows_rules);
    if path_candidates.is_empty() {
        return DetectionOutcome {
            candidates: Vec::new(),
            chosen: None,
            reason: "未找到可执行文件".into(),
            warnings,
        };
    }

    let mut candidates = Vec::new();
    for candidate in path_candidates {
        let mut compatible = candidate.kind == ExecutableKind::Native;
        let mut warning = candidate.warning.clone();
        let mut version: Option<String> = None;
        let mut version_warning: Option<String> = None;
        let has_constraints = has_version_constraints(
            request.min_version.as_deref(),
            request.supported_version_range.as_deref(),
        );

        if candidate.kind == ExecutableKind::Native {
            match probe_candidate(&candidate, request.version_timeout).await {
                Some((parsed_version, _)) => {
                    version = Some(parsed_version.to_string());
                    if has_constraints {
                        match version_compatible(
                            parsed_version,
                            request.min_version.as_deref(),
                            request.supported_version_range.as_deref(),
                        ) {
                            Ok(true) => {}
                            Ok(false) => {
                                compatible = false;
                                version_warning = Some(format!(
                                    "版本 {} 不满足兼容范围（min={}, range={}）",
                                    parsed_version,
                                    request.min_version.as_deref().unwrap_or(""),
                                    request.supported_version_range.as_deref().unwrap_or("")
                                ));
                            }
                            Err(error) => {
                                compatible = false;
                                version_warning = Some(format!("兼容范围无效：{error}"));
                            }
                        }
                    }
                }
                None => {
                    if candidate.managed_version.is_some() && has_constraints {
                        version_warning =
                            Some("无法读取真实版本，不能使用托管目录名替代版本校验".into());
                    }
                    if has_constraints {
                        compatible = false;
                        if version_warning.is_none() {
                            version_warning = Some("无法读取版本，不能验证兼容范围".into());
                        }
                    }
                }
            }
        }

        if let Some(extra) = version_warning {
            warning = Some(match warning {
                Some(existing) => format!("{existing}；{extra}"),
                None => extra,
            });
        }
        if let Some(warning) = warning.as_ref() {
            warnings.push(format!("{}：{warning}", candidate.path.display()));
        }

        let chosen_native = compatible && candidate.kind == ExecutableKind::Native;
        candidates.push(ExecutableCandidate {
            path: candidate.path,
            source: candidate.source,
            version,
            managed_version: candidate.managed_version,
            compatible,
            executable_kind: candidate.kind,
            warning,
        });
        if chosen_native {
            break;
        }
    }

    let chosen = candidates
        .iter()
        .find(|candidate| {
            candidate.compatible && candidate.executable_kind == ExecutableKind::Native
        })
        .cloned();

    let reason = match chosen.as_ref() {
        Some(candidate) => {
            let base = match candidate.source {
                HarnessSource::Manual => "使用手动指定的绝对路径".to_string(),
                HarnessSource::Managed => format!(
                    "使用 Termix 托管版本 {}",
                    candidate
                        .managed_version
                        .as_deref()
                        .or(candidate.version.as_deref())
                        .unwrap_or("unknown")
                ),
                HarnessSource::Path => "从系统 PATH 解析".to_string(),
                HarnessSource::Common => "从常见安装目录解析".to_string(),
            };
            if manual_warning.is_some() && candidate.source != HarnessSource::Manual {
                format!("{base}（手动路径不可用，已回退）")
            } else {
                base
            }
        }
        None => {
            if candidates
                .iter()
                .any(|candidate| candidate.executable_kind == ExecutableKind::Script)
                && !candidates
                    .iter()
                    .any(|candidate| candidate.executable_kind == ExecutableKind::Native)
            {
                "仅找到非原生 .cmd/.bat 入口，第一版拒绝自动执行".to_string()
            } else {
                "找到候选文件，但没有满足协议版本兼容范围的版本".to_string()
            }
        }
    };

    let _ = source_label(&HarnessSource::Manual);
    DetectionOutcome {
        candidates,
        chosen,
        reason,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("termix-detect-{label}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn write_fake_executable(path: &Path, version: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut file = fs::File::create(path).unwrap();
        writeln!(
            file,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"fake {} {}\"; exit 0; fi\nexit 1",
            path.file_name().unwrap().to_string_lossy(),
            version
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(path).unwrap().permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(path, permissions).unwrap();
        }
    }

    #[test]
    fn semver_parses_and_orders() {
        let a = SemVer::parse("v1.2.3").unwrap();
        let b = SemVer::parse("1.10.0").unwrap();
        assert_eq!(a.to_string(), "1.2.3");
        assert_eq!(b.to_string(), "1.10.0");
        assert!(b > a);
        assert_eq!(
            SemVer::parse("2.0").unwrap(),
            SemVer {
                major: 2,
                minor: 0,
                patch: 0
            }
        );
        assert!(SemVer::parse("2.x").is_err());
    }

    #[test]
    fn version_ranges_and_compatibility_match_expected() {
        let range = VersionRange::parse(">=2.0.0 <3.0.0").unwrap();
        assert!(range.matches(SemVer::parse("2.6.0").unwrap()));
        assert!(!range.matches(SemVer::parse("3.0.0").unwrap()));
        let range = VersionRange::parse(">=1.2.0,<=1.9.9").unwrap();
        assert!(range.matches(SemVer::parse("1.5.0").unwrap()));
        assert!(!range.matches(SemVer::parse("2.0.0").unwrap()));
        assert!(VersionRange::parse(">=bad").is_err());

        assert!(!version_compatible(
            SemVer::parse("1.9.0").unwrap(),
            Some("2.0.0"),
            Some(">=2.0.0 <3.0.0")
        )
        .unwrap());
        assert!(version_compatible(
            SemVer::parse("2.6.0").unwrap(),
            Some("2.0.0"),
            Some(">=2.0.0 <3.0.0")
        )
        .unwrap());
        assert!(!version_compatible(
            SemVer::parse("3.1.0").unwrap(),
            Some("2.0.0"),
            Some(">=2.0.0 <3.0.0")
        )
        .unwrap());
    }

    #[test]
    fn wildcard_range_disables_version_constraints() {
        assert!(!has_version_constraints(Some("0.0.0"), Some("*")));
        assert!(!has_version_constraints(Some("99.0.0"), Some(" * ")));
        assert!(has_version_constraints(
            Some("2.0.0"),
            Some(">=2.0.0 <3.0.0")
        ));
        assert!(has_version_constraints(None, Some(">=1.0.0")));
        assert!(!has_version_constraints(None, None));
    }

    #[test]
    fn extracts_version_from_common_cli_output() {
        assert_eq!(
            extract_semver("opencode v2.6.0 darwin-arm64"),
            Some(SemVer::parse("2.6.0").unwrap())
        );
        assert_eq!(
            extract_semver("version=1.2.3"),
            Some(SemVer::parse("1.2.3").unwrap())
        );
        assert_eq!(extract_semver("no version here"), None);
    }

    #[test]
    fn common_dirs_cover_macos_and_windows_install_locations() {
        let home = temp_dir("common-dirs-home");
        let nvm_bin = home
            .join(".nvm")
            .join("versions")
            .join("node")
            .join("v20.11.0")
            .join("bin");
        fs::create_dir_all(&nvm_bin).unwrap();
        let mac_dirs = build_common_dirs("claude", Some(&home), false, None, None, None);
        for expected in [
            home.join(".local").join("bin"),
            home.join(".claude").join("bin"),
            home.join(".volta").join("bin"),
            home.join("Library").join("pnpm"),
            nvm_bin,
        ] {
            assert!(
                mac_dirs.contains(&expected),
                "macOS common dirs missing {}",
                expected.display()
            );
        }
        let opencode_dirs = build_common_dirs("opencode", Some(&home), false, None, None, None);
        assert!(opencode_dirs.contains(&home.join(".opencode").join("bin")));

        let local = PathBuf::from("C:/Users/tester/AppData/Local");
        let roaming = PathBuf::from("C:/Users/tester/AppData/Roaming");
        let nvm_link = PathBuf::from("C:/nvm/current");
        let win_dirs = build_common_dirs(
            "claude",
            Some(Path::new("C:/Users/tester")),
            true,
            Some(&local),
            Some(&roaming),
            Some(&nvm_link),
        );
        for expected in [
            roaming.join("npm"),
            roaming.join("nvm").join("current"),
            local.join("pnpm"),
            nvm_link,
            PathBuf::from("C:/Users/tester/scoop/shims"),
            PathBuf::from("C:/Users/tester/.local/bin"),
        ] {
            assert!(
                win_dirs.contains(&expected),
                "Windows common dirs missing {}",
                expected.display()
            );
        }
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn parses_quoted_windows_path_and_pathext_candidates() {
        let entries =
            parse_windows_path_entries("\"C:\\Program Files\\Termix\"; ;\"C:\\Tools\\bin\"");
        assert_eq!(
            entries,
            vec![
                PathBuf::from("C:\\Program Files\\Termix"),
                PathBuf::from("C:\\Tools\\bin")
            ]
        );
        let candidates = expand_windows_candidates("\"Coded.exe\"", ".EXE;.CMD;.bat");
        assert_eq!(candidates, vec!["Coded.exe"]);
        let expanded = expand_windows_candidates("opencode", ".EXE;.CMD;.bat");
        assert_eq!(expanded[0], "opencode");
        assert!(expanded.iter().any(|item| item == "opencode.EXE"));
        assert!(expanded.iter().any(|item| item == "opencode.CMD"));
    }

    #[test]
    fn windows_resolution_is_case_insensitive_and_marks_scripts() {
        let dir = temp_dir("windows");
        let exe = dir.join("OpenCode.EXE");
        let script = dir.join("opencode.CMD");
        fs::write(&exe, b"placeholder").unwrap();
        fs::write(&script, b"placeholder").unwrap();
        let found = find_in_dir_with_rules(&dir, "opencode", ".EXE;.CMD", true).unwrap();
        assert_eq!(found, exe);
        fs::remove_file(&exe).unwrap();
        let found = find_in_dir_with_rules(&dir, "opencode", ".EXE;.CMD", true).unwrap();
        assert_eq!(found, script);
        let found = resolve_path_entries(
            &[format!("\"{}\"", dir.display())],
            "opencode",
            ".EXE;.CMD",
            true,
        );
        assert_eq!(found, vec![script]);
        assert_eq!(
            classify_executable(Path::new("C:\\x\\tool.CMD")),
            ExecutableKind::Script
        );
        assert_eq!(
            classify_executable(Path::new("C:\\x\\tool.ExE")),
            ExecutableKind::Native
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn path_candidates_prefer_manual_without_modifying_environment() {
        let dir = temp_dir("manual");
        let bin = dir.join("manual harness");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        #[cfg(unix)]
        write_fake_executable(&bin, "2.6.0");
        #[cfg(not(unix))]
        fs::write(&bin, b"").unwrap();
        #[cfg(unix)]
        {
            let request = DetectionRequest {
                executable_name: "opencode".into(),
                manual_path: Some(bin.clone()),
                managed_dir: None,
                fixed_managed_version: None,
                last_used_version: None,
                min_version: Some("2.0.0".into()),
                supported_version_range: Some(">=2.0.0 <3.0.0".into()),
                path_entries: vec![],
                common_dirs: vec![],
                pathext: vec![".EXE".into()],
                version_timeout: Duration::from_secs(2),
            };
            let (candidates, warnings, _) =
                collect_path_candidates(&request, std::path::MAIN_SEPARATOR == '\\');
            assert!(warnings.is_empty());
            assert_eq!(candidates[0].source, HarnessSource::Manual);
            assert_eq!(candidates[0].path, bin);
        }
        fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn async_detection_handles_incompatible_and_fallback() {
        let root = temp_dir("async");
        let bin = root.join("工具 目录").join("bin");
        let exe = bin.join("fake-opencode");
        write_fake_executable(&exe, "2.6.0");

        let request = DetectionRequest {
            executable_name: "fake-opencode".into(),
            manual_path: Some(root.join("missing").join("fake-opencode")),
            managed_dir: None,
            fixed_managed_version: None,
            last_used_version: None,
            min_version: Some("2.0.0".into()),
            supported_version_range: Some(">=2.0.0 <3.0.0".into()),
            path_entries: vec![],
            common_dirs: vec![bin.clone()],
            pathext: vec![".EXE".into()],
            version_timeout: Duration::from_secs(2),
        };
        let outcome = detect_harness(&request).await;
        let chosen = outcome.chosen.expect("fallback candidate should be chosen");
        assert_eq!(chosen.source, HarnessSource::Common);
        assert_eq!(chosen.version.as_deref(), Some("2.6.0"));
        assert!(outcome.reason.contains("已回退"));
        assert!(!outcome.warnings.is_empty());

        let incompatible = DetectionRequest {
            supported_version_range: Some(">=3.0.0".into()),
            ..request
        };
        let outcome = detect_harness(&incompatible).await;
        assert!(outcome.chosen.is_none());
        assert!(outcome.candidates[0].compatible == false);
        fs::remove_dir_all(root).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wildcard_range_accepts_unreadable_version() {
        use std::os::unix::fs::PermissionsExt;

        let root = temp_dir("wildcard");
        let exe = root.join("fake-codex");
        fs::write(&exe, b"#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        let request = DetectionRequest {
            executable_name: "fake-codex".into(),
            manual_path: None,
            managed_dir: None,
            fixed_managed_version: None,
            last_used_version: None,
            min_version: Some("99.0.0".into()),
            supported_version_range: Some("*".into()),
            path_entries: vec![],
            common_dirs: vec![root.clone()],
            pathext: vec![],
            version_timeout: Duration::from_secs(2),
        };
        let outcome = detect_harness(&request).await;
        let chosen = outcome
            .chosen
            .expect("wildcard range must accept a native binary");
        assert!(chosen.compatible);
        assert_eq!(chosen.version, None);
        assert_eq!(chosen.path, exe);
        fs::remove_dir_all(root).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_versions_follow_fixed_last_used_then_highest() {
        let root = temp_dir("managed");
        let managed = root.join("opencode");
        for version in ["2.0.0", "2.6.0", "2.9.0"] {
            write_fake_executable(
                &managed.join(version).join("bin").join("fake-opencode"),
                version,
            );
        }

        let base = DetectionRequest {
            executable_name: "fake-opencode".into(),
            manual_path: None,
            managed_dir: Some(managed.clone()),
            fixed_managed_version: Some("2.0.0".into()),
            last_used_version: Some("2.6.0".into()),
            min_version: Some("2.0.0".into()),
            supported_version_range: Some(">=2.0.0 <3.0.0".into()),
            path_entries: vec![],
            common_dirs: vec![],
            pathext: vec![".EXE".into()],
            version_timeout: Duration::from_secs(2),
        };
        let outcome = detect_harness(&base).await;
        assert_eq!(
            outcome.chosen.unwrap().version.as_deref(),
            Some("2.0.0"),
            "fixed version must win"
        );

        let without_fixed = DetectionRequest {
            fixed_managed_version: None,
            ..base.clone()
        };
        let outcome = detect_harness(&without_fixed).await;
        assert_eq!(
            outcome.chosen.unwrap().version.as_deref(),
            Some("2.6.0"),
            "last used version must win when not fixed"
        );

        let highest = DetectionRequest {
            fixed_managed_version: None,
            last_used_version: None,
            ..base
        };
        let outcome = detect_harness(&highest).await;
        assert_eq!(
            outcome.chosen.unwrap().version.as_deref(),
            Some("2.9.0"),
            "highest semver must win as fallback"
        );
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn path_resolution_deduplicates_case_and_source() {
        let dir = temp_dir("dedup");
        #[cfg(unix)]
        {
            let exe = dir.join("tool");
            write_fake_executable(&exe, "1.0.0");
            let entries = vec![
                dir.to_string_lossy().to_string(),
                dir.to_string_lossy().to_string(),
            ];
            let found = resolve_path_entries(&entries, "tool", "", false);
            assert_eq!(found, vec![exe]);
        }
        fs::remove_dir_all(dir).ok();
    }
}

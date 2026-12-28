//! 读取各 CLI Harness 自己维护的模型列表文件。
//!
//! 不同 Harness 并不都通过协议返回模型列表，而是各自从本地配置/缓存文件读取：
//! - Codex: `config.toml` 的 `model_catalog_json`（或 `models_cache.json`）
//! - OpenCode: `opencode.json(c)` 的 provider/models 与 plugins 内嵌的模型目录
//! - Claude Code: `settings.json` 的 `modelPicker.options`
//! - Pi: `~/.pi/agent/models.json` 的 providers[].models

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::HarnessModelOption;

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

pub fn read_local_models(harness_id: &str, home: &Path) -> Vec<HarnessModelOption> {
    match harness_id.trim() {
        "codex" => read_codex_models(home),
        "opencode" | "opencode-acp" => read_opencode_models(home),
        "claude-code" => read_claude_models(home),
        "pi" => read_pi_models(home),
        _ => Vec::new(),
    }
}

fn push_option(out: &mut Vec<HarnessModelOption>, id: &str, name: &str) {
    push_option_with_context(out, id, name, None);
}

fn push_option_with_context(
    out: &mut Vec<HarnessModelOption>,
    id: &str,
    name: &str,
    context_window: Option<u64>,
) {
    let id = id.trim();
    if id.is_empty() || id.len() > 200 {
        return;
    }
    let context_window = context_window.or_else(|| context_window_from_id(id));
    if let Some(existing) = out.iter_mut().find(|item| item.id == id) {
        if existing.context_window.is_none() {
            existing.context_window = context_window;
        }
        return;
    }
    let name = name.trim();
    out.push(HarnessModelOption {
        id: id.to_string(),
        name: if name.is_empty() {
            id.to_string()
        } else {
            name.to_string()
        },
        context_window,
    });
}

pub(crate) fn context_window_from_id(id: &str) -> Option<u64> {
    let lower = id.to_ascii_lowercase();
    let start = lower.rfind('[')?;
    let end = lower[start..].find(']')? + start;
    let suffix = &lower[start + 1..end];
    let (number, unit) = if let Some(number) = suffix.strip_suffix('m') {
        (number, 1_000_000_u64)
    } else if let Some(number) = suffix.strip_suffix('k') {
        (number, 1_000_u64)
    } else {
        return None;
    };
    let value = number.parse::<u64>().ok()?;
    if value == 0 {
        return None;
    }
    value.checked_mul(unit)
}

fn value_context_window(value: &Value) -> Option<u64> {
    for key in [
        "context_window",
        "contextWindow",
        "context_length",
        "max_model_len",
        "max_context_length",
    ] {
        if let Some(limit) = value.get(key).and_then(Value::as_u64) {
            if limit > 0 {
                return Some(limit);
            }
        }
    }
    for parent in ["limit", "limits"] {
        for key in ["context", "contextWindow", "context_window"] {
            if let Some(limit) = value
                .get(parent)
                .and_then(|item| item.get(key))
                .and_then(Value::as_u64)
            {
                if limit > 0 {
                    return Some(limit);
                }
            }
        }
    }
    None
}

fn env_dir(key: &str, fallback: PathBuf) -> PathBuf {
    std::env::var_os(key)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(fallback)
}

fn expand_tilde(raw: &str, home: &Path) -> PathBuf {
    let raw = raw.trim();
    if let Some(rest) = raw.strip_prefix("~/") {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

/// 读取 TOML 顶层（第一个 `[section]` 之前）的字符串字段。
fn toml_top_level_string(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            break;
        }
        if trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }
        let Some((name, value)) = trimmed.split_once('=') else {
            continue;
        };
        if name.trim() != key {
            continue;
        }
        let value = value.trim();
        let quote = value.chars().next()?;
        if quote != '"' && quote != '\'' {
            continue;
        }
        let inner = value.strip_prefix(quote)?.strip_suffix(quote)?;
        return Some(inner.to_string());
    }
    None
}

fn read_codex_models(home: &Path) -> Vec<HarnessModelOption> {
    let codex_dir = env_dir("CODEX_HOME", home.join(".codex"));
    let config = fs::read_to_string(codex_dir.join("config.toml")).unwrap_or_default();
    let mut out = Vec::new();
    if let Some(catalog) = toml_top_level_string(&config, "model_catalog_json") {
        let catalog = catalog.trim();
        if catalog.starts_with('{') || catalog.starts_with('[') {
            parse_codex_catalog(catalog, &mut out);
        } else {
            let path = if Path::new(catalog).is_absolute() {
                PathBuf::from(catalog)
            } else {
                expand_tilde(catalog, home)
            };
            let path = if path.is_absolute() {
                path
            } else {
                codex_dir.join(path)
            };
            if let Ok(text) = fs::read_to_string(path) {
                parse_codex_catalog(&text, &mut out);
            }
        }
    }
    if out.is_empty() {
        if let Ok(text) = fs::read_to_string(codex_dir.join("models_cache.json")) {
            parse_codex_catalog(&text, &mut out);
        }
    }
    if let Some(model) = toml_top_level_string(&config, "model") {
        push_option(&mut out, &model, &model);
    }
    out
}

fn parse_codex_catalog(text: &str, out: &mut Vec<HarnessModelOption>) {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let Some(models) = value.get("models") else {
        return;
    };
    match models {
        Value::Array(items) => {
            for item in items {
                let Some(id) = item
                    .get("slug")
                    .or_else(|| item.get("id"))
                    .or_else(|| item.get("model"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                let name = item
                    .get("display_name")
                    .or_else(|| item.get("displayName"))
                    .or_else(|| item.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or(id);
                push_option_with_context(out, id, name, value_context_window(item));
            }
        }
        Value::Object(map) => {
            for (id, item) in map {
                let name = item
                    .get("display_name")
                    .or_else(|| item.get("displayName"))
                    .or_else(|| item.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or(id);
                push_option_with_context(out, id, name, value_context_window(item));
            }
        }
        _ => {}
    }
}

fn read_opencode_models(home: &Path) -> Vec<HarnessModelOption> {
    let xdg_config = env_dir("XDG_CONFIG_HOME", home.join(".config"));
    let config_dir = xdg_config.join("opencode");
    let mut out = Vec::new();
    if let Ok(text) = fs::read_to_string(config_dir.join("opencode.json")) {
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            collect_opencode_config(&value, &mut out);
        }
    }
    if let Ok(text) = fs::read_to_string(config_dir.join("opencode.jsonc")) {
        let stripped = strip_jsonc(&text);
        if let Ok(value) = serde_json::from_str::<Value>(&stripped) {
            collect_opencode_config(&value, &mut out);
        }
    }
    if let Ok(entries) = fs::read_dir(config_dir.join("plugins")) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("js") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                collect_opencode_plugin_models(&text, &mut out);
            }
        }
    }
    out
}

fn collect_opencode_config(value: &Value, out: &mut Vec<HarnessModelOption>) {
    for key in ["provider", "providers"] {
        let Some(providers) = value.get(key).and_then(Value::as_object) else {
            continue;
        };
        for (provider_id, provider) in providers {
            let Some(models) = provider.get("models") else {
                continue;
            };
            match models {
                Value::Object(map) => {
                    for (model_id, model) in map {
                        let full_id = format!("{provider_id}/{model_id}");
                        let name = model
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or(model_id);
                        push_option_with_context(
                            out,
                            &full_id,
                            name,
                            value_context_window(model),
                        );
                    }
                }
                Value::Array(items) => {
                    for item in items {
                        let Some(model_id) = item
                            .get("id")
                            .or_else(|| item.get("name"))
                            .and_then(Value::as_str)
                        else {
                            continue;
                        };
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or(model_id);
                        push_option_with_context(
                            out,
                            &format!("{provider_id}/{model_id}"),
                            name,
                            value_context_window(item),
                        );
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(model) = value.get("model").and_then(Value::as_str) {
        push_option(out, model, model);
    }
}

fn collect_opencode_plugin_models(text: &str, out: &mut Vec<HarnessModelOption>) {
    let Some(start) = text.find("const M = ") else {
        return;
    };
    let rest = &text[start + "const M = ".len()..];
    let Some(json) = extract_json_object(rest) else {
        return;
    };
    let Ok(value) = serde_json::from_str::<Value>(&json) else {
        return;
    };
    for key in ["v1", "v2"] {
        let Some(items) = value.get(key).and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let name = item
                .get("entry")
                .and_then(|entry| entry.get("name"))
                .and_then(Value::as_str)
                .unwrap_or(id);
            push_option_with_context(
                out,
                id,
                name,
                value_context_window(item).or_else(|| {
                    item.get("entry").and_then(value_context_window)
                }),
            );
        }
    }
}

fn extract_json_object(text: &str) -> Option<String> {
    let start = text.find('{')?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, ch) in text[start..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(text[start..=start + offset].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

fn strip_jsonc(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < chars.len() {
        let ch = chars[index];
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            index += 1;
            continue;
        }
        if ch == '/' && chars.get(index + 1) == Some(&'/') {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if ch == '/' && chars.get(index + 1) == Some(&'*') {
            index += 2;
            while index + 1 < chars.len()
                && !(chars[index] == '*' && chars[index + 1] == '/')
            {
                index += 1;
            }
            index = (index + 2).min(chars.len());
            continue;
        }
        out.push(ch);
        index += 1;
    }
    let mut result = String::with_capacity(out.len());
    let chars: Vec<char> = out.chars().collect();
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while i < chars.len() {
        let ch = chars[i];
        if in_string {
            result.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            result.push(ch);
            i += 1;
            continue;
        }
        if ch == ',' {
            let mut lookahead = i + 1;
            while lookahead < chars.len() && chars[lookahead].is_whitespace() {
                lookahead += 1;
            }
            if matches!(chars.get(lookahead), Some('}') | Some(']')) {
                i += 1;
                continue;
            }
        }
        result.push(ch);
        i += 1;
    }
    result
}

fn read_claude_models(home: &Path) -> Vec<HarnessModelOption> {
    let claude_dir = env_dir("CLAUDE_CONFIG_DIR", home.join(".claude"));
    let Ok(text) = fs::read_to_string(claude_dir.join("settings.json")) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(options) = value
        .pointer("/modelPicker/options")
        .and_then(Value::as_array)
    {
        for option in options {
            let Some(model) = option.get("model").and_then(Value::as_str) else {
                continue;
            };
            if is_internal_magpie_alias(model) {
                continue;
            }
            let label = option
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or(model);
            push_option_with_context(
                &mut out,
                model,
                label,
                value_context_window(option),
            );
        }
    }
    if let Some(model) = value.get("model").and_then(Value::as_str) {
        if !is_internal_magpie_alias(model) {
            push_option(&mut out, model, model);
        }
    }
    if let Some(env) = value.get("env").and_then(Value::as_object) {
        for key in [
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "CLAUDE_CODE_SUBAGENT_MODEL",
            "ANTHROPIC_SMALL_FAST_MODEL",
        ] {
            if let Some(model) = env.get(key).and_then(Value::as_str) {
                if !is_internal_magpie_alias(model) {
                    push_option(&mut out, model, model);
                }
            }
        }
    }
    out
}

/// Claude Code 会把 magpie 的内部路由别名（如 anthropic/magpie-0074824284）
/// 写进 modelSettings 等内部配置，它们不是面向用户的可选模型。
fn is_internal_magpie_alias(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    let Some((_, tail)) = lower.rsplit_once("magpie-") else {
        return false;
    };
    tail.len() >= 5 && tail.chars().all(|c| c.is_ascii_digit())
}

fn read_pi_models(home: &Path) -> Vec<HarnessModelOption> {
    let pi_dir = env_dir("PI_CODING_AGENT_DIR", home.join(".pi").join("agent"));
    let Ok(text) = fs::read_to_string(pi_dir.join("models.json")) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let Some(providers) = value.get("providers").and_then(Value::as_object) else {
        return out;
    };
    for (provider_id, provider) in providers {
        let Some(models) = provider.get("models").and_then(Value::as_array) else {
            continue;
        };
        for model in models {
            let Some(id) = model.get("id").and_then(Value::as_str) else {
                continue;
            };
            let name = model.get("name").and_then(Value::as_str).unwrap_or(id);
            let full_id = if id.contains('/') {
                id.to_string()
            } else {
                format!("{provider_id}/{id}")
            };
            push_option_with_context(
                &mut out,
                &full_id,
                name,
                value_context_window(model),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_home(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "termix-model-sources-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_codex_model_catalog_json() {
        let home = temp_home("codex");
        let codex = home.join(".codex");
        fs::create_dir_all(&codex).unwrap();
        fs::write(
            codex.join("magpie-models.json"),
            r#"{"models":[{"slug":"opencode-go/deepseek-v4.1-flash","display_name":"DeepSeek V4.1 Flash","context_window":200000},{"slug":"auto/glm-5.3"}]}"#,
        )
        .unwrap();
        fs::write(
            codex.join("config.toml"),
            "model_catalog_json = \"~/.codex/magpie-models.json\"\nmodel = \"opencode-go/deepseek-v4.1-flash\"\n\n[model_providers.magpie]\nname = \"x\"\n",
        )
        .unwrap();
        let models = read_local_models("codex", &home);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "opencode-go/deepseek-v4.1-flash");
        assert_eq!(models[0].name, "DeepSeek V4.1 Flash");
        assert_eq!(models[0].context_window, Some(200_000));
        assert_eq!(models[1].id, "auto/glm-5.3");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn reads_opencode_config_and_plugin_catalog() {
        let home = temp_home("opencode");
        let dir = home.join(".config/opencode");
        fs::create_dir_all(dir.join("plugins")).unwrap();
        fs::write(
            dir.join("opencode.json"),
            r#"{"provider":{"opencodego":{"models":{"deepseek-v4-flash":{"name":"DeepSeek V4 Flash"}}}}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("opencode.jsonc"),
            "{\n  // comment\n  \"model\": \"opencode-go/deepseek-v4.1-flash\",\n  \"providers\": {}\n}\n",
        )
        .unwrap();
        fs::write(
            dir.join("plugins/magpie-models.js"),
            "const M = {\"v1\":[{\"id\":\"auto/glm-5.3\",\"entry\":{\"name\":\"GLM-5.3\"}},{\"id\":\"trae-cn/glm-5\",\"entry\":{\"name\":\"GLM-5\"}}]};\n",
        )
        .unwrap();
        let models = read_local_models("opencode", &home);
        assert!(models.iter().any(|m| m.id == "opencodego/deepseek-v4-flash"));
        assert!(models.iter().any(|m| m.id == "opencode-go/deepseek-v4.1-flash"));
        assert!(models.iter().any(|m| m.id == "auto/glm-5.3" && m.name == "GLM-5.3"));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn reads_claude_model_picker_and_skips_internal_magpie_aliases() {
        let home = temp_home("claude");
        let dir = home.join(".claude");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("settings.json"),
            r#"{
              "model": "opencode-go/deepseek-v4.1-flash[1m]",
              "modelPicker": {"options": [
                {"label": "GLM-5.3 · routing group", "model": "auto/glm-5.3"},
                {"label": "DeepSeek V4.1 Flash · OpenCode Go", "model": "opencode-go/deepseek-v4.1-flash"},
                {"label": "Junk", "model": "anthropic/magpie-0074824284"}
              ]},
              "modelSettings": {
                "workbuddy-ai/auto": {"autoCompactWindow": 176000},
                "anthropic/magpie-0160885929": {"autoCompactWindow": 262144},
                "mythos-magpie-2584590700": {"autoCompactWindow": 262144}
              }
            }"#,
        )
        .unwrap();
        let models = read_local_models("claude-code", &home);
        assert_eq!(models[0].id, "auto/glm-5.3");
        assert_eq!(models[0].name, "GLM-5.3 · routing group");
        assert!(!models.iter().any(|m| m.id.contains("magpie-")));
        assert!(!models.iter().any(|m| m.id == "workbuddy-ai/auto"));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn infers_context_window_from_model_id_suffix() {
        assert_eq!(
            context_window_from_id("opencode-go/deepseek-v4.1-flash[1m]"),
            Some(1_000_000)
        );
        assert_eq!(context_window_from_id("provider/model[200k]"), Some(200_000));
        assert_eq!(context_window_from_id("provider/model"), None);
    }

    #[test]
    fn reads_pi_models_with_provider_prefix() {
        let home = temp_home("pi");
        let dir = home.join(".pi/agent");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("models.json"),
            r#"{"providers":{"cc-switch-open-code-go":{"name":"OpenCode Go","models":[{"id":"glm-5.2","name":"GLM 5.2"}]}}}"#,
        )
        .unwrap();
        let models = read_local_models("pi", &home);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "cc-switch-open-code-go/glm-5.2");
        assert_eq!(models[0].name, "GLM 5.2");
        let _ = fs::remove_dir_all(&home);
    }
}

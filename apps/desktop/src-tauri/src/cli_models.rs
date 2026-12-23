//! Dynamic read-only model & reasoning-effort discovery for local AI CLIs
//! (`codex`, `claude`, `agy`). Strictly reads only non-secret model metadata
//! (never touches credentials/auth files or `env` blocks).

use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::{Command, Stdio};
#[cfg(unix)]
pub use crate::agent_registry::is_binary_in_path_env as is_cli_on_path;

#[derive(Debug, Clone)]
pub struct DiscoveredCliModel {
    pub id: String,
    pub label: String,
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
}

impl DiscoveredCliModel {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "label": self.label,
            "efforts": self.efforts,
            "defaultEffort": self.default_effort,
        })
    }
}

fn user_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

#[cfg(windows)]
pub fn is_cli_on_path(bin: &str) -> bool {
    let mut cmd = Command::new("where.exe");
    cmd.arg(bin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

fn extract_toml_model_line(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("model") {
            let rest = rest.trim_start();
            if let Some(val) = rest.strip_prefix('=') {
                let cleaned = val
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .trim();
                if !cleaned.is_empty() {
                    return Some(cleaned.to_string());
                }
            }
        }
    }
    None
}

fn discover_codex_models() -> Value {
    let installed = is_cli_on_path("codex");
    let mut models: Vec<DiscoveredCliModel> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut source = "none".to_string();
    let mut configured_default: Option<String> = None;

    if let Some(home) = user_home() {
        let codex_dir = home.join(".codex");
        configured_default = extract_toml_model_line(&codex_dir.join("config.toml"));
        let cache_path = codex_dir.join("models_cache.json");
        if let Ok(raw) = fs::read_to_string(&cache_path)
            && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
            && let Some(arr) = parsed.get("models").and_then(Value::as_array)
        {
            source = "~/.codex/models_cache.json".to_string();
            for item in arr {
                let vis = item.get("visibility").and_then(Value::as_str).unwrap_or("list");
                if vis != "list" {
                    continue;
                }
                let Some(slug) = item.get("slug").and_then(Value::as_str) else {
                    continue;
                };
                if slug.trim().is_empty() || !seen.insert(slug.to_string()) {
                    continue;
                }
                let label = item
                    .get("display_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(slug)
                    .to_string();
                let mut efforts: Vec<String> = item
                    .get("supported_reasoning_levels")
                    .and_then(Value::as_array)
                    .map(|lvls| {
                        lvls.iter()
                            .filter_map(|l| l.get("effort").and_then(Value::as_str).map(ToOwned::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                if efforts.is_empty() {
                    efforts = vec!["low".into(), "medium".into(), "high".into()];
                }
                let default_effort = item
                    .get("default_reasoning_level")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                models.push(DiscoveredCliModel {
                    id: slug.to_string(),
                    label,
                    efforts,
                    default_effort,
                });
            }
        }
        if let Some(def) = &configured_default
            && !seen.contains(def)
        {
            models.insert(
                0,
                DiscoveredCliModel {
                    id: def.clone(),
                    label: def.clone(),
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_effort: Some("low".into()),
                },
            );
            if source == "none" {
                source = "~/.codex/config.toml".to_string();
            }
        }
    }

    json!({
        "provider": "codex",
        "installed": installed,
        "source": source,
        "defaultModel": configured_default,
        "models": models.iter().map(DiscoveredCliModel::to_json).collect::<Vec<_>>(),
    })
}

fn discover_claude_models() -> Value {
    let installed = is_cli_on_path("claude");
    let mut models: Vec<DiscoveredCliModel> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut source_parts: Vec<&str> = Vec::new();
    let mut configured_default: Option<String> = None;
    let efforts = vec!["low".into(), "medium".into(), "high".into()];

    let mut push_model = |id: &str, label: Option<&str>| {
        let clean = id.trim();
        if clean.is_empty() || !seen.insert(clean.to_string()) {
            return;
        }
        models.push(DiscoveredCliModel {
            id: clean.to_string(),
            label: label.unwrap_or(clean).to_string(),
            efforts: efforts.clone(),
            default_effort: Some("low".into()),
        });
    };

    if let Some(home) = user_home() {
        let claude_dir = home.join(".claude");
        if let Ok(raw) = fs::read_to_string(claude_dir.join("settings.json"))
            && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
        {
            source_parts.push("~/.claude/settings.json");
            if let Some(m) = parsed.get("model").and_then(Value::as_str)
                && !m.trim().is_empty()
            {
                configured_default = Some(m.trim().to_string());
                push_model(m, None);
            }
            if let Some(arr) = parsed.get("availableModels").and_then(Value::as_array) {
                for v in arr {
                    if let Some(m) = v.as_str() {
                        push_model(m, None);
                    }
                }
            }
            if let Some(obj) = parsed.get("modelSettings").and_then(Value::as_object) {
                for k in obj.keys() {
                    push_model(k, None);
                }
            }
        }
        if let Ok(raw) = fs::read_to_string(claude_dir.join("stats-cache.json"))
            && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
            && let Some(obj) = parsed.get("modelUsage").and_then(Value::as_object)
        {
            if !obj.is_empty() {
                source_parts.push("~/.claude/stats-cache.json");
            }
            for k in obj.keys() {
                push_model(k, None);
            }
        }
    }

    let has_local_models = !source_parts.is_empty();
    if installed || has_local_models {
        push_model("haiku", Some("haiku (Claude Fast)"));
        push_model("sonnet", Some("sonnet (Claude Balanced)"));
        push_model("opus", Some("opus (Claude Capable)"));
        if source_parts.is_empty() {
            source_parts.push("claude CLI");
        }
    }

    json!({
        "provider": "claude",
        "installed": installed,
        "source": if source_parts.is_empty() { "none".to_string() } else { source_parts.join(" + ") },
        "defaultModel": configured_default,
        "models": models.iter().map(DiscoveredCliModel::to_json).collect::<Vec<_>>(),
    })
}

fn discover_agy_models() -> Value {
    let agy_bin = if is_cli_on_path("agy") {
        Some("agy")
    } else if is_cli_on_path("gemini") {
        Some("gemini")
    } else {
        None
    };
    let installed = agy_bin.is_some();
    let mut models: Vec<DiscoveredCliModel> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut source = "none".to_string();
    let mut configured_default: Option<String> = None;

    if let Some(home) = user_home() {
        for rel in [".gemini/settings.json", ".gemini/antigravity/settings.json"] {
            if let Ok(raw) = fs::read_to_string(home.join(rel))
                && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
            {
                let m = parsed
                    .get("model")
                    .and_then(|v| v.as_str().or_else(|| v.get("name").and_then(Value::as_str)));
                if let Some(model_id) = m
                    && !model_id.trim().is_empty()
                    && seen.insert(model_id.trim().to_string())
                {
                    configured_default = Some(model_id.trim().to_string());
                    source = format!("~/{rel}");
                    models.push(DiscoveredCliModel {
                        id: model_id.trim().to_string(),
                        label: model_id.trim().to_string(),
                        efforts: vec!["low".into(), "medium".into(), "high".into()],
                        default_effort: Some("low".into()),
                    });
                }
            }
        }
    }

    json!({
        "provider": "agy",
        "installed": installed,
        "binary": agy_bin,
        "source": source,
        "defaultModel": configured_default,
        "models": models.iter().map(DiscoveredCliModel::to_json).collect::<Vec<_>>(),
    })
}

fn discover_simple_json_model(
    provider: &str,
    bin: &str,
    rel_paths: &[&str],
    keys: &[&str],
) -> Value {
    let installed = crate::agent_registry::is_binary_in_path_env(bin);
    let mut models: Vec<DiscoveredCliModel> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut source = "none".to_string();
    let mut configured_default: Option<String> = None;

    if let Some(home) = user_home() {
        for rel in rel_paths {
            if let Ok(raw) = fs::read_to_string(home.join(rel))
                && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
            {
                for key in keys {
                    let m = parsed
                        .get(*key)
                        .and_then(|v| v.as_str().or_else(|| v.get("name").and_then(Value::as_str)));
                    if let Some(model_id) = m
                        && !model_id.trim().is_empty()
                        && seen.insert(model_id.trim().to_string())
                    {
                        configured_default = Some(model_id.trim().to_string());
                        source = format!("~/{rel}");
                        models.push(DiscoveredCliModel {
                            id: model_id.trim().to_string(),
                            label: model_id.trim().to_string(),
                            efforts: vec!["low".into(), "medium".into(), "high".into()],
                            default_effort: Some("low".into()),
                        });
                    }
                }
            }
        }
    }

    json!({
        "provider": provider,
        "installed": installed,
        "binary": installed.then_some(bin),
        "source": source,
        "defaultModel": configured_default,
        "models": models.iter().map(DiscoveredCliModel::to_json).collect::<Vec<_>>(),
    })
}

#[tauri::command]
pub async fn list_cli_models_cmd(provider: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || match provider.trim().to_ascii_lowercase().as_str() {
        "codex" => Ok(discover_codex_models()),
        "claude" => Ok(discover_claude_models()),
        "agy" => Ok(discover_agy_models()),
        "opencode" => Ok(discover_simple_json_model(
            "opencode",
            "opencode",
            &[".config/opencode/opencode.json"],
            &["model"],
        )),
        "pi" => Ok(discover_simple_json_model(
            "pi",
            "pi",
            &[".pi/agent/settings.json"],
            &["defaultModel", "model"],
        )),
        other => match crate::agent_registry::find_agent(other) {
            Some(spec) => {
                let installed = crate::agent_registry::is_agent_installed(&spec, user_home().as_deref());
                Ok(json!({
                    "provider": spec.id,
                    "installed": installed,
                    "binary": spec.binaries.first(),
                    "source": "registry",
                    "defaultModel": Value::Null,
                    "models": [],
                }))
            }
            None => Err(format!("Unsupported CLI provider '{other}'")),
        },
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_toml_model_line_parses_standard_config() {
        let tmp = std::env::temp_dir().join("ae-test-codex-cfg.toml");
        fs::write(&tmp, "# comment\nmodel = \"gpt-5.4-mini\" # inline\n").unwrap();
        assert_eq!(extract_toml_model_line(&tmp), Some("gpt-5.4-mini".to_string()));
        let _ = fs::remove_file(&tmp);
    }
}

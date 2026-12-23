//! Declarative coding-agent registry (`codex`, `claude`, `agy`, `opencode`, `pi` + user overrides
//! in `~/.trailterm/agents.json`). Centralizes MCP config paths/formats, process detection,
//! non-interactive CLI prompt commands, and optional custom quota commands.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum McpFormat {
    Toml,
    JsonEnv,
    Json,
    OpencodeJson,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentMcpSpec {
    pub format: McpFormat,
    pub path: String,
    #[serde(default)]
    pub fallback_path: Option<String>,
    #[serde(default = "default_mcp_root_key")]
    pub root_key: String,
}

fn default_mcp_root_key() -> String {
    "mcpServers".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub short_name: String,
    #[serde(default)]
    pub binaries: Vec<String>,
    #[serde(default)]
    pub node_markers: Vec<String>,
    #[serde(default)]
    pub mcp: Option<AgentMcpSpec>,
    #[serde(default)]
    pub prompt_command: Option<Vec<String>>,
    #[serde(default)]
    pub quota_command: Option<Vec<String>>,
}

impl AgentSpec {
    pub fn display_short(&self) -> &str {
        if self.short_name.trim().is_empty() {
            &self.name
        } else {
            &self.short_name
        }
    }
}

pub fn user_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

pub fn expand_tilde(raw: &str, home: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        let mut p = home.to_path_buf();
        for seg in rest.split(['/', '\\']).filter(|s| !s.is_empty()) {
            p.push(seg);
        }
        p
    } else if trimmed == "~" {
        home.to_path_buf()
    } else {
        PathBuf::from(trimmed)
    }
}

pub fn builtin_agents() -> Vec<AgentSpec> {
    vec![
        AgentSpec {
            id: "codex".into(),
            name: "Codex CLI".into(),
            short_name: "Codex".into(),
            binaries: vec!["codex".into(), "codex.exe".into()],
            node_markers: vec!["@openai\\codex".into(), "@openai/codex".into(), "codex.js".into()],
            mcp: Some(AgentMcpSpec {
                format: McpFormat::Toml,
                path: "~/.codex/config.toml".into(),
                fallback_path: None,
                root_key: "mcp_servers".into(),
            }),
            prompt_command: None,
            quota_command: None,
        },
        AgentSpec {
            id: "claude".into(),
            name: "Claude Code".into(),
            short_name: "Claude".into(),
            binaries: vec!["claude".into(), "claude.exe".into()],
            node_markers: vec![
                "@anthropic-ai\\claude-code".into(),
                "@anthropic-ai/claude-code".into(),
                "claude-code".into(),
            ],
            mcp: Some(AgentMcpSpec {
                format: McpFormat::JsonEnv,
                path: "~/.claude.json".into(),
                fallback_path: None,
                root_key: "mcpServers".into(),
            }),
            prompt_command: None,
            quota_command: None,
        },
        AgentSpec {
            id: "agy".into(),
            name: "AGY / Gemini".into(),
            short_name: "AGY".into(),
            binaries: vec!["agy".into(), "agy.exe".into(), "antigravity.exe".into(), "gemini".into()],
            node_markers: Vec::new(),
            mcp: Some(AgentMcpSpec {
                format: McpFormat::Json,
                path: "~/.gemini/config/mcp_config.json".into(),
                fallback_path: Some("~/.gemini/antigravity/mcp_config.json".into()),
                root_key: "mcpServers".into(),
            }),
            prompt_command: None,
            quota_command: None,
        },
        AgentSpec {
            id: "opencode".into(),
            name: "OpenCode".into(),
            short_name: "OpenCode".into(),
            binaries: vec!["opencode".into(), "opencode.exe".into()],
            node_markers: vec!["opencode".into()],
            mcp: Some(AgentMcpSpec {
                format: McpFormat::OpencodeJson,
                path: "~/.config/opencode/opencode.json".into(),
                fallback_path: None,
                root_key: "mcp".into(),
            }),
            prompt_command: None,
            quota_command: None,
        },
        AgentSpec {
            id: "pi".into(),
            name: "Pi".into(),
            short_name: "Pi".into(),
            binaries: vec!["pi".into(), "pi.exe".into()],
            node_markers: vec!["pi-coding-agent".into(), "@mariozechner".into(), "@earendil-works".into()],
            mcp: Some(AgentMcpSpec {
                format: McpFormat::Json,
                path: "~/.pi/agent/mcp.json".into(),
                fallback_path: None,
                root_key: "mcpServers".into(),
            }),
            prompt_command: None,
            quota_command: None,
        },
    ]
}

fn load_user_agents_from(path: &Path) -> Vec<AgentSpec> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let arr = v.as_array().or_else(|| v.get("agents").and_then(Value::as_array));
    let Some(items) = arr else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| serde_json::from_value::<AgentSpec>(item.clone()).ok())
        .filter(|spec| !spec.id.trim().is_empty() && !spec.name.trim().is_empty())
        .map(|mut spec| {
            spec.id = spec.id.trim().to_ascii_lowercase();
            spec
        })
        .collect()
}

pub fn merge_agents(mut base: Vec<AgentSpec>, overrides: Vec<AgentSpec>) -> Vec<AgentSpec> {
    for custom in overrides {
        if let Some(existing) = base.iter_mut().find(|a| a.id == custom.id) {
            *existing = custom;
        } else {
            base.push(custom);
        }
    }
    base
}

pub fn load_agents() -> Vec<AgentSpec> {
    let base = builtin_agents();
    let Some(home) = user_home() else {
        return base;
    };
    let custom_path = home.join(".trailterm").join("agents.json");
    let user = load_user_agents_from(&custom_path);
    merge_agents(base, user)
}

pub fn find_agent(id: &str) -> Option<AgentSpec> {
    let needle = id.trim().to_ascii_lowercase();
    load_agents().into_iter().find(|a| a.id == needle)
}

pub fn cli_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[cfg(windows)]
    { std::process::Command::new(program) }
    #[cfg(unix)]
    {
        let mut cmd = std::process::Command::new(program);
        cmd.env("PATH", crate::unix_cli::child_path());
        cmd
    }
}

#[cfg(unix)]
pub fn is_binary_in_path_env(name: &str) -> bool {
    crate::unix_cli::find(name).is_some()
}

#[cfg(windows)]
pub fn is_binary_in_path_env(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    let exts = ["", ".exe", ".cmd", ".bat", ".ps1"];
    let has_ext = Path::new(name).extension().is_some();
    for dir in std::env::split_paths(&path_var) {
        if has_ext {
            if dir.join(name).is_file() {
                return true;
            }
        } else {
            for ext in &exts {
                if dir.join(format!("{name}{ext}")).is_file() {
                    return true;
                }
            }
        }
    }
    false
}

pub fn is_agent_installed(spec: &AgentSpec, home: Option<&Path>) -> bool {
    if spec.binaries.iter().any(|b| is_binary_in_path_env(b)) {
        return true;
    }
    if let (Some(h), Some(mcp)) = (home, &spec.mcp) {
        let primary = expand_tilde(&mcp.path, h);
        if primary.is_file() {
            return true;
        }
        if let Some(fb) = &mcp.fallback_path
            && expand_tilde(fb, h).is_file()
        {
            return true;
        }
    }
    false
}

pub fn resolve_mcp_paths(spec: &AgentMcpSpec, home: &Path) -> (PathBuf, Option<PathBuf>) {
    let primary = expand_tilde(&spec.path, home);
    let Some(fb_raw) = &spec.fallback_path else {
        return (primary, None);
    };
    let fallback = expand_tilde(fb_raw, home);
    if primary.is_file() || primary.parent().is_some_and(Path::is_dir) {
        (primary, Some(fallback))
    } else if fallback.is_file() || fallback.parent().is_some_and(Path::is_dir) {
        (fallback, Some(primary))
    } else {
        (primary, Some(fallback))
    }
}

pub fn supports_prompt_cli(spec: &AgentSpec) -> bool {
    matches!(spec.id.as_str(), "codex" | "claude" | "agy" | "opencode" | "pi")
        || spec.prompt_command.as_ref().is_some_and(|c| !c.is_empty())
}

#[tauri::command]
pub fn list_registered_agents_cmd() -> Vec<Value> {
    let home = user_home();
    load_agents()
        .into_iter()
        .map(|spec| {
            let installed = is_agent_installed(&spec, home.as_deref());
            let supports_prompt = supports_prompt_cli(&spec);
            let supports_mcp = spec.mcp.is_some();
            json!({
                "id": spec.id,
                "name": spec.name,
                "shortName": spec.display_short(),
                "installed": installed,
                "supportsPrompt": supports_prompt,
                "supportsMcp": supports_mcp,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_registry_includes_opencode_and_pi_with_correct_mcp_formats() {
        let agents = builtin_agents();
        let oc = agents.iter().find(|a| a.id == "opencode").expect("opencode");
        assert_eq!(oc.mcp.as_ref().unwrap().format, McpFormat::OpencodeJson);
        assert_eq!(oc.mcp.as_ref().unwrap().root_key, "mcp");

        let pi = agents.iter().find(|a| a.id == "pi").expect("pi");
        assert_eq!(pi.mcp.as_ref().unwrap().format, McpFormat::Json);
        assert_eq!(pi.mcp.as_ref().unwrap().path, "~/.pi/agent/mcp.json");
    }

    #[test]
    fn user_agents_merge_overrides_and_appends_custom_specs() {
        let tmp = std::env::temp_dir().join("ae-test-custom-agents.json");
        let raw = r#"{
          "agents": [
            { "id": "goose", "name": "Goose CLI", "shortName": "Goose", "binaries": ["goose"],
              "mcp": { "format": "json", "path": "~/.config/goose/mcp.json" } },
            { "id": "pi", "name": "Pi Custom", "shortName": "Pi", "binaries": ["pi"] }
          ]
        }"#;
        fs::write(&tmp, raw).unwrap();
        let merged = merge_agents(builtin_agents(), load_user_agents_from(&tmp));
        let _ = fs::remove_file(&tmp);
        assert!(merged.iter().any(|a| a.id == "goose" && a.name == "Goose CLI"));
        assert_eq!(merged.iter().find(|a| a.id == "pi").unwrap().name, "Pi Custom");
    }
}

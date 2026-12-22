//! Workspace UI state persistence (`DEV-13-16`) and MCP health popover report (`DEV-13-15`).

use crate::commands::HostState;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiStateDto {
    pub active_drawer: Option<String>,
    pub graph_open: bool,
    pub graph_mode: String,
    pub recent_files: Vec<String>,
    pub active_file: Option<String>,
    pub peek_open: bool,
}

impl Default for UiStateDto {
    fn default() -> Self {
        Self {
            active_drawer: None,
            graph_open: true,
            graph_mode: "project".to_string(),
            recent_files: Vec::new(),
            active_file: None,
            peek_open: false,
        }
    }
}

fn ui_state_dir(state: &HostState) -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| state.session_dir.clone());
    base.join("agent-editor").join("ui-state")
}

fn ui_state_path(state: &HostState, workspace_id: &str) -> PathBuf {
    let safe_id: String = workspace_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    ui_state_dir(state).join(format!("{safe_id}.json"))
}

#[tauri::command]
pub fn load_ui_state(state: tauri::State<'_, HostState>) -> UiStateDto {
    let (ws_id, root, _) = state.active_workspace();
    let path = ui_state_path(&state, &ws_id);
    let Ok(raw) = fs::read_to_string(&path) else {
        return UiStateDto::default();
    };
    let mut parsed: UiStateDto = serde_json::from_str(&raw).unwrap_or_default();
    parsed.recent_files.retain(|rel| root.join(rel).is_file());
    parsed.recent_files.truncate(3);
    if let Some(af) = &parsed.active_file
        && !root.join(af).is_file()
    {
        parsed.active_file = None;
        parsed.peek_open = false;
    }
    parsed
}

#[tauri::command]
pub fn save_ui_state(state: tauri::State<'_, HostState>, mut ui_state: UiStateDto) -> Result<(), String> {
    let (ws_id, _, _) = state.active_workspace();
    ui_state.recent_files.truncate(3);
    let dir = ui_state_dir(&state);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = ui_state_path(&state, &ws_id);
    let serialized = serde_json::to_string_pretty(&ui_state).map_err(|e| e.to_string())?;
    fs::write(&path, serialized).map_err(|e| e.to_string())
}

fn recent_workspaces_path(state: &HostState) -> PathBuf {
    ui_state_dir(state)
        .parent()
        .map(|p| p.join("recent-workspaces.json"))
        .unwrap_or_else(|| ui_state_dir(state).join("recent-workspaces.json"))
}

const MIN_WINDOW_WIDTH: u32 = 640;
const MIN_WINDOW_HEIGHT: u32 = 420;
const MAX_WINDOW_WIDTH: u32 = 7680;
const MAX_WINDOW_HEIGHT: u32 = 4320;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WindowBoundsDto {
    pub width: u32,
    pub height: u32,
    pub x: Option<i32>,
    pub y: Option<i32>,
    #[serde(default)]
    pub maximized: bool,
}

impl WindowBoundsDto {
    pub fn sanitized(mut self) -> Option<Self> {
        if self.width < 320 || self.height < 240 {
            return None;
        }
        self.width = self.width.clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_WIDTH);
        self.height = self.height.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT);
        if let (Some(x), Some(y)) = (self.x, self.y)
            && (x <= -16_000 || y <= -16_000)
        {
            self.x = None;
            self.y = None;
        }
        Some(self)
    }
}

pub(crate) fn window_bounds_path(state: &HostState) -> PathBuf {
    ui_state_dir(state)
        .parent()
        .map(|p| p.join("window-state.json"))
        .unwrap_or_else(|| ui_state_dir(state).join("window-state.json"))
}

pub(crate) fn load_window_bounds(path: &std::path::Path) -> Option<WindowBoundsDto> {
    let raw = fs::read_to_string(path).ok()?;
    let parsed: WindowBoundsDto = serde_json::from_str(&raw).ok()?;
    parsed.sanitized()
}

pub(crate) fn save_window_bounds(path: &std::path::Path, bounds: &WindowBoundsDto) {
    let Some(clean) = bounds.clone().sanitized() else {
        return;
    };
    if let Ok(serialized) = serde_json::to_string_pretty(&clean) {
        let _ = write_text_atomic(path, &serialized);
    }
}

pub(crate) fn position_intersects_monitor(
    win: (i32, i32, u32, u32),
    mon: (i32, i32, u32, u32),
) -> bool {
    let (x, y, width, height) = win;
    let (mon_x, mon_y, mon_w, mon_h) = mon;
    let win_r = x.saturating_add(i32::try_from(width).unwrap_or(i32::MAX));
    let win_b = y.saturating_add(i32::try_from(height).unwrap_or(i32::MAX));
    let mon_r = mon_x.saturating_add(i32::try_from(mon_w).unwrap_or(i32::MAX));
    let mon_b = mon_y.saturating_add(i32::try_from(mon_h).unwrap_or(i32::MAX));
    let overlap_w = win_r.min(mon_r).saturating_sub(x.max(mon_x));
    let overlap_h = win_b.min(mon_b).saturating_sub(y.max(mon_y));
    overlap_w >= 120 && overlap_h >= 60
}

fn normalize_recent_list(paths: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for raw in paths {
        let clean = raw.trim();
        if clean.is_empty() || !std::path::Path::new(clean).is_dir() {
            continue;
        }
        let key = if cfg!(windows) {
            clean.replace('\\', "/").to_ascii_lowercase()
        } else {
            clean.to_string()
        };
        if seen.insert(key) {
            out.push(clean.to_string());
            if out.len() >= 8 {
                break;
            }
        }
    }
    out
}

pub(crate) fn read_recent_workspaces(state: &HostState) -> Vec<String> {
    let path = recent_workspaces_path(state);
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let parsed: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
    normalize_recent_list(parsed)
}

#[tauri::command]
pub fn load_recent_workspaces(state: tauri::State<'_, HostState>) -> Vec<String> {
    read_recent_workspaces(&state)
}

#[tauri::command]
pub fn save_recent_workspaces(
    state: tauri::State<'_, HostState>,
    paths: Vec<String>,
) -> Result<Vec<String>, String> {
    let normalized = normalize_recent_list(paths);
    let path = recent_workspaces_path(&state);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let serialized = serde_json::to_string_pretty(&normalized).map_err(|e| e.to_string())?;
    fs::write(&path, serialized).map_err(|e| e.to_string())?;
    Ok(normalized)
}

fn file_mentions_proxy(path: &std::path::Path) -> bool {
    path.is_file()
        && fs::read_to_string(path)
            .map(|s| s.contains("ae-proxy"))
            .unwrap_or(false)
}

fn build_mcp_snippet(spec: &crate::agent_registry::AgentMcpSpec, proxy_bin: &str) -> String {
    use crate::agent_registry::McpFormat;
    match spec.format {
        McpFormat::Toml => {
            let proxy_toml = serde_json::to_string(proxy_bin).unwrap_or_default();
            format!(
                "[mcp_servers.trailterm]\ncommand = {proxy_toml}\nargs = [\"--stdio\"]\nenv_vars = [\"AE_CORE_ENDPOINT\", \"AE_SESSION_TOKEN\"]"
            )
        }
        McpFormat::JsonEnv => serde_json::to_string_pretty(&json!({
            &spec.root_key: {
                "trailterm": {
                    "command": proxy_bin,
                    "args": ["--stdio"],
                    "env": {
                        "AE_CORE_ENDPOINT": "${AE_CORE_ENDPOINT:-}",
                        "AE_SESSION_TOKEN": "${AE_SESSION_TOKEN:-}"
                    }
                }
            }
        }))
        .unwrap_or_default(),
        McpFormat::Json => serde_json::to_string_pretty(&json!({
            &spec.root_key: {
                "trailterm": {
                    "command": proxy_bin,
                    "args": ["--stdio"]
                }
            }
        }))
        .unwrap_or_default(),
        McpFormat::OpencodeJson => serde_json::to_string_pretty(&json!({
            &spec.root_key: {
                "trailterm": {
                    "type": "local",
                    "command": [proxy_bin, "--stdio"],
                    "enabled": true
                }
            }
        }))
        .unwrap_or_default(),
    }
}

fn check_agent_mcp_registration(
    spec: &crate::agent_registry::AgentSpec,
    mcp: &crate::agent_registry::AgentMcpSpec,
    home: &std::path::Path,
    proxy_bin: &str,
) -> (bool, Value) {
    let (config_path, fallback_path) = crate::agent_registry::resolve_mcp_paths(mcp, home);
    let exists = config_path.is_file() || fallback_path.as_ref().is_some_and(|p| p.is_file());
    // Read-only boolean check for "ae-proxy" string ONLY; never expose file contents or secrets.
    let configured = file_mentions_proxy(&config_path)
        || fallback_path.as_deref().is_some_and(file_mentions_proxy);
    let installed = crate::agent_registry::is_agent_installed(spec, Some(home));
    let visible = installed || exists || configured;
    let dto = json!({
        "id": spec.id,
        "cli": spec.name,
        "installed": installed,
        "configExists": exists,
        "configured": configured,
        "configHint": config_path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
        "snippet": build_mcp_snippet(mcp, proxy_bin),
    });
    (visible, dto)
}

fn resolve_proxy_binary_from_exe(exe: Option<&std::path::Path>) -> (String, bool) {
    let name = if cfg!(windows) { "ae-proxy.exe" } else { "ae-proxy" };
    if let Some(dir) = exe.and_then(|p| p.parent()) {
        let sibling = dir.join(name);
        let exists = sibling.is_file();
        return (sibling.display().to_string(), exists);
    }
    (String::new(), false)
}

fn resolve_proxy_binary() -> (String, bool) {
    let exe = std::env::current_exe().ok();
    resolve_proxy_binary_from_exe(exe.as_deref())
}

#[tauri::command]
pub fn get_mcp_health_report(state: tauri::State<'_, HostState>) -> Value {
    let (ws_id, root, db_opt) = state.active_workspace();
    let (proxy_bin, proxy_bundled) = resolve_proxy_binary();
    let mut cli_checks = Vec::new();
    if let Some(h) = crate::agent_registry::user_home() {
        let all: Vec<(bool, Value)> = crate::agent_registry::load_agents()
            .into_iter()
            .filter_map(|spec| {
                let mcp = spec.mcp.clone()?;
                Some(check_agent_mcp_registration(&spec, &mcp, &h, &proxy_bin))
            })
            .collect();
        let detected: Vec<Value> = all.iter().filter(|(v, _)| *v).map(|(_, d)| d.clone()).collect();
        cli_checks = if detected.is_empty() {
            all.into_iter().map(|(_, d)| d).collect()
        } else {
            detected
        };
    }
    let recent_queries: Vec<Value> = {
        let audit_path = state.session_dir.join("audit.ndjson");
        fs::read_to_string(&audit_path)
            .map(|raw| {
                raw.lines()
                    .rev()
                    .take(3)
                    .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                    .map(|v| {
                        json!({
                            "tool": v["tool"].as_str().or_else(|| v["eventType"].as_str()).unwrap_or("mcp"),
                            "target": v["target"].as_str().or_else(|| v["workspaceId"].as_str()).unwrap_or("-"),
                            "latencyMs": v["latencyMs"].as_u64().unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let config_snippet = serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "trailterm": {
                "command": proxy_bin,
                "args": ["--stdio"],
                "env": {
                    "AE_CORE_ENDPOINT": "${AE_CORE_ENDPOINT:-}",
                    "AE_SESSION_TOKEN": "${AE_SESSION_TOKEN:-}"
                }
            }
        }
    }))
    .unwrap_or_default();
    let agy_config_snippet = serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "trailterm": {
                "command": proxy_bin,
                "args": ["--stdio"]
            }
        }
    }))
    .unwrap_or_default();
    let proxy_toml = serde_json::to_string(&proxy_bin).unwrap_or_default();
    let codex_config_snippet = format!(
        "[mcp_servers.trailterm]\ncommand = {proxy_toml}\nargs = [\"--stdio\"]\nenv_vars = [\"AE_CORE_ENDPOINT\", \"AE_SESSION_TOKEN\"]"
    );
    json!({
        "workspaceId": ws_id,
        "workspaceRoot": root.display().to_string(),
        "ipcReady": db_opt.is_some(),
        "proxyBinary": proxy_bin,
        "proxyBundled": proxy_bundled,
        "staticToolCount": ae_core::semantic::TOOL_NAMES.len(),
        "kvCachePolicy": "D-11 static tools/list",
        "cliChecks": cli_checks,
        "recentQueries": recent_queries,
        "configSnippet": config_snippet,
        "codexConfigSnippet": codex_config_snippet,
        "agyConfigSnippet": agy_config_snippet,
    })
}

fn is_trailterm_toml_header(trimmed: &str) -> bool {
    if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return false;
    }
    let inner = trimmed.trim_start_matches('[').trim_end_matches(']').trim();
    let normalized = inner.replace(['"', '\''], "");
    matches!(normalized.as_str(), "mcp_servers.trailterm" | "mcp_servers.aeditor")
        || normalized.starts_with("mcp_servers.trailterm.")
        || normalized.starts_with("mcp_servers.aeditor.")
}

fn upsert_codex_mcp_toml(raw: &str, proxy_bin: &str, enabled: bool) -> String {
    let eol = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let mut kept: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            skipping = is_trailterm_toml_header(trimmed);
            if skipping {
                while kept.last().is_some_and(|l| l.trim().is_empty()) {
                    kept.pop();
                }
                continue;
            }
        }
        if !skipping {
            kept.push(line);
        }
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    let mut out = kept.join(eol);
    if enabled {
        let proxy_toml = serde_json::to_string(proxy_bin).unwrap_or_default();
        let block = format!(
            "[mcp_servers.trailterm]{eol}command = {proxy_toml}{eol}args = [\"--stdio\"]{eol}env_vars = [\"AE_CORE_ENDPOINT\", \"AE_SESSION_TOKEN\"]"
        );
        if !out.is_empty() {
            out.push_str(eol);
            out.push_str(eol);
        }
        out.push_str(&block);
    }
    if !out.is_empty() {
        out.push_str(eol);
    }
    out
}

fn upsert_json_mcp_config(
    raw: Option<&str>,
    proxy_bin: &str,
    enabled: bool,
    format: &crate::agent_registry::McpFormat,
    root_key: &str,
) -> Result<String, String> {
    use crate::agent_registry::McpFormat;
    let mut root = match raw {
        Some(text) if !text.trim().is_empty() => serde_json::from_str::<Value>(text)
            .map_err(|e| format!("现有配置文件不是有效 JSON，已中止修改以避免损坏配置：{e}"))?,
        _ => json!({}),
    };
    let root_obj = root
        .as_object_mut()
        .ok_or_else(|| "现有配置文件根节点不是 JSON 对象，已中止修改。".to_string())?;
    let key = if root_key.trim().is_empty() { "mcpServers" } else { root_key.trim() };
    if !root_obj.contains_key(key) {
        if !enabled {
            return serde_json::to_string_pretty(&root)
                .map(|s| format!("{s}\n"))
                .map_err(|e| e.to_string());
        }
        root_obj.insert(key.into(), json!({}));
    }
    let servers = root_obj
        .get_mut(key)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("配置文件中的 {key} 字段不是 JSON 对象，已中止修改。"))?;
    servers.remove("aeditor");
    servers.remove("trailterm");
    if enabled {
        let entry = match format {
            McpFormat::JsonEnv => json!({
                "command": proxy_bin,
                "args": ["--stdio"],
                "env": {
                    "AE_CORE_ENDPOINT": "${AE_CORE_ENDPOINT:-}",
                    "AE_SESSION_TOKEN": "${AE_SESSION_TOKEN:-}"
                }
            }),
            McpFormat::OpencodeJson => json!({
                "type": "local",
                "command": [proxy_bin, "--stdio"],
                "enabled": true
            }),
            McpFormat::Json | McpFormat::Toml => json!({
                "command": proxy_bin,
                "args": ["--stdio"]
            }),
        };
        servers.insert("trailterm".into(), entry);
    }
    serde_json::to_string_pretty(&root)
        .map(|s| format!("{s}\n"))
        .map_err(|e| e.to_string())
}

fn write_text_atomic(path: &std::path::Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    }
    let tmp_name = format!(
        "{}.trailterm.{}.tmp",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("config"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    fs::write(&tmp_path, content).map_err(|e| format!("写入临时配置文件失败：{e}"))?;
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("替换配置文件失败：{err}"));
    }
    Ok(())
}

fn update_json_mcp_file(
    path: &std::path::Path,
    proxy_bin: &str,
    enabled: bool,
    format: &crate::agent_registry::McpFormat,
    root_key: &str,
) -> Result<(), String> {
    if !enabled && !path.is_file() {
        return Ok(());
    }
    let existing = if path.is_file() {
        Some(fs::read_to_string(path).map_err(|e| format!("读取配置文件失败：{e}"))?)
    } else {
        None
    };
    let next = upsert_json_mcp_config(existing.as_deref(), proxy_bin, enabled, format, root_key)?;
    write_text_atomic(path, &next)
}

#[tauri::command]
pub fn configure_cli_mcp_cmd(client: String, enabled: bool) -> Result<Value, String> {
    use crate::agent_registry::McpFormat;
    let home = crate::agent_registry::user_home().ok_or_else(|| "无法解析用户主目录路径".to_string())?;
    let (proxy_bin, proxy_bundled) = resolve_proxy_binary();
    if enabled && (proxy_bin.is_empty() || !proxy_bundled) {
        return Err("未找到配套的 ae-proxy 可执行文件，请重新构建 Release 后重试。".to_string());
    }
    let spec = crate::agent_registry::find_agent(&client)
        .ok_or_else(|| format!("不支持的 CLI 客户端：{client}"))?;
    let mcp = spec
        .mcp
        .as_ref()
        .ok_or_else(|| format!("{} 未配置 MCP 接入规则", spec.name))?;
    let (primary, fallback) = crate::agent_registry::resolve_mcp_paths(mcp, &home);
    match mcp.format {
        McpFormat::Toml => {
            if enabled || primary.is_file() {
                let existing = if primary.is_file() {
                    fs::read_to_string(&primary).map_err(|e| format!("读取配置失败：{e}"))?
                } else {
                    String::new()
                };
                let next = upsert_codex_mcp_toml(&existing, &proxy_bin, enabled);
                write_text_atomic(&primary, &next)?;
            }
        }
        McpFormat::JsonEnv | McpFormat::Json | McpFormat::OpencodeJson => {
            update_json_mcp_file(&primary, &proxy_bin, enabled, &mcp.format, &mcp.root_key)?;
            if let Some(fb) = fallback
                && fb.is_file()
                && file_mentions_proxy(&fb)
            {
                let _ = update_json_mcp_file(&fb, &proxy_bin, false, &mcp.format, &mcp.root_key);
            }
        }
    }
    Ok(json!({
        "client": spec.id,
        "enabled": enabled,
        "configHint": primary.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
    }))
}

#[cfg(test)]
mod tests {
    use super::{
        WindowBoundsDto, position_intersects_monitor, resolve_proxy_binary_from_exe,
        upsert_codex_mcp_toml, upsert_json_mcp_config,
    };
    use serde_json::Value;
    use std::path::Path;

    #[test]
    fn window_bounds_sanitizes_tiny_and_minimized_coords() {
        let tiny = WindowBoundsDto { width: 160, height: 28, x: Some(-32000), y: Some(-32000), maximized: false };
        assert!(tiny.sanitized().is_none());

        let normal = WindowBoundsDto { width: 960, height: 640, x: Some(120), y: Some(80), maximized: false };
        assert_eq!(normal.clone().sanitized(), Some(normal));

        let off_minimized = WindowBoundsDto { width: 900, height: 600, x: Some(-32000), y: Some(100), maximized: false };
        let cleaned = off_minimized.sanitized().expect("valid size");
        assert_eq!(cleaned.x, None);
        assert_eq!(cleaned.y, None);

        assert!(position_intersects_monitor((100, 100, 960, 640), (0, 0, 1920, 1080)));
        assert!(!position_intersects_monitor((3000, 100, 960, 640), (0, 0, 1920, 1080)));
    }

    #[test]
    fn proxy_path_is_always_deterministic_sibling_never_path_lookup() {
        let fake_exe = Path::new(if cfg!(windows) {
            r"C:\NonExistentTrailTermDir\TrailTerm.exe"
        } else {
            "/nonexistent-trailterm-dir/TrailTerm"
        });
        let (path, exists) = resolve_proxy_binary_from_exe(Some(fake_exe));
        assert!(!exists);
        assert!(Path::new(&path).is_absolute());
        assert!(path.ends_with(if cfg!(windows) { "ae-proxy.exe" } else { "ae-proxy" }));
        assert_eq!(resolve_proxy_binary_from_exe(None), (String::new(), false));
    }

    #[test]
    fn codex_toml_upsert_preserves_other_sections_and_cleans_legacy() {
        let raw = "# user comment\nmodel = \"o3\"\n\n[mcp_servers.aeditor]\ncommand = \"old\"\n\n[mcp_servers.other]\ncommand = \"npx\"\n";
        let added = upsert_codex_mcp_toml(raw, r"D:\ExampleRepo\ae-proxy.exe", true);
        assert!(added.contains("# user comment"));
        assert!(added.contains("model = \"o3\""));
        assert!(added.contains("[mcp_servers.other]\ncommand = \"npx\""));
        assert!(!added.contains("[mcp_servers.aeditor]"));
        assert!(added.contains("[mcp_servers.trailterm]"));
        assert!(added.contains(r#"command = "D:\\ExampleRepo\\ae-proxy.exe""#));

        let removed = upsert_codex_mcp_toml(&added, r"D:\ExampleRepo\ae-proxy.exe", false);
        assert!(removed.contains("[mcp_servers.other]\ncommand = \"npx\""));
        assert!(!removed.contains("[mcp_servers.trailterm]"));
        assert!(!removed.contains("ae-proxy"));
    }

    #[test]
    fn json_mcp_upsert_preserves_siblings_and_refuses_corrupt_json() {
        use crate::agent_registry::McpFormat;
        let raw = r#"{"numStartups": 5, "mcpServers": {"keep": {"command": "node"}, "aeditor": {"command": "old"}}}"#;
        let added = upsert_json_mcp_config(Some(raw), r"D:\ExampleRepo\ae-proxy.exe", true, &McpFormat::JsonEnv, "mcpServers").unwrap();
        let parsed: Value = serde_json::from_str(&added).unwrap();
        assert_eq!(parsed["numStartups"], 5);
        assert_eq!(parsed["mcpServers"]["keep"]["command"], "node");
        assert!(parsed["mcpServers"].get("aeditor").is_none());
        assert_eq!(parsed["mcpServers"]["trailterm"]["command"], r"D:\ExampleRepo\ae-proxy.exe");
        assert_eq!(parsed["mcpServers"]["trailterm"]["env"]["AE_CORE_ENDPOINT"], "${AE_CORE_ENDPOINT:-}");

        let agy = upsert_json_mcp_config(None, r"D:\ExampleRepo\ae-proxy.exe", true, &McpFormat::Json, "mcpServers").unwrap();
        let agy_parsed: Value = serde_json::from_str(&agy).unwrap();
        assert!(agy_parsed["mcpServers"]["trailterm"].get("env").is_none());

        let oc = upsert_json_mcp_config(None, r"D:\ExampleRepo\ae-proxy.exe", true, &McpFormat::OpencodeJson, "mcp").unwrap();
        let oc_parsed: Value = serde_json::from_str(&oc).unwrap();
        assert_eq!(oc_parsed["mcp"]["trailterm"]["type"], "local");
        assert_eq!(oc_parsed["mcp"]["trailterm"]["command"][0], r"D:\ExampleRepo\ae-proxy.exe");
        assert_eq!(oc_parsed["mcp"]["trailterm"]["command"][1], "--stdio");
        assert_eq!(oc_parsed["mcp"]["trailterm"]["enabled"], true);

        let removed = upsert_json_mcp_config(Some(&added), "", false, &McpFormat::JsonEnv, "mcpServers").unwrap();
        let removed_parsed: Value = serde_json::from_str(&removed).unwrap();
        assert!(removed_parsed["mcpServers"].get("trailterm").is_none());
        assert_eq!(removed_parsed["mcpServers"]["keep"]["command"], "node");

        assert!(upsert_json_mcp_config(Some("{broken json"), "x", true, &McpFormat::JsonEnv, "mcpServers").is_err());
    }
}

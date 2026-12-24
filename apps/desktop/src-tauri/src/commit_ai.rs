//! Semantic Git Commit Message generator:
//! Use only the saved API or CLI mode. A failed request never switches providers.
//! Sensitive files (`.env*`, `*.key`, etc.) are strictly excluded before prompt assembly.

use crate::commands::HostState;
use ae_core::git_diff::collect_workspace_git_diff;
use ae_core::git_ops::get_git_status_summary;
use ae_core::search::has_sensitive_segment;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_PROMPT_DIFF_CHARS: usize = 8000;
const API_TIMEOUT_SECS: u64 = 25;
const CLI_TIMEOUT_SECS: u64 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum AiMode {
    Api,
    Cli,
}

// Only an absent field indicates a legacy file. An explicit null is invalid.
fn deserialize_saved_mode<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<AiMode>, D::Error> {
    AiMode::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredAiConfig {
    #[serde(default, deserialize_with = "deserialize_saved_mode", skip_serializing_if = "Option::is_none")]
    mode: Option<AiMode>,
    #[serde(default)]
    api_base_url: String,
    /// Legacy plaintext field: accepted only for one-time migration and never serialized back to disk.
    #[serde(default, skip_serializing)]
    api_key: String,
    #[serde(default)]
    sealed_api_key: String,
    #[serde(default)]
    api_key_hint: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    cli_preference: String,
    #[serde(default)]
    cli_model: String,
    #[serde(default = "default_cli_effort")]
    cli_effort: String,
}

impl StoredAiConfig {
    fn mode(&self) -> AiMode {
        // Older versions inferred the mode from the API fields. Never route a
        // partial API configuration to a CLI just because one field is missing.
        self.mode.unwrap_or_else(|| {
            if self.api_base_url.trim().is_empty() && self.model.trim().is_empty() && !self.has_api_key() {
                AiMode::Cli
            } else {
                AiMode::Api
            }
        })
    }

    fn api_ready(&self) -> bool {
        self.mode() == AiMode::Api && !self.api_base_url.trim().is_empty() && !self.model.trim().is_empty()
    }

    fn public_config(&self, migration_error: Option<String>) -> Value {
        json!({
            "mode": self.mode(),
            "apiBaseUrl": self.api_base_url,
            "model": self.model,
            "cliPreference": self.cli_preference,
            "cliModel": self.cli_model,
            "cliEffort": if self.cli_effort.is_empty() { "low" } else { &self.cli_effort },
            "hasApiKey": self.has_api_key(),
            "apiKeyHint": self.key_hint(),
            "migrationError": migration_error,
        })
    }

    fn has_api_key(&self) -> bool {
        !self.sealed_api_key.trim().is_empty() || !self.api_key.trim().is_empty()
    }

    fn key_hint(&self) -> String {
        if !self.api_key_hint.trim().is_empty() {
            self.api_key_hint.clone()
        } else if !self.api_key.trim().is_empty() {
            mask_key(&self.api_key)
        } else if !self.sealed_api_key.trim().is_empty() {
            "••••••".to_string()
        } else {
            String::new()
        }
    }
}

#[cfg(windows)]
fn b64_encode(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 0x3F) as usize] as char);
        out.push(T[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 { T[((n >> 6) & 0x3F) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[(n & 0x3F) as usize] as char } else { '=' });
    }
    out
}

#[cfg(windows)]
fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !bytes.len().is_multiple_of(4) {
        return Err("invalid base64 length".to_string());
    }
    let val = |b: u8| -> Result<u32, String> {
        match b {
            b'A'..=b'Z' => Ok((b - b'A') as u32),
            b'a'..=b'z' => Ok((b - b'a' + 26) as u32),
            b'0'..=b'9' => Ok((b - b'0' + 52) as u32),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("invalid base64 byte".to_string()),
        }
    };
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for c in bytes.chunks_exact(4) {
        let a = val(c[0])?;
        let b = val(c[1])?;
        out.push(((a << 2) | (b >> 4)) as u8);
        if c[2] != b'=' {
            let d = val(c[2])?;
            out.push((((b & 0xF) << 4) | (d >> 2)) as u8);
            if c[3] != b'=' {
                let e = val(c[3])?;
                out.push((((d & 0x3) << 6) | e) as u8);
            }
        }
    }
    Ok(out)
}

#[cfg(windows)]
fn run_dpapi_ps(script: &str, stdin_bytes: &[u8]) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let root = std::env::var_os("SystemRoot").ok_or("SystemRoot missing")?;
    let ps = PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut child = Command::new(ps)
        .creation_flags(0x0800_0000)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("DPAPI helper spawn failed: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(stdin_bytes)
            .map_err(|e| format!("DPAPI stdin write failed: {e}"))?;
    }
    // Cold PowerShell startup on shared Windows runners can exceed the app deadline.
    // Keep the production deadline and exercise real DPAPI even in slow test runs.
    let timeout = if cfg!(test) { 60 } else { 10 };
    let out = wait_child_with_timeout(child, Duration::from_secs(timeout))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let brief = err.lines().next().unwrap_or("DPAPI operation failed").trim();
        return Err(brief.chars().take(140).collect());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(windows)]
fn protect_api_key(secret: &str, api_base_url: &str) -> Result<String, String> {
    let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
$raw=[Console]::In.ReadToEnd()
$nl=$raw.IndexOf("`n")
if($nl -lt 0){exit 1}
$binding=$raw.Substring(0,$nl)
$b64=$raw.Substring($nl+1).Trim()
$plain=[Convert]::FromBase64String($b64)
$entropy=[Text.Encoding]::UTF8.GetBytes("trailterm-ai-commit/v1`n"+$binding)
try {
  $cipher=[Security.Cryptography.ProtectedData]::Protect($plain,$entropy,[Security.Cryptography.DataProtectionScope]::CurrentUser)
  [Console]::Out.Write([Convert]::ToBase64String($cipher))
} finally {
  if($plain){[Array]::Clear($plain,0,$plain.Length)}
}
"#;
    let binding = api_base_url.trim();
    let payload = format!("{binding}\n{}", b64_encode(secret.as_bytes()));
    run_dpapi_ps(script, payload.as_bytes())
}

#[cfg(unix)]
fn protect_api_key(secret: &str, api_base_url: &str) -> Result<String, String> {
    ae_credentials::Scope::CommitApi(api_base_url).save(secret)
}

#[cfg(windows)]
fn unprotect_api_key(cipher_b64: &str, api_base_url: &str) -> Result<String, String> {
    let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
$raw=[Console]::In.ReadToEnd()
$nl=$raw.IndexOf("`n")
if($nl -lt 0){exit 1}
$binding=$raw.Substring(0,$nl)
$b64=$raw.Substring($nl+1).Trim()
$cipher=[Convert]::FromBase64String($b64)
$entropy=[Text.Encoding]::UTF8.GetBytes("trailterm-ai-commit/v1`n"+$binding)
$plain=[Security.Cryptography.ProtectedData]::Unprotect($cipher,$entropy,[Security.Cryptography.DataProtectionScope]::CurrentUser)
try {
  [Console]::Out.Write([Convert]::ToBase64String($plain))
} finally {
  if($plain){[Array]::Clear($plain,0,$plain.Length)}
}
"#;
    let binding = api_base_url.trim();
    let payload = format!("{binding}\n{}", cipher_b64.trim());
    let out_b64 = run_dpapi_ps(script, payload.as_bytes())?;
    let bytes = b64_decode(&out_b64)?;
    String::from_utf8(bytes).map_err(|_| "invalid utf8 in decrypted API key".to_string())
}

#[cfg(unix)]
fn unprotect_api_key(reference: &str, api_base_url: &str) -> Result<String, String> {
    ae_credentials::Scope::CommitApi(api_base_url).read(reference)
}

fn commit_config(path: &Path, old: &StoredAiConfig, cfg: &StoredAiConfig) -> Result<(), String> {
    #[cfg(unix)]
    {
        use ae_credentials::{Scope::CommitApi, commit_change};
        commit_change(
            (CommitApi(&old.api_base_url), &old.sealed_api_key),
            (CommitApi(&cfg.api_base_url), &cfg.sealed_api_key),
            || write_config_atomic(path, cfg),
        )
    }
    #[cfg(windows)]
    {
        let _ = old;
        write_config_atomic(path, cfg)
    }
}

fn write_config_atomic(path: &Path, cfg: &StoredAiConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let raw = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), temp_nonce()));
    let mut file = fs::File::create_new(&tmp).map_err(|e| e.to_string())?;
    let written = file.write_all(raw.as_bytes()).and_then(|_| file.sync_all());
    drop(file);
    // Same-directory replacement. Never unlink the destination or copy a plaintext key to .bak.
    written.and_then(|_| fs::rename(&tmp, path)).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

fn default_cli_pref() -> String {
    "auto".to_string()
}

fn default_cli_effort() -> String {
    "low".to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveAiConfigInput {
    mode: AiMode,
    pub api_base_url: String,
    pub api_key: Option<String>,
    pub clear_api_key: Option<bool>,
    pub model: String,
    pub cli_preference: Option<String>,
    pub cli_model: Option<String>,
    pub cli_effort: Option<String>,
}

fn config_path(state: &HostState) -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| state.session_dir.clone());
    base.join("agent-editor").join("ai-commit-config.json")
}

// Migration and explicit saves must not overwrite each other's changes.
static CONFIG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn read_config_file(path: &Path) -> Result<StoredAiConfig, String> {
    match fs::read_to_string(path) {
        Ok(raw) if raw.trim_start().starts_with('{') => {
            let mut cfg: StoredAiConfig = serde_json::from_str(&raw)
                .map_err(|_| "Invalid AI configuration".to_string())?;
            if cfg.cli_preference.trim().is_empty() {
                if cfg.mode() == AiMode::Cli {
                    return Err("Missing AI CLI preference".into());
                }
                cfg.cli_preference = default_cli_pref();
            }
            Ok(cfg)
        }
        Ok(_) => Err("Invalid AI configuration".into()),
        // A dangling config symlink also returns NotFound when read.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
            && fs::symlink_metadata(path).is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(StoredAiConfig {
                mode: Some(AiMode::Cli),
                cli_preference: default_cli_pref(),
                cli_effort: default_cli_effort(),
                ..StoredAiConfig::default()
            })
        }
        Err(e) => Err(e.to_string()),
    }
}

fn read_stored_config_with_status(path: &Path) -> Result<(StoredAiConfig, Option<String>), String> {
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut cfg = read_config_file(path)?;
    let mut migration_error: Option<String> = None;
    // One-time transparent migration from legacy plaintext `apiKey` to an OS-protected credential.
    if cfg.sealed_api_key.trim().is_empty() && !cfg.api_key.trim().is_empty() {
        let legacy = cfg.api_key.trim().to_string();
        match protect_api_key(&legacy, &cfg.api_base_url) {
            Ok(sealed) => {
                let mut migrated = cfg.clone();
                migrated.sealed_api_key = sealed;
                migrated.api_key_hint = mask_key(&legacy);
                migrated.api_key.clear();
                match commit_config(path, &cfg, &migrated) {
                    Ok(()) => {
                        cfg = migrated;
                    }
                    Err(e) => {
                        migration_error = Some(format!(
                            "旧版明文 API Key 加密迁移写回失败（请解除文件占用后重新保存密钥）: {e}"
                        ));
                    }
                }
            }
            Err(e) => {
                migration_error = Some(format!(
                    "旧版明文 API Key 无法通过系统凭据加密迁移（请重新保存或清除密钥）: {e}"
                ));
            }
        }
    }
    Ok((cfg, migration_error))
}

fn read_stored_config_at(path: &Path) -> Result<StoredAiConfig, String> {
    let (cfg, migration_error) = read_stored_config_with_status(path)?;
    match migration_error {
        Some(error) => Err(error),
        None => Ok(cfg),
    }
}

fn read_stored_config(state: &HostState) -> Result<StoredAiConfig, String> {
    read_stored_config_at(&config_path(state))
}

fn resolve_runtime_api_key(cfg: &StoredAiConfig) -> Result<String, String> {
    if !cfg.sealed_api_key.trim().is_empty() {
        return unprotect_api_key(&cfg.sealed_api_key, &cfg.api_base_url)
            .map_err(|e| format!("无法读取系统保存的 API Key: {e}"));
    }
    if !cfg.api_key.trim().is_empty() {
        return Err("旧版明文 API Key 尚未完成安全迁移，请重新保存或清除密钥".into());
    }
    Ok(String::new())
}

fn save_config_at(path: &Path, input: SaveAiConfigInput) -> Result<StoredAiConfig, String> {
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let old = read_config_file(path)?;
    let mut cfg = old.clone();
    // Clearing a key is an independent action, even for an incomplete legacy configuration.
    if input.clear_api_key.unwrap_or(false) {
        cfg.mode = Some(old.mode());
        cfg.api_key.clear();
        cfg.sealed_api_key.clear();
        cfg.api_key_hint.clear();
        commit_config(path, &old, &cfg)?;
        return Ok(cfg);
    }
    cfg.mode = Some(input.mode);
    match input.mode {
        AiMode::Api => {
            cfg.api_base_url = validate_api_base_url(&input.api_base_url)?;
            cfg.model = input.model.trim().to_string();
            if cfg.model.is_empty() {
                return Err("API model is required".into());
            }
        }
        AiMode::Cli => {
            let pref = input.cli_preference.as_deref().unwrap_or_default().trim().to_ascii_lowercase();
            if pref != "auto" && !crate::agent_registry::find_agent(&pref)
                .is_some_and(|spec| crate::agent_registry::supports_prompt_cli(&spec))
            {
                return Err("Invalid AI CLI preference".into());
            }
            cfg.cli_preference = pref;
            if let Some(cm) = input.cli_model {
                cfg.cli_model = cm.trim().to_string();
            }
            if let Some(ce) = input.cli_effort {
                let e = ce.trim().to_ascii_lowercase();
                if matches!(e.as_str(), "low" | "medium" | "high" | "xhigh" | "max" | "default") {
                    cfg.cli_effort = e;
                }
            }
        }
    }
    if input.mode == AiMode::Api
        && let Some(key) = input.api_key
        && !key.trim().is_empty()
    {
        let trimmed = key.trim();
        cfg.sealed_api_key = protect_api_key(trimmed, &cfg.api_base_url)?;
        cfg.api_key_hint = mask_key(trimmed);
        cfg.api_key.clear();
    } else if cfg.sealed_api_key.is_empty() && !cfg.api_key.trim().is_empty() {
        // A failed legacy migration must never silently discard the key on a model-only save.
        cfg.sealed_api_key = protect_api_key(cfg.api_key.trim(), &cfg.api_base_url)?;
        cfg.api_key_hint = mask_key(cfg.api_key.trim());
        cfg.api_key.clear();
    } else if !cfg.sealed_api_key.trim().is_empty()
        && old.api_base_url.trim() != cfg.api_base_url.trim()
    {
        // Re-bind the protected credential when API Base URL changes while keeping existing key.
        let plain = unprotect_api_key(&cfg.sealed_api_key, &old.api_base_url)
            .map_err(|_| "修改 API Base URL 时无法解密旧密钥，请重新输入 API Key".to_string())?;
        cfg.sealed_api_key = protect_api_key(&plain, &cfg.api_base_url)?;
        cfg.api_key_hint = mask_key(&plain);
        cfg.api_key.clear();
    }
    commit_config(path, &old, &cfg)?;
    Ok(cfg)
}

fn mask_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••••".to_string();
    }
    let head: String = chars[..3].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••{tail}")
}

#[tauri::command]
pub async fn load_ai_commit_config(state: tauri::State<'_, HostState>) -> Result<Value, String> {
    let path = config_path(&state);
    let (cfg, migration_error) = tauri::async_runtime::spawn_blocking(move || read_stored_config_with_status(&path))
        .await.map_err(|e| e.to_string())??;
    Ok(cfg.public_config(migration_error))
}

#[tauri::command]
pub async fn save_ai_commit_config(
    state: tauri::State<'_, HostState>,
    input: SaveAiConfigInput,
) -> Result<Value, String> {
    let path = config_path(&state);
    let cfg = tauri::async_runtime::spawn_blocking(move || save_config_at(&path, input))
        .await.map_err(|e| e.to_string())??;
    Ok(cfg.public_config(None))
}

fn build_diff_context(workspace_id: &str, root: &Path) -> Result<String, String> {
    let status = get_git_status_summary(root).map_err(|e| e.message)?;
    if !status.is_git_repo {
        return Err("Current workspace is not a Git repository".to_string());
    }
    let active_list = if !status.staged.is_empty() {
        &status.staged
    } else {
        &status.unstaged
    };
    let active_paths: HashSet<String> = active_list
        .iter()
        .filter(|f| !has_sensitive_segment(&f.relative_path))
        .map(|f| f.relative_path.clone())
        .collect();
    if active_paths.is_empty() {
        return Err("No non-sensitive changes found to summarize".to_string());
    }

    let report = collect_workspace_git_diff(workspace_id, root).map_err(|e| e.message)?;
    let mut out = String::new();
    out.push_str("Changed files:\n");
    for f in active_list {
        if !active_paths.contains(&f.relative_path) {
            continue;
        }
        out.push_str(&format!("- [{}] {}\n", f.status, f.relative_path));
    }

    out.push_str("\nDiff snippets:\n");
    for df in &report.files {
        if !active_paths.contains(&df.relative_path) {
            continue;
        }
        if df.relative_path.ends_with("Cargo.lock") || df.relative_path.ends_with("package-lock.json") {
            out.push_str(&format!("\n--- {} (+{}/-{}, lockfile omitted)\n", df.relative_path, df.added_lines, df.removed_lines));
            continue;
        }
        let header = format!("\n--- {} (+{}/-{})\n", df.relative_path, df.added_lines, df.removed_lines);
        if out.len() + header.len() >= MAX_PROMPT_DIFF_CHARS {
            break;
        }
        out.push_str(&header);
        for h in &df.hunks {
            for l in &h.lines {
                if l.kind == "context" {
                    continue;
                }
                let prefix = if l.kind == "add" { '+' } else { '-' };
                let line_str = format!("{prefix}{}\n", l.text);
                if out.len() + line_str.len() >= MAX_PROMPT_DIFF_CHARS {
                    break;
                }
                out.push_str(&line_str);
            }
            if out.len() >= MAX_PROMPT_DIFF_CHARS {
                break;
            }
        }
    }
    Ok(out)
}

fn build_prompt(diff_ctx: &str, locale: &str) -> (String, String) {
    let is_zh = locale.to_ascii_lowercase().starts_with("zh");
    let sys = if is_zh {
        "你是资深软件工程师。请根据提供的 Git 改动总结出**一条**高质量中文 Conventional Commit 提交说明，准确概括核心功能或修复意图，格式：<type>(<scope>): <中文功能摘要>（例如：feat(checkpoint): 新增 AI 安全检查点一键倒流、删除清空与主分支基线对比）。严格要求：只输出这一行提交说明，不要包含引号、Markdown 代码块、解释文字或文件列表。"
    } else {
        "You are a senior software engineer. Summarize the provided Git changes into ONE concise, high-signal Conventional Commit subject line in English capturing the actual feature or fix intent, format: <type>(<scope>): <concise summary> (e.g. feat(checkpoint): add AI safety checkpoints with pre_restore rollback, delete, and baseline diff). Strict rules: output ONLY that single line — no quotes, no markdown fences, no commentary, and no file list."
    };
    (sys.to_string(), diff_ctx.to_string())
}

fn sanitize_commit_output(raw: &str) -> Option<String> {
    let mut lines: Vec<&str> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("```") {
            continue;
        }
        lines.push(trimmed);
    }
    let first = lines.first().copied()?;
    let cleaned = first
        .trim_matches('`')
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_string();
    if cleaned.is_empty() { None } else { Some(cleaned) }
}

fn resolve_chat_completions_url(base: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    if b.ends_with("/chat/completions") {
        b.to_string()
    } else if b.ends_with("/v1") {
        format!("{b}/chat/completions")
    } else {
        format!("{b}/v1/chat/completions")
    }
}

fn wait_child_with_timeout(
    mut child: std::process::Child,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    // A full pipe can block the child before it exits. Drain both while waiting.
    let stdout = drain_child_pipe(child.stdout.take());
    let stderr = drain_child_pipe(child.stderr.take());
    drop(child.stdin.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("timed out after {}s", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let collect = |reader: std::thread::JoinHandle<std::io::Result<Vec<u8>>>| {
        reader.join()
            .map_err(|_| "AI output reader failed".to_string())?
            .map_err(|e| e.to_string())
    };
    Ok(std::process::Output {
        status,
        stdout: collect(stdout)?,
        stderr: collect(stderr)?,
    })
}

fn drain_child_pipe<R: Read + Send + 'static>(
    pipe: Option<R>,
) -> std::thread::JoinHandle<std::io::Result<Vec<u8>>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            pipe.read_to_end(&mut bytes)?;
        }
        Ok(bytes)
    })
}

fn temp_nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn validate_api_base_url(base: &str) -> Result<String, String> {
    let trimmed = base.trim();
    if trimmed.is_empty() {
        return Err("API Base URL is empty".to_string());
    }
    if trimmed.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0') || b.is_ascii_whitespace()) {
        return Err("API Base URL contains illegal whitespace or control characters".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("API Base URL must start with http:// or https://".to_string());
    }
    Ok(trimmed.to_string())
}

fn build_curl_auth_config(runtime_key: &str) -> Result<String, String> {
    if runtime_key.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0')) {
        return Err("API key contains illegal control characters".to_string());
    }
    let mut cfg = String::from("header = \"Content-Type: application/json\"\n");
    if !runtime_key.is_empty() {
        let safe_key = runtime_key.replace('\\', "\\\\").replace('"', "\\\"");
        cfg.push_str(&format!("header = \"Authorization: Bearer {safe_key}\"\n"));
    }
    Ok(cfg)
}

fn call_openai_compat_api(
    cfg: &StoredAiConfig,
    sys_prompt: &str,
    user_prompt: &str,
    max_tokens: u32,
    single_line: bool,
) -> Result<String, String> {
    let safe_base = validate_api_base_url(&cfg.api_base_url)?;
    let url = resolve_chat_completions_url(&safe_base);
    let body = json!({
        "model": cfg.model,
        "temperature": 0.2,
        "max_tokens": max_tokens,
        "messages": [
            { "role": "system", "content": sys_prompt },
            { "role": "user", "content": user_prompt },
        ]
    });
    let nonce = temp_nonce();
    let body_path = std::env::temp_dir().join(format!("ae-ai-body-{}-{nonce}.json", std::process::id()));
    let mut body_file = fs::File::create_new(&body_path).map_err(|e| e.to_string())?;
    body_file.write_all(body.to_string().as_bytes()).map_err(|e| {
        let _ = fs::remove_file(&body_path);
        e.to_string()
    })?;
    drop(body_file);
    let runtime_key = resolve_runtime_api_key(cfg).inspect_err(|_| {
        let _ = fs::remove_file(&body_path);
    })?;
    let curl_cfg = build_curl_auth_config(&runtime_key).inspect_err(|_| {
        let _ = fs::remove_file(&body_path);
    })?;

    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl_bin);
    cmd.args([
        "-sS",
        "--fail-with-body",
        "--proto",
        "=http,https",
        "--proto-redir",
        "=http,https",
        "--max-time",
        &API_TIMEOUT_SECS.to_string(),
        "-X",
        "POST",
        "-K",
        "-",
    ])
    .arg("--data-binary")
    .arg(format!("@{}", body_path.display()))
    .arg("--")
    .arg(&url)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let child_res = cmd.spawn().map_err(|e| format!("curl spawn failed: {e}"));
    let res = match child_res {
        Ok(mut child) => {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(curl_cfg.as_bytes());
            }
            wait_child_with_timeout(child, Duration::from_secs(API_TIMEOUT_SECS + 3))
        }
        Err(e) => Err(e),
    };
    let _ = fs::remove_file(&body_path);

    let out = res?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stdout.is_empty() { stdout } else { stderr };
        return Err(format!("API error: {}", detail.chars().take(240).collect::<String>()));
    }
    let parsed: Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("Invalid API JSON: {e}"))?;
    let content = parsed["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| "API returned empty choices[0].message.content".to_string())?;
    if single_line {
        sanitize_commit_output(content).ok_or_else(|| "API returned blank commit message".to_string())
    } else {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            Err("API returned blank response".to_string())
        } else {
            Ok(trimmed.to_string())
        }
    }
}

fn clean_output(raw: &str, single_line: bool) -> Option<String> {
    if single_line {
        sanitize_commit_output(raw)
    } else {
        let trimmed = raw.trim();
        if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
    }
}

fn validate_cli_model(model: &str) -> Result<Option<String>, String> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 128 || trimmed.starts_with('-') {
        return Err("Invalid CLI model name".to_string());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':' | b'@' | b'+'))
    {
        return Err("CLI model name contains unsupported characters".to_string());
    }
    Ok(Some(trimmed.to_string()))
}

#[cfg(any(windows, test))]
fn extract_npm_shim_script(cmd_path: &Path) -> Option<PathBuf> {
    let content = fs::read_to_string(cmd_path).ok()?;
    let parent = cmd_path.parent()?;
    for raw_tok in content.split_whitespace() {
        let tok = raw_tok.trim_matches(|c| c == '"' || c == '\'');
        let lower = tok.to_ascii_lowercase();
        let Some(rel) = lower
            .strip_prefix("%dp0%\\")
            .or_else(|| lower.strip_prefix("%~dp0\\"))
            .or_else(|| lower.strip_prefix("%~dp0"))
            .map(|_| {
                let start = lower.find("dp0").map(|i| i + 3).unwrap_or(0);
                tok[start..].trim_start_matches(['%', '\\', '/'])
            })
        else {
            continue;
        };
        let rel_lower = rel.to_ascii_lowercase();
        if !(rel_lower.ends_with(".js") || rel_lower.ends_with(".mjs") || rel_lower.ends_with(".cjs")) {
            continue;
        }
        let mut candidate = parent.to_path_buf();
        if rel.split(['\\', '/']).any(|s| s == "..") {
            continue;
        }
        for seg in rel.split(['\\', '/']).filter(|s| !s.is_empty()) {
            candidate.push(seg);
        }
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(windows)]
fn resolve_cli_executable(bin: &str) -> Result<(PathBuf, Vec<String>, bool), String> {
    let Some(path_var) = std::env::var_os("PATH") else {
        return Err(format!("{bin} not found on PATH"));
    };
    let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
    let exe_name = if bin.to_ascii_lowercase().ends_with(".exe") {
        bin.to_string()
    } else {
        format!("{bin}.exe")
    };
    for dir in &dirs {
        let cand = dir.join(&exe_name);
        if cand.is_file() {
            return Ok((cand, Vec::new(), false));
        }
    }
    for ext in [".cmd", ".bat"] {
        let shim_name = format!("{bin}{ext}");
        for dir in &dirs {
            let shim = dir.join(&shim_name);
            if !shim.is_file() {
                continue;
            }
            if let Some(script) = extract_npm_shim_script(&shim) {
                let local_node = dir.join("node.exe");
                let node_exe = if local_node.is_file() {
                    Some(local_node)
                } else {
                    dirs.iter().map(|d| d.join("node.exe")).find(|p| p.is_file())
                };
                if let Some(node) = node_exe {
                    return Ok((node, vec![script.to_string_lossy().into_owned()], false));
                }
            }
            return Ok((shim, Vec::new(), true));
        }
    }
    Err(format!("{bin} not found on PATH"))
}

#[cfg(not(windows))]
fn resolve_cli_executable(bin: &str) -> Result<(PathBuf, Vec<String>, bool), String> {
    let program = crate::unix_cli::find(bin).ok_or_else(|| format!("{bin} CLI not found or not executable"))?;
    Ok((program, Vec::new(), false))
}

fn ensure_safe_argv_prompt(is_batch: bool, bin: &str) -> Result<(), String> {
    if is_batch {
        return Err(format!(
            "{bin} resolves to a Windows batch shim (.cmd/.bat); refusing to pass untrusted repository diff via command-line arguments. Configure an API endpoint or install a native/Node CLI."
        ));
    }
    Ok(())
}

fn call_claude_cli(cwd: &Path, full_prompt: &str, cli_model: &str, cli_effort: &str, single_line: bool) -> Result<String, String> {
    let model = validate_cli_model(cli_model)?;
    let (program, prefix_args, _is_batch) = resolve_cli_executable("claude")?;
    let mut cmd = crate::agent_registry::cli_command(&program);
    cmd.args(&prefix_args)
        .args(["-p", "--no-session-persistence", "--output-format", "text", "--tools", ""]);
    if let Some(m) = model.as_deref() {
        cmd.args(["--model", m]);
    }
    if matches!(cli_effort, "low" | "medium" | "high") {
        cmd.args(["--effort", cli_effort]);
    }
    cmd.current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("claude unavailable: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(full_prompt.as_bytes());
    }
    let out = wait_child_with_timeout(child, Duration::from_secs(CLI_TIMEOUT_SECS))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("claude failed: {}", err.chars().take(200).collect::<String>()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    clean_output(&text, single_line).ok_or_else(|| "claude returned empty output".to_string())
}

fn call_codex_cli(cwd: &Path, full_prompt: &str, cli_model: &str, cli_effort: &str, single_line: bool) -> Result<String, String> {
    let model = validate_cli_model(cli_model)?;
    let (program, prefix_args, _is_batch) = resolve_cli_executable("codex")?;
    let out_path = std::env::temp_dir().join(format!("ae-codex-commit-{}.txt", temp_nonce()));
    let mut cmd = crate::agent_registry::cli_command(&program);
    cmd.args(&prefix_args).args([
        "exec", "--ephemeral", "--sandbox", "read-only",
        "--skip-git-repo-check", "--color", "never",
    ]);
    if let Some(m) = model.as_deref() {
        cmd.args(["-m", m]);
    }
    if matches!(cli_effort, "low" | "medium" | "high" | "xhigh" | "max") {
        cmd.args(["-c", &format!("model_reasoning_effort=\"{cli_effort}\"")]);
    }
    cmd.arg("-o").arg(&out_path).arg("-");
    cmd.current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("codex unavailable: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(full_prompt.as_bytes());
    }
    let out = wait_child_with_timeout(child, Duration::from_secs(CLI_TIMEOUT_SECS));
    let file_msg = fs::read_to_string(&out_path).ok();
    let _ = fs::remove_file(&out_path);

    let out = out?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("codex failed: {}", err.chars().take(200).collect::<String>()));
    }
    let raw = file_msg.unwrap_or_else(|| String::from_utf8_lossy(&out.stdout).into_owned());
    clean_output(&raw, single_line).ok_or_else(|| "codex returned empty output".to_string())
}

fn call_agy_cli(cwd: &Path, full_prompt: &str, cli_model: &str, single_line: bool) -> Result<String, String> {
    let bin = if crate::cli_models::is_cli_on_path("agy") {
        "agy"
    } else if crate::cli_models::is_cli_on_path("gemini") {
        "gemini"
    } else {
        return Err("agy/gemini CLI not found on PATH".to_string());
    };
    let model = validate_cli_model(cli_model)?;
    let (program, prefix_args, is_batch) = resolve_cli_executable(bin)?;
    ensure_safe_argv_prompt(is_batch, bin)?;
    let mut cmd = crate::agent_registry::cli_command(&program);
    cmd.args(&prefix_args);
    if let Some(m) = model.as_deref() {
        cmd.args(["-m", m]);
    }
    cmd.args(["-p", full_prompt])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let child = cmd.spawn().map_err(|e| format!("{bin} unavailable: {e}"))?;
    let out = wait_child_with_timeout(child, Duration::from_secs(CLI_TIMEOUT_SECS))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("{bin} failed: {}", err.chars().take(200).collect::<String>()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    clean_output(&text, single_line).ok_or_else(|| format!("{bin} returned empty output"))
}

fn call_opencode_cli(cwd: &Path, full_prompt: &str, cli_model: &str, single_line: bool) -> Result<String, String> {
    if !crate::agent_registry::is_binary_in_path_env("opencode") {
        return Err("opencode CLI not found on PATH".to_string());
    }
    let model = validate_cli_model(cli_model)?;
    let (program, prefix_args, is_batch) = resolve_cli_executable("opencode")?;
    ensure_safe_argv_prompt(is_batch, "opencode")?;
    let mut cmd = crate::agent_registry::cli_command(&program);
    cmd.args(&prefix_args).arg("run");
    if let Some(m) = model.as_deref() {
        cmd.args(["-m", m]);
    }
    cmd.arg(full_prompt)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let child = cmd.spawn().map_err(|e| format!("opencode unavailable: {e}"))?;
    let out = wait_child_with_timeout(child, Duration::from_secs(CLI_TIMEOUT_SECS))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("opencode failed: {}", err.chars().take(200).collect::<String>()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    clean_output(&text, single_line).ok_or_else(|| "opencode returned empty output".to_string())
}

fn call_pi_cli(cwd: &Path, full_prompt: &str, cli_model: &str, single_line: bool) -> Result<String, String> {
    if !crate::agent_registry::is_binary_in_path_env("pi") {
        return Err("pi CLI not found on PATH".to_string());
    }
    let model = validate_cli_model(cli_model)?;
    let (program, prefix_args, is_batch) = resolve_cli_executable("pi")?;
    ensure_safe_argv_prompt(is_batch, "pi")?;
    let mut cmd = crate::agent_registry::cli_command(&program);
    cmd.args(&prefix_args).arg("--no-tools");
    if let Some(m) = model.as_deref() {
        cmd.args(["--model", m]);
    }
    cmd.args(["-p", full_prompt])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let child = cmd.spawn().map_err(|e| format!("pi unavailable: {e}"))?;
    let out = wait_child_with_timeout(child, Duration::from_secs(CLI_TIMEOUT_SECS))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("pi failed: {}", err.chars().take(200).collect::<String>()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    clean_output(&text, single_line).ok_or_else(|| "pi returned empty output".to_string())
}

fn call_custom_prompt_cli(
    cwd: &Path,
    spec: &crate::agent_registry::AgentSpec,
    full_prompt: &str,
    single_line: bool,
) -> Result<String, String> {
    let args = spec
        .prompt_command
        .as_deref()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| format!("{} has no promptCommand configured", spec.name))?;
    let mut used_placeholder = false;
    let resolved: Vec<String> = args
        .iter()
        .map(|part| {
            if part.contains("{prompt}") {
                used_placeholder = true;
                part.replace("{prompt}", full_prompt)
            } else {
                part.clone()
            }
        })
        .collect();
    #[cfg(windows)]
    if used_placeholder {
        let bin_lower = resolved[0].to_ascii_lowercase();
        if bin_lower == "cmd"
            || bin_lower == "cmd.exe"
            || bin_lower.ends_with("\\cmd.exe")
            || bin_lower.ends_with(".cmd")
            || bin_lower.ends_with(".bat")
        {
            return Err(format!(
                "Refusing to interpolate repository diff into Windows shell/batch command '{}'",
                resolved[0]
            ));
        }
    }
    let mut cmd = crate::agent_registry::cli_command(&resolved[0]);
    cmd.args(&resolved[1..])
        .current_dir(cwd)
        .stdin(if used_placeholder { Stdio::null() } else { Stdio::piped() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("{} unavailable: {e}", spec.id))?;
    if !used_placeholder
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(full_prompt.as_bytes());
    }
    let out = wait_child_with_timeout(child, Duration::from_secs(CLI_TIMEOUT_SECS))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("{} failed: {}", spec.id, err.chars().take(200).collect::<String>()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    clean_output(&text, single_line).ok_or_else(|| format!("{} returned empty output", spec.id))
}

/// Workspace handoffs send the bounded prompt to the configured API without launching a CLI in the repo.
pub(crate) fn analyze_workspace_handoff(
    state: &HostState,
    system: &str,
    prompt: &str,
) -> Result<String, &'static str> {
    let cfg = read_stored_config(state).map_err(|_| "workspace_ai_config_failed")?;
    if !cfg.api_ready() {
        return Err("workspace_ai_not_configured");
    }
    call_openai_compat_api(&cfg, system, prompt, 1300, false).map_err(|_| "workspace_ai_request_failed")
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AiRoute {
    Api,
    Cli(String),
}

fn is_cli_installed(cli: &str) -> bool {
    if cli == "agy" {
        resolve_cli_executable("agy").is_ok() || resolve_cli_executable("gemini").is_ok()
    } else {
        resolve_cli_executable(cli).is_ok()
    }
}

fn select_ai_route(cfg: &StoredAiConfig, has_cli: impl Fn(&str) -> bool) -> Result<AiRoute, String> {
    if cfg.mode() == AiMode::Api {
        if !cfg.api_ready() {
            return Err("API Base URL and Model must both be configured in API mode".to_string());
        }
        return Ok(AiRoute::Api);
    }
    let pref = cfg.cli_preference.trim().to_ascii_lowercase();
    if pref.is_empty() {
        return Err("Missing AI CLI preference".into());
    }
    if pref != "auto" {
        return Ok(AiRoute::Cli(pref));
    }
    for cli in ["claude", "codex", "agy", "opencode", "pi"] {
        if has_cli(cli) {
            return Ok(AiRoute::Cli(cli.to_string()));
        }
    }
    Err("No installed local AI CLI found (configure an API endpoint or install claude/codex/agy/opencode/pi)".to_string())
}

fn dispatch_ai_route<FApi, FCli>(
    cfg: &StoredAiConfig,
    has_cli: impl Fn(&str) -> bool,
    call_api: FApi,
    call_cli: FCli,
) -> Result<(String, String, Value, Value), String>
where
    FApi: FnOnce() -> Result<String, String>,
    FCli: FnOnce(&str) -> Result<String, String>,
{
    match select_ai_route(cfg, has_cli)? {
        AiRoute::Api => call_api()
            .map(|msg| (msg, "api".to_string(), json!(cfg.model), Value::Null))
            .map_err(|e| format!("API: {e}")),
        AiRoute::Cli(cli) => {
            let effort = if cfg.cli_effort.is_empty() { "low" } else { cfg.cli_effort.as_str() };
            let model_note = if cfg.cli_model.trim().is_empty() {
                Value::Null
            } else {
                Value::String(cfg.cli_model.trim().to_string())
            };
            call_cli(&cli)
                .map(|msg| (msg, cli.clone(), model_note, json!(effort)))
                .map_err(|e| format!("{cli}: {e}"))
        }
    }
}

pub(crate) fn run_configured_ai_prompt(
    state: &HostState,
    root: &Path,
    sys_prompt: &str,
    user_prompt: &str,
    max_tokens: u32,
    single_line: bool,
) -> Result<Value, String> {
    let t0 = Instant::now();
    let cfg = read_stored_config(state)?;
    let combined = format!("{sys_prompt}\n\n{user_prompt}");
    let effort = if cfg.cli_effort.is_empty() { "low" } else { cfg.cli_effort.as_str() };

    let (msg, provider, model, effort_val) = dispatch_ai_route(
        &cfg,
        is_cli_installed,
        || call_openai_compat_api(&cfg, sys_prompt, user_prompt, max_tokens, single_line),
        |cli| match cli {
            "claude" => call_claude_cli(root, &combined, &cfg.cli_model, effort, single_line),
            "codex" => call_codex_cli(root, &combined, &cfg.cli_model, effort, single_line),
            "agy" => call_agy_cli(root, &combined, &cfg.cli_model, single_line),
            "opencode" => call_opencode_cli(root, &combined, &cfg.cli_model, single_line),
            "pi" => call_pi_cli(root, &combined, &cfg.cli_model, single_line),
            other => match crate::agent_registry::find_agent(other) {
                Some(spec) => call_custom_prompt_cli(root, &spec, &combined, single_line),
                None => Err(format!("unsupported CLI '{other}'")),
            },
        },
    )?;

    Ok(json!({
        "message": msg,
        "provider": provider,
        "model": model,
        "effort": effort_val,
        "elapsedMs": t0.elapsed().as_millis() as u64,
    }))
}

#[tauri::command]
pub async fn git_generate_commit_message_cmd(
    state: tauri::State<'_, HostState>,
    locale: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    let (ws_id, root, _) = host.active_workspace();

    tauri::async_runtime::spawn_blocking(move || {
        let diff_ctx = build_diff_context(&ws_id, &root)?;
        let (sys_prompt, user_prompt) = build_prompt(&diff_ctx, &locale);
        run_configured_ai_prompt(&host, &root, &sys_prompt, &user_prompt, 120, true)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn ai_wait_drains_both_output_pipes() {
        // Exercise pipe backpressure without a second PowerShell cold start.
        let dir = std::env::temp_dir().join(format!("ae-ai-pipes-{}", temp_nonce()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("out.txt"), vec![b'x'; 65536]).unwrap();
        fs::write(dir.join("err.txt"), vec![b'y'; 65536]).unwrap();
        let child = Command::new("cmd.exe")
            .current_dir(&dir)
            .args(["/D", "/Q", "/C", "type out.txt & type err.txt 1>&2"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let result = wait_child_with_timeout(child, Duration::from_secs(10));
        fs::remove_file(dir.join("out.txt")).unwrap();
        fs::remove_file(dir.join("err.txt")).unwrap();
        fs::remove_dir(dir).unwrap();
        let output = result.unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, vec![b'x'; 65536]);
        assert_eq!(output.stderr, vec![b'y'; 65536]);
    }

    #[test]
    fn sanitize_and_url_resolution_work_cleanly() {
        assert_eq!(
            resolve_chat_completions_url("https://api.deepseek.com"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_completions_url("http://localhost:11434/v1/"),
            "http://localhost:11434/v1/chat/completions"
        );
        assert_eq!(
            sanitize_commit_output("```\n\"feat(git): 新增语义化提交说明生成\"\n```"),
            Some("feat(git): 新增语义化提交说明生成".to_string())
        );
        assert_eq!(mask_key("sk-1234567890abcdef"), "sk-••••cdef");
    }

    #[test]
    fn only_a_missing_config_defaults_to_auto_cli() {
        let dir = std::env::temp_dir().join(format!("ae-ai-read-{}", temp_nonce()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.json");
        let fresh = read_stored_config_at(&path).unwrap();
        assert_eq!(fresh.public_config(None)["mode"], "cli");
        assert_eq!(fresh.cli_preference, "auto");
        assert!(read_stored_config_at(&dir).is_err());
        for invalid in [
            "{", "{}", "[]", r#"{"model":42}"#,
            r#"{"mode":"unknown","cliPreference":"auto"}"#,
            r#"{"mode":null,"cliPreference":"auto"}"#,
            r#"{"mode":"cli","cliPreference":" "}"#,
            r#"{"modeTypo":"api","cliPreference":"auto"}"#,
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(read_stored_config_at(&path).is_err());
            assert!(read_stored_config_with_status(&path).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
        }
        fs::write(&path, r#"{"cliPreference":"codex"}"#).unwrap();
        let legacy = read_stored_config_at(&path).unwrap();
        assert_eq!(select_ai_route(&legacy, |_| false).unwrap(), AiRoute::Cli("codex".into()));
        fs::remove_file(&path).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("missing"), &path).unwrap();
            assert!(read_stored_config_at(&path).is_err());
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn clearing_a_legacy_key_does_not_save_drafts_or_switch_providers() {
        let dir = std::env::temp_dir().join(format!("ae-ai-clear-{}", temp_nonce()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.json");
        fs::write(&path, r#"{"mode":"cli","cliPreference":"pi","apiKey":"legacy"}"#).unwrap();
        let clear: SaveAiConfigInput = serde_json::from_value(json!({
            "mode": "api", "apiBaseUrl": "https://draft.invalid", "model": "", "clearApiKey": true
        })).unwrap();
        save_config_at(&path, clear).unwrap();
        let cfg = read_stored_config_at(&path).unwrap();
        assert!(!cfg.has_api_key());
        assert!(cfg.api_base_url.is_empty());
        assert_eq!(select_ai_route(&cfg, |_| true).unwrap(), AiRoute::Cli("pi".into()));
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn saved_mode_controls_dispatch_and_preserves_inactive_settings() {
        let dir = std::env::temp_dir().join(format!("ae-ai-mode-{}", temp_nonce()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.json");
        let url = "https://api.example.invalid/Tenant";
        fs::write(&path, json!({
            "apiBaseUrl": url, "model": "original", "sealedApiKey": "sealed-placeholder"
        }).to_string()).unwrap();
        let legacy = read_stored_config_at(&path).unwrap();
        assert_eq!(legacy.public_config(None)["mode"], "api");
        assert!(legacy.api_ready());
        let input: SaveAiConfigInput = serde_json::from_value(json!({
            "mode": "cli", "apiBaseUrl": "https://unsaved.invalid", "model": "unsaved",
            "apiKey": "unsaved", "cliPreference": "codex", "cliModel": "cli-model"
        })).unwrap();
        save_config_at(&path, input).unwrap();
        let cli = read_stored_config_at(&path).unwrap();
        assert_eq!(cli.public_config(None)["mode"], "cli");
        assert!(!cli.api_ready());
        assert_eq!(cli.api_base_url, url);
        assert_eq!(cli.model, "original");
        assert_eq!(cli.sealed_api_key, "sealed-placeholder");
        assert!(!cli.public_config(None).to_string().contains("sealed-placeholder"));
        assert_eq!(select_ai_route(&cli, |_| true).unwrap(), AiRoute::Cli("codex".into()));

        let mut api: SaveAiConfigInput = serde_json::from_value(json!({
            "mode": "api", "apiBaseUrl": url, "model": " ", "cliPreference": "auto"
        })).unwrap();
        assert!(save_config_at(&path, api.clone()).is_err());
        assert_eq!(read_stored_config_at(&path).unwrap().mode(), AiMode::Cli);
        api.model = "updated".into();
        save_config_at(&path, api).unwrap();
        let restored = read_stored_config_at(&path).unwrap();
        assert!(restored.api_ready());
        assert_eq!(restored.cli_preference, "codex");
        assert_eq!(restored.cli_model, "cli-model");
        assert_eq!(restored.sealed_api_key, "sealed-placeholder");
        assert_eq!(select_ai_route(&restored, |_| panic!("must not probe CLI")).unwrap(), AiRoute::Api);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "requires an unlocked native test keyring"]
    fn native_keyring_commit_migration_rebinding_and_clear() {
        let dir = std::env::temp_dir().join(format!("ae-ai-keyring-{}", temp_nonce()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.json");
        let key = "sk-test-legacy-123456";
        fs::write(&path, json!({"apiBaseUrl":"https://example.invalid/A","apiKey":key}).to_string()).unwrap();
        let migrated = read_stored_config_at(&path).unwrap();
        assert_eq!(resolve_runtime_api_key(&migrated).unwrap(), key);
        assert!(!fs::read_to_string(&path).unwrap().contains(key));
        let mut tampered = migrated.clone();
        tampered.api_base_url = "https://example.invalid/a".into();
        assert!(resolve_runtime_api_key(&tampered).is_err());
        let input = SaveAiConfigInput {
            mode: AiMode::Api,
            api_base_url: tampered.api_base_url, api_key: None, clear_api_key: None,
            model: "test".into(), cli_preference: None, cli_model: None, cli_effort: None,
        };
        let rebound = save_config_at(&path, input.clone()).unwrap();
        assert!(resolve_runtime_api_key(&migrated).is_err());
        assert_eq!(resolve_runtime_api_key(&rebound).unwrap(), key);
        let cleared = save_config_at(&path, SaveAiConfigInput { clear_api_key: Some(true), ..input }).unwrap();
        assert!(!cleared.has_api_key());
        assert!(resolve_runtime_api_key(&rebound).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_seals_api_key_binds_to_url_and_migrates_legacy_plaintext() {
        let dir = std::env::temp_dir().join(format!("ae-ai-dpapi-{}", temp_nonce()));
        let cfg_file = dir.join("ai-commit-config.json");

        // 1. Save with synthetic key -> zero plaintext on disk, bound to apiBaseUrl
        let saved = save_config_at(
            &cfg_file,
            SaveAiConfigInput {
                mode: AiMode::Api,
                api_base_url: "https://api.example.invalid/V1".to_string(),
                api_key: Some("sk-synthetic-test-secret-9999".to_string()),
                clear_api_key: None,
                model: "demo-model".to_string(),
                cli_preference: Some("auto".to_string()),
                cli_model: None,
                cli_effort: None,
            },
        )
        .unwrap();
        let disk_raw = fs::read_to_string(&cfg_file).unwrap();
        assert!(!disk_raw.contains("sk-synthetic-test-secret-9999"));
        assert!(!disk_raw.contains("\"apiKey\""));
        assert!(saved.has_api_key());
        assert_eq!(saved.key_hint(), "sk-••••9999");
        assert_eq!(resolve_runtime_api_key(&saved).unwrap(), "sk-synthetic-test-secret-9999");

        // 2. Ciphertext copied to a different URL fails DPAPI binding check
        let mut tampered = saved.clone();
        tampered.api_base_url = "https://evil.example.invalid/v1".to_string();
        assert!(resolve_runtime_api_key(&tampered).is_err());
        tampered.api_base_url = "https://api.example.invalid/v1".to_string();
        assert!(resolve_runtime_api_key(&tampered).is_err());

        // 3. Updating URL without retyping key re-seals cleanly
        let rebound = save_config_at(
            &cfg_file,
            SaveAiConfigInput {
                mode: AiMode::Api,
                api_base_url: "https://api2.example.invalid/v1".to_string(),
                api_key: None,
                clear_api_key: None,
                model: "demo-model".to_string(),
                cli_preference: None,
                cli_model: None,
                cli_effort: None,
            },
        )
        .unwrap();
        assert_eq!(resolve_runtime_api_key(&rebound).unwrap(), "sk-synthetic-test-secret-9999");

        // 4. Legacy plaintext JSON auto-migrates to DPAPI and erases plaintext on disk
        let legacy_json = json!({
            "apiBaseUrl": "https://legacy.example.invalid/v1",
            "apiKey": "sk-legacy-plaintext-1234",
            "model": "legacy-model"
        });
        fs::write(&cfg_file, legacy_json.to_string()).unwrap();
        let migrated = read_stored_config_at(&cfg_file).unwrap();
        let migrated_disk = fs::read_to_string(&cfg_file).unwrap();
        assert!(!migrated_disk.contains("sk-legacy-plaintext-1234"));
        assert!(migrated.has_api_key());
        assert_eq!(resolve_runtime_api_key(&migrated).unwrap(), "sk-legacy-plaintext-1234");

        // 5. Locked file during save preserves original valid config and leaks no secret/temp files
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(1) // allow reading but deny replacement
                .open(&cfg_file)
                .unwrap();
            let err = save_config_at(
                &cfg_file,
                SaveAiConfigInput {
                    mode: AiMode::Api,
                    api_base_url: "https://new.example.invalid/v1".to_string(),
                    api_key: Some("sk-must-not-leak-8888".to_string()),
                    clear_api_key: None,
                    model: "new-model".to_string(),
                    cli_preference: None,
                    cli_model: None,
                    cli_effort: None,
                },
            )
            .unwrap_err();
            assert!(!err.contains("sk-must-not-leak-8888"));
        }
        // Original config must still be intact and decryptable after failed write!
        let still_valid = read_stored_config_at(&cfg_file).unwrap();
        assert_eq!(still_valid.api_base_url, "https://legacy.example.invalid/v1");
        assert_eq!(resolve_runtime_api_key(&still_valid).unwrap(), "sk-legacy-plaintext-1234");
        let stray: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.ends_with(".tmp") || n.ends_with(".bak")
            })
            .collect();
        assert!(stray.is_empty(), "leftover temp/bak files: {stray:?}");

        // 6. Locked legacy plaintext file surfaces explicit migrationError and leaves no plaintext copy
        fs::write(&cfg_file, legacy_json.to_string()).unwrap();
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(1) // allow read, block rename/delete
                .open(&cfg_file)
                .unwrap();
            let (_cfg, mig_err) = read_stored_config_with_status(&cfg_file).unwrap();
            let msg = mig_err.expect("locked legacy file must report migrationError");
            assert!(!msg.contains("sk-legacy-plaintext-1234"));
        }
        let stray2: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name() != "ai-commit-config.json")
            .collect();
        assert!(stray2.is_empty(), "unexpected extra files: {stray2:?}");

        // Retry with a model-only save after the lock is released.
        let retry = save_config_at(&cfg_file, SaveAiConfigInput {
            mode: AiMode::Api,
            api_base_url: "https://legacy.example.invalid/v1".into(),
            api_key: None,
            clear_api_key: None,
            model: "updated".into(),
            cli_preference: None,
            cli_model: None,
            cli_effort: None,
        }).unwrap();
        assert_eq!(resolve_runtime_api_key(&retry).unwrap(), "sk-legacy-plaintext-1234");
        assert!(!fs::read_to_string(&cfg_file).unwrap().contains("sk-legacy-plaintext-1234"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn url_curl_and_cli_security_validators_reject_injection() {
        assert_eq!(
            validate_api_base_url(" https://api.example.invalid/v1 ").unwrap(),
            "https://api.example.invalid/v1"
        );
        assert_eq!(
            validate_api_base_url("http://localhost:11434/v1").unwrap(),
            "http://localhost:11434/v1"
        );
        assert!(validate_api_base_url("file:///etc/passwd").is_err());
        assert!(validate_api_base_url("https://api.example.invalid\r\nheader = x").is_err());
        assert!(validate_api_base_url("https://api.example.invalid /v1").is_err());

        let cfg = build_curl_auth_config(r#"sk-abc\"def"#).unwrap();
        assert!(cfg.contains("Authorization: Bearer sk-abc\\\\\\\"def"));
        assert!(build_curl_auth_config("sk-bad\nurl=http://evil").is_err());
        assert!(build_curl_auth_config("sk-bad\r").is_err());
        assert!(build_curl_auth_config("sk-bad\0").is_err());

        assert_eq!(validate_cli_model("").unwrap(), None);
        assert_eq!(
            validate_cli_model("claude-3-7-sonnet:latest").unwrap().as_deref(),
            Some("claude-3-7-sonnet:latest")
        );
        assert_eq!(
            validate_cli_model("openai/gpt-5.1@2026+beta").unwrap().as_deref(),
            Some("openai/gpt-5.1@2026+beta")
        );
        assert!(validate_cli_model("foo & calc").is_err());
        assert!(validate_cli_model("foo|whoami").is_err());
        assert!(validate_cli_model("-flag").is_err());
        assert!(validate_cli_model("model\nnewline").is_err());

        assert!(ensure_safe_argv_prompt(true, "agy").is_err());
        assert!(ensure_safe_argv_prompt(false, "agy").is_ok());

        let dir = std::env::temp_dir().join(format!("ae-shim-test-{}", temp_nonce()));
        let pkg_dir = dir.join("node_modules").join("demo");
        fs::create_dir_all(&pkg_dir).unwrap();
        let js_file = pkg_dir.join("cli.js");
        fs::write(&js_file, "console.log('ok');\n").unwrap();
        let cmd_file = dir.join("demo.cmd");
        fs::write(
            &cmd_file,
            "@ECHO off\r\n\"%dp0%\\node.exe\" \"%dp0%\\node_modules\\demo\\cli.js\" %*\r\n",
        )
        .unwrap();
        let extracted = extract_npm_shim_script(&cmd_file).unwrap();
        assert_eq!(extracted.canonicalize().unwrap(), js_file.canonicalize().unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ai_route_never_falls_back_from_api_or_across_clis() {
        use std::cell::Cell;

        // 1. Configured API failing must NEVER fall back to any installed CLI.
        let api_cfg = StoredAiConfig {
            api_base_url: "http://localhost:11434/v1".into(),
            model: "local-model".into(),
            cli_preference: "auto".into(),
            ..StoredAiConfig::default()
        };
        let api_calls = Cell::new(0);
        let cli_calls = Cell::new(0);
        let err = dispatch_ai_route(
            &api_cfg,
            |_| true,
            || {
                api_calls.set(api_calls.get() + 1);
                Err("connection refused".into())
            },
            |_| {
                cli_calls.set(cli_calls.get() + 1);
                Ok("should not run".into())
            },
        )
        .unwrap_err();
        assert!(err.starts_with("API:"));
        assert_eq!(api_calls.get(), 1);
        assert_eq!(cli_calls.get(), 0);

        // 2. Partial API configuration fails without invoking API or CLI.
        for partial in [
            StoredAiConfig {
                mode: Some(AiMode::Api),
                cli_preference: "auto".into(),
                ..StoredAiConfig::default()
            },
            StoredAiConfig {
                api_base_url: "http://localhost:11434/v1".into(),
                ..StoredAiConfig::default()
            },
            StoredAiConfig {
                model: "local-model".into(),
                ..StoredAiConfig::default()
            },
        ] {
            assert!(
                dispatch_ai_route(
                    &partial,
                    |_| true,
                    || panic!("api must not run"),
                    |_| panic!("cli must not run"),
                )
                .is_err()
            );
        }

        // 3. Auto CLI mode selects only the first installed CLI and never retries another.
        let auto_cfg = StoredAiConfig {
            cli_preference: "auto".into(),
            ..StoredAiConfig::default()
        };
        assert_eq!(
            select_ai_route(&auto_cfg, |c| matches!(c, "claude" | "codex")).unwrap(),
            AiRoute::Cli("claude".into())
        );
        assert_eq!(
            select_ai_route(&auto_cfg, |c| c == "pi").unwrap(),
            AiRoute::Cli("pi".into())
        );
        assert!(select_ai_route(&auto_cfg, |_| false).is_err());

        let attempted = std::cell::RefCell::new(Vec::new());
        let cli_err = dispatch_ai_route(
            &auto_cfg,
            |c| matches!(c, "claude" | "codex" | "pi"),
            || panic!("api must not run"),
            |cli| {
                attempted.borrow_mut().push(cli.to_string());
                Err("quota exceeded".into())
            },
        )
        .unwrap_err();
        assert!(cli_err.starts_with("claude:"));
        assert_eq!(*attempted.borrow(), vec!["claude"]);

        // 4. Explicit CLI preference invokes only that CLI.
        let explicit_cfg = StoredAiConfig {
            cli_preference: "codex".into(),
            cli_model: "gpt-5".into(),
            cli_effort: "medium".into(),
            ..StoredAiConfig::default()
        };
        assert_eq!(
            select_ai_route(&explicit_cfg, |_| false).unwrap(),
            AiRoute::Cli("codex".into())
        );
    }
}

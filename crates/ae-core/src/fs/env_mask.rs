//! Strictly UI-only `.env*` masked inspector (`DEV-30-06`).
//!
//! Security boundary:
//! - Plaintext `.env*` values NEVER leave Rust Core in list/inspect responses (replaced with `••••••` + length).
//! - Single-line temporary reveal requires explicit `confirmed = true`, exact `(line, key)` match, and is never logged.
//! - This module is NEVER exposed to `ae-proxy` / MCP tools, global search, semantic graph, or checkpoints.

use crate::fs::document_service::validate_relative_path;
use crate::search::is_excluded_dir_name;
use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_ENV_FILES: usize = 32;
const MAX_ENV_SCAN_DEPTH: usize = 3;
const MAX_ENV_FILE_BYTES: u64 = 256 * 1024;
const MASK_PLACEHOLDER: &str = "••••••";
pub const REVEAL_TTL_MS: u64 = 5_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvFileSummary {
    pub relative_path: String,
    pub entry_count: usize,
    pub byte_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaskedEnvEntry {
    pub line: usize,
    pub key: String,
    pub masked_value: &'static str,
    pub value_length: usize,
    pub is_empty: bool,
    pub quoted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaskedEnvFile {
    pub relative_path: String,
    pub entry_count: usize,
    pub entries: Vec<MaskedEnvEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevealedEnvEntry {
    pub relative_path: String,
    pub line: usize,
    pub key: String,
    pub value: String,
    pub ttl_ms: u64,
}

fn is_env_file_name(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with(".env")
}

fn resolve_confined_env_file(root: &Path, relative_path: &str) -> Result<PathBuf, DomainError> {
    let rel = validate_relative_path(relative_path)?;
    let file_name = rel.rsplit('/').next().unwrap_or(&rel);
    if !is_env_file_name(file_name) || rel.split('/').any(|s| s == ".git" || is_excluded_dir_name(s))
    {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "Only workspace .env* files are allowed in the masked .env viewer",
        ));
    }
    let canonical_root = root.canonicalize().map_err(|e| {
        DomainError::new(ErrorCode::StorageError, format!("Cannot resolve workspace root: {e}"))
    })?;
    let candidate = canonical_root.join(&rel);
    let meta = fs::symlink_metadata(&candidate).map_err(|e| {
        DomainError::new(
            if e.kind() == std::io::ErrorKind::NotFound {
                ErrorCode::NotFound
            } else {
                ErrorCode::StorageError
            },
            format!("Cannot access '{rel}': {e}"),
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "Symlinks and non-regular files are forbidden in the .env viewer",
        ));
    }
    if meta.len() > MAX_ENV_FILE_BYTES {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "The .env file exceeds the 256 KiB safety limit",
        ));
    }
    let resolved = candidate.canonicalize().map_err(|e| {
        DomainError::new(ErrorCode::StorageError, format!("Cannot canonicalize '{rel}': {e}"))
    })?;
    if !resolved.starts_with(&canonical_root) {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "Target .env file escapes workspace root",
        ));
    }
    Ok(resolved)
}

fn parse_env_line(raw_line: &str) -> Option<(String, String, bool)> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let body = trimmed
        .strip_prefix("export")
        .filter(|rest| rest.starts_with([' ', '\t']))
        .map(str::trim_start)
        .unwrap_or(trimmed);
    let (raw_key, raw_val) = body.split_once('=')?;
    let key = raw_key.trim();
    if key.is_empty() || key.contains([' ', '\t', '#']) {
        return None;
    }
    let val_trimmed = raw_val.trim();
    if val_trimmed.len() >= 2
        && ((val_trimmed.starts_with('"') && val_trimmed.ends_with('"'))
            || (val_trimmed.starts_with('\'') && val_trimmed.ends_with('\'')))
    {
        return Some((
            key.to_string(),
            val_trimmed[1..val_trimmed.len() - 1].to_string(),
            true,
        ));
    }
    // Strip unquoted trailing inline comment preceded by whitespace.
    let unquoted = match val_trimmed.find(" #").or_else(|| val_trimmed.find("\t#")) {
        Some(idx) => val_trimmed[..idx].trim_end(),
        None => val_trimmed,
    };
    Some((key.to_string(), unquoted.to_string(), false))
}

fn scan_env_dir(
    canonical_root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<EnvFileSummary>,
) -> Result<(), DomainError> {
    if depth > MAX_ENV_SCAN_DEPTH || out.len() >= MAX_ENV_FILES {
        return Ok(());
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return Ok(());
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= MAX_ENV_FILES {
            break;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if meta.is_dir() {
            if name == ".git" || is_excluded_dir_name(&name) {
                continue;
            }
            scan_env_dir(canonical_root, &path, depth + 1, out)?;
        } else if meta.is_file() && is_env_file_name(&name) && meta.len() <= MAX_ENV_FILE_BYTES {
            let Ok(resolved) = path.canonicalize() else {
                continue;
            };
            let Ok(rel_path) = resolved.strip_prefix(canonical_root) else {
                continue;
            };
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            let entry_count = fs::read_to_string(&resolved)
                .map(|txt| txt.lines().filter(|line| parse_env_line(line).is_some()).count())
                .unwrap_or(0);
            out.push(EnvFileSummary {
                relative_path: rel,
                entry_count,
                byte_size: meta.len(),
            });
        }
    }
    Ok(())
}

pub fn discover_env_files(root: &Path) -> Result<Vec<EnvFileSummary>, DomainError> {
    let canonical_root = root.canonicalize().map_err(|e| {
        DomainError::new(ErrorCode::StorageError, format!("Cannot resolve workspace root: {e}"))
    })?;
    let mut out = Vec::new();
    scan_env_dir(&canonical_root, &canonical_root, 0, &mut out)?;
    out.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(out)
}

pub fn discover_env_files_json(root: &Path) -> Result<Value, DomainError> {
    let files = discover_env_files(root)?;
    Ok(json!(
        files
            .into_iter()
            .map(|f| json!({
                "relativePath": f.relative_path,
                "entryCount": f.entry_count,
                "byteSize": f.byte_size,
            }))
            .collect::<Vec<_>>()
    ))
}

pub fn inspect_env_file_masked(root: &Path, relative_path: &str) -> Result<MaskedEnvFile, DomainError> {
    let rel = validate_relative_path(relative_path)?;
    let resolved = resolve_confined_env_file(root, &rel)?;
    let content = fs::read_to_string(&resolved).map_err(|e| {
        DomainError::new(ErrorCode::InvalidArgument, format!("Cannot read '{rel}' as UTF-8: {e}"))
    })?;
    let mut entries = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        if let Some((key, value, quoted)) = parse_env_line(line) {
            let value_length = value.chars().count();
            let is_empty = value_length == 0;
            entries.push(MaskedEnvEntry {
                line: idx + 1,
                key,
                masked_value: if is_empty { "" } else { MASK_PLACEHOLDER },
                value_length,
                is_empty,
                quoted,
            });
        }
    }
    Ok(MaskedEnvFile {
        relative_path: rel,
        entry_count: entries.len(),
        entries,
    })
}

pub fn inspect_env_file_masked_json(root: &Path, relative_path: &str) -> Result<Value, DomainError> {
    let file = inspect_env_file_masked(root, relative_path)?;
    Ok(json!({
        "relativePath": file.relative_path,
        "entryCount": file.entry_count,
        "entries": file.entries.into_iter().map(|e| json!({
            "line": e.line,
            "key": e.key,
            "maskedValue": e.masked_value,
            "valueLength": e.value_length,
            "isEmpty": e.is_empty,
            "quoted": e.quoted,
        })).collect::<Vec<_>>(),
    }))
}

pub fn reveal_env_entry_once(
    root: &Path,
    relative_path: &str,
    line_number: usize,
    expected_key: &str,
    confirmed: bool,
) -> Result<RevealedEnvEntry, DomainError> {
    if !confirmed {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "Explicit user confirmation is required to temporarily reveal an .env value",
        ));
    }
    if line_number == 0 || expected_key.trim().is_empty() {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "Valid line number and key are required",
        ));
    }
    let rel = validate_relative_path(relative_path)?;
    let resolved = resolve_confined_env_file(root, &rel)?;
    let content = fs::read_to_string(&resolved).map_err(|e| {
        DomainError::new(ErrorCode::InvalidArgument, format!("Cannot read '{rel}' as UTF-8: {e}"))
    })?;
    let target_line = content.lines().nth(line_number - 1).ok_or_else(|| {
        DomainError::new(ErrorCode::Conflict, "The .env file changed; refresh before revealing")
    })?;
    let (key, value, _) = parse_env_line(target_line).ok_or_else(|| {
        DomainError::new(ErrorCode::Conflict, "Target line is no longer a valid .env entry")
    })?;
    if key != expected_key {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "Target .env key changed on disk; refresh before revealing",
        ));
    }
    Ok(RevealedEnvEntry {
        relative_path: rel,
        line: line_number,
        key,
        value,
        ttl_ms: REVEAL_TTL_MS,
    })
}

pub fn reveal_env_entry_once_json(
    root: &Path,
    relative_path: &str,
    line_number: usize,
    expected_key: &str,
    confirmed: bool,
) -> Result<Value, DomainError> {
    let entry = reveal_env_entry_once(root, relative_path, line_number, expected_key, confirmed)?;
    Ok(json!({
        "relativePath": entry.relative_path,
        "line": entry.line,
        "key": entry.key,
        "value": entry.value,
        "ttlMs": entry.ttl_ms,
    }))
}

fn write_env_atomic(resolved: &Path, content: &str) -> Result<(), DomainError> {
    let tmp_name = format!(
        "{}.trailterm.{}.tmp",
        resolved.file_name().and_then(|s| s.to_str()).unwrap_or("env"),
        std::process::id()
    );
    let tmp_path = resolved.with_file_name(tmp_name);
    fs::write(&tmp_path, content).map_err(|e| {
        DomainError::new(ErrorCode::StorageError, format!("Failed to write temp .env file: {e}"))
    })?;
    if let Err(err) = fs::rename(&tmp_path, resolved) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DomainError::new(
            ErrorCode::StorageError,
            format!("Failed to replace .env file: {err}"),
        ));
    }
    Ok(())
}

fn format_env_value(value: &str) -> Result<String, DomainError> {
    if value.contains(['\r', '\n']) {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "Single-line .env value cannot contain newlines; use raw file mode",
        ));
    }
    let needs_quotes = value.starts_with([' ', '\t'])
        || value.ends_with([' ', '\t'])
        || value.contains(" #")
        || value.contains("\t#")
        || value.starts_with('#')
        || value.contains(['"', '\'']);
    if needs_quotes {
        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
        Ok(format!("\"{escaped}\""))
    } else {
        Ok(value.to_string())
    }
}

pub fn update_env_entry_json(
    root: &Path,
    relative_path: &str,
    line_number: usize,
    expected_key: &str,
    new_value: &str,
) -> Result<Value, DomainError> {
    if line_number == 0 {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "Line number must be >= 1"));
    }
    let rel = validate_relative_path(relative_path)?;
    let resolved = resolve_confined_env_file(root, &rel)?;
    let content = fs::read_to_string(&resolved).map_err(|e| {
        DomainError::new(ErrorCode::InvalidArgument, format!("Cannot read '{rel}' as UTF-8: {e}"))
    })?;
    let eol = if content.contains("\r\n") { "\r\n" } else { "\n" };
    let trailing_eol = content.ends_with('\n');
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    let idx = line_number - 1;
    let target = lines.get(idx).ok_or_else(|| {
        DomainError::new(ErrorCode::Conflict, "The .env file changed; refresh before editing")
    })?;
    let (key, _, _) = parse_env_line(target).ok_or_else(|| {
        DomainError::new(ErrorCode::Conflict, "Target line is no longer a valid .env entry")
    })?;
    if key != expected_key {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "Target .env key changed on disk; refresh before editing",
        ));
    }
    let prefix = if target.trim_start().starts_with("export ") || target.trim_start().starts_with("export\t") {
        "export "
    } else {
        ""
    };
    let formatted_val = format_env_value(new_value)?;
    lines[idx] = format!("{prefix}{key}={formatted_val}");
    let mut next = lines.join(eol);
    if trailing_eol && !next.is_empty() {
        next.push_str(eol);
    }
    write_env_atomic(&resolved, &next)?;
    inspect_env_file_masked_json(root, &rel)
}

pub fn append_env_entry_json(
    root: &Path,
    relative_path: &str,
    raw_key: &str,
    new_value: &str,
) -> Result<Value, DomainError> {
    let key = raw_key.trim();
    if key.is_empty() || key.contains([' ', '\t', '=', '#', '\r', '\n']) {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "Invalid environment variable key",
        ));
    }
    let rel = validate_relative_path(relative_path)?;
    let resolved = resolve_confined_env_file(root, &rel)?;
    let content = fs::read_to_string(&resolved).map_err(|e| {
        DomainError::new(ErrorCode::InvalidArgument, format!("Cannot read '{rel}' as UTF-8: {e}"))
    })?;
    let eol = if content.contains("\r\n") { "\r\n" } else { "\n" };
    let formatted_val = format_env_value(new_value)?;
    let mut next = content;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push_str(eol);
    }
    next.push_str(&format!("{key}={formatted_val}{eol}"));
    if next.len() as u64 > MAX_ENV_FILE_BYTES {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "The .env file exceeds the 256 KiB safety limit",
        ));
    }
    write_env_atomic(&resolved, &next)?;
    inspect_env_file_masked_json(root, &rel)
}

pub fn read_env_file_raw_json(root: &Path, relative_path: &str) -> Result<Value, DomainError> {
    let rel = validate_relative_path(relative_path)?;
    let resolved = resolve_confined_env_file(root, &rel)?;
    let content = fs::read_to_string(&resolved).map_err(|e| {
        DomainError::new(ErrorCode::InvalidArgument, format!("Cannot read '{rel}' as UTF-8: {e}"))
    })?;
    Ok(json!({
        "relativePath": rel,
        "content": content,
    }))
}

pub fn write_env_file_raw_json(
    root: &Path,
    relative_path: &str,
    content: &str,
) -> Result<Value, DomainError> {
    if content.len() as u64 > MAX_ENV_FILE_BYTES {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "The .env file exceeds the 256 KiB safety limit",
        ));
    }
    let rel = validate_relative_path(relative_path)?;
    let resolved = resolve_confined_env_file(root, &rel)?;
    write_env_atomic(&resolved, content)?;
    inspect_env_file_masked_json(root, &rel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::checkpoint_create;
    use crate::python::{PythonIndexOptions, PythonIndexer};
    use crate::search::{SearchOptions, quick_open_query, search_workspace};
    use crate::semantic::{SemanticEngine, SessionManager, TOOL_NAMES};
    use crate::storage::StorageDb;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_env_workspace(tag: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("ae-env-mask-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("app.py"), "def health():\n    return 'ok'\n").unwrap();
        fs::write(
            dir.join(".env"),
            "# Secret config\nDB_PASSWORD=s3cr3t_pass_999 # inline note\nexport API_TOKEN=\"tok_live_xyz123\"\nEMPTY_VAL=\n",
        )
        .unwrap();
        fs::write(dir.join(".env.local"), "LOCAL_KEY='local_secret_777'\n").unwrap();
        dir
    }

    #[test]
    fn masked_env_view_hides_all_plaintext_and_reveals_single_key_only_when_confirmed() {
        let root = temp_env_workspace("masked");
        let files_json = discover_env_files_json(&root).unwrap();
        let files_str = files_json.to_string();
        assert!(files_str.contains(".env") && files_str.contains(".env.local"));
        assert!(!files_str.contains("s3cr3t_pass_999"));
        assert!(!files_str.contains("tok_live_xyz123"));

        let masked = inspect_env_file_masked_json(&root, ".env").unwrap();
        let masked_str = masked.to_string();
        assert!(!masked_str.contains("s3cr3t_pass_999"));
        assert!(!masked_str.contains("tok_live_xyz123"));
        assert_eq!(masked["entryCount"], 3);
        assert_eq!(masked["entries"][0]["key"], "DB_PASSWORD");
        assert_eq!(masked["entries"][0]["maskedValue"], MASK_PLACEHOLDER);
        assert_eq!(masked["entries"][0]["valueLength"], "s3cr3t_pass_999".len());
        assert_eq!(masked["entries"][1]["key"], "API_TOKEN");
        assert_eq!(masked["entries"][1]["valueLength"], "tok_live_xyz123".len());
        assert_eq!(masked["entries"][2]["key"], "EMPTY_VAL");
        assert_eq!(masked["entries"][2]["isEmpty"], true);

        // Unconfirmed reveal, non-.env path, and wrong key must be rejected.
        assert_eq!(
            reveal_env_entry_once(&root, ".env", 2, "DB_PASSWORD", false).unwrap_err().code,
            ErrorCode::PermissionDenied
        );
        assert_eq!(
            inspect_env_file_masked(&root, "app.py").unwrap_err().code,
            ErrorCode::PermissionDenied
        );
        assert_eq!(
            reveal_env_entry_once(&root, ".env", 2, "WRONG_KEY", true).unwrap_err().code,
            ErrorCode::Conflict
        );

        let revealed = reveal_env_entry_once(&root, ".env", 2, "DB_PASSWORD", true).unwrap();
        assert_eq!(revealed.value, "s3cr3t_pass_999");
        assert_eq!(revealed.ttl_ms, REVEAL_TTL_MS);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn mcp_search_graph_and_checkpoint_cannot_read_any_env_key_or_value() {
        let root = temp_env_workspace("mcp-isolation");
        // 1. TOOL_NAMES must never expose any .env tool to MCP clients.
        assert!(!TOOL_NAMES.iter().any(|name| name.contains("env")));

        // 2. Semantic graph + MCP tools cannot see .env keys or values.
        let mut db = StorageDb::open_in_memory().unwrap();
        let mut idx = PythonIndexer::new().unwrap();
        let opts = PythonIndexOptions { workspace_id: "ws-env-sec".into(), ..Default::default() };
        let ws = idx.index_workspace(&root, &opts).unwrap();
        let pub_res = db
            .publish_snapshot(&ws.to_publish_request(None, None, vec![], vec![]))
            .unwrap();
        let mut sessions = SessionManager::new();
        let (_, token) = sessions.create_session("ws-env-sec").unwrap();

        for q in [".env", "DB_PASSWORD", "API_TOKEN", "s3cr3t_pass_999"] {
            let res = SemanticEngine::call_tool(
                &db,
                &mut sessions,
                None,
                &token,
                "req-env",
                "search_symbols",
                &json!({ "query": q }),
            )
            .unwrap();
            let raw = res.to_string();
            assert!(!raw.contains("DB_PASSWORD") && !raw.contains("s3cr3t_pass_999") && !raw.contains(".env"));
        }
        let overview = SemanticEngine::call_tool(
            &db,
            &mut sessions,
            None,
            &token,
            "req-ov",
            "get_project_overview",
            &json!({}),
        )
        .unwrap();
        assert_eq!(overview["data"]["files"].as_u64(), Some(1));
        assert!(!overview.to_string().contains(".env"));

        // 3. Global search & Quick Open cannot see .env keys or values.
        let mk_opts = |q: &str| SearchOptions {
            query: q.into(),
            case_sensitive: false,
            whole_word: false,
            use_regex: false,
            path_prefix: None,
            max_matches: 50,
        };
        let search_res = search_workspace(&root, &mk_opts("DB_PASSWORD")).unwrap();
        assert_eq!(search_res.total_matches, 0);
        let search_val = search_workspace(&root, &mk_opts("s3cr3t_pass_999")).unwrap();
        assert_eq!(search_val.total_matches, 0);
        let qo = quick_open_query(Some(&db), "ws-env-sec", &root, ".env", 20);
        assert!(qo["items"].as_array().is_some_and(Vec::is_empty));

        // 4. Checkpoint source_blobs cannot store .env content.
        let cp = checkpoint_create(&mut db, "ws-env-sec", &root, Some("sec-check"), "manual", None).unwrap();
        assert_eq!(cp.file_count, 1);
        let blob_hit: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM source_blobs WHERE CAST(source_bytes AS TEXT) LIKE '%s3cr3t_pass_999%' OR CAST(source_bytes AS TEXT) LIKE '%DB_PASSWORD%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(blob_hit, 0);
        assert!(!pub_res.snapshot_id.is_empty());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn update_append_and_raw_edit_env_files_preserve_confinement() {
        let root = temp_env_workspace("edit");
        let updated = update_env_entry_json(&root, ".env", 2, "DB_PASSWORD", "new_pass_123").unwrap();
        assert_eq!(updated["entryCount"], 3);
        let revealed = reveal_env_entry_once(&root, ".env", 2, "DB_PASSWORD", true).unwrap();
        assert_eq!(revealed.value, "new_pass_123");

        let appended = append_env_entry_json(&root, ".env", "DEBUG_MODE", "true").unwrap();
        assert_eq!(appended["entryCount"], 4);

        let raw = read_env_file_raw_json(&root, ".env").unwrap();
        let text = raw["content"].as_str().unwrap();
        assert!(text.contains("# Secret config"));
        assert!(text.contains("DB_PASSWORD=new_pass_123"));
        assert!(text.contains("DEBUG_MODE=true"));

        let written = write_env_file_raw_json(&root, ".env", "FOO=bar\n").unwrap();
        assert_eq!(written["entryCount"], 1);
        assert!(write_env_file_raw_json(&root, "app.py", "nope").is_err());

        let _ = fs::remove_dir_all(root);
    }
}

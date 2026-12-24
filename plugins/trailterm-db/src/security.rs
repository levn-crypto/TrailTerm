use crate::models::{SaveConnectionReq, StoredConnection};
use std::fs;
#[cfg(any(windows, target_os = "macos"))]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(any(windows, target_os = "macos"))]
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static CONNECTIONS_LOCK: Mutex<()> = Mutex::new(());
static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ba = a.as_bytes();
    let bb = b.as_bytes();
    if ba.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ba.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn data_dir() -> Result<PathBuf, String> {
    if let Ok(dir) = std::env::var("TRAILTERM_DATA_DIR")
        && !dir.trim().is_empty()
    {
        let p = PathBuf::from(dir);
        fs::create_dir_all(&p).map_err(|e| format!("创建数据目录失败: {e}"))?;
        return Ok(p);
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or_else(|| "无法定位数据目录".to_string())?;
    let p = home.join(".trailterm").join("plugin-data").join("trailterm-db");
    fs::create_dir_all(&p).map_err(|e| format!("创建数据目录失败: {e}"))?;
    Ok(p)
}

fn connections_path() -> Result<PathBuf, String> {
    Ok(data_dir()?.join("connections.json"))
}

pub fn configure_hidden_command(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = cmd;
}

#[cfg(target_os = "windows")]
fn system_powershell() -> Result<PathBuf, String> {
    let root = std::env::var_os("SystemRoot").ok_or_else(|| "SystemRoot missing".to_string())?;
    Ok(PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
}

fn engine_tag(engine: &crate::models::DbEngine) -> &'static str {
    match engine {
        crate::models::DbEngine::Sqlite => "sqlite",
        crate::models::DbEngine::Postgres => "postgres",
        crate::models::DbEngine::Mysql => "mysql",
        crate::models::DbEngine::Redis => "redis",
        crate::models::DbEngine::Qdrant => "qdrant",
        crate::models::DbEngine::Milvus => "milvus",
        crate::models::DbEngine::Chroma => "chroma",
    }
}

pub fn connection_binding(conn: &StoredConnection) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}",
        conn.id.trim(),
        engine_tag(&conn.engine),
        conn.host.trim().to_ascii_lowercase(),
        conn.port,
        conn.username.trim(),
        // Paths can identify different tenants even when only their case differs.
        conn.base_url.trim().trim_end_matches('/'),
    )
}

fn protect_secret(plain: &str, _binding: &str) -> Result<String, String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    #[cfg(target_os = "windows")]
    {
        let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
$raw = [Console]::In.ReadToEnd()
$nl = $raw.IndexOf("`n")
if ($nl -lt 0) { exit 1 }
$binding = $raw.Substring(0, $nl)
$b64 = $raw.Substring($nl + 1).Trim()
$bytes = [Convert]::FromBase64String($b64)
$entropy = [Text.Encoding]::UTF8.GetBytes("trailterm-db/v2`n" + $binding)
try {
  $enc = [System.Security.Cryptography.ProtectedData]::Protect($bytes, $entropy, [System.Security.Cryptography.DataProtectionScope]::CurrentUser)
  [Console]::Out.Write([Convert]::ToBase64String($enc))
} finally {
  if ($bytes) { [Array]::Clear($bytes, 0, $bytes.Length) }
}
"#;
        let payload = format!("{_binding}\n{}", crate::crypto::base64_encode(plain.as_bytes()));
        let mut cmd = Command::new(system_powershell()?);
        configure_hidden_command(&mut cmd);
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("DPAPI 加密启动失败: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(payload.as_bytes());
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("DPAPI 加密等待失败: {e}"))?;
        if !out.status.success() {
            return Err("Windows DPAPI 加密凭证失败".to_string());
        }
        let b64 = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(format!("dpapi3:{b64}"))
    }
    #[cfg(unix)]
    {
        ae_credentials::Scope::Database(_binding).save(plain)
    }
}

fn unprotect_secret(stored: &str, _binding: &str) -> Result<String, String> {
    if stored.is_empty() {
        return Ok(String::new());
    }
    #[cfg(target_os = "windows")]
    if let Some(b64) = stored.strip_prefix("dpapi3:") {
        let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
$raw = [Console]::In.ReadToEnd()
$nl = $raw.IndexOf("`n")
if ($nl -lt 0) { exit 1 }
$binding = $raw.Substring(0, $nl)
$b64 = $raw.Substring($nl + 1).Trim()
$enc = [Convert]::FromBase64String($b64)
$entropy = [Text.Encoding]::UTF8.GetBytes("trailterm-db/v2`n" + $binding)
$dec = [System.Security.Cryptography.ProtectedData]::Unprotect($enc, $entropy, [System.Security.Cryptography.DataProtectionScope]::CurrentUser)
try {
  [Console]::Out.Write([Convert]::ToBase64String($dec))
} finally {
  if ($dec) { [Array]::Clear($dec, 0, $dec.Length) }
}
"#;
        let payload = format!("{_binding}\n{}", b64.trim());
        let mut cmd = Command::new(system_powershell()?);
        configure_hidden_command(&mut cmd);
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("DPAPI 解密启动失败: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(payload.as_bytes());
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("DPAPI 解密失败: {e}"))?;
        if !out.status.success() {
            return Err("无法使用当前 Windows 账户和连接目标解密已存密码".to_string());
        }
        let out_b64 = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let bytes = crate::crypto::base64_decode(&out_b64)?;
        return String::from_utf8(bytes).map_err(|_| "已解密密码不是有效 UTF-8".to_string());
    }
    #[cfg(target_os = "windows")]
    if stored.starts_with("dpapi2:") || stored.starts_with("dpapi:") {
        return Err("凭证格式已升级为目标绑定加密，请重新输入密码并保存".to_string());
    }
    #[cfg(windows)]
    { Err("不支持的凭证存储格式".to_string()) }
    #[cfg(unix)]
    {
        ae_credentials::Scope::Database(_binding).read(stored)
    }
}

pub fn copy_to_system_clipboard(text: &str) -> Result<(), String> {
    if text.len() > 1024 * 1024 {
        return Err("复制内容超过 1 MiB 上限".to_string());
    }
    #[cfg(target_os = "windows")]
    {
        let script = r#"
[Console]::InputEncoding = [System.Text.Encoding]::UTF8
$txt = [Console]::In.ReadToEnd()
Set-Clipboard -Value $txt
"#;
        let mut cmd = Command::new(system_powershell()?);
        configure_hidden_command(&mut cmd);
        cmd.args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("调用系统剪贴板失败: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("写入剪贴板等待失败: {e}"))?;
        if !out.status.success() {
            return Err("写入系统剪贴板失败".to_string());
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let mut child = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("调用 pbcopy 失败: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let _ = child.wait();
        Ok(())
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let _ = text;
        Err("当前系统请使用 Ctrl+C 复制".to_string())
    }
}

pub fn load_connections() -> Result<Vec<StoredConnection>, String> {
    load_connections_at(&connections_path()?)
}

fn load_connections_at(path: &Path) -> Result<Vec<StoredConnection>, String> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("读取连接配置失败: {e}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("解析连接配置失败: {e}"))
}

fn write_connections_atomic(path: &Path, items: &[StoredConnection]) -> Result<(), String> {
    let body = serde_json::to_string_pretty(items).map_err(|e| e.to_string())?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = path.with_extension(format!("json.{}.{ts}.{seq}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&tmp).map_err(|e| format!("创建连接配置失败: {e}"))?;
    let written = std::io::Write::write_all(&mut file, body.as_bytes()).and_then(|_| file.sync_all());
    drop(file);
    written.and_then(|_| fs::rename(&tmp, path)).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("保存连接配置失败: {e}")
    })
}

fn commit_connections(
    path: &Path,
    items: &[StoredConnection],
    old_binding: &str,
    old: Option<&str>,
    new_binding: &str,
    new: Option<&str>,
) -> Result<(), String> {
    #[cfg(unix)]
    {
        ae_credentials::commit_change(
            (ae_credentials::Scope::Database(old_binding), old.unwrap_or_default()),
            (ae_credentials::Scope::Database(new_binding), new.unwrap_or_default()),
            || write_connections_atomic(path, items),
        )
    }
    #[cfg(windows)]
    {
        let _ = (old_binding, old, new_binding, new);
        write_connections_atomic(path, items)
    }
}

pub fn save_connection(req: SaveConnectionReq) -> Result<StoredConnection, String> {
    save_connection_at(&connections_path()?, req)
}

fn normalized_connection(id: String, req: &SaveConnectionReq) -> StoredConnection {
    StoredConnection {
        id,
        name: req.name.trim().to_string(),
        engine: req.engine.clone(),
        host: req.host.trim().to_string(),
        port: req.port,
        username: req.username.trim().to_string(),
        database: req.database.trim().to_string(),
        file_path: req.file_path.trim().to_string(),
        base_url: req.base_url.trim().trim_end_matches('/').to_string(),
        read_only: req.read_only,
        secret_enc: None,
    }
}

fn save_connection_at(path: &Path, req: SaveConnectionReq) -> Result<StoredConnection, String> {
    if req.name.trim().is_empty() {
        return Err("连接名称不能为空".to_string());
    }
    let _guard = CONNECTIONS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut items = load_connections_at(path)?;
    let id = req.id.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let candidate = format!("conn-{ts}");
        if items.iter().any(|c| c.id == candidate) {
            format!("{candidate}-{}", TEMP_SEQ.fetch_add(1, Ordering::Relaxed))
        } else {
            candidate
        }
    });
    let mut rec = normalized_connection(id.clone(), &req);
    let new_binding = connection_binding(&rec);
    let prev = items.iter().find(|c| c.id == id);
    let old_binding = prev.map(connection_binding).unwrap_or_else(|| new_binding.clone());
    let prev_secret = prev.and_then(|c| c.secret_enc.clone());
    let has_new_secret = req.secret.as_deref().is_some_and(|s| !s.is_empty());
    if prev_secret.is_some() && !req.clear_secret && !has_new_secret && old_binding != new_binding {
        return Err("修改连接目标（引擎、主机、端口、用户名或地址）时必须重新输入密码或勾选清除密码".to_string());
    }
    rec.secret_enc = if req.clear_secret {
        None
    } else if let Some(plain) = req.secret.as_deref()
        && !plain.is_empty()
    {
        Some(protect_secret(plain, &new_binding)?)
    } else {
        prev_secret.clone()
    };
    if let Some(slot) = items.iter_mut().find(|c| c.id == id) {
        *slot = rec.clone();
    } else {
        items.push(rec.clone());
    }
    commit_connections(
        path,
        &items,
        &old_binding,
        prev_secret.as_deref(),
        &new_binding,
        rec.secret_enc.as_deref(),
    )?;
    Ok(rec)
}

pub fn delete_connection(id: &str) -> Result<(), String> {
    delete_connection_at(&connections_path()?, id)
}

fn delete_connection_at(path: &Path, id: &str) -> Result<(), String> {
    let _guard = CONNECTIONS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut items = load_connections_at(path)?;
    let prev = items.iter().find(|c| c.id == id);
    let old_binding = prev.map(connection_binding).unwrap_or_else(|| id.to_string());
    let old_secret = prev.and_then(|c| c.secret_enc.clone());
    items.retain(|c| c.id != id);
    commit_connections(path, &items, &old_binding, old_secret.as_deref(), &old_binding, None)
}

pub fn resolve_connection(id: &str) -> Result<(StoredConnection, String), String> {
    resolve_connection_at(&connections_path()?, id)
}

fn resolve_connection_at(path: &Path, id: &str) -> Result<(StoredConnection, String), String> {
    let items = load_connections_at(path)?;
    let conn = items
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| format!("未找到连接配置: {id}"))?;
    let binding = connection_binding(&conn);
    let secret = match conn.secret_enc.as_deref() {
        Some(enc) if !enc.is_empty() => unprotect_secret(enc, &binding)?,
        _ => String::new(),
    };
    Ok((conn, secret))
}

pub fn resolve_connection_for_test(req: SaveConnectionReq) -> Result<(StoredConnection, String), String> {
    resolve_connection_for_test_at(&connections_path()?, req)
}

fn resolve_connection_for_test_at(
    path: &Path,
    req: SaveConnectionReq,
) -> Result<(StoredConnection, String), String> {
    let id = req.id.clone().unwrap_or_default();
    let candidate = normalized_connection(id.clone(), &req);
    let secret = if !id.trim().is_empty()
        && req.secret.as_deref().unwrap_or("").is_empty()
        && !req.clear_secret
    {
        let items = load_connections_at(path)?;
        let prev = items
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| format!("未找到连接配置: {id}"))?;
        let prev_binding = connection_binding(&prev);
        match prev.secret_enc.as_deref() {
            Some(enc) if !enc.is_empty() => {
                if prev_binding != connection_binding(&candidate) {
                    return Err("连接目标已变更，测试连接前请重新输入密码".to_string());
                }
                unprotect_secret(enc, &prev_binding)?
            }
            _ => String::new(),
        }
    } else {
        req.secret.unwrap_or_default()
    };
    Ok((candidate, secret))
}

fn strip_sql_comments_and_strings(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push(' ');
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
        } else if bytes[i] == b'\'' || bytes[i] == b'"' {
            let quote = bytes[i];
            i += 1;
            out.push(' ');
            while i < bytes.len() {
                if bytes[i] == quote {
                    if i + 1 < bytes.len() && bytes[i + 1] == quote {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

/// Checks SQL against read-only policy and high-risk write guard.
/// Returns `Ok(None)` to execute, `Ok(Some(reason))` if user confirmation is required,
/// or `Err(msg)` if blocked by read-only mode.
pub fn check_sql_safety(sql: &str, read_only: bool, confirmed: bool) -> Result<Option<String>, String> {
    let cleaned = strip_sql_comments_and_strings(sql);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err("SQL 语句不能为空".to_string());
    }
    let statements: Vec<&str> = trimmed
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if read_only && statements.len() > 1 {
        return Err("只读模式下禁止执行多条分号拼接 SQL".to_string());
    }
    let read_verbs = ["SELECT", "SHOW", "DESCRIBE", "DESC", "EXPLAIN", "PRAGMA", "VALUES"];
    let mut danger_reason: Option<String> = None;
    for stmt in statements {
        let upper = stmt.to_ascii_uppercase();
        let tokens: Vec<&str> = upper.split_whitespace().collect();
        let first = tokens.first().copied().unwrap_or("");
        let is_read = if first == "WITH" {
            !tokens.iter().any(|t| matches!(*t, "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "DROP" | "ALTER" | "TRUNCATE" | "CREATE"))
        } else if first == "PRAGMA" {
            !stmt.contains('=')
        } else {
            read_verbs.contains(&first)
        };
        if read_only && !is_read {
            return Err(format!("当前连接已开启只读保护，已拦截写入语句: {first}"));
        }
        if matches!(first, "DROP" | "TRUNCATE" | "ALTER" | "GRANT" | "REVOKE") {
            danger_reason = Some(format!("检测到高危 DDL/权限语句 ({first})，请确认后执行"));
        } else if (first == "DELETE" || first == "UPDATE") && !tokens.contains(&"WHERE") {
            danger_reason = Some(format!("检测到不带 WHERE 条件的 {first} 语句，可能修改/清空整张表，请确认"));
        }
    }
    if let Some(reason) = danger_reason
        && !confirmed
    {
        return Ok(Some(reason));
    }
    Ok(None)
}

pub fn check_redis_safety(
    tokens: &[String],
    read_only: bool,
    confirmed: bool,
) -> Result<Option<String>, String> {
    let cmd = tokens
        .first()
        .map(|s| s.to_ascii_uppercase())
        .unwrap_or_default();
    if cmd.is_empty() {
        return Err("Redis 命令不能为空".to_string());
    }
    let ro_allow = [
        "PING", "ECHO", "INFO", "DBSIZE", "SCAN", "TYPE", "TTL", "PTTL", "EXISTS", "GET", "MGET",
        "STRLEN", "GETRANGE", "HGET", "HMGET", "HGETALL", "HKEYS", "HVALS", "HLEN", "HSCAN",
        "LRANGE", "LLEN", "LINDEX", "SMEMBERS", "SCARD", "SISMEMBER", "SSCAN", "ZRANGE", "ZCARD",
        "ZSCORE", "ZSCAN", "XLEN", "XRANGE", "XREVRANGE", "FT._LIST", "FT.INFO", "FT.SEARCH",
    ];
    if read_only && !ro_allow.contains(&cmd.as_str()) {
        return Err(format!("当前连接已开启只读保护，已拦截 Redis 命令: {cmd}"));
    }
    let danger = [
        "FLUSHALL", "FLUSHDB", "DEL", "UNLINK", "SHUTDOWN", "CONFIG", "DEBUG", "SLAVEOF",
        "REPLICAOF", "EVAL", "EVALSHA", "SCRIPT", "MIGRATE", "FT.DROPINDEX",
    ];
    if danger.contains(&cmd.as_str()) && !confirmed {
        return Ok(Some(format!("检测到高危 Redis 命令 ({cmd})，请确认后执行")));
    }
    Ok(None)
}

pub fn quote_ident_double(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

pub fn quote_ident_backtick(ident: &str) -> String {
    format!("`{}`", ident.replace('`', "``"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_storage_uses_target_bound_dpapi_and_rejects_legacy_or_plaintext_fallback() {
        let base_conn: StoredConnection = serde_json::from_value(serde_json::json!({
            "id": "conn-1",
            "name": "Local PG",
            "engine": "postgres",
            "host": "127.0.0.1",
            "port": 5432,
            "username": "app",
            "baseUrl": "https://db.example/Tenant"
        }))
        .unwrap();
        let binding = connection_binding(&base_conn);
        assert!(unprotect_secret("b64:c2VjcmV0", &binding).is_err());
        assert!(unprotect_secret("dpapi:AAAA", &binding).is_err());
        assert!(unprotect_secret("dpapi2:AAAA", &binding).is_err());
        #[cfg(target_os = "windows")]
        {
            let secret = "synthetic-db-pass-\n123  ";
            let sealed = protect_secret(secret, &binding).unwrap();
            assert!(sealed.starts_with("dpapi3:"));
            assert!(!sealed.contains("synthetic-db-pass"));
            assert_eq!(unprotect_secret(&sealed, &binding).unwrap(), secret);

            for mut tampered in [
                base_conn.clone(),
                base_conn.clone(),
                base_conn.clone(),
                base_conn.clone(),
                base_conn.clone(),
            ]
            .into_iter()
            .enumerate()
            .map(|(idx, mut c)| {
                match idx {
                    0 => c.host = "evil.example".into(),
                    1 => c.port = 5433,
                    2 => c.username = "other".into(),
                    3 => c.engine = crate::models::DbEngine::Mysql,
                    _ => c.base_url = "https://db.example/tenant".into(),
                }
                c
            }) {
                assert!(unprotect_secret(&sealed, &connection_binding(&tampered)).is_err());
                tampered.host = base_conn.host.clone();
            }
        }
    }

    #[test]
    fn target_change_requires_reentering_secret_on_save_and_test() {
        let dir = std::env::temp_dir().join(format!(
            "tt-db-bind-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("connections.json");
        let saved: StoredConnection = serde_json::from_value(serde_json::json!({
            "id": "conn-bind",
            "name": "Primary",
            "engine": "postgres",
            "host": "127.0.0.1",
            "port": 5432,
            "username": "app",
            "database": "demo",
            "baseUrl": "https://db.example/Tenant",
            "readOnly": true,
            "secretEnc": "dpapi3:placeholder-sealed-secret"
        }))
        .unwrap();
        write_connections_atomic(&path, &[saved]).unwrap();

        let make_req = |patch: serde_json::Value| -> SaveConnectionReq {
            let mut base = serde_json::json!({
                "id": "conn-bind",
                "name": "Primary",
                "engine": "postgres",
                "host": "127.0.0.1",
                "port": 5432,
                "username": "app",
                "database": "demo",
                "baseUrl": "https://db.example/Tenant",
                "readOnly": true
            });
            for (k, v) in patch.as_object().unwrap() {
                base[k] = v.clone();
            }
            serde_json::from_value(base).unwrap()
        };

        // Metadata-only update preserves existing sealed secret.
        let renamed = save_connection_at(
            &path,
            make_req(serde_json::json!({ "name": "Renamed", "database": "demo2", "readOnly": false })),
        )
        .unwrap();
        assert_eq!(renamed.secret_enc.as_deref(), Some("dpapi3:placeholder-sealed-secret"));

        // Changing any target field without a new secret is blocked for both save and test.
        for patch in [
            serde_json::json!({ "host": "evil.example" }),
            serde_json::json!({ "port": 5433 }),
            serde_json::json!({ "username": "other" }),
            serde_json::json!({ "engine": "mysql" }),
            serde_json::json!({ "baseUrl": "https://evil.example" }),
            serde_json::json!({ "baseUrl": "https://db.example/tenant" }),
        ] {
            let save_error = save_connection_at(&path, make_req(patch.clone())).unwrap_err();
            let test_error = resolve_connection_for_test_at(&path, make_req(patch.clone())).unwrap_err();
            assert!(save_error.contains("修改连接目标"), "{patch}");
            assert!(test_error.contains("连接目标已变更"), "{patch}");
        }

        // Explicitly clearing the secret allows changing the target.
        let cleared = save_connection_at(
            &path,
            make_req(serde_json::json!({ "host": "other.local", "clearSecret": true })),
        )
        .unwrap();
        assert!(cleared.secret_enc.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_saves_and_deletes_preserve_all_connections_and_leave_no_tmp_files() {
        let dir = std::env::temp_dir().join(format!(
            "tt-db-conc-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("connections.json");

        let mut handles = Vec::new();
        for i in 0..8 {
            let p = path.clone();
            handles.push(std::thread::spawn(move || {
                let req: SaveConnectionReq = serde_json::from_value(serde_json::json!({
                    "id": format!("c-{i}"),
                    "name": format!("conn-{i}"),
                    "engine": "sqlite",
                    "filePath": format!("/tmp/db-{i}.sqlite"),
                }))
                .unwrap();
                save_connection_at(&p, req).unwrap()
            }));
        }
        let mut expected_ids = Vec::new();
        for h in handles {
            expected_ids.push(h.join().unwrap().id);
        }
        let mut auto_handles = Vec::new();
        for i in 0..4 {
            let p = path.clone();
            auto_handles.push(std::thread::spawn(move || {
                let req: SaveConnectionReq = serde_json::from_value(serde_json::json!({
                    "name": format!("auto-{i}"),
                    "engine": "sqlite",
                    "filePath": format!("/tmp/auto-{i}.sqlite"),
                }))
                .unwrap();
                save_connection_at(&p, req).unwrap()
            }));
        }
        for h in auto_handles {
            expected_ids.push(h.join().unwrap().id);
        }

        let loaded = load_connections_at(&path).unwrap();
        assert_eq!(loaded.len(), expected_ids.len());
        for id in &expected_ids {
            assert!(loaded.iter().any(|c| &c.id == id), "missing {id}");
        }

        let mut del_handles = Vec::new();
        for i in 0..4 {
            let p = path.clone();
            let id = format!("c-{i}");
            del_handles.push(std::thread::spawn(move || delete_connection_at(&p, &id).unwrap()));
        }
        for h in del_handles {
            h.join().unwrap();
        }
        let after = load_connections_at(&path).unwrap();
        assert_eq!(after.len(), expected_ids.len() - 4);
        for i in 0..4 {
            assert!(!after.iter().any(|c| c.id == format!("c-{i}")));
        }
        for i in 4..8 {
            assert!(after.iter().any(|c| c.id == format!("c-{i}")));
        }

        let leftover_tmp: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover_tmp.is_empty(), "leftover tmp files: {leftover_tmp:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "requires an unlocked native test keyring"]
    fn native_keyring_saved_connection_replaces_and_deletes_password() {
        let path = std::env::temp_dir().join(format!("tt-db-test-{}.json", std::process::id()));
        let make_req = |host: &str, secret: Option<&str>| -> SaveConnectionReq {
            serde_json::from_value(serde_json::json!({
                "id":"test", "name":"test", "engine":"postgres", "host":host, "port":5432, "username":"app", "secret":secret
            })).unwrap()
        };
        let first_conn = save_connection_at(&path, make_req("127.0.0.1", Some("synthetic-db-password"))).unwrap();
        let binding = connection_binding(&first_conn);
        let first = first_conn.secret_enc.clone().unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("synthetic-db-password"));
        assert_eq!(save_connection_at(&path, make_req("127.0.0.1", None)).unwrap().secret_enc.unwrap(), first);
        assert_eq!(unprotect_secret(&first, &binding).unwrap(), "synthetic-db-password");
        let mut tampered = first_conn;
        tampered.host = "evil.example".into();
        assert!(unprotect_secret(&first, &connection_binding(&tampered)).is_err());
        assert!(save_connection_at(&path, make_req("evil.example", None)).is_err());
        let second = save_connection_at(&path, make_req("127.0.0.1", Some("replacement"))).unwrap().secret_enc.unwrap();
        assert!(unprotect_secret(&first, &binding).is_err());
        assert_eq!(unprotect_secret(&second, &binding).unwrap(), "replacement");
        delete_connection_at(&path, "test").unwrap();
        assert!(unprotect_secret(&second, &binding).is_err());
        fs::remove_file(path).unwrap();
    }
}

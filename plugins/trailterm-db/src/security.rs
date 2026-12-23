use crate::models::{SaveConnectionReq, StoredConnection};
use std::fs;
#[cfg(any(windows, target_os = "macos"))]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(any(windows, target_os = "macos"))]
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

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

pub fn protect_secret(plain: &str) -> Result<String, String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    #[cfg(target_os = "windows")]
    {
        let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
[Console]::InputEncoding = [System.Text.Encoding]::UTF8
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$plain = [Console]::In.ReadToEnd()
$bytes = [System.Text.Encoding]::UTF8.GetBytes($plain)
$entropy = [Text.Encoding]::UTF8.GetBytes("trailterm-db/v1")
try {
  $enc = [System.Security.Cryptography.ProtectedData]::Protect($bytes, $entropy, [System.Security.Cryptography.DataProtectionScope]::CurrentUser)
  [Console]::Out.Write([Convert]::ToBase64String($enc))
} finally {
  if ($bytes) { [Array]::Clear($bytes, 0, $bytes.Length) }
}
"#;
        let mut cmd = Command::new(system_powershell()?);
        configure_hidden_command(&mut cmd);
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("DPAPI 加密启动失败: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(plain.as_bytes());
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("DPAPI 加密等待失败: {e}"))?;
        if !out.status.success() {
            return Err("Windows DPAPI 加密凭证失败".to_string());
        }
        let b64 = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(format!("dpapi2:{b64}"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = plain;
        Err("Secure OS credential storage is only implemented on Windows (DPAPI); refusing plaintext save".to_string())
    }
}

pub fn unprotect_secret(stored: &str) -> Result<String, String> {
    if stored.is_empty() {
        return Ok(String::new());
    }
    #[cfg(target_os = "windows")]
    if let Some((b64, use_entropy)) = stored
        .strip_prefix("dpapi2:")
        .map(|s| (s, true))
        .or_else(|| stored.strip_prefix("dpapi:").map(|s| (s, false)))
    {
        let script = if use_entropy {
            r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
[Console]::InputEncoding = [System.Text.Encoding]::UTF8
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$b64 = [Console]::In.ReadToEnd().Trim()
$enc = [Convert]::FromBase64String($b64)
$entropy = [Text.Encoding]::UTF8.GetBytes("trailterm-db/v1")
$dec = [System.Security.Cryptography.ProtectedData]::Unprotect($enc, $entropy, [System.Security.Cryptography.DataProtectionScope]::CurrentUser)
try {
  [Console]::Out.Write([System.Text.Encoding]::UTF8.GetString($dec))
} finally {
  if ($dec) { [Array]::Clear($dec, 0, $dec.Length) }
}
"#
        } else {
            r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
[Console]::InputEncoding = [System.Text.Encoding]::UTF8
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$b64 = [Console]::In.ReadToEnd().Trim()
$enc = [Convert]::FromBase64String($b64)
$dec = [System.Security.Cryptography.ProtectedData]::Unprotect($enc, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser)
try {
  [Console]::Out.Write([System.Text.Encoding]::UTF8.GetString($dec))
} finally {
  if ($dec) { [Array]::Clear($dec, 0, $dec.Length) }
}
"#
        };
        let mut cmd = Command::new(system_powershell()?);
        configure_hidden_command(&mut cmd);
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("DPAPI 解密启动失败: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(b64.as_bytes());
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("DPAPI 解密失败: {e}"))?;
        if !out.status.success() {
            return Err("无法使用当前 Windows 账户解密已存密码".to_string());
        }
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    Err("不支持的凭证存储格式".to_string())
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
    let path = connections_path()?;
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("读取连接配置失败: {e}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("解析连接配置失败: {e}"))
}

fn write_connections_atomic(path: &Path, items: &[StoredConnection]) -> Result<(), String> {
    let body = serde_json::to_string_pretty(items).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, body).map_err(|e| format!("写入连接配置失败: {e}"))?;
    fs::rename(&tmp, path).or_else(|_| {
        fs::write(path, fs::read(&tmp).unwrap_or_default())
            .map_err(|e| format!("保存连接配置失败: {e}"))
    })?;
    let _ = fs::remove_file(&tmp);
    Ok(())
}

pub fn save_connection(req: SaveConnectionReq) -> Result<StoredConnection, String> {
    if req.name.trim().is_empty() {
        return Err("连接名称不能为空".to_string());
    }
    let mut items = load_connections()?;
    let id = req.id.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        format!("conn-{ts}")
    });
    let prev_secret = items
        .iter()
        .find(|c| c.id == id)
        .and_then(|c| c.secret_enc.clone());
    let secret_enc = if req.clear_secret {
        None
    } else if let Some(plain) = req.secret.as_deref()
        && !plain.is_empty()
    {
        Some(protect_secret(plain)?)
    } else {
        prev_secret
    };
    let rec = StoredConnection {
        id: id.clone(),
        name: req.name.trim().to_string(),
        engine: req.engine,
        host: req.host.trim().to_string(),
        port: req.port,
        username: req.username.trim().to_string(),
        database: req.database.trim().to_string(),
        file_path: req.file_path.trim().to_string(),
        base_url: req.base_url.trim().trim_end_matches('/').to_string(),
        read_only: req.read_only,
        secret_enc,
    };
    if let Some(slot) = items.iter_mut().find(|c| c.id == id) {
        *slot = rec.clone();
    } else {
        items.push(rec.clone());
    }
    write_connections_atomic(&connections_path()?, &items)?;
    Ok(rec)
}

pub fn delete_connection(id: &str) -> Result<(), String> {
    let mut items = load_connections()?;
    items.retain(|c| c.id != id);
    write_connections_atomic(&connections_path()?, &items)
}

pub fn resolve_connection(id: &str) -> Result<(StoredConnection, String), String> {
    let items = load_connections()?;
    let conn = items
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| format!("未找到连接配置: {id}"))?;
    let secret = match conn.secret_enc.as_deref() {
        Some(enc) if !enc.is_empty() => unprotect_secret(enc)?,
        _ => String::new(),
    };
    Ok((conn, secret))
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
    fn secret_storage_uses_entropy_bound_dpapi_and_rejects_plaintext_fallback() {
        assert!(unprotect_secret("b64:c2VjcmV0").is_err());
        #[cfg(target_os = "windows")]
        {
            let sealed = protect_secret("synthetic-db-pass-123").unwrap();
            assert!(sealed.starts_with("dpapi2:"));
            assert!(!sealed.contains("synthetic-db-pass-123"));
            assert_eq!(unprotect_secret(&sealed).unwrap(), "synthetic-db-pass-123");
        }
        #[cfg(not(target_os = "windows"))]
        {
            assert!(protect_secret("synthetic-db-pass-123").is_err());
        }
    }
}

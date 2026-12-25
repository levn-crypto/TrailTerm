//! Cross-platform OS-native credential vault (DPAPI / Keychain / Secret Service),
//! clipboard bridge, and native file dialogs.
//! All secret material passes via stdin/stdout pipes or OS keyring APIs — never CLI args or logs.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_KEY_BYTES: usize = 256 * 1024;
#[cfg(unix)]
const KEYRING_PREFIX: &str = "keyring:v1:";
#[cfg(unix)]
const KEYRING_SERVICE: &str = "dev.trailterm.ssh";

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= std::hint::black_box(x ^ y);
    }
    std::hint::black_box(diff) == 0
}

#[cfg(windows)]
fn run_ps(script: &str, stdin_bytes: &[u8], sta: bool) -> Result<String, String> {
    let root = std::env::var_os("SystemRoot").ok_or("SystemRoot missing")?;
    let ps = PathBuf::from(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut cmd = Command::new(ps);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive"]);
    if sta {
        cmd.arg("-STA");
    }
    cmd.args(["-Command", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| format!("spawn powershell: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(stdin_bytes)
            .map_err(|e| format!("stdin write: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("wait powershell: {e}"))?;
    if out.status.code() == Some(2) {
        return Err("cancelled".to_string());
    }
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let brief = err.lines().next().unwrap_or("native helper failed");
        return Err(brief.chars().take(140).collect());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Encrypts payload with Windows DPAPI (CurrentUser) bound to connection entropy.
#[cfg(windows)]
pub fn dpapi_protect(payload: &[u8], binding: &str) -> Result<String, String> {
    let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
$raw=[Console]::In.ReadToEnd()
$nl=$raw.IndexOf("`n")
if($nl -lt 1){exit 1}
$binding=$raw.Substring(0,$nl)
$b64=$raw.Substring($nl+1).Trim()
$plain=[Convert]::FromBase64String($b64)
$entropy=[Text.Encoding]::UTF8.GetBytes("trailterm-ssh/v1`n"+$binding)
try {
  $cipher=[Security.Cryptography.ProtectedData]::Protect($plain,$entropy,[Security.Cryptography.DataProtectionScope]::CurrentUser)
  [Console]::Out.Write([Convert]::ToBase64String($cipher))
} finally {
  if($plain){[Array]::Clear($plain,0,$plain.Length)}
}
"#;
    let mut stdin = format!("{binding}\n").into_bytes();
    stdin.extend_from_slice(B64.encode(payload).as_bytes());
    run_ps(script, &stdin, false)
}

#[cfg(unix)]
fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(unix)]
fn keyring_storage_error(err: keyring::Error) -> String {
    if matches!(err, keyring::Error::NoEntry) {
        return "系统凭据不存在或与当前配置不匹配，请重新保存凭据".to_string();
    }
    #[cfg(target_os = "macos")]
    let help = "请解锁 macOS 登录钥匙串并允许访问";
    #[cfg(target_os = "linux")]
    let help = "请启动并解锁 Linux Secret Service（如 GNOME Keyring），并检查会话 D-Bus";
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let help = "请检查系统凭据服务";
    format!("系统凭据存储不可用，{help}。不会回退到明文存储。")
}

#[cfg(unix)]
fn unix_keyring_entry(binding: &str, reference: &str) -> Result<keyring::Entry, String> {
    let slot = reference
        .strip_prefix(KEYRING_PREFIX)
        .filter(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or("凭据格式不受支持，请重新保存凭据")?;
    let hash = ring::digest::digest(&ring::digest::SHA256, binding.as_bytes());
    let account = format!("{}-{slot}", hex_lower(hash.as_ref()));
    keyring::Entry::new(KEYRING_SERVICE, &account).map_err(keyring_storage_error)
}

#[cfg(unix)]
pub fn dpapi_protect(payload: &[u8], binding: &str) -> Result<String, String> {
    use ring::rand::SecureRandom;
    let mut nonce = [0u8; 16];
    ring::rand::SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| "无法生成系统凭据 ID".to_string())?;
    let reference = format!("{KEYRING_PREFIX}{}", hex_lower(&nonce));
    unix_keyring_entry(binding, &reference)?
        .set_password(&B64.encode(payload))
        .map_err(keyring_storage_error)?;
    Ok(reference)
}

/// Decrypts DPAPI ciphertext bound to connection entropy.
#[cfg(windows)]
pub fn dpapi_unprotect(cipher_b64: &str, binding: &str) -> Result<Vec<u8>, String> {
    let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
$raw=[Console]::In.ReadToEnd()
$nl=$raw.IndexOf("`n")
if($nl -lt 1){exit 1}
$binding=$raw.Substring(0,$nl)
$b64=$raw.Substring($nl+1).Trim()
$cipher=[Convert]::FromBase64String($b64)
$entropy=[Text.Encoding]::UTF8.GetBytes("trailterm-ssh/v1`n"+$binding)
$plain=[Security.Cryptography.ProtectedData]::Unprotect($cipher,$entropy,[Security.Cryptography.DataProtectionScope]::CurrentUser)
try {
  [Console]::Out.Write([Convert]::ToBase64String($plain))
} finally {
  if($plain){[Array]::Clear($plain,0,$plain.Length)}
}
"#;
    let stdin = format!("{binding}\n{cipher_b64}");
    let out_b64 = run_ps(script, stdin.as_bytes(), false)?;
    B64.decode(out_b64.as_bytes())
        .map_err(|e| format!("decode decrypted payload: {e}"))
}

#[cfg(unix)]
pub fn dpapi_unprotect(stored: &str, binding: &str) -> Result<Vec<u8>, String> {
    let out_b64 = unix_keyring_entry(binding, stored)?
        .get_password()
        .map_err(keyring_storage_error)?;
    B64.decode(out_b64.as_bytes())
        .map_err(|e| format!("decode decrypted payload: {e}"))
}

#[cfg(windows)]
pub fn delete_secret(_stored: &str, _binding: &str) {}

#[cfg(unix)]
pub fn delete_secret(stored: &str, binding: &str) {
    if stored.starts_with(KEYRING_PREFIX)
        && let Ok(entry) = unix_keyring_entry(binding, stored)
    {
        let _ = entry.delete_credential();
    }
}

/// Packs `(secret_text, optional_key_bytes)` into binary payload:
/// `[4-byte LE secret_len][utf8 secret][raw key bytes]`.
pub fn pack_secret(secret: &str, key_bytes: &[u8]) -> Vec<u8> {
    let sb = secret.as_bytes();
    let mut out = Vec::with_capacity(4 + sb.len() + key_bytes.len());
    out.extend_from_slice(&(sb.len() as u32).to_le_bytes());
    out.extend_from_slice(sb);
    out.extend_from_slice(key_bytes);
    out
}

pub fn unpack_secret(payload: &[u8]) -> Result<(String, Vec<u8>), String> {
    if payload.len() < 4 {
        return Err("corrupt secret payload".to_string());
    }
    let len = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
    if payload.len() < 4 + len {
        return Err("truncated secret payload".to_string());
    }
    let secret = String::from_utf8(payload[4..4 + len].to_vec())
        .map_err(|_| "invalid utf8 in secret".to_string())?;
    let key = payload[4 + len..].to_vec();
    Ok((secret, key))
}

#[cfg(windows)]
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Windows.Forms
$s=[Console]::In.ReadToEnd()
if($s.Length -gt 0){ [Windows.Forms.Clipboard]::SetText($s) }
"#;
    run_ps(script, text.as_bytes(), true).map(|_| ())
}

fn validate_private_key_file(path: &Path) -> Result<(String, Vec<u8>), String> {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("id_key")
        .to_string();
    if fname.starts_with(".env") {
        return Err("拒绝读取 .env 文件".to_string());
    }
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("stat key: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() < 64 || meta.len() > MAX_KEY_BYTES as u64 {
        return Err("私钥文件大小无效（需在 64B ~ 256KiB 之间）".to_string());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("read key: {e}"))?;
    let head = std::str::from_utf8(&bytes[..bytes.len().min(64)]).unwrap_or("");
    if !head.starts_with("-----BEGIN ") || !head.contains("PRIVATE KEY-----") {
        return Err("所选文件不是有效的 OpenSSH / PEM 私钥".to_string());
    }
    Ok((fname, bytes))
}

fn sanitize_save_name(default_name: &str) -> String {
    let safe_name: String = default_name
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control())
        .take(120)
        .collect();
    if safe_name.is_empty() || safe_name.starts_with(".env") {
        "download.bin".to_string()
    } else {
        safe_name
    }
}

#[cfg(unix)]
fn pipe_to_cmd(program: &str, args: &[&str], text: &str) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn {program}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| format!("write {program}: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("wait {program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} exited with {status}"))
    }
}

#[cfg(target_os = "macos")]
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    pipe_to_cmd("/usr/bin/pbcopy", &[], text)
}

#[cfg(target_os = "linux")]
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    for (bin, args) in [
        ("wl-copy", &[][..]),
        ("xclip", &["-selection", "clipboard"][..]),
        ("xsel", &["--clipboard", "--input"][..]),
    ] {
        if pipe_to_cmd(bin, args, text).is_ok() {
            return Ok(());
        }
    }
    Err("未找到可用剪贴板工具（wl-copy / xclip / xsel）".to_string())
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn copy_to_clipboard(_text: &str) -> Result<(), String> {
    Err("clipboard fallback is unsupported on this platform".to_string())
}

/// Opens a Windows native OpenFileDialog to import a private key file (<= 256 KiB).
/// Validates PEM/OpenSSH header and rejects symlinks & `.env*` files.
#[cfg(windows)]
pub fn pick_private_key_file(zh: bool) -> Result<(String, Vec<u8>), String> {
    let title = if zh {
        "选择 SSH 私钥文件"
    } else {
        "Select SSH Private Key File"
    };
    let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Windows.Forms
$title=[Console]::In.ReadToEnd().Trim()
$dlg=[Windows.Forms.OpenFileDialog]::new()
$dlg.Title=$title
$dlg.CheckFileExists=$true
$dlg.RestoreDirectory=$true
if($dlg.ShowDialog() -ne 'OK'){ exit 2 }
$path=$dlg.FileName
$dlg.Dispose()
$name=[IO.Path]::GetFileName($path)
if($path -notmatch '^[a-zA-Z]:\\' -or $path.Substring(2).Contains(':') -or $name -like '.env*'){ exit 1 }
if(([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) -ne 0){ exit 1 }
[Console]::Out.Write($path)
"#;
    let path_str = run_ps(script, title.as_bytes(), true)?;
    validate_private_key_file(&PathBuf::from(path_str))
}

#[cfg(target_os = "macos")]
pub fn pick_private_key_file(zh: bool) -> Result<(String, Vec<u8>), String> {
    let title = if zh { "选择 SSH 私钥文件" } else { "Select SSH Private Key File" };
    let out = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv\nreturn POSIX path of (choose file with prompt (item 1 of argv))\nend run",
            title,
        ])
        .output()
        .map_err(|e| format!("打开文件选择框失败: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("-128") {
            return Err("cancelled".to_string());
        }
        return Err(stderr.trim().chars().take(140).collect());
    }
    let path_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
    validate_private_key_file(&PathBuf::from(path_str))
}

#[cfg(target_os = "linux")]
pub fn pick_private_key_file(zh: bool) -> Result<(String, Vec<u8>), String> {
    let title = if zh { "选择 SSH 私钥文件" } else { "Select SSH Private Key File" };
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let title_arg = format!("--title={title}");
    let out = match Command::new("zenity").args(["--file-selection", &title_arg]).output() {
        Ok(res) => res,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Command::new("kdialog")
            .args(["--getopenfilename", &home])
            .output()
            .map_err(|e| format!("未找到系统文件选择框（请安装 zenity 或 kdialog）: {e}"))?,
        Err(err) => return Err(format!("打开文件选择框失败: {err}")),
    };
    if out.status.code() == Some(1) {
        return Err("cancelled".to_string());
    }
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().chars().take(140).collect());
    }
    let path_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
    validate_private_key_file(&PathBuf::from(path_str))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn pick_private_key_file(_zh: bool) -> Result<(String, Vec<u8>), String> {
    Err("native file dialog is unsupported on this platform".to_string())
}

/// Opens a Windows native SaveFileDialog for SFTP file download.
#[cfg(windows)]
pub fn pick_save_file_path(default_name: &str, zh: bool) -> Result<PathBuf, String> {
    let safe_name = sanitize_save_name(default_name);
    let title = if zh { "保存远程文件" } else { "Save Remote File" };
    let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Windows.Forms
$raw=[Console]::In.ReadToEnd()
$parts=$raw.Split("`n",2)
$title=$parts[0].Trim()
$fname=if($parts.Length -gt 1){$parts[1].Trim()}else{'download.bin'}
$dlg=[Windows.Forms.SaveFileDialog]::new()
$dlg.Title=$title
$dlg.FileName=$fname
$dlg.OverwritePrompt=$true
$dlg.RestoreDirectory=$true
if($dlg.ShowDialog() -ne 'OK'){ exit 2 }
$path=$dlg.FileName
$dlg.Dispose()
$name=[IO.Path]::GetFileName($path)
if($path -notmatch '^[a-zA-Z]:\\' -or $path.Substring(2).Contains(':') -or $name -like '.env*'){ exit 1 }
[Console]::Out.Write($path)
"#;
    let stdin = format!("{title}\n{safe_name}");
    let path_str = run_ps(script, stdin.as_bytes(), true)?;
    Ok(PathBuf::from(path_str))
}

#[cfg(target_os = "macos")]
pub fn pick_save_file_path(default_name: &str, zh: bool) -> Result<PathBuf, String> {
    let safe_name = sanitize_save_name(default_name);
    let title = if zh { "保存远程文件" } else { "Save Remote File" };
    let out = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv\nreturn POSIX path of (choose file name with prompt (item 1 of argv) default name (item 2 of argv))\nend run",
            title,
            &safe_name,
        ])
        .output()
        .map_err(|e| format!("打开保存对话框失败: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("-128") {
            return Err("cancelled".to_string());
        }
        return Err(stderr.trim().chars().take(140).collect());
    }
    let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if path.file_name().and_then(|s| s.to_str()).is_some_and(|n| n.starts_with(".env")) {
        return Err("拒绝写入 .env 文件".to_string());
    }
    Ok(path)
}

#[cfg(target_os = "linux")]
pub fn pick_save_file_path(default_name: &str, zh: bool) -> Result<PathBuf, String> {
    let safe_name = sanitize_save_name(default_name);
    let title = if zh { "保存远程文件" } else { "Save Remote File" };
    let title_arg = format!("--title={title}");
    let file_arg = format!("--filename={safe_name}");
    let out = match Command::new("zenity")
        .args(["--file-selection", "--save", "--confirm-overwrite", &title_arg, &file_arg])
        .output()
    {
        Ok(res) => res,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Command::new("kdialog")
            .args(["--getsavefilename", &safe_name])
            .output()
            .map_err(|e| format!("未找到系统保存对话框（请安装 zenity 或 kdialog）: {e}"))?,
        Err(err) => return Err(format!("打开保存对话框失败: {err}")),
    };
    if out.status.code() == Some(1) {
        return Err("cancelled".to_string());
    }
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().chars().take(140).collect());
    }
    let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if path.file_name().and_then(|s| s.to_str()).is_some_and(|n| n.starts_with(".env")) {
        return Err("拒绝写入 .env 文件".to_string());
    }
    Ok(path)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn pick_save_file_path(_default_name: &str, _zh: bool) -> Result<PathBuf, String> {
    Err("native save dialog is unsupported on this platform".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_save_name_blocks_env_and_path_chars() {
        assert_eq!(sanitize_save_name(".env.local"), "download.bin");
        assert_eq!(sanitize_save_name(""), "download.bin");
        assert_eq!(sanitize_save_name("../a:b?.log"), "..ab.log");
    }

    #[cfg(unix)]
    #[test]
    fn unix_keyring_rejects_malformed_references() {
        for bad in ["", "dpapi:abc", "keyring:v1:", "keyring:v1:../bad"] {
            assert!(dpapi_unprotect(bad, "binding").is_err());
        }
    }

    #[test]
    fn pack_and_dpapi_roundtrip_enforces_binding() {
        let payload = pack_secret("s3cr3t!", b"-----BEGIN OPENSSH PRIVATE KEY-----\nabc");
        let (pw, key) = unpack_secret(&payload).unwrap();
        assert_eq!(pw, "s3cr3t!");
        assert!(key.starts_with(b"-----BEGIN OPENSSH"));

        #[cfg(windows)]
        {
            let sealed = dpapi_protect(&payload, "h1\t10.0.0.1\t22\troot\tkey").unwrap();
            assert!(!sealed.contains("s3cr3t!"));
            let opened = dpapi_unprotect(&sealed, "h1\t10.0.0.1\t22\troot\tkey").unwrap();
            assert_eq!(opened, payload);
            assert!(dpapi_unprotect(&sealed, "h1\t10.0.0.2\t22\troot\tkey").is_err());
        }
    }
}

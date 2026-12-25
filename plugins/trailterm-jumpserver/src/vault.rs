//! Cross-platform OS-native credential vault (DPAPI / Keychain / Secret Service)
//! and clipboard/file dialog bridge for TrailTerm JumpServer.
//! Secrets are bound to `(profile_id, base_url, access_key_id)` and never passed on CLI args.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(unix)]
const KEYRING_PREFIX: &str = "keyring:v1:";
#[cfg(unix)]
const KEYRING_SERVICE: &str = "dev.trailterm.jumpserver";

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
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let brief = err.lines().next().unwrap_or("native helper failed");
        return Err(brief.chars().take(140).collect());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(windows)]
pub fn dpapi_protect(secret: &str, binding: &str) -> Result<String, String> {
    let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
$raw=[Console]::In.ReadToEnd()
$nl=$raw.IndexOf("`n")
if($nl -lt 1){exit 1}
$binding=$raw.Substring(0,$nl)
$b64=$raw.Substring($nl+1).Trim()
$plain=[Convert]::FromBase64String($b64)
$entropy=[Text.Encoding]::UTF8.GetBytes("trailterm-jumpserver/v1`n"+$binding)
try {
  $cipher=[Security.Cryptography.ProtectedData]::Protect($plain,$entropy,[Security.Cryptography.DataProtectionScope]::CurrentUser)
  [Console]::Out.Write([Convert]::ToBase64String($cipher))
} finally {
  if($plain){[Array]::Clear($plain,0,$plain.Length)}
}
"#;
    let stdin = format!("{binding}\n{}", B64.encode(secret.as_bytes()));
    run_ps(script, stdin.as_bytes(), false)
}

#[cfg(unix)]
fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(unix)]
fn keyring_storage_error(err: keyring::Error) -> String {
    if matches!(err, keyring::Error::NoEntry) {
        return "系统凭据不存在或与当前配置不匹配，请重新保存 AccessKey Secret".to_string();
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
        .ok_or("凭据格式不受支持，请重新保存 AccessKey Secret")?;
    let hash = ring::digest::digest(&ring::digest::SHA256, binding.as_bytes());
    let account = format!("{}-{slot}", hex_lower(hash.as_ref()));
    keyring::Entry::new(KEYRING_SERVICE, &account).map_err(keyring_storage_error)
}

#[cfg(unix)]
pub fn dpapi_protect(secret: &str, binding: &str) -> Result<String, String> {
    use ring::rand::SecureRandom;
    let mut nonce = [0u8; 16];
    ring::rand::SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| "无法生成系统凭据 ID".to_string())?;
    let reference = format!("{KEYRING_PREFIX}{}", hex_lower(&nonce));
    unix_keyring_entry(binding, &reference)?
        .set_password(secret)
        .map_err(keyring_storage_error)?;
    Ok(reference)
}

#[cfg(windows)]
pub fn dpapi_unprotect(cipher_b64: &str, binding: &str) -> Result<String, String> {
    let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
$raw=[Console]::In.ReadToEnd()
$nl=$raw.IndexOf("`n")
if($nl -lt 1){exit 1}
$binding=$raw.Substring(0,$nl)
$b64=$raw.Substring($nl+1).Trim()
$cipher=[Convert]::FromBase64String($b64)
$entropy=[Text.Encoding]::UTF8.GetBytes("trailterm-jumpserver/v1`n"+$binding)
$plain=[Security.Cryptography.ProtectedData]::Unprotect($cipher,$entropy,[Security.Cryptography.DataProtectionScope]::CurrentUser)
try {
  [Console]::Out.Write([Convert]::ToBase64String($plain))
} finally {
  if($plain){[Array]::Clear($plain,0,$plain.Length)}
}
"#;
    let stdin = format!("{binding}\n{cipher_b64}");
    let out_b64 = run_ps(script, stdin.as_bytes(), false)?;
    let bytes = B64
        .decode(out_b64.as_bytes())
        .map_err(|e| format!("decode decrypted secret: {e}"))?;
    String::from_utf8(bytes).map_err(|_| "invalid utf8 in secret".to_string())
}

#[cfg(unix)]
pub fn dpapi_unprotect(stored: &str, binding: &str) -> Result<String, String> {
    unix_keyring_entry(binding, stored)?
        .get_password()
        .map_err(keyring_storage_error)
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

#[cfg(windows)]
pub fn pick_save_file(default_name: &str) -> Result<Option<PathBuf>, String> {
    let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Windows.Forms
$b64=[Console]::In.ReadToEnd().Trim()
$defName=[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($b64))
$dlg=New-Object Windows.Forms.SaveFileDialog
$dlg.Title='保存 JumpServer ZMODEM 下载文件 (sz)'
$dlg.FileName=$defName
$dlg.OverwritePrompt=$true
$dlg.Filter='All Files (*.*)|*.*'
$top=New-Object Windows.Forms.Form
$top.TopMost=$true
if($dlg.ShowDialog($top) -eq [Windows.Forms.DialogResult]::OK){
  [Console]::Out.Write([Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($dlg.FileName)))
}
$top.Dispose()
"#;
    let out = run_ps(script, B64.encode(default_name.as_bytes()).as_bytes(), true)?;
    if out.is_empty() {
        return Ok(None);
    }
    let bytes = B64.decode(out.as_bytes()).map_err(|e| format!("decode path: {e}"))?;
    let path = String::from_utf8(bytes).map_err(|_| "invalid utf8 path".to_string())?;
    Ok(Some(PathBuf::from(path)))
}

#[cfg(target_os = "macos")]
pub fn pick_save_file(default_name: &str) -> Result<Option<PathBuf>, String> {
    let out = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv\nreturn POSIX path of (choose file name with prompt (item 1 of argv) default name (item 2 of argv))\nend run",
            "保存 JumpServer ZMODEM 下载文件 (sz)",
            default_name,
        ])
        .output()
        .map_err(|e| format!("打开保存对话框失败: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("-128") {
            return Ok(None);
        }
        return Err(stderr.trim().chars().take(140).collect());
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(if path.is_empty() { None } else { Some(PathBuf::from(path)) })
}

#[cfg(target_os = "linux")]
pub fn pick_save_file(default_name: &str) -> Result<Option<PathBuf>, String> {
    let file_arg = format!("--filename={default_name}");
    let out = match Command::new("zenity")
        .args([
            "--file-selection",
            "--save",
            "--confirm-overwrite",
            "--title=保存 JumpServer ZMODEM 下载文件 (sz)",
            &file_arg,
        ])
        .output()
    {
        Ok(res) => res,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Command::new("kdialog")
            .args(["--getsavefilename", default_name])
            .output()
            .map_err(|e| format!("未找到系统保存对话框（请安装 zenity 或 kdialog）: {e}"))?,
        Err(err) => return Err(format!("打开保存对话框失败: {err}")),
    };
    if out.status.code() == Some(1) {
        return Ok(None);
    }
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().chars().take(140).collect());
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(if path.is_empty() { None } else { Some(PathBuf::from(path)) })
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn pick_save_file(_default_name: &str) -> Result<Option<PathBuf>, String> {
    Err("file picker is unsupported on this platform".to_string())
}

#[cfg(windows)]
pub fn pick_open_file() -> Result<Option<PathBuf>, String> {
    let script = r#"
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Windows.Forms
$dlg=New-Object Windows.Forms.OpenFileDialog
$dlg.Title='选择要上传到 JumpServer 的本地文件 (rz)'
$dlg.Multiselect=$false
$dlg.Filter='All Files (*.*)|*.*'
$top=New-Object Windows.Forms.Form
$top.TopMost=$true
if($dlg.ShowDialog($top) -eq [Windows.Forms.DialogResult]::OK){
  [Console]::Out.Write([Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($dlg.FileName)))
}
$top.Dispose()
"#;
    let out = run_ps(script, &[], true)?;
    if out.is_empty() {
        return Ok(None);
    }
    let bytes = B64.decode(out.as_bytes()).map_err(|e| format!("decode path: {e}"))?;
    let path = String::from_utf8(bytes).map_err(|_| "invalid utf8 path".to_string())?;
    Ok(Some(PathBuf::from(path)))
}

#[cfg(target_os = "macos")]
pub fn pick_open_file() -> Result<Option<PathBuf>, String> {
    let out = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv\nreturn POSIX path of (choose file with prompt (item 1 of argv))\nend run",
            "选择要上传到 JumpServer 的本地文件 (rz)",
        ])
        .output()
        .map_err(|e| format!("打开文件选择框失败: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("-128") {
            return Ok(None);
        }
        return Err(stderr.trim().chars().take(140).collect());
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(if path.is_empty() { None } else { Some(PathBuf::from(path)) })
}

#[cfg(target_os = "linux")]
pub fn pick_open_file() -> Result<Option<PathBuf>, String> {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let out = match Command::new("zenity")
        .args(["--file-selection", "--title=选择要上传到 JumpServer 的本地文件 (rz)"])
        .output()
    {
        Ok(res) => res,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Command::new("kdialog")
            .args(["--getopenfilename", &home])
            .output()
            .map_err(|e| format!("未找到系统文件选择框（请安装 zenity 或 kdialog）: {e}"))?,
        Err(err) => return Err(format!("打开文件选择框失败: {err}")),
    };
    if out.status.code() == Some(1) {
        return Ok(None);
    }
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().chars().take(140).collect());
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(if path.is_empty() { None } else { Some(PathBuf::from(path)) })
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn pick_open_file() -> Result<Option<PathBuf>, String> {
    Err("file picker is unsupported on this platform".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn unix_keyring_rejects_malformed_references() {
        for bad in ["", "dpapi:abc", "keyring:v1:", "keyring:v1:../bad"] {
            assert!(dpapi_unprotect(bad, "binding").is_err());
        }
    }

    #[test]
    fn dpapi_roundtrip_binds_to_profile() {
        #[cfg(windows)]
        {
            let sealed = dpapi_protect("ak_secret_xyz", "p1\thttps://jms.local\tak1").unwrap();
            assert!(!sealed.contains("ak_secret_xyz"));
            assert_eq!(
                dpapi_unprotect(&sealed, "p1\thttps://jms.local\tak1").unwrap(),
                "ak_secret_xyz"
            );
            assert!(dpapi_unprotect(&sealed, "p1\thttps://evil.local\tak1").is_err());
        }
    }
}

//! Windows DPAPI credential vault and clipboard bridge for TrailTerm JumpServer.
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

#[cfg(not(windows))]
pub fn dpapi_protect(_secret: &str, _binding: &str) -> Result<String, String> {
    Err("DPAPI encryption is Windows-only".to_string())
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

#[cfg(not(windows))]
pub fn dpapi_unprotect(_cipher_b64: &str, _binding: &str) -> Result<String, String> {
    Err("DPAPI decryption is Windows-only".to_string())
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

#[cfg(not(windows))]
pub fn copy_to_clipboard(_text: &str) -> Result<(), String> {
    Err("clipboard fallback is Windows-only".to_string())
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

#[cfg(not(windows))]
pub fn pick_save_file(_default_name: &str) -> Result<Option<PathBuf>, String> {
    Err("file picker is Windows-only".to_string())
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

#[cfg(not(windows))]
pub fn pick_open_file() -> Result<Option<PathBuf>, String> {
    Err("file picker is Windows-only".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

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

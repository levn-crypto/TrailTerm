//! Windows DPAPI credential vault, clipboard bridge, and native file dialogs.
//! All secret material passes via stdin/stdout pipes only — never CLI args or logs.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::io::Write;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_KEY_BYTES: usize = 256 * 1024;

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

#[cfg(not(windows))]
pub fn dpapi_protect(_payload: &[u8], _binding: &str) -> Result<String, String> {
    Err("DPAPI credential encryption is Windows-only".to_string())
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

#[cfg(not(windows))]
pub fn dpapi_unprotect(_cipher_b64: &str, _binding: &str) -> Result<Vec<u8>, String> {
    Err("DPAPI credential decryption is Windows-only".to_string())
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

#[cfg(not(windows))]
pub fn copy_to_clipboard(_text: &str) -> Result<(), String> {
    Err("clipboard fallback is Windows-only".to_string())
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
    let path = PathBuf::from(&path_str);
    let meta = std::fs::symlink_metadata(&path).map_err(|e| format!("stat key: {e}"))?;
    if !meta.is_file() || meta.len() < 64 || meta.len() > MAX_KEY_BYTES as u64 {
        return Err("私钥文件大小无效（需在 64B ~ 256KiB 之间）".to_string());
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("read key: {e}"))?;
    let head = std::str::from_utf8(&bytes[..bytes.len().min(64)]).unwrap_or("");
    if !head.starts_with("-----BEGIN ") || !head.contains("PRIVATE KEY-----") {
        return Err("所选文件不是有效的 OpenSSH / PEM 私钥".to_string());
    }
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("id_key")
        .to_string();
    Ok((fname, bytes))
}

#[cfg(not(windows))]
pub fn pick_private_key_file(_zh: bool) -> Result<(String, Vec<u8>), String> {
    Err("native file dialog is Windows-only".to_string())
}

/// Opens a Windows native SaveFileDialog for SFTP file download.
#[cfg(windows)]
pub fn pick_save_file_path(default_name: &str, zh: bool) -> Result<PathBuf, String> {
    let safe_name: String = default_name
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control())
        .take(120)
        .collect();
    let safe_name = if safe_name.is_empty() || safe_name.starts_with(".env") {
        "download.bin".to_string()
    } else {
        safe_name
    };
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

#[cfg(not(windows))]
pub fn pick_save_file_path(_default_name: &str, _zh: bool) -> Result<PathBuf, String> {
    Err("native save dialog is Windows-only".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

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

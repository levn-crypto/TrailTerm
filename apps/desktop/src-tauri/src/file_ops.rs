//! Controlled Explorer file micro-operations (`S2-1` / `DEV-14-16`).
//!
//! All mutations validate workspace-relative paths, block sensitive filenames,
//! reject overwrites, and route deletions strictly to the OS Recycle Bin / Trash
//! (never falling back to permanent `remove_file` / `remove_dir_all`).

use crate::commands::{HostState, is_sensitive_filename};
use ae_core::fs::document_service::validate_relative_path;
use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn resolve_safe_path(root: &Path, relative_path: &str) -> Result<(String, PathBuf), String> {
    let rel = validate_relative_path(relative_path).map_err(|e| e.to_envelope_json())?;
    for seg in rel.split('/') {
        if is_sensitive_filename(seg) || seg == ".git" {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                format!("路径包含受保护/敏感名称：'{seg}'"),
            )
            .to_envelope_json());
        }
    }
    let mut target = root.to_path_buf();
    for seg in rel.split('/') {
        target.push(seg);
    }
    Ok((rel, target))
}

fn ensure_within_workspace_no_symlinks(
    root: &Path,
    relative_path: &str,
) -> Result<(String, PathBuf), String> {
    let (rel, target) = resolve_safe_path(root, relative_path)?;
    let canon_root = fs::canonicalize(root)
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    let mut cursor = root.to_path_buf();
    let mut deepest_existing = root.to_path_buf();
    for seg in rel.split('/') {
        cursor.push(seg);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(DomainError::new(
                        ErrorCode::PermissionDenied,
                        "路径包含符号链接，拒绝越界操作",
                    )
                    .to_envelope_json());
                }
                deepest_existing = cursor.clone();
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => {
                return Err(DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json());
            }
        }
    }
    let canon_ancestor = fs::canonicalize(&deepest_existing)
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    if !canon_ancestor.starts_with(&canon_root) {
        return Err(
            DomainError::new(ErrorCode::PermissionDenied, "路径越出工作区根目录").to_envelope_json(),
        );
    }
    Ok((rel, target))
}

#[cfg(windows)]
fn system_powershell() -> Result<PathBuf, DomainError> {
    let root = std::env::var_os("SystemRoot")
        .ok_or_else(|| DomainError::new(ErrorCode::StorageError, "SystemRoot missing"))?;
    Ok(PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
}

#[tauri::command]
pub fn create_workspace_file(
    state: tauri::State<'_, HostState>,
    relative_path: String,
) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    let (rel, target) = ensure_within_workspace_no_symlinks(&root, &relative_path)?;
    if target.exists() {
        return Err(
            DomainError::new(ErrorCode::Conflict, format!("文件已存在：'{rel}'")).to_envelope_json(),
        );
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    }
    fs::write(&target, b"")
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    Ok(json!({ "relativePath": rel, "created": true }))
}

#[tauri::command]
pub fn create_workspace_dir(
    state: tauri::State<'_, HostState>,
    relative_path: String,
) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    let (rel, target) = ensure_within_workspace_no_symlinks(&root, &relative_path)?;
    if target.exists() {
        return Err(
            DomainError::new(ErrorCode::Conflict, format!("目录已存在：'{rel}'")).to_envelope_json(),
        );
    }
    fs::create_dir_all(&target)
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    Ok(json!({ "relativePath": rel, "created": true }))
}

#[tauri::command]
pub fn rename_workspace_path(
    state: tauri::State<'_, HostState>,
    old_relative_path: String,
    new_relative_path: String,
) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    let (old_rel, old_target) = ensure_within_workspace_no_symlinks(&root, &old_relative_path)?;
    let (new_rel, new_target) = ensure_within_workspace_no_symlinks(&root, &new_relative_path)?;
    if !old_target.exists() {
        return Err(
            DomainError::new(ErrorCode::NotFound, format!("源路径不存在：'{old_rel}'")).to_envelope_json(),
        );
    }
    if new_target.exists() {
        return Err(
            DomainError::new(ErrorCode::Conflict, format!("目标路径已存在：'{new_rel}'")).to_envelope_json(),
        );
    }
    if let Some(parent) = new_target.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    }
    fs::rename(&old_target, &new_target)
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    Ok(json!({ "oldPath": old_rel, "newPath": new_rel }))
}

#[cfg(windows)]
fn strip_win_verbatim(p: &Path) -> String {
    let raw = p.display().to_string();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
}

/// Move a verified workspace file or directory to the real OS Recycle Bin / Trash.
/// NEVER falls back to permanent `remove_file` or `remove_dir_all`.
pub(crate) fn move_to_os_trash(target: &Path) -> Result<(), DomainError> {
    if !target.exists() {
        return Err(DomainError::new(
            ErrorCode::NotFound,
            format!("路径不存在：'{}'", target.display()),
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let clean_path = strip_win_verbatim(target);
        let script = concat!(
            "$ErrorActionPreference = 'Stop'; ",
            "Add-Type -AssemblyName Microsoft.VisualBasic; ",
            "$p = $env:AE_TRASH_TARGET; ",
            "if ([System.IO.Directory]::Exists($p)) { ",
            "  [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteDirectory($p, 'OnlyErrorDialogs', 'SendToRecycleBin') ",
            "} elseif ([System.IO.File]::Exists($p)) { ",
            "  [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteFile($p, 'OnlyErrorDialogs', 'SendToRecycleBin') ",
            "} else { throw 'Target path not found' }"
        );
        let out = Command::new(system_powershell()?)
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("AE_TRASH_TARGET", &clean_path)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| {
                DomainError::new(
                    ErrorCode::StorageError,
                    format!("无法调用系统回收站，已中止删除以防数据丢失：{e}"),
                )
            })?;
        if !out.status.success() || target.exists() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(DomainError::new(
                ErrorCode::StorageError,
                format!(
                    "移入系统回收站失败（已中止，未执行永久删除）：{}",
                    if stderr.is_empty() { "unknown error" } else { &stderr }
                ),
            ));
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("osascript")
            .args([
                "-e",
                "on run argv\ntell application \"Finder\" to delete POSIX file (item 1 of argv)\nend run",
                &target.display().to_string(),
            ])
            .output()
            .map_err(|e| {
                DomainError::new(
                    ErrorCode::StorageError,
                    format!("无法调用 macOS 废纸篓，已中止删除：{e}"),
                )
            })?;
        if !out.status.success() || target.exists() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(DomainError::new(
                ErrorCode::StorageError,
                format!("移入废纸篓失败（已中止，未永久删除）：{stderr}"),
            ));
        }
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let out = Command::new("gio")
            .args(["trash", "--", &target.display().to_string()])
            .output()
            .map_err(|e| {
                DomainError::new(
                    ErrorCode::StorageError,
                    format!("无法调用系统回收站 (gio trash)，已中止删除：{e}"),
                )
            })?;
        if !out.status.success() || target.exists() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(DomainError::new(
                ErrorCode::StorageError,
                format!("移入系统回收站失败（已中止，未永久删除）：{stderr}"),
            ));
        }
        Ok(())
    }
}

#[tauri::command]
pub async fn delete_workspace_path(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    relative_path: String,
    is_dir: bool,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "workspace_changed")?;
        let (active, root, _) = host.active_workspace();
        if active != workspace_id { return Err("workspace_changed".into()); }
        trash_workspace_entry(&root, &relative_path, is_dir)
    }).await.map_err(|e| e.to_string())?
}

fn trash_workspace_entry(root: &Path, relative_path: &str, is_dir: bool) -> Result<Value, String> {
    let (rel, target) = ensure_within_workspace_no_symlinks(root, relative_path)?;
    let canon_root = fs::canonicalize(root)
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    let meta = fs::symlink_metadata(&target).map_err(|_| {
        DomainError::new(ErrorCode::NotFound, format!("路径不存在：'{rel}'")).to_envelope_json()
    })?;
    if meta.is_dir() != is_dir || (!is_dir && !meta.is_file()) {
        return Err(DomainError::new(ErrorCode::Conflict, "目标类型已变化，请刷新文件树后重试").to_envelope_json());
    }
    if meta.file_type().is_symlink() {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "出于安全考虑，拒绝从文件树直接删除符号链接",
        )
        .to_envelope_json());
    }
    let canon_target = fs::canonicalize(&target)
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    if !canon_target.starts_with(&canon_root) || canon_target == canon_root
        || crate::linked_workspaces::norm_key(&canon_target) != crate::linked_workspaces::norm_key(&target)
    {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "拒绝删除工作区根目录或越界路径",
        )
        .to_envelope_json());
    }
    move_to_os_trash(&canon_target).map_err(|e| e.to_envelope_json())?;
    Ok(json!({
        "relativePath": rel,
        "recoverablePath": "OS_RECYCLE_BIN",
        "movedToRecycleBin": true,
    }))
}

#[tauri::command]
pub fn reveal_in_file_manager(
    state: tauri::State<'_, HostState>,
    relative_path: String,
) -> Result<(), String> {
    let (_, root, _) = state.active_workspace();
    let (_, target) = ensure_within_workspace_no_symlinks(&root, &relative_path)?;
    if !target.exists() {
        return Err(
            DomainError::new(ErrorCode::NotFound, format!("路径不存在：'{relative_path}'")).to_envelope_json(),
        );
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("explorer.exe");
        cmd.arg(format!("/select,{}", target.display()));
        cmd.spawn()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .args(["-R", &target.display().to_string()])
            .spawn()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = target.parent().unwrap_or(&root);
        Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    }
    Ok(())
}

#[tauri::command]
pub async fn list_env_files_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: Option<String>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, _) = host.active_workspace();
        if let Some(expected) = workspace_id.as_deref()
            && expected != active_ws
        {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        ae_core::fs::env_mask::discover_env_files_json(&root).map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn inspect_env_file_masked_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    relative_path: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, _) = host.active_workspace();
        if active_ws != workspace_id {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        ae_core::fs::env_mask::inspect_env_file_masked_json(&root, &relative_path)
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn reveal_env_entry_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    relative_path: String,
    line: usize,
    key: String,
    confirmed: bool,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, _) = host.active_workspace();
        if active_ws != workspace_id {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        ae_core::fs::env_mask::reveal_env_entry_once_json(&root, &relative_path, line, &key, confirmed)
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn update_env_entry_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    relative_path: String,
    line: usize,
    key: String,
    value: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, _) = host.active_workspace();
        if active_ws != workspace_id {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        ae_core::fs::env_mask::update_env_entry_json(&root, &relative_path, line, &key, &value)
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn append_env_entry_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    relative_path: String,
    key: String,
    value: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, _) = host.active_workspace();
        if active_ws != workspace_id {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        ae_core::fs::env_mask::append_env_entry_json(&root, &relative_path, &key, &value)
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn read_env_file_raw_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    relative_path: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, _) = host.active_workspace();
        if active_ws != workspace_id {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        ae_core::fs::env_mask::read_env_file_raw_json(&root, &relative_path)
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn write_env_file_raw_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    relative_path: String,
    content: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, _) = host.active_workspace();
        if active_ws != workspace_id {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        ae_core::fs::env_mask::write_env_file_raw_json(&root, &relative_path, &content)
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_safe_path_rejects_traversal_and_sensitive_names() {
        let root = Path::new("D:/dummy-root");
        assert!(resolve_safe_path(root, "../escape.py").is_err());
        assert!(resolve_safe_path(root, ".env").is_err());
        assert!(resolve_safe_path(root, "sub/.env.local").is_err());
        assert!(resolve_safe_path(root, ".git/config").is_err());
        assert!(resolve_safe_path(root, "pkg/service.py").is_ok());
    }

    #[test]
    fn move_to_os_trash_rejects_missing_path_without_panicking() {
        let missing = std::env::temp_dir().join("ae-definitely-does-not-exist-982341.txt");
        let err = move_to_os_trash(&missing).expect_err("missing path must fail");
        assert_eq!(err.code, ErrorCode::NotFound);
    }

    #[test]
    fn ensure_within_workspace_no_symlinks_accepts_nested_and_rejects_unsafe() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("tt-fileops-bounds-{nonce}"));
        let outside = std::env::temp_dir().join(format!("tt-fileops-outside-{nonce}"));
        fs::create_dir_all(root.join("pkg")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        assert!(ensure_within_workspace_no_symlinks(&root, "pkg/new_file.py").is_ok());
        assert!(ensure_within_workspace_no_symlinks(&root, "../escape.py").is_err());
        assert!(ensure_within_workspace_no_symlinks(&root, ".env").is_err());
        assert!(ensure_within_workspace_no_symlinks(&root, ".git/config").is_err());

        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&outside, root.join("linkdir")).is_ok();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, root.join("linkdir")).is_ok();
        if linked {
            assert!(ensure_within_workspace_no_symlinks(&root, "linkdir/evil.txt").is_err());
        }

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }
}

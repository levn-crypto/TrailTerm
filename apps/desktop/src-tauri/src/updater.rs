//! Signed in-app updater powered by `tauri-plugin-updater` (Ed25519 verification).

use crate::commands::HostState;
use serde::Serialize;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tauri::Emitter;
use tauri_plugin_updater::UpdaterExt;

static INSTALLING: AtomicBool = AtomicBool::new(false);

struct InstallGuard;

impl InstallGuard {
    fn acquire() -> Result<Self, String> {
        if INSTALLING.swap(true, Ordering::AcqRel) {
            return Err("更新正在进行中，请稍候".to_string());
        }
        Ok(Self)
    }
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        INSTALLING.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckDto {
    pub available: bool,
    pub current_version: String,
    pub version: Option<String>,
    pub body: Option<String>,
    pub date: Option<String>,
}

#[tauri::command]
pub async fn check_app_update_cmd(app: tauri::AppHandle) -> Result<UpdateCheckDto, String> {
    let current_version = env!("CARGO_PKG_VERSION").to_string();
    let updater = app
        .updater()
        .map_err(|e| format!("无法初始化更新器: {e}"))?;
    let maybe_update = updater
        .check()
        .await
        .map_err(|e| format!("检查更新失败: {e}"))?;
    match maybe_update {
        Some(update) => Ok(UpdateCheckDto {
            available: true,
            current_version,
            version: Some(update.version),
            body: update.body,
            date: update.date.map(|d| d.to_string()),
        }),
        None => Ok(UpdateCheckDto {
            available: false,
            current_version,
            version: None,
            body: None,
            date: None,
        }),
    }
}

#[tauri::command]
pub async fn install_app_update_cmd(
    app: tauri::AppHandle,
    state: tauri::State<'_, HostState>,
) -> Result<(), String> {
    let _guard = InstallGuard::acquire()?;
    let updater = app
        .updater()
        .map_err(|e| format!("无法初始化更新器: {e}"))?;
    let update = updater
        .check()
        .await
        .map_err(|e| format!("检查更新失败: {e}"))?
        .ok_or_else(|| "当前已是最新版本".to_string())?;

    let downloaded = AtomicU64::new(0);
    let app_for_chunk = app.clone();
    let app_for_finish = app.clone();
    let pty = state.pty.clone();
    let plugins = state.plugins.clone();

    update
        .download_and_install(
            move |chunk_len, content_len| {
                let total_dl = downloaded.fetch_add(chunk_len as u64, Ordering::Relaxed) + chunk_len as u64;
                let _ = app_for_chunk.emit(
                    "app-update-progress",
                    json!({
                        "stage": "downloading",
                        "downloaded": total_dl,
                        "total": content_len,
                    }),
                );
            },
            move || {
                let _ = app_for_finish.emit(
                    "app-update-progress",
                    json!({
                        "stage": "installing",
                    }),
                );
                // Release locks on PTY and plugin sidecars before replacing the binary.
                pty.kill_all();
                plugins.stop_all();
            },
        )
        .await
        .map_err(|e| format!("下载或安装更新失败: {e}"))?;

    app.restart();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_guard_blocks_concurrent_updates_and_resets_on_drop() {
        let g1 = InstallGuard::acquire().unwrap();
        assert!(InstallGuard::acquire().is_err());
        drop(g1);
        let g2 = InstallGuard::acquire().unwrap();
        drop(g2);
    }

    #[test]
    fn update_check_dto_serializes_in_camel_case() {
        let dto = UpdateCheckDto {
            available: true,
            current_version: "0.1.0".into(),
            version: Some("0.1.1".into()),
            body: Some("notes".into()),
            date: None,
        };
        let v = serde_json::to_value(dto).unwrap();
        assert_eq!(v["available"], true);
        assert_eq!(v["currentVersion"], "0.1.0");
        assert_eq!(v["version"], "0.1.1");
        assert!(v.get("current_version").is_none());
    }
}

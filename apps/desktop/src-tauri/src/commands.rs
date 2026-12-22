//! Tauri v2 host commands backed by `ae-core` and `ae-domain`.

use ae_core::app_service::{get_app_info as core_app_info, health_check as core_health_check};
use ae_core::fs::document_service::{DocumentService, validate_relative_path};
use ae_core::ports::FileAccess;
use ae_core::snapshot::SnapshotStore;
use ae_domain::app::SaveDocumentRequest;
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use ae_domain::text::{NewlineKind, byte_offset_to_editor_pos, byte_range_to_utf16};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Local workspace-confined filesystem implementation pointing at an isolated scratch dir.
pub struct ScratchFileAccess {
    root: PathBuf,
}

impl ScratchFileAccess {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn resolve(&self, _workspace_id: &str, relative_path: &str) -> Result<PathBuf, DomainError> {
        let rel = validate_relative_path(relative_path)?;
        let mut out = self.root.clone();
        let mut deepest_existing = self.root.clone();
        let check_bounds = self.root.exists();
        for seg in rel.split('/') {
            out.push(seg);
            if check_bounds {
                match fs::symlink_metadata(&out) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Err(DomainError::new(
                                ErrorCode::PermissionDenied,
                                "path contains symlink, access denied",
                            ));
                        }
                        deepest_existing = out.clone();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                    Err(e) => {
                        return Err(DomainError::new(ErrorCode::StorageError, e.to_string()));
                    }
                }
            }
        }
        if check_bounds {
            let canon_root = fs::canonicalize(&self.root)
                .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
            let canon_ancestor = fs::canonicalize(&deepest_existing)
                .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
            if !canon_ancestor.starts_with(&canon_root) {
                return Err(DomainError::new(
                    ErrorCode::PermissionDenied,
                    "path escapes workspace root",
                ));
            }
        }
        let mut full = self.root.clone();
        for seg in rel.split('/') {
            full.push(seg);
        }
        Ok(full)
    }
}

impl FileAccess for ScratchFileAccess {
    fn read_file(&self, workspace_id: &str, relative_path: &str) -> Result<Vec<u8>, DomainError> {
        let target = self.resolve(workspace_id, relative_path)?;
        fs::read(&target).map_err(|e| {
            let code = if e.kind() == std::io::ErrorKind::NotFound {
                ErrorCode::NotFound
            } else {
                ErrorCode::StorageError
            };
            DomainError::new(code, format!("read failed for '{relative_path}': {e}"))
        })
    }

    fn write_file_atomic(
        &self,
        workspace_id: &str,
        relative_path: &str,
        bytes: &[u8],
    ) -> Result<(), DomainError> {
        let target = self.resolve(workspace_id, relative_path)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                DomainError::new(ErrorCode::StorageError, format!("mkdir failed: {e}"))
            })?;
        }
        let tmp = target.with_extension("tmp.aeditor");
        fs::write(&tmp, bytes).map_err(|e| {
            DomainError::new(ErrorCode::StorageError, format!("temp write failed: {e}"))
        })?;
        fs::rename(&tmp, &target).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            DomainError::new(ErrorCode::StorageError, format!("atomic rename failed: {e}"))
        })
    }
}

#[derive(Clone)]
pub struct HostState {
    pub session_dir: PathBuf,
    pub workspace_id: String,
    pub scratch_root: PathBuf,
    pub snapshot_store: Result<SnapshotStore, String>,
    pub native_db_path: Option<PathBuf>,
    pub index: std::sync::Arc<std::sync::Mutex<crate::indexer::IndexSession>>,
    pub workspace_transition: std::sync::Arc<std::sync::Mutex<()>>,
    pub core_server: std::sync::Arc<crate::session::CoreLoopbackServer>,
    pub session_hub: std::sync::Arc<std::sync::Mutex<crate::session::SessionHub>>,
    pub test_runner: std::sync::Arc<std::sync::Mutex<ae_core::runner::service::ControlledTestRunner>>,
    pub test_cancel: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>>,
    >,
    pub watcher: std::sync::Arc<crate::watcher::WatcherRuntime>,
    pub pty: std::sync::Arc<crate::pty_manager::PtyManager>,
    pub plugins: std::sync::Arc<crate::plugin_host::PluginRuntimeManager>,
}

impl HostState {
    pub fn active_workspace(&self) -> (String, PathBuf, Option<PathBuf>) {
        if let Ok(hub) = self.session_hub.lock()
            && let Some(entry) = hub.active_entry()
        {
            let db = if self.snapshot_store.is_ok() && entry.workspace_id == self.workspace_id {
                self.native_db_path.clone()
            } else {
                Some(entry.db_path)
            };
            return (entry.workspace_id, entry.root_path, db);
        }
        (self.workspace_id.clone(), self.scratch_root.clone(), self.native_db_path.clone())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfoDto {
    pub name: &'static str,
    pub version: &'static str,
    pub schema_version: u16,
    pub identity_scheme_version: u16,
    pub capabilities: Vec<&'static str>,
    pub defer_startup_graph: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthDto {
    pub ok: bool,
    pub component: &'static str,
    pub version: &'static str,
    pub schema_version: u16,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentDto {
    pub workspace_id: String,
    pub relative_path: String,
    pub file_version_id: String,
    pub base_hash: String,
    pub document_revision: u64,
    pub newline: &'static str,
    pub text: String,
    pub read_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only_reason: Option<String>,
    pub total_bytes: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveResultDto {
    pub workspace_id: String,
    pub relative_path: String,
    pub file_version_id: String,
    pub new_hash: String,
    pub document_revision: u64,
    pub newline: &'static str,
    pub bytes_written: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh: Option<SnapshotRefresh>,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum SnapshotRefresh {
    Published { graph: serde_json::Value, #[serde(rename = "reusedFiles")] reused_files: usize },
    Failed { message: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveInput {
    pub relative_path: String,
    pub expected_hash: String,
    pub document_revision: u64,
    pub text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Utf16RangeDto {
    pub start_utf16: usize,
    pub end_utf16: usize,
    pub line: usize,
    pub col_utf16: usize,
}

fn newline_str(k: NewlineKind) -> &'static str {
    match k {
        NewlineKind::Lf => "lf",
        NewlineKind::Crlf => "crlf",
        NewlineKind::Mixed => "mixed",
        NewlineKind::None => "none",
    }
}

pub fn build_app_info_dto() -> AppInfoDto {
    let i = core_app_info();
    AppInfoDto {
        name: i.name,
        version: i.version,
        schema_version: i.schema_version,
        identity_scheme_version: i.identity_scheme_version,
        capabilities: i.capabilities,
        defer_startup_graph: !std::env::args_os().any(|arg| arg == "--startup-graph=eager"),
    }
}

pub fn build_health_dto() -> HealthDto {
    let h = core_health_check();
    HealthDto {
        ok: h.ok,
        component: h.component,
        version: h.version,
        schema_version: h.schema_version,
    }
}

#[tauri::command]
pub fn get_app_info() -> AppInfoDto {
    build_app_info_dto()
}

#[tauri::command]
pub fn health_check() -> HealthDto {
    build_health_dto()
}

pub fn is_sensitive_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(lower.as_str(), ".env.example" | ".env.sample" | ".env.template") {
        return false;
    }
    lower == ".env"
        || lower.starts_with(".env.")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || matches!(lower.as_str(), "id_rsa" | "id_ed25519" | "id_ecdsa")
}

pub fn collect_workspace_files(root: &Path, cur: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
    for entry in fs::read_dir(cur)? {
        let entry = entry?;
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if meta.is_dir() {
            if ae_core::fs::watcher::WATCHER_IGNORED_DIRS.contains(&name_str.as_ref())
                || ae_core::search::is_excluded_dir_name(&name_str)
            {
                continue;
            }
            collect_workspace_files(root, &path, out)?;
        } else if meta.is_file()
            && !name_str.ends_with(".tmp.aeditor")
            && !is_sensitive_filename(&name_str)
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn list_workspace_files(state: tauri::State<'_, HostState>) -> Result<Vec<String>, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        let mut files = Vec::new();
        collect_workspace_files(&root, &root, &mut files)
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
        files.sort();
        Ok(files)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn open_document(
    state: tauri::State<'_, HostState>,
    relative_path: String,
) -> Result<DocumentDto, String> {
    open_workspace_document(&state, &relative_path)
}

const MAX_EDITABLE_FILE_BYTES: u64 = 1_048_576; // 1 MiB (DEV-14-15)
const LARGE_FILE_PREVIEW_BYTES: usize = 262_144; // 256 KiB

fn open_workspace_document(state: &HostState, relative_path: &str) -> Result<DocumentDto, String> {
    let (ws_id, root, _) = state.active_workspace();
    let rel = validate_relative_path(relative_path).map_err(|e| e.to_envelope_json())?;
    for seg in rel.split('/') {
        if is_sensitive_filename(seg) {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                format!("已按安全策略屏蔽敏感文件：'{rel}'"),
            )
            .to_envelope_json());
        }
    }
    let mut disk_path = root.clone();
    for seg in rel.split('/') {
        disk_path.push(seg);
    }
    let meta = fs::metadata(&disk_path).map_err(|e| {
        let code = if e.kind() == std::io::ErrorKind::NotFound {
            ErrorCode::NotFound
        } else {
            ErrorCode::StorageError
        };
        DomainError::new(code, format!("无法读取 '{rel}': {e}")).to_envelope_json()
    })?;
    let total_bytes = meta.len() as usize;

    // Inspect up to 8 KiB for NUL bytes (binary guard) or handle > 1 MiB read-only truncation.
    if meta.len() > MAX_EDITABLE_FILE_BYTES {
        let mut f = fs::File::open(&disk_path)
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
        let mut buf = vec![0u8; LARGE_FILE_PREVIEW_BYTES.min(total_bytes)];
        let n = std::io::Read::read(&mut f, &mut buf)
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
        buf.truncate(n);
        let is_binary = buf.iter().take(8192).any(|&b| b == 0);
        let hash = sha256_prefixed(&buf);
        let mib = (meta.len() as f64) / 1_048_576.0;
        let (text, reason) = if is_binary {
            (
                String::new(),
                format!("二进制文件（{mib:.2} MiB），已启用只读保护"),
            )
        } else {
            (
                String::from_utf8_lossy(&buf).into_owned(),
                format!("大文件（{mib:.2} MiB），已自动只读截断前 256 KiB 以保持低内存"),
            )
        };
        return Ok(DocumentDto {
            workspace_id: ws_id,
            relative_path: rel,
            file_version_id: format!("fv-ro-{}", &hash[7..15]),
            base_hash: hash,
            document_revision: 1,
            newline: "lf",
            text,
            read_only: true,
            read_only_reason: Some(reason),
            total_bytes,
        });
    }

    let raw_bytes = fs::read(&disk_path)
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    if raw_bytes.iter().take(8192).any(|&b| b == 0) {
        let hash = sha256_prefixed(&raw_bytes);
        return Ok(DocumentDto {
            workspace_id: ws_id,
            relative_path: rel,
            file_version_id: format!("fv-bin-{}", &hash[7..15]),
            base_hash: hash,
            document_revision: 1,
            newline: "none",
            text: String::new(),
            read_only: true,
            read_only_reason: Some(format!("二进制文件（{total_bytes} bytes），仅支持只读元信息提示")),
            total_bytes,
        });
    }

    let fa = ScratchFileAccess::new(root);
    let svc = DocumentService::new(&fa);
    let snap = svc
        .open_document(&ws_id, &rel)
        .map_err(|e| e.to_envelope_json())?;
    Ok(DocumentDto {
        workspace_id: snap.workspace_id,
        relative_path: snap.relative_path,
        file_version_id: snap.file_version_id,
        base_hash: snap.base_hash,
        document_revision: snap.document_revision,
        newline: newline_str(snap.newline),
        text: snap.text,
        read_only: false,
        read_only_reason: None,
        total_bytes,
    })
}

#[tauri::command]
pub async fn source_requests_at_byte(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    relative_path: String,
    base_hash: String,
    byte_offset: usize,
) -> Result<Vec<serde_json::Value>, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let file = {
            let _lease = host.workspace_transition.lock().map_err(|_| "workspace_changed")?;
            if host.active_workspace().0 != workspace_id {
                return Err("workspace_changed".to_string());
            }
            open_workspace_document(&host, &relative_path)?
        };
        if file.read_only || file.workspace_id != workspace_id || file.base_hash != base_hash {
            return Err("source_changed".to_string());
        }
        ae_core::typescript::requests_at_byte(&file.relative_path, &file.text, byte_offset)
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn save_document(
    state: tauri::State<'_, HostState>,
    input: SaveInput,
    expected_workspace_id: Option<String>,
) -> Result<SaveResultDto, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || save_and_refresh_bound(&host, input, expected_workspace_id.as_deref()))
        .await.map_err(|e| e.to_string())?
}

pub fn open_document_for_smoke(state: &HostState, relative_path: &str) -> Result<DocumentDto, String> {
    open_workspace_document(state, relative_path)
}

pub fn save_and_refresh_for_faults(state: &HostState, input: SaveInput) -> Result<SaveResultDto, String> {
    save_and_refresh(state, input)
}

fn save_and_refresh(state: &HostState, input: SaveInput) -> Result<SaveResultDto, String> {
    save_and_refresh_bound(state, input, None)
}

pub(crate) fn save_and_refresh_bound(state: &HostState, input: SaveInput, expected_workspace: Option<&str>) -> Result<SaveResultDto, String> {
    let _lease = state.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
    let (workspace, root, _) = state.active_workspace();
    if expected_workspace.is_some_and(|expected| expected != workspace) {
        return Err(DomainError::new(ErrorCode::Conflict, "The workspace changed before the document was saved").to_envelope_json());
    }
    let mut index = state.index.lock().map_err(|_| "Save lock is unavailable")?;
    let mut saved = save_workspace_document(state, input)?;
    state.watcher.acknowledge_save(&saved.relative_path);
    if index.covers(&saved.relative_path) {
        let result = (|| {
            let (snapshot, reused_files) = index.publish(&root, &saved.relative_path)?;
            let graph = load_snapshot_graph(state)?;
            if graph["snapshotId"] != snapshot {
                return Err("Workspace head changed in another session. Reopen the workspace to continue.".to_string());
            }
            Ok(SnapshotRefresh::Published { graph, reused_files })
        })();
        saved.refresh = Some(result.unwrap_or_else(|message| SnapshotRefresh::Failed { message }));
    }
    Ok(saved)
}

fn save_workspace_document(state: &HostState, input: SaveInput) -> Result<SaveResultDto, String> {
    let (ws_id, root, _) = state.active_workspace();
    let fa = ScratchFileAccess::new(root);
    let svc = DocumentService::new(&fa);
    let saved = svc
        .save_document(&SaveDocumentRequest {
            workspace_id: ws_id,
            relative_path: input.relative_path,
            expected_hash: input.expected_hash,
            document_revision: input.document_revision,
            text: input.text,
        })
        .map_err(|e| e.to_envelope_json())?;
    Ok(SaveResultDto {
        workspace_id: saved.workspace_id,
        relative_path: saved.relative_path,
        file_version_id: saved.file_version_id,
        new_hash: saved.new_hash,
        document_revision: saved.document_revision,
        newline: newline_str(saved.newline),
        bytes_written: saved.bytes_written,
        refresh: None,
    })
}

#[tauri::command]
pub fn resolve_byte_range(
    text: String,
    start_byte: usize,
    end_byte: usize,
) -> Result<Utf16RangeDto, String> {
    let (start_utf16, end_utf16) =
        byte_range_to_utf16(&text, start_byte, end_byte).map_err(|e| e.to_envelope_json())?;
    let pos = byte_offset_to_editor_pos(&text, start_byte).map_err(|e| e.to_envelope_json())?;
    Ok(Utf16RangeDto {
        start_utf16,
        end_utf16,
        line: pos.line,
        col_utf16: pos.col_utf16,
    })
}

fn query_graph_raw(state: &HostState) -> Result<String, String> {
    let (ws_id, _, db_opt) = state.active_workspace();
    if ws_id == state.workspace_id
        && let Ok(store) = &state.snapshot_store
    {
        return store.graph().map_err(|err| err.to_envelope_json());
    }
    if let Some(db_path) = db_opt {
        let db = ae_core::storage::StorageDb::open_read_only(&db_path)
            .map_err(|err| err.to_envelope_json())?;
        return db
            .query_head_graph_json(&ws_id)
            .map_err(|err| err.to_envelope_json());
    }
    Err(state.snapshot_store.as_ref().err().cloned().unwrap_or_default())
}

fn query_source_raw(state: &HostState, snapshot_id: &str, identity_id: &str) -> Result<String, String> {
    let (ws_id, _, db_opt) = state.active_workspace();
    if ws_id == state.workspace_id
        && let Ok(store) = &state.snapshot_store
    {
        return store.source(snapshot_id, identity_id).map_err(|err| err.to_envelope_json());
    }
    if let Some(db_path) = db_opt {
        let db = ae_core::storage::StorageDb::open_read_only(&db_path)
            .map_err(|err| err.to_envelope_json())?;
        return db
            .query_snapshot_source_json(&ws_id, snapshot_id, identity_id)
            .map_err(|err| err.to_envelope_json());
    }
    Err(state.snapshot_store.as_ref().err().cloned().unwrap_or_default())
}

pub fn load_snapshot_graph(state: &HostState) -> Result<serde_json::Value, String> {
    let raw = match query_graph_raw(state) {
        Ok(r) => r,
        Err(err) => {
            if err.contains("No published snapshot head") {
                let (ws_id, _, _) = state.active_workspace();
                match state.watcher.index_status_for(&ws_id) {
                    Some(crate::watcher::BackgroundIndexStatus::Indexing) => {
                        return Err(serde_json::json!({
                            "code": "INDEXING_IN_PROGRESS",
                            "message": "Workspace semantic graph is indexing in the background",
                        }).to_string());
                    }
                    Some(crate::watcher::BackgroundIndexStatus::Failed(msg)) => {
                        return Err(serde_json::json!({
                            "code": "INDEX_FAILED",
                            "message": msg,
                        }).to_string());
                    }
                    _ => {}
                }
            }
            return Err(err);
        }
    };
    let mut value: serde_json::Value = serde_json::from_str(&raw).map_err(snapshot_payload_error)?;
    if value["snapshotId"].as_str().is_none() || !value["nodes"].is_array() || !value["edges"].is_array() {
        return Err(snapshot_payload_error("Missing snapshot graph fields"));
    }
    value["topologyHash"] = serde_json::json!(sha256_prefixed(raw.as_bytes()));
    Ok(value)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CapturedSource {
    relative_path: String,
    snapshot_id: String,
    identity_id: String,
    file_hash: String,
    file_version_id: String,
    byte_start: usize,
    byte_end: usize,
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotDocumentDto {
    pub document: DocumentDto,
    pub range: Utf16RangeDto,
}

pub fn load_snapshot_document(
    state: &HostState, snapshot_id: &str, identity_id: &str,
) -> Result<SnapshotDocumentDto, String> {
    let raw = query_source_raw(state, snapshot_id, identity_id)?;
    let captured: CapturedSource = serde_json::from_str(&raw).map_err(snapshot_payload_error)?;
    if captured.snapshot_id != snapshot_id || captured.identity_id != identity_id
        || sha256_prefixed(captured.text.as_bytes()) != captured.file_hash {
        return Err(snapshot_payload_error("Snapshot source identity or content hash mismatch"));
    }
    let document = open_workspace_document(state, &captured.relative_path)?;
    if document.base_hash != captured.file_hash {
        return Err(DomainError::new(ErrorCode::SourceStale,
            "The working file has changed since this graph snapshot").to_envelope_json());
    }
    let range = resolve_byte_range(captured.text, captured.byte_start, captured.byte_end)?;
    if captured.file_version_id != document.file_version_id {
        return Err(snapshot_payload_error("Snapshot source version mismatch"));
    }
    Ok(SnapshotDocumentDto { document, range })
}

fn compare_saved(state: &HostState, snapshot: &str, node: &str) -> Result<serde_json::Value, String> {
    let raw = query_source_raw(state, snapshot, node)?;
    let before: CapturedSource = serde_json::from_str(&raw).map_err(snapshot_payload_error)?;
    if before.snapshot_id != snapshot || before.identity_id != node || sha256_prefixed(before.text.as_bytes()) != before.file_hash {
        return Err(snapshot_payload_error("Snapshot source identity mismatch"));
    }
    let after = open_workspace_document(state, &before.relative_path)?;
    let old: Vec<_> = before.text.split_inclusive('\n').collect();
    let new: Vec<_> = after.text.split_inclusive('\n').collect();
    let prefix = old.iter().zip(&new).take_while(|(a,b)| a==b).count();
    let suffix = old[prefix..].iter().rev().zip(new[prefix..].iter().rev()).take_while(|(a,b)| a==b).count();
    Ok(serde_json::json!({"path":before.relative_path,"snapshotId":snapshot,"oldHash":before.file_hash,
        "newHash":after.base_hash,"line":prefix+1,"removed":&old[prefix..old.len()-suffix],"added":&new[prefix..new.len()-suffix]}))
}

#[tauri::command]
pub async fn saved_snapshot_diff(state: tauri::State<'_, HostState>, snapshot_id: String, identity_id: String) -> Result<serde_json::Value, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || compare_saved(&state,&snapshot_id,&identity_id)).await.map_err(snapshot_payload_error)?
}

pub fn auto_save_smoke(state: &HostState) -> Result<serde_json::Value, String> {
    let baseline = load_snapshot_graph(state)?;
    let path = "pkg/math_ops.py";
    let initial = open_workspace_document(state, path)?;
    let save = |text: &str| -> Result<SaveResultDto, String> {
        let doc = open_workspace_document(state, path)?;
        save_and_refresh(state, SaveInput { relative_path: path.into(), expected_hash: doc.base_hash,
            document_revision: doc.document_revision, text: text.into() })
    };
    let published = |saved: SaveResultDto| -> Result<(serde_json::Value, usize), String> {
        match saved.refresh {
            Some(SnapshotRefresh::Published { graph, reused_files }) => Ok((graph, reused_files)),
            Some(SnapshotRefresh::Failed { message }) => Err(message),
            None => Err("Missing refresh result".into()),
        }
    };
    let (_, root, _) = state.active_workspace();
    let mut ws_files = Vec::new();
    collect_workspace_files(&root, &root, &mut ws_files).map_err(|e| e.to_string())?;
    let expected_reused = ws_files.len().saturating_sub(1);
    let first_text = format!("{}\n", initial.text);
    let second_text = format!("{}\ndef twice(x):\n    return x + x\n", initial.text);
    let (first, _) = published(save(&first_text)?)?;
    let (second, reused) = published(save(&second_text)?)?;
    if first["snapshotId"] == baseline["snapshotId"] || second["snapshotId"] == first["snapshotId"]
        || reused != expected_reused || second["nodes"].as_array().map(Vec::len) != baseline["nodes"].as_array().map(|n| n.len()+1)
        || load_snapshot_graph(state)? != second { return Err("Incremental graph mismatch".into()); }
    if save_and_refresh(state, SaveInput { relative_path: path.into(), expected_hash: initial.base_hash.clone(),
        document_revision: initial.document_revision, text: initial.text.clone() }).is_ok() {
        return Err("Stale file save was accepted".into());
    }
    let bad_text = "def broken(\n    return 1\n";
    let failed = save(bad_text)?;
    if !matches!(failed.refresh, Some(SnapshotRefresh::Failed { .. }))
        || open_workspace_document(state, path)?.text != bad_text || load_snapshot_graph(state)? != second {
        return Err("Failed index changed the head or lost the saved file".into());
    }
    let (restored, _) = published(save(&initial.text)?)?;
    if restored != baseline { return Err("Revert did not restore the original graph".into()); }
    Ok(serde_json::json!({"initial":baseline["snapshotId"], "first":first["snapshotId"],
        "second":second["snapshotId"], "restored":restored["snapshotId"], "reusedFiles":reused,
        "nodeCount":second["nodes"].as_array().map(Vec::len), "staleSaveRejected":true, "failedIndexKeptHead":true}))
}

pub fn save_fixture_smoke(state: &HostState) -> Result<serde_json::Value, String> {
    let graph = load_snapshot_graph(state)?;
    let snapshot = graph["snapshotId"].as_str().ok_or("Missing snapshot")?;
    let node = graph["nodes"].as_array().and_then(|nodes| nodes.iter().find(|n| n["file"] == "pkg/service.py"))
        .and_then(|n| n["id"].as_str()).ok_or("Missing service fixture")?;
    let doc = load_snapshot_document(state,snapshot,node)?.document;
    let text = doc.text.replace("return plus(x, 1)", "return plus(x, 2)");
    if text == doc.text { return Err("Unexpected fixture body".into()); }
    let result = save_workspace_document(state, SaveInput { relative_path: doc.relative_path.clone(),
        expected_hash: doc.base_hash, document_revision: doc.document_revision, text })?;
    let saved = open_workspace_document(state,&doc.relative_path)?;
    let diff = compare_saved(state,snapshot,node)?;
    if saved.base_hash != result.new_hash || load_snapshot_document(state,snapshot,node).is_ok() {
        return Err("Saved file or stale-source check failed".into());
    }
    Ok(serde_json::json!({"savedText":saved.text,"diff":diff}))
}

fn snapshot_payload_error(err: impl std::fmt::Display) -> String {
    DomainError::new(ErrorCode::SourceUnavailable, err.to_string()).to_envelope_json()
}

#[tauri::command]
pub async fn get_real_subgraph(state: tauri::State<'_, HostState>) -> Result<serde_json::Value, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || load_snapshot_graph(&state))
        .await.map_err(snapshot_payload_error)?
}

#[tauri::command]
pub async fn open_snapshot_document(
    state: tauri::State<'_, HostState>, snapshot_id: String, identity_id: String,
) -> Result<SnapshotDocumentDto, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || load_snapshot_document(&state, &snapshot_id, &identity_id))
        .await.map_err(snapshot_payload_error)?
}

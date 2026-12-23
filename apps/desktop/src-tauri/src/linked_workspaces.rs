//! Cross-directory linked workspaces (`DEV-31` Phase 1):
//! 1 active workspace + 0..=5 directly linked local directories persisted in app data.
//! Never writes config files into user repos; enforces Worktree separation & secret redaction.

use crate::commands::HostState;
use ae_core::git_diff::{DiffFile, collect_workspace_git_diff};
use ae_core::git_ops::get_git_status_summary;
use ae_core::search::has_sensitive_segment;
use ae_core::sessions_reader::redact_secrets;
use ae_domain::error::{DomainError, ErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const MAX_CLUSTER_DIRS: usize = 6;
const MAX_DIFF_BRIEF_CHARS: usize = 1600;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct LinkedStore {
    version: u32,
    clusters: Vec<Vec<String>>,
}

fn store_path_for_session_dir(session_dir: &Path) -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| session_dir.to_path_buf());
    base.join("agent-editor").join("linked-workspaces.json")
}

fn store_path(state: &HostState) -> PathBuf {
    store_path_for_session_dir(&state.session_dir)
}

pub(crate) fn norm_key(path: &Path) -> String {
    let resolved = if cfg!(windows) {
        let raw = ae_core::worktree::display_path(path);
        if raw.contains('~')
            && fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_symlink())
            && let Ok(canon) = path.canonicalize()
        {
            canon
        } else {
            path.to_path_buf()
        }
    } else {
        path.to_path_buf()
    };
    let disp = ae_core::worktree::display_path(&resolved).replace('\\', "/");
    let trimmed = disp.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

fn canonical_dir_str(path: &Path) -> Result<String, DomainError> {
    if !path.is_dir() {
        return Err(DomainError::new(
            ErrorCode::NotFound,
            format!("Directory does not exist or is inaccessible: {}", path.display()),
        ));
    }
    let canon = path.canonicalize().map_err(|e| {
        DomainError::new(ErrorCode::StorageError, format!("Cannot resolve directory: {e}"))
    })?;
    Ok(ae_core::worktree::display_path(&canon))
}

fn git_common_dir(dir: &Path) -> Option<String> {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "--no-optional-locks",
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if raw.is_empty() {
        return None;
    }
    let p = PathBuf::from(&raw).canonicalize().unwrap_or_else(|_| PathBuf::from(&raw));
    Some(norm_key(&p))
}

fn same_git_repo_worktree(a: &Path, b: &Path) -> bool {
    match (git_common_dir(a), git_common_dir(b)) {
        (Some(ca), Some(cb)) => ca == cb,
        _ => false,
    }
}

fn load_store(path: &Path) -> LinkedStore {
    let Ok(raw) = fs::read_to_string(path) else {
        return LinkedStore { version: 1, clusters: Vec::new() };
    };
    let mut store: LinkedStore = serde_json::from_str(&raw).unwrap_or(LinkedStore {
        version: 1,
        clusters: Vec::new(),
    });
    store.version = 1;
    prune_store(&mut store);
    store
}

fn save_store(path: &Path, store: &mut LinkedStore) -> Result<(), DomainError> {
    prune_store(store);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
    }
    let text = serde_json::to_string_pretty(store)
        .map_err(|e| DomainError::new(ErrorCode::InternalError, e.to_string()))?;
    fs::write(path, text).map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))
}

fn prune_store(store: &mut LinkedStore) {
    let mut cleaned = Vec::new();
    for cluster in &store.clusters {
        let mut seen = BTreeSet::new();
        let mut members = Vec::new();
        for raw in cluster {
            let p = Path::new(raw);
            if !p.is_dir() {
                continue;
            }
            let key = norm_key(p);
            if seen.insert(key) {
                members.push(raw.clone());
                if members.len() >= MAX_CLUSTER_DIRS {
                    break;
                }
            }
        }
        if members.len() >= 2 {
            cleaned.push(members);
        }
    }
    store.clusters = cleaned;
}

fn dir_basename(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ae_core::worktree::display_path(path))
}

/// Auto-disambiguate colliding basenames by prepending 1 parent segment (`frontend/app` vs `backend/app`).
pub(crate) fn disambiguate_labels(paths: &[String]) -> BTreeMap<String, String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let bases: Vec<(String, String)> = paths
        .iter()
        .map(|raw| {
            let p = Path::new(raw);
            let base = dir_basename(p);
            *counts.entry(base.to_ascii_lowercase()).or_insert(0) += 1;
            (raw.clone(), base)
        })
        .collect();
    let mut out = BTreeMap::new();
    for (raw, base) in bases {
        let key = norm_key(Path::new(&raw));
        let label = if counts.get(&base.to_ascii_lowercase()).copied().unwrap_or(0) > 1 {
            let p = Path::new(&raw);
            let parent = p
                .parent()
                .and_then(|par| par.file_name())
                .map(|s| s.to_string_lossy().to_string())
                .filter(|s| !s.is_empty());
            match parent {
                Some(par) => format!("{par}/{base}"),
                None => base,
            }
        } else {
            base
        };
        out.insert(key, label);
    }
    out
}

fn cluster_peers_in_store(store: &LinkedStore, active_root: &Path) -> Vec<String> {
    let active_key = norm_key(active_root);
    let mut seen = BTreeSet::new();
    seen.insert(active_key.clone());
    let mut peers = Vec::new();
    for cluster in &store.clusters {
        if cluster.iter().any(|p| norm_key(Path::new(p)) == active_key) {
            for member in cluster {
                let k = norm_key(Path::new(member));
                if seen.insert(k) && Path::new(member).is_dir() {
                    peers.push(member.clone());
                }
            }
        }
    }
    peers
}

fn link_in_store(store: &mut LinkedStore, active_root: &Path, target_root: &Path) -> Result<(), DomainError> {
    let active_str = canonical_dir_str(active_root)?;
    let target_str = canonical_dir_str(target_root)?;
    let active_key = norm_key(Path::new(&active_str));
    let target_key = norm_key(Path::new(&target_str));
    if active_key == target_key {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "Cannot link a workspace directory to itself",
        ));
    }
    if same_git_repo_worktree(Path::new(&active_str), Path::new(&target_str)) {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "Git worktrees of the same repository are managed in the Worktrees dialog rather than linked directories",
        ));
    }
    let idx_a = store
        .clusters
        .iter()
        .position(|c| c.iter().any(|p| norm_key(Path::new(p)) == active_key));
    let idx_b = store
        .clusters
        .iter()
        .position(|c| c.iter().any(|p| norm_key(Path::new(p)) == target_key));

    match (idx_a, idx_b) {
        (Some(ia), Some(ib)) if ia == ib => Ok(()),
        (Some(ia), Some(ib)) => {
            let mut merged = store.clusters[ia].clone();
            for p in &store.clusters[ib] {
                let k = norm_key(Path::new(p));
                if !merged.iter().any(|m| norm_key(Path::new(m)) == k) {
                    merged.push(p.clone());
                }
            }
            if merged.len() > MAX_CLUSTER_DIRS {
                return Err(DomainError::new(
                    ErrorCode::InvalidArgument,
                    format!("A linked directory group can contain at most {MAX_CLUSTER_DIRS} directories"),
                ));
            }
            let (first, second) = if ia < ib { (ia, ib) } else { (ib, ia) };
            store.clusters[first] = merged;
            store.clusters.remove(second);
            Ok(())
        }
        (Some(ia), None) => {
            if store.clusters[ia].len() >= MAX_CLUSTER_DIRS {
                return Err(DomainError::new(
                    ErrorCode::InvalidArgument,
                    format!("A linked directory group can contain at most {MAX_CLUSTER_DIRS} directories"),
                ));
            }
            store.clusters[ia].push(target_str);
            Ok(())
        }
        (None, Some(ib)) => {
            if store.clusters[ib].len() >= MAX_CLUSTER_DIRS {
                return Err(DomainError::new(
                    ErrorCode::InvalidArgument,
                    format!("A linked directory group can contain at most {MAX_CLUSTER_DIRS} directories"),
                ));
            }
            store.clusters[ib].push(active_str);
            Ok(())
        }
        (None, None) => {
            store.clusters.push(vec![active_str, target_str]);
            Ok(())
        }
    }
}

fn unlink_in_store(store: &mut LinkedStore, active_root: &Path, target_root: &Path) {
    let active_key = norm_key(active_root);
    let target_key = norm_key(target_root);
    for cluster in &mut store.clusters {
        if cluster.iter().any(|p| norm_key(Path::new(p)) == active_key) {
            cluster.retain(|p| norm_key(Path::new(p)) != target_key);
        }
    }
    prune_store(store);
}

pub(crate) fn linked_dirs_for(state: &HostState, active_root: &Path) -> Vec<PathBuf> {
    let store = load_store(&store_path(state));
    cluster_peers_in_store(&store, active_root)
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

pub(crate) fn linked_targets_for_session(
    session_dir: &Path,
    bound_root: &Path,
    registered: &std::collections::HashMap<String, crate::session::WorkspaceEntry>,
) -> Vec<ae_core::semantic::LinkedWorkspaceTarget> {
    let store = load_store(&store_path_for_session_dir(session_dir));
    let peers = cluster_peers_in_store(&store, bound_root);
    if peers.is_empty() {
        return Vec::new();
    }
    let mut all = Vec::with_capacity(peers.len() + 1);
    all.push(ae_core::worktree::display_path(bound_root));
    all.extend(peers.iter().cloned());
    let labels = disambiguate_labels(&all);

    peers
        .into_iter()
        .map(|raw| {
            let p = PathBuf::from(&raw);
            let key = norm_key(&p);
            let label = labels.get(&key).cloned().unwrap_or_else(|| dir_basename(&p));
            if let Some(entry) = registered.values().find(|e| norm_key(&e.root_path) == key) {
                ae_core::semantic::LinkedWorkspaceTarget {
                    workspace_id: entry.workspace_id.clone(),
                    label,
                    root_path: entry.root_path.clone(),
                    db_path: entry.db_path.clone(),
                }
            } else {
                let hash = ae_domain::sha256::sha256_prefixed(raw.as_bytes());
                let ws_id = format!("local-{}", &hash[7..17]);
                let db_path = session_dir.join(format!("{ws_id}.sqlite"));
                ae_core::semantic::LinkedWorkspaceTarget {
                    workspace_id: ws_id,
                    label,
                    root_path: p,
                    db_path,
                }
            }
        })
        .collect()
}

fn build_linked_overview(store: &LinkedStore, active_root: &Path) -> Value {
    let active_str = ae_core::worktree::display_path(active_root);
    let peers = cluster_peers_in_store(store, active_root);
    let mut all_paths = Vec::with_capacity(peers.len() + 1);
    all_paths.push(active_str.clone());
    all_paths.extend(peers.iter().cloned());
    let labels = disambiguate_labels(&all_paths);
    let active_label = labels
        .get(&norm_key(active_root))
        .cloned()
        .unwrap_or_else(|| dir_basename(active_root));

    let items: Vec<Value> = peers
        .into_iter()
        .map(|raw| {
            let p = Path::new(&raw);
            let label = labels
                .get(&norm_key(p))
                .cloned()
                .unwrap_or_else(|| dir_basename(p));
            let (is_git, branch, changed_count) = match get_git_status_summary(p) {
                Ok(st) if st.is_git_repo => {
                    let mut paths = BTreeSet::new();
                    for f in st.staged.iter().chain(st.unstaged.iter()) {
                        paths.insert(f.relative_path.as_str());
                    }
                    (true, st.branch, paths.len())
                }
                _ => (false, String::new(), 0),
            };
            json!({
                "path": raw,
                "label": label,
                "isGitRepo": is_git,
                "branch": branch,
                "changedCount": changed_count,
                "available": p.is_dir(),
            })
        })
        .collect();

    json!({
        "activePath": active_str,
        "activeLabel": active_label,
        "items": items,
    })
}

pub(crate) fn build_diff_brief_for_root(root: &Path, locale: &str) -> Result<String, DomainError> {
    let dir_name = dir_basename(root);
    let abs_root = ae_core::worktree::display_path(root).replace('\\', "/");
    let diff = collect_workspace_git_diff(&dir_name, root)?;
    let safe_files: Vec<&DiffFile> = diff
        .files
        .iter()
        .filter(|f| !has_sensitive_segment(&f.relative_path))
        .collect();
    if safe_files.is_empty() {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "No non-sensitive uncommitted Git changes in current directory",
        ));
    }
    let is_zh = locale.to_ascii_lowercase().starts_with("zh");
    let mut parts = Vec::new();
    if is_zh {
        parts.push(format!("请参考关联目录 [{dir_name}] ({abs_root}) 的最新代码改动并对齐接口/契约："));
    } else {
        parts.push(format!("Please align with recent changes in linked directory [{dir_name}] ({abs_root}):"));
    }
    for f in safe_files.iter().take(8) {
        parts.push(format!("- {abs_root}/{} (+{}/-{})", f.relative_path, f.added_lines, f.removed_lines));
        let key_lines: Vec<String> = f
            .hunks
            .iter()
            .flat_map(|h| h.lines.iter())
            .filter(|line| line.kind == "add" || line.kind == "del")
            .take(4)
            .map(|line| {
                let prefix = if line.kind == "add" { "+" } else { "-" };
                redact_secrets(&format!("{prefix}{}", line.text.trim()))
            })
            .collect();
        if !key_lines.is_empty() {
            parts.push(format!("  [{}]", key_lines.join(" | ")));
        }
    }
    if safe_files.len() > 8 {
        parts.push(format!("(+{} more files)", safe_files.len() - 8));
    }
    let joined = parts.join(" ; ");
    let truncated: String = joined.chars().take(MAX_DIFF_BRIEF_CHARS).collect();
    Ok(redact_secrets(&truncated))
}

#[tauri::command]
pub async fn list_linked_workspaces_cmd(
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
        let store = load_store(&store_path(&host));
        Ok(build_linked_overview(&store, &root))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn link_workspace_dir_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    target_path: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, _) = host.active_workspace();
        if active_ws != workspace_id {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        let sp = store_path(&host);
        let mut store = load_store(&sp);
        link_in_store(&mut store, &root, Path::new(target_path.trim().trim_matches('"')))
            .map_err(|e| e.to_envelope_json())?;
        save_store(&sp, &mut store).map_err(|e| e.to_envelope_json())?;
        Ok(build_linked_overview(&store, &root))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn unlink_workspace_dir_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    target_path: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, _) = host.active_workspace();
        if active_ws != workspace_id {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        let sp = store_path(&host);
        let mut store = load_store(&sp);
        unlink_in_store(&mut store, &root, Path::new(target_path.trim().trim_matches('"')));
        save_store(&sp, &mut store).map_err(|e| e.to_envelope_json())?;
        Ok(build_linked_overview(&store, &root))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn build_cross_terminal_diff_brief_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: Option<String>,
    locale: String,
) -> Result<String, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, _) = host.active_workspace();
        if let Some(expected) = workspace_id.as_deref()
            && expected != active_ws
        {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        build_diff_brief_for_root(&root, &locale).map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn symmetric_link_unlink_disambiguation_and_max_limit() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let base = std::env::temp_dir().canonicalize().unwrap()
            .join(format!("ae-linked-{}-{nanos}", std::process::id()));
        let dir_fe = base.join("frontend/app");
        let dir_be = base.join("backend/app");
        let dir_cli = base.join("mobile-client");
        for d in [&dir_fe, &dir_be, &dir_cli] {
            fs::create_dir_all(d).unwrap();
        }
        let mut store = LinkedStore { version: 1, clusters: Vec::new() };
        assert_eq!(link_in_store(&mut store, &dir_fe, &dir_fe).unwrap_err().code, ErrorCode::InvalidArgument);
        link_in_store(&mut store, &dir_fe, &dir_be).unwrap();
        link_in_store(&mut store, &dir_fe, &dir_cli).unwrap();
        // Symmetric: opening dir_be sees dir_fe and dir_cli!
        let peers_be = cluster_peers_in_store(&store, &dir_be);
        assert_eq!(peers_be.len(), 2);
        // Same-basename auto-disambiguation: frontend/app vs backend/app!
        let overview = build_linked_overview(&store, &dir_be);
        assert_eq!(overview["activeLabel"], "backend/app");
        let fe_item = overview["items"].as_array().unwrap().iter().find(|i| i["label"] == "frontend/app");
        assert!(fe_item.is_some());
        // Max 6 directory cap enforced.
        for n in 4..=6 {
            let extra = base.join(format!("svc-{n}"));
            fs::create_dir_all(&extra).unwrap();
            link_in_store(&mut store, &dir_fe, &extra).unwrap();
        }
        let seventh = base.join("svc-7");
        fs::create_dir_all(&seventh).unwrap();
        assert_eq!(link_in_store(&mut store, &dir_fe, &seventh).unwrap_err().code, ErrorCode::InvalidArgument);
        // Unlink removes symmetrically.
        unlink_in_store(&mut store, &dir_be, &dir_cli);
        assert!(!cluster_peers_in_store(&store, &dir_fe).iter().any(|p| norm_key(Path::new(p)) == norm_key(&dir_cli)));
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn cross_terminal_diff_brief_filters_sensitive_files_and_secrets() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("ae-brief-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            let st = Command::new("git").current_dir(&root).args(args).status().unwrap();
            assert!(st.success());
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        fs::write(root.join("api.py"), "def order():\n    return 1\n").unwrap();
        git(&["add", "api.py"]);
        git(&["commit", "-m", "init"]);

        fs::write(root.join("api.py"), "def order():\n    token = \"sk-live-secret999999999999999999\"\n    return 2\n").unwrap();
        fs::write(root.join(".env"), "DB_PASS=ultra_secret_password\n").unwrap();
        let brief = build_diff_brief_for_root(&root, "zh-CN").unwrap();
        assert!(brief.contains("api.py"));
        assert!(!brief.contains(".env"));
        assert!(!brief.contains("ultra_secret_password"));
        assert!(!brief.contains("sk-live-secret999999999999999999"));
        let _ = fs::remove_dir_all(root);
    }
}

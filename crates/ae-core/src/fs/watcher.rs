//! Controlled, workspace-confined source file watcher (`R-01`).
//!
//! Pure-stdlib metadata scanner with symlink/reparse-point refusal, ignored-directory
//! filtering, self-save acknowledgement, debounce coalescing, and an anti-starvation
//! upper bound (`PRD V-03` / `V-08`). Requires zero extra dependencies and zero `unsafe`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use ae_domain::error::{DomainError, ErrorCode};

use crate::fs::document_service::validate_relative_path;
use crate::java::indexer::is_java_source;
use crate::search::{has_sensitive_segment, is_excluded_dir_name, is_sensitive_file_name};
use crate::typescript::indexer::{is_script_source, is_typescript_config};

/// Ignored directory names kept aligned with `PythonIndexer`.
pub const WATCHER_IGNORED_DIRS: &[&str] = &[
    ".git",
    "__pycache__",
    ".pytest_cache",
    "target",
    "node_modules",
    ".venv",
    "venv",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    "dist",
    "build",
    ".aeditor",
    ".cache",
    ".runtime-cache",
    ".npm-audit-cache",
    ".parcel-cache",
    ".turbo",
    ".vite",
    ".gradle",
    ".idea",
    "chrome-profile",
];

#[derive(Debug, Clone)]
pub struct WatcherConfig {
    pub debounce: Duration,
    pub max_batch_wait: Duration,
    pub min_poll_interval: Duration,
    pub max_poll_interval: Duration,
    pub skip_paths: BTreeSet<String>,
}

impl Default for WatcherConfig {
    fn default() -> Self {
        Self {
            debounce: Duration::from_millis(250),
            max_batch_wait: Duration::from_millis(1_500),
            min_poll_interval: Duration::from_millis(350),
            max_poll_interval: Duration::from_millis(2_500),
            skip_paths: BTreeSet::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Created,
    Modified,
    Deleted,
}

impl ChangeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceChange {
    pub relative_path: String,
    pub kind: ChangeKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

/// Stateful, workspace-confined watcher tracking indexed source and configuration changes.
pub struct WorkspaceWatcher {
    root: PathBuf,
    config: WatcherConfig,
    stamps: BTreeMap<String, FileStamp>,
    pending: BTreeMap<String, ChangeKind>,
    first_pending_at: Option<Instant>,
    last_change_at: Option<Instant>,
}

impl WorkspaceWatcher {
    /// Creates a new watcher anchored at `root` and captures the initial metadata baseline.
    pub fn new(root: PathBuf, config: WatcherConfig) -> Result<Self, DomainError> {
        let mut stamps = BTreeMap::new();
        scan_tree(&root, &root, &config.skip_paths, &mut stamps)?;
        Ok(Self {
            root,
            config,
            stamps,
            pending: BTreeMap::new(),
            first_pending_at: None,
            last_change_at: None,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Reconciles paths saved by the editor itself so self-saves do not trigger duplicate refreshes.
    pub fn acknowledge_paths(&mut self, relative_paths: &[&str]) {
        for raw in relative_paths {
            let Ok(rel) = validate_relative_path(raw) else { continue };
            if !tracked_input(&rel) || has_sensitive_segment(&rel) || self.config.skip_paths.contains(&rel) {
                continue;
            }
            let full = join_confined(&self.root, &rel);
            match read_safe_stamp(&full) {
                Some(stamp) => {
                    self.stamps.insert(rel.clone(), stamp);
                }
                None => {
                    self.stamps.remove(&rel);
                }
            }
            self.pending.remove(&rel);
        }
        if self.pending.is_empty() {
            self.first_pending_at = None;
            self.last_change_at = None;
        }
    }

    /// Scans the workspace once and records changes to watched files into the pending batch.
    pub fn scan_now(&mut self, now: Instant) -> Result<Vec<WorkspaceChange>, DomainError> {
        let mut next = BTreeMap::new();
        scan_tree(&self.root, &self.root, &self.config.skip_paths, &mut next)?;

        let mut observed = Vec::new();
        for (path, new_stamp) in &next {
            match self.stamps.get(path) {
                None => observed.push(WorkspaceChange {
                    relative_path: path.clone(),
                    kind: ChangeKind::Created,
                }),
                Some(old_stamp) if old_stamp != new_stamp => observed.push(WorkspaceChange {
                    relative_path: path.clone(),
                    kind: ChangeKind::Modified,
                }),
                _ => {}
            }
        }
        for path in self.stamps.keys() {
            if !next.contains_key(path) {
                observed.push(WorkspaceChange {
                    relative_path: path.clone(),
                    kind: ChangeKind::Deleted,
                });
            }
        }
        self.stamps = next;

        if !observed.is_empty() {
            for ch in &observed {
                merge_pending(&mut self.pending, ch);
            }
            if self.pending.is_empty() {
                self.first_pending_at = None;
                self.last_change_at = None;
            } else {
                self.first_pending_at.get_or_insert(now);
                self.last_change_at = Some(now);
            }
        }
        Ok(observed)
    }

    /// Drains the pending batch once either debounce quiet time or the anti-starvation cap is reached.
    pub fn take_ready_batch(&mut self, now: Instant) -> Option<Vec<WorkspaceChange>> {
        if self.pending.is_empty() {
            return None;
        }
        let quiet = self
            .last_change_at
            .is_some_and(|t| now.saturating_duration_since(t) >= self.config.debounce);
        let starved = self
            .first_pending_at
            .is_some_and(|t| now.saturating_duration_since(t) >= self.config.max_batch_wait);
        if !quiet && !starved {
            return None;
        }
        let batch = self
            .pending
            .iter()
            .map(|(p, k)| WorkspaceChange {
                relative_path: p.clone(),
                kind: *k,
            })
            .collect();
        self.pending.clear();
        self.first_pending_at = None;
        self.last_change_at = None;
        Some(batch)
    }

    /// Computes an adaptive sleep interval that stays responsive during bursts and light when idle.
    pub fn recommended_sleep(&self, now: Instant, last_scan: Duration) -> Duration {
        if !self.pending.is_empty() {
            let rem_debounce = self
                .last_change_at
                .map(|t| self.config.debounce.saturating_sub(now.saturating_duration_since(t)))
                .unwrap_or_default();
            let rem_cap = self
                .first_pending_at
                .map(|t| self.config.max_batch_wait.saturating_sub(now.saturating_duration_since(t)))
                .unwrap_or_default();
            return rem_debounce.min(rem_cap).clamp(Duration::from_millis(20), Duration::from_millis(80));
        }
        last_scan
            .saturating_mul(8)
            .clamp(self.config.min_poll_interval, self.config.max_poll_interval)
    }
}

fn merge_pending(pending: &mut BTreeMap<String, ChangeKind>, change: &WorkspaceChange) {
    match (pending.get(&change.relative_path).copied(), change.kind) {
        (Some(ChangeKind::Created), ChangeKind::Modified) => {}
        (Some(ChangeKind::Created), ChangeKind::Deleted) => {
            pending.remove(&change.relative_path);
        }
        (Some(ChangeKind::Deleted), ChangeKind::Created) => {
            pending.insert(change.relative_path.clone(), ChangeKind::Modified);
        }
        _ => {
            pending.insert(change.relative_path.clone(), change.kind);
        }
    }
}

fn join_confined(root: &Path, rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for seg in rel.split('/') {
        out.push(seg);
    }
    out
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    false
}

fn read_safe_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::symlink_metadata(path).ok()?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return None;
    }
    Some(FileStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

fn scan_tree(
    root: &Path,
    dir: &Path,
    skip_paths: &BTreeSet<String>,
    out: &mut BTreeMap<String, FileStamp>,
) -> Result<(), DomainError> {
    let entries = fs::read_dir(dir).map_err(|e| {
        DomainError::new(
            ErrorCode::StorageError,
            format!("watcher read_dir failed for '{}': {e}", dir.display()),
        )
    })?;
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if is_symlink_or_reparse(&meta) {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if meta.is_dir() {
            if WATCHER_IGNORED_DIRS.contains(&name_str.as_ref())
                || is_excluded_dir_name(&name_str) || is_sensitive_file_name(&name_str) {
                continue;
            }
            scan_tree(root, &path, skip_paths, out)?;
        } else if meta.is_file() && tracked_input(&name_str) {
            let Ok(rel) = path.strip_prefix(root) else { continue };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if skip_paths.contains(&rel_str) || has_sensitive_segment(&rel_str) {
                continue;
            }
            out.insert(
                rel_str,
                FileStamp {
                    len: meta.len(),
                    modified: meta.modified().ok(),
                },
            );
        }
    }
    Ok(())
}

fn tracked_input(path: &str) -> bool {
    path.ends_with(".py") || is_script_source(path) || is_typescript_config(path) || is_java_source(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("aeditor-watcher-{tag}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir temp_dir");
        dir
    }

    #[test]
    fn detects_create_modify_delete_and_ignores_noise() {
        let root = temp_dir("basic");
        fs::create_dir_all(root.join("pkg")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("__pycache__")).unwrap();
        fs::write(root.join("pkg/a.py"), "def a():\n    return 1\n").unwrap();
        fs::write(root.join("skip_me.py"), "x = 1\n").unwrap();

        let mut cfg = WatcherConfig {
            debounce: Duration::from_millis(100),
            max_batch_wait: Duration::from_millis(500),
            ..WatcherConfig::default()
        };
        cfg.skip_paths.insert("skip_me.py".into());
        let mut w = WorkspaceWatcher::new(root.clone(), cfg).unwrap();

        // Noise should be ignored completely.
        fs::write(root.join(".git/index.py"), "ignored\n").unwrap();
        fs::write(root.join("__pycache__/mod.py"), "ignored\n").unwrap();
        fs::write(root.join("pkg/a.py.tmp.aeditor"), "temp\n").unwrap();
        fs::write(root.join("notes.txt"), "non-py\n").unwrap();
        fs::write(root.join("skip_me.py"), "x = 2\n").unwrap();
        let t0 = Instant::now();
        assert!(w.scan_now(t0).unwrap().is_empty());

        // Real changes: modify a.py, create b.py.
        fs::write(root.join("pkg/a.py"), "def a():\n    return 12345\n").unwrap();
        fs::write(root.join("pkg/b.py"), "def b():\n    return 2\n").unwrap();
        let obs = w.scan_now(t0 + Duration::from_millis(10)).unwrap();
        assert_eq!(obs.len(), 2);
        // Not ready before debounce window elapses.
        assert!(w.take_ready_batch(t0 + Duration::from_millis(50)).is_none());
        // Ready after debounce window elapses.
        let batch = w.take_ready_batch(t0 + Duration::from_millis(120)).unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0], WorkspaceChange { relative_path: "pkg/a.py".into(), kind: ChangeKind::Modified });
        assert_eq!(batch[1], WorkspaceChange { relative_path: "pkg/b.py".into(), kind: ChangeKind::Created });

        // Delete b.py.
        fs::remove_file(root.join("pkg/b.py")).unwrap();
        let obs2 = w.scan_now(t0 + Duration::from_millis(200)).unwrap();
        assert_eq!(obs2, vec![WorkspaceChange { relative_path: "pkg/b.py".into(), kind: ChangeKind::Deleted }]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn anti_starvation_flushes_under_continuous_writes_and_self_save_is_acknowledged() {
        let root = temp_dir("starve");
        fs::write(root.join("m.py"), "v = 1\n").unwrap();
        let cfg = WatcherConfig {
            debounce: Duration::from_millis(200),
            max_batch_wait: Duration::from_millis(500),
            ..WatcherConfig::default()
        };
        let mut w = WorkspaceWatcher::new(root.clone(), cfg).unwrap();

        let t0 = Instant::now();
        // Rapid edits every 100ms keep resetting debounce (200ms), but max_batch_wait (500ms) forces flush.
        for step in 0..6u64 {
            fs::write(root.join("m.py"), format!("v = {}\n", "9".repeat((step + 2) as usize))).unwrap();
            let now = t0 + Duration::from_millis(step * 100);
            let _ = w.scan_now(now).unwrap();
            let batch = w.take_ready_batch(now);
            if step < 5 {
                assert!(batch.is_none(), "should debounce before max_batch_wait at step {step}");
            } else {
                let flushed = batch.expect("anti-starvation cap must flush at 500ms");
                assert_eq!(flushed.len(), 1);
                assert_eq!(flushed[0].relative_path, "m.py");
            }
        }

        // Self-save acknowledged immediately produces no watcher change.
        fs::write(root.join("m.py"), "v = 'self-saved-by-editor'\n").unwrap();
        w.acknowledge_paths(&["m.py"]);
        assert!(w.scan_now(t0 + Duration::from_millis(900)).unwrap().is_empty());
        assert!(!w.has_pending());
        let _ = fs::remove_dir_all(&root);
    }
}

#![forbid(unsafe_code)]
//! TrailTerm Core domain services and port abstractions.

pub mod app_service;
pub mod checkpoint;
pub mod fs;
pub mod git_diff;
pub mod git_ops;
pub mod graph;
pub mod java;
pub mod ports;
pub mod python;
pub mod runner;
pub mod search;
pub mod semantic;
pub mod sessions_reader;
pub mod snapshot;
pub mod storage;
pub mod typescript;
pub mod worktree;

// macOS exposes TMPDIR through /var -> /private/var. Use the physical
// parent for SQLite NOFOLLOW and for comparisons with Git worktree paths.
#[cfg(test)]
fn test_temp_dir() -> std::path::PathBuf {
    std::env::temp_dir().canonicalize().expect("resolve test temp directory")
}

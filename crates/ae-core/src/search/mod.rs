//! Controlled workspace full-text search & hash-checked safe batch replace (`DEV-28`).
//! Shared by both the desktop Search Drawer and the MCP `search_workspace_text` tool so
//! sensitive files (`.env*`, `*.key`, `*.pem`, `auth.json`, etc.) share one security boundary.

pub mod quick_open;
pub mod replace;
pub mod scanner;

pub use quick_open::{QuickOpenItem, QuickOpenKind, quick_open_query};
pub use replace::{
    FileReplaceItem, ReplaceErrorEntry, ReplaceReport, ReplaceSpan, apply_workspace_replace,
};
pub use scanner::{
    FileSearchHits, SearchHit, SearchOptions, SearchResult, search_workspace,
};

pub const MAX_SEARCH_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const BINARY_PROBE_BYTES: usize = 8 * 1024;
pub const REGEX_SIZE_LIMIT: usize = 2 * 1024 * 1024;

pub fn is_excluded_dir_name(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | "target"
            | "node_modules"
            | ".venv"
            | "venv"
            | "__pycache__"
            | "dist"
            | "build"
            | ".next"
            | ".nuxt"
            | ".cache"
            | ".runtime-cache"
            | ".npm-audit-cache"
            | ".parcel-cache"
            | ".turbo"
            | ".vite"
            | ".gradle"
            | ".idea"
            | "chrome-profile"
            | ".mypy_cache"
            | ".pytest_cache"
            | ".ruff_cache"
            | ".tox"
            | ".ae-worktrees"
    )
}

pub fn is_sensitive_file_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with(".env")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".pfx")
        || lower.ends_with(".p12")
        || lower.ends_with(".kdbx")
        || matches!(
            lower.as_str(),
            "auth.json"
                | "credentials.json"
                | "secrets.json"
                | "secrets.yaml"
                | "secrets.yml"
                | "id_rsa"
                | "id_ed25519"
                | ".npmrc"
                | ".pypirc"
                | ".netrc"
        )
}

pub fn has_sensitive_segment(rel_path: &str) -> bool {
    rel_path
        .split('/')
        .any(|seg| seg == ".git" || is_sensitive_file_name(seg))
}

pub fn is_binary_prefix(bytes: &[u8]) -> bool {
    let n = bytes.len().min(BINARY_PROBE_BYTES);
    bytes[..n].contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("ae-search-{tag}-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn search_skips_sensitive_binary_and_handles_redos_linearly() {
        let dir = make_temp_dir("sec");
        fs::write(dir.join(".env"), "API_KEY=SUPER_SECRET_TOKEN_999\n").unwrap();
        fs::write(dir.join("cert.key"), "SUPER_SECRET_TOKEN_999\n").unwrap();
        fs::write(dir.join("bin.dat"), b"SUPER_SECRET_TOKEN_999\x00binary").unwrap();
        fs::write(dir.join("app.py"), "x = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa!'\nval = 'ok_target'\n").unwrap();

        let secret_res = search_workspace(&dir, &SearchOptions {
            query: "SUPER_SECRET_TOKEN_999".into(),
            case_sensitive: true,
            whole_word: false,
            use_regex: false,
            path_prefix: None,
            max_matches: 100,
        }).unwrap();
        assert_eq!(secret_res.total_matches, 0);

        let redos_res = search_workspace(&dir, &SearchOptions {
            query: "(a+)+$".into(),
            case_sensitive: true,
            whole_word: false,
            use_regex: true,
            path_prefix: None,
            max_matches: 100,
        }).unwrap();
        assert_eq!(redos_res.total_matches, 0);
        assert!(redos_res.elapsed_ms < 2000);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recheck_filters_before_limit_and_replacement_reports_partial_failures() {
        let dir = make_temp_dir("recheck");
        fs::create_dir(dir.join("src")).unwrap();
        for rel in ["a.txt", "src/b.txt", "src/c.txt", ".env"] {
            fs::write(dir.join(rel), "before").unwrap();
        }
        let opts = SearchOptions {
            query: "before".into(), case_sensitive: true, whole_word: false,
            use_regex: false, path_prefix: None, max_matches: 1,
        };
        let subset = [".env".to_string(), "src/b.txt".to_string()].into_iter().collect();
        let result = scanner::search_workspace_filtered(&dir, &opts, Some(&subset)).unwrap();
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].relative_path, "src/b.txt");
        let item = |path: &str| FileReplaceItem {
            relative_path: path.into(),
            expected_file_hash: result.files[0].file_hash.clone(),
            replacements: vec![ReplaceSpan {
                byte_start: 0, byte_end: 6, expected_slice: "before".into(), new_text: "after".into(),
            }],
        };
        fs::write(dir.join("src/c.txt"), "external").unwrap();
        fs::write(dir.join("src/b.tmp.aeditor.replace"), "keep").unwrap();
        let report = apply_workspace_replace(
            &dir, &[item("src/b.txt"), item("src/c.txt"), item("missing.txt"), item(".env")],
            |_| panic!("no temporary file cleanup expected"),
        );
        assert_eq!(report.replaced_files, ["src/b.txt"]);
        assert_eq!(report.total_replacements, 1);
        assert_eq!(report.skipped_conflicts.len(), 1);
        assert_eq!(report.failed.len(), 2);
        #[cfg(windows)]
        {
            let blocked = apply_workspace_replace(
                &dir,
                &[item("src/C:/a.txt"), item("a.txt:stream")],
                |_| panic!("invalid paths must not create a temporary file"),
            );
            assert_eq!(blocked.failed.len(), 2);
            assert!(blocked.failed.iter().all(|e| e.reason == "path outside workspace"));
        }
        for (path, expected) in [
            ("src/b.txt", "after"), ("src/c.txt", "external"), ("src/b.tmp.aeditor.replace", "keep"),
            (".env", "before"), ("a.txt", "before"),
        ] {
            assert_eq!(fs::read_to_string(dir.join(path)).unwrap(), expected);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn replace_preserves_crlf_and_rejects_external_conflict() {
        let dir = make_temp_dir("rep");
        let file = dir.join("case.py");
        fs::write(&file, b"def foo():\r\n    return foo_val\r\n").unwrap();

        let res = search_workspace(&dir, &SearchOptions {
            query: "foo".into(),
            case_sensitive: true,
            whole_word: true,
            use_regex: false,
            path_prefix: None,
            max_matches: 100,
        }).unwrap();
        assert_eq!(res.total_matches, 1);
        let fh = &res.files[0];

        let rep = apply_workspace_replace(&dir, &[FileReplaceItem {
            relative_path: fh.relative_path.clone(),
            expected_file_hash: fh.file_hash.clone(),
            replacements: vec![ReplaceSpan {
                byte_start: fh.hits[0].byte_start,
                byte_end: fh.hits[0].byte_end,
                expected_slice: "foo".into(),
                new_text: "bar".into(),
            }],
        }], |_| panic!("successful replacement must not recycle anything"));
        assert_eq!(rep.replaced_files, vec!["case.py"]);
        let raw = fs::read(&file).unwrap();
        assert_eq!(raw, b"def bar():\r\n    return foo_val\r\n");

        // Re-running with stale hash must be skipped as conflict
        let conflict = apply_workspace_replace(&dir, &[FileReplaceItem {
            relative_path: fh.relative_path.clone(),
            expected_file_hash: fh.file_hash.clone(),
            replacements: vec![ReplaceSpan {
                byte_start: fh.hits[0].byte_start,
                byte_end: fh.hits[0].byte_end,
                expected_slice: "foo".into(),
                new_text: "baz".into(),
            }],
        }], |_| panic!("a stale hash must be rejected before creating temporary files"));
        assert_eq!(conflict.replaced_files.len(), 0);
        assert_eq!(conflict.skipped_conflicts.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}

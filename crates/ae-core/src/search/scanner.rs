//! Linear-time controlled workspace full-text scanner (`DEV-28-01..03`).

use super::{
    MAX_SEARCH_FILE_BYTES, REGEX_SIZE_LIMIT, has_sensitive_segment, is_binary_prefix,
    is_excluded_dir_name, is_sensitive_file_name,
};
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAX_LINE_PREVIEW_CHARS: usize = 240;

#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub query: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
    pub path_prefix: Option<String>,
    pub max_matches: usize,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub line: usize,
    pub col: usize,
    pub byte_start: usize,
    pub byte_end: usize,
    pub match_text: String,
    pub line_text: String,
}

#[derive(Debug, Clone)]
pub struct FileSearchHits {
    pub relative_path: String,
    pub file_hash: String,
    pub hits: Vec<SearchHit>,
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub query: String,
    pub total_files: usize,
    pub total_matches: usize,
    pub truncated: bool,
    pub skipped_large_files: usize,
    pub elapsed_ms: u64,
    pub files: Vec<FileSearchHits>,
}

impl SearchResult {
    pub fn to_json(&self) -> Value {
        json!({
            "query": self.query,
            "totalFiles": self.total_files,
            "totalMatches": self.total_matches,
            "truncated": self.truncated,
            "skippedLargeFiles": self.skipped_large_files,
            "elapsedMs": self.elapsed_ms,
            "files": self.files.iter().map(|f| json!({
                "relativePath": f.relative_path,
                "fileHash": f.file_hash,
                "hits": f.hits.iter().map(|h| json!({
                    "line": h.line,
                    "col": h.col,
                    "byteStart": h.byte_start,
                    "byteEnd": h.byte_end,
                    "matchText": h.match_text,
                    "lineText": h.line_text,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }
}

pub fn compile_search_regex(opts: &SearchOptions) -> Result<Regex, DomainError> {
    if opts.query.is_empty() {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "search query must not be empty"));
    }
    let core_pat = if opts.use_regex {
        opts.query.clone()
    } else {
        regex::escape(&opts.query)
    };
    let full_pat = if opts.whole_word {
        format!(r"\b(?:{core_pat})\b")
    } else {
        core_pat
    };
    RegexBuilder::new(&full_pat)
        .case_insensitive(!opts.case_sensitive)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| DomainError::new(ErrorCode::InvalidArgument, format!("invalid regex: {e}")))
}

pub fn search_workspace(root: &Path, opts: &SearchOptions) -> Result<SearchResult, DomainError> {
    search_workspace_filtered(root, opts, None)
}

pub fn search_workspace_filtered(
    root: &Path,
    opts: &SearchOptions,
    only_paths: Option<&std::collections::HashSet<String>>,
) -> Result<SearchResult, DomainError> {
    let start = Instant::now();
    let re = compile_search_regex(opts)?;
    let canon_root = fs::canonicalize(root)
        .map_err(|e| DomainError::new(ErrorCode::NotFound, format!("workspace root invalid: {e}")))?;
    let max_matches = opts.max_matches.clamp(1, 5000);
    let norm_prefix = opts
        .path_prefix
        .as_deref()
        .map(|s| s.trim().replace('\\', "/").trim_matches('/').to_string())
        .filter(|s| !s.is_empty());

    let mut candidates = Vec::new();
    collect_files(&canon_root, &canon_root, &mut candidates);
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    candidates.dedup_by(|a, b| a.0 == b.0);

    let mut files_out = Vec::new();
    let mut total_matches = 0usize;
    let mut skipped_large_files = 0usize;
    let mut truncated = false;

    for (rel, full_path) in candidates {
        // Intersect the normal safe candidate set before applying the hit cap.
        if only_paths.is_some_and(|paths| !paths.contains(&rel)) {
            continue;
        }
        if let Some(prefix) = &norm_prefix
            && rel != *prefix
            && !rel.starts_with(&format!("{prefix}/"))
        {
            continue;
        }
        if has_sensitive_segment(&rel) {
            continue;
        }
        let Ok(meta) = fs::metadata(&full_path) else { continue; };
        if meta.len() > MAX_SEARCH_FILE_BYTES {
            skipped_large_files += 1;
            continue;
        }
        let Ok(bytes) = fs::read(&full_path) else { continue; };
        if is_binary_prefix(&bytes) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else { continue; };

        let remaining = max_matches.saturating_sub(total_matches);
        if remaining == 0 {
            truncated = true;
            break;
        }
        let (hits, file_truncated) = scan_text_hits(text, &re, remaining);
        if !hits.is_empty() {
            total_matches += hits.len();
            files_out.push(FileSearchHits {
                relative_path: rel,
                file_hash: sha256_prefixed(&bytes),
                hits,
            });
        }
        if file_truncated || total_matches >= max_matches {
            truncated = true;
            break;
        }
    }

    Ok(SearchResult {
        query: opts.query.clone(),
        total_files: files_out.len(),
        total_matches,
        truncated,
        skipped_large_files,
        elapsed_ms: start.elapsed().as_millis() as u64,
        files: files_out,
    })
}

fn collect_files(canon_root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = fs::read_dir(dir) else { return; };
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else { continue; };
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        if ft.is_symlink() {
            let Ok(target) = fs::canonicalize(&path) else { continue; };
            if !target.starts_with(canon_root) {
                continue;
            }
            if target.is_dir() {
                if !is_excluded_dir_name(&name) {
                    collect_files(canon_root, &target, out);
                }
            } else if target.is_file() && !is_sensitive_file_name(&name)
                && let Ok(rel) = target.strip_prefix(canon_root)
            {
                out.push((rel.to_string_lossy().replace('\\', "/"), target));
            }
            continue;
        }
        if ft.is_dir() {
            if !is_excluded_dir_name(&name) {
                collect_files(canon_root, &path, out);
            }
        } else if ft.is_file() && !is_sensitive_file_name(&name)
            && let Ok(rel) = path.strip_prefix(canon_root)
        {
            out.push((rel.to_string_lossy().replace('\\', "/"), path));
        }
    }
}

fn scan_text_hits(text: &str, re: &Regex, limit: usize) -> (Vec<SearchHit>, bool) {
    let mut hits = Vec::new();
    let mut offset = 0usize;
    let mut line_no = 1usize;
    for raw_line in text.split_inclusive('\n') {
        let line_clean = raw_line.trim_end_matches(['\r', '\n']);
        for m in re.find_iter(line_clean) {
            if m.start() == m.end() {
                continue;
            }
            if hits.len() >= limit {
                return (hits, true);
            }
            let col = line_clean[..m.start()].chars().count() + 1;
            let preview: String = line_clean.chars().take(MAX_LINE_PREVIEW_CHARS).collect();
            hits.push(SearchHit {
                line: line_no,
                col,
                byte_start: offset + m.start(),
                byte_end: offset + m.end(),
                match_text: m.as_str().to_string(),
                line_text: preview,
            });
        }
        offset += raw_line.len();
        line_no += 1;
    }
    (hits, false)
}

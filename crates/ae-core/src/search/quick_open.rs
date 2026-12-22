//! Unified 3-in-1 Quick Open (`Ctrl+P`) query engine (`DEV-28.3`):
//! Files + Symbols + Python HTTP Endpoints, strictly without any task/script runner.

use crate::graph::load_head_graph;
use crate::graph::endpoints::extract_workspace_endpoints;
use crate::search::{has_sensitive_segment, is_excluded_dir_name, is_sensitive_file_name};
use crate::storage::StorageDb;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::time::Instant;

const MAX_WALK_FILES: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickOpenKind {
    Endpoint,
    File,
    Symbol,
}

impl QuickOpenKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Endpoint => "endpoint",
            Self::File => "file",
            Self::Symbol => "symbol",
        }
    }

    fn priority(self) -> u8 {
        match self {
            Self::Endpoint => 0,
            Self::File => 1,
            Self::Symbol => 2,
        }
    }
}

#[derive(Debug, Clone)]
pub struct QuickOpenItem {
    pub kind: QuickOpenKind,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub relative_path: String,
    pub byte_start: Option<usize>,
    pub byte_end: Option<usize>,
    pub score: i32,
    pub framework: Option<String>,
    pub http_method: Option<String>,
    pub endpoint_id: Option<String>,
    pub raw_path: Option<String>,
    pub symbol_kind: Option<String>,
}

impl QuickOpenItem {
    pub fn to_json(&self) -> Value {
        json!({
            "kind": self.kind.as_str(),
            "id": self.id,
            "title": self.title,
            "subtitle": self.subtitle,
            "relativePath": self.relative_path,
            "byteStart": self.byte_start,
            "byteEnd": self.byte_end,
            "score": self.score,
            "framework": self.framework,
            "httpMethod": self.http_method,
            "endpointId": self.endpoint_id,
            "rawPath": self.raw_path,
            "symbolKind": self.symbol_kind,
        })
    }
}

fn is_endpoint_biased_query(q_trim: &str) -> bool {
    if q_trim.starts_with('/') {
        return true;
    }
    let upper = q_trim.to_ascii_uppercase();
    for verb in ["GET", "POST", "PUT", "DELETE", "PATCH"] {
        if upper == verb || upper.starts_with(&format!("{verb} ")) {
            return true;
        }
    }
    false
}

fn extract_initials(text: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = true;
    let mut prev_lower = false;
    for ch in text.chars() {
        if matches!(ch, '_' | '-' | '/' | '.' | ' ' | ':') {
            prev_sep = true;
            prev_lower = false;
            continue;
        }
        if prev_sep || (prev_lower && ch.is_uppercase()) {
            out.push(ch.to_ascii_lowercase());
        }
        prev_sep = false;
        prev_lower = ch.is_lowercase();
    }
    out
}

fn is_subsequence(haystack: &str, needle: &str) -> bool {
    let mut n_chars = needle.chars();
    let mut current = match n_chars.next() {
        Some(c) => c,
        None => return true,
    };
    for h in haystack.chars() {
        if h == current {
            match n_chars.next() {
                Some(next) => current = next,
                None => return true,
            }
        }
    }
    false
}

/// Deterministic `DEV-28.3` scoring:
/// exact (1000) > prefix (700) > initials (500) > substring (300) > subsequence (100).
pub fn score_candidate(candidate: &str, query_lower: &str) -> Option<i32> {
    if query_lower.is_empty() {
        return Some(0);
    }
    let cand_lower = candidate.to_ascii_lowercase();
    let len_bonus = (40 - (cand_lower.len() as i32).min(40)) / 2;
    if cand_lower == query_lower {
        return Some(1000);
    }
    if cand_lower.starts_with(query_lower) {
        return Some(700 + len_bonus);
    }
    let initials = extract_initials(candidate);
    if !initials.is_empty() && (initials == query_lower || initials.starts_with(query_lower)) {
        return Some(500 + len_bonus);
    }
    if cand_lower.contains(query_lower) {
        return Some(300 + len_bonus);
    }
    if is_subsequence(&cand_lower, query_lower) {
        return Some(100 + len_bonus);
    }
    None
}

fn best_score(primary: &str, secondary: &str, query_lower: &str) -> Option<i32> {
    let p = score_candidate(primary, query_lower);
    let s = score_candidate(secondary, query_lower).map(|v| (v - 60).max(1));
    match (p, s) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn collect_workspace_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    if out.len() >= MAX_WALK_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if !is_excluded_dir_name(name) && !name.starts_with(".ae-") {
                dirs.push(path);
            }
        } else if ft.is_file() && !is_sensitive_file_name(name) {
            files.push(path);
        }
    }
    files.sort();
    for f in files {
        if out.len() >= MAX_WALK_FILES {
            return;
        }
        if let Ok(rel) = f.strip_prefix(root) {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if !has_sensitive_segment(&rel_str) {
                out.push(rel_str);
            }
        }
    }
    dirs.sort();
    for d in dirs {
        collect_workspace_files(root, &d, out);
    }
}

pub fn quick_open_query(
    db: Option<&StorageDb>,
    workspace_id: &str,
    workspace_root: &Path,
    query: &str,
    limit: usize,
) -> Value {
    let started = Instant::now();
    let q_trim = query.trim();
    let q_lower = q_trim.to_ascii_lowercase();
    let endpoint_boost = if is_endpoint_biased_query(q_trim) { 400 } else { 0 };
    let cap = limit.clamp(1, 100);

    let mut items: Vec<QuickOpenItem> = Vec::new();
    let mut total_candidates: usize = 0;

    // 1. Python HTTP Endpoints
    let endpoints = extract_workspace_endpoints(workspace_root);
    total_candidates += endpoints.len();
    for ep in endpoints {
        if has_sensitive_segment(&ep.relative_path) {
            continue;
        }
        let title = format!("{} {}", ep.http_method, ep.raw_path);
        let subtitle = format!("{} · {}", ep.handler_name, ep.relative_path);
        let score = if q_lower.is_empty() {
            Some(900)
        } else {
            best_score(&ep.raw_path, &title, &q_lower)
                .or_else(|| best_score(&ep.handler_name, &ep.relative_path, &q_lower).map(|v| (v - 40).max(1)))
                .map(|v| v + endpoint_boost)
        };
        if let Some(sc) = score {
            items.push(QuickOpenItem {
                kind: QuickOpenKind::Endpoint,
                id: ep.endpoint_id.clone(),
                title,
                subtitle,
                relative_path: ep.relative_path,
                byte_start: Some(ep.start_byte),
                byte_end: Some(ep.end_byte),
                score: sc,
                framework: Some(ep.framework.to_string()),
                http_method: Some(ep.http_method),
                endpoint_id: Some(ep.endpoint_id),
                raw_path: Some(ep.raw_path),
                symbol_kind: None,
            });
        }
    }

    // 2. Authorized Non-Sensitive Workspace Files
    let mut rel_files = Vec::new();
    collect_workspace_files(workspace_root, workspace_root, &mut rel_files);
    total_candidates += rel_files.len();
    for rel in rel_files {
        let basename = rel.rsplit('/').next().unwrap_or(&rel);
        let score = if q_lower.is_empty() {
            Some(600)
        } else {
            best_score(basename, &rel, &q_lower)
        };
        if let Some(sc) = score {
            items.push(QuickOpenItem {
                kind: QuickOpenKind::File,
                id: format!("file:{rel}"),
                title: basename.to_string(),
                subtitle: rel.clone(),
                relative_path: rel,
                byte_start: None,
                byte_end: None,
                score: sc,
                framework: None,
                http_method: None,
                endpoint_id: None,
                raw_path: None,
                symbol_kind: None,
            });
        }
    }

    // 3. Indexed Symbols from Head Snapshot
    if let Some(storage) = db
        && let Ok(graph) = load_head_graph(storage, workspace_id)
    {
        for node in graph.nodes.values() {
            if node.kind == "File" || has_sensitive_segment(&node.file) {
                continue;
            }
            total_candidates += 1;
            let short = node.label.rsplit('.').next().unwrap_or(&node.label);
            let score = if q_lower.is_empty() {
                Some(300)
            } else {
                best_score(short, &node.label, &q_lower)
            };
            if let Some(sc) = score {
                items.push(QuickOpenItem {
                    kind: QuickOpenKind::Symbol,
                    id: node.id.clone(),
                    title: short.to_string(),
                    subtitle: format!("{} · {}", node.label, node.file),
                    relative_path: node.file.clone(),
                    byte_start: usize::try_from(node.byte_start).ok(),
                    byte_end: usize::try_from(node.byte_end).ok(),
                    score: sc,
                    framework: None,
                    http_method: None,
                    endpoint_id: None,
                    raw_path: None,
                    symbol_kind: Some(node.kind.clone()),
                });
            }
        }
    }

    items.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.kind.priority().cmp(&b.kind.priority()))
            .then_with(|| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()))
            .then_with(|| a.relative_path.cmp(&b.relative_path))
            .then_with(|| a.id.cmp(&b.id))
    });
    items.truncate(cap);

    json!({
        "query": query,
        "elapsedMs": started.elapsed().as_millis() as u64,
        "totalCandidates": total_candidates,
        "items": items.iter().map(QuickOpenItem::to_json).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_ws(tag: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("ae-qo-{tag}-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn quick_open_ranks_login_endpoint_first_and_hides_sensitive_files() {
        let dir = make_temp_ws("rank");
        fs::write(dir.join(".env"), "SECRET=1\n").unwrap();
        fs::write(dir.join("login_secret.key"), "PRIVATE\n").unwrap();
        fs::write(
            dir.join("login.py"),
            "from fastapi import FastAPI\napp = FastAPI()\n\n@app.post(\"/api/login\")\ndef login_user():\n    return {\"ok\": True}\n",
        )
        .unwrap();
        fs::write(dir.join("user_order.py"), "class UserOrder:\n    pass\n").unwrap();

        let res = quick_open_query(None, "ws-test", &dir, "/login", 30);
        let items = res["items"].as_array().unwrap();
        assert!(!items.is_empty());
        assert_eq!(items[0]["kind"], "endpoint");
        assert_eq!(items[0]["httpMethod"], "POST");
        assert_eq!(items[0]["rawPath"], "/api/login");

        let env_res = quick_open_query(None, "ws-test", &dir, ".env", 30);
        assert!(env_res["items"].as_array().unwrap().is_empty());

        let key_res = quick_open_query(None, "ws-test", &dir, "login_secret", 30);
        assert!(key_res["items"].as_array().unwrap().is_empty());

        let initials = quick_open_query(None, "ws-test", &dir, "uo", 30);
        assert!(
            initials["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|it| it["relativePath"] == "user_order.py")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn score_candidate_obeys_dev28_3_tier_ordering() {
        let exact = score_candidate("UserOrder", "userorder").unwrap();
        let prefix = score_candidate("UserOrderService", "userorder").unwrap();
        let initials = score_candidate("UserOrderService", "uos").unwrap();
        let substr = score_candidate("my_userorder_v2", "userorder").unwrap();
        let subseq = score_candidate("u_x_o_y_s", "uos").unwrap();
        assert!(exact > prefix);
        assert!(prefix > initials);
        assert!(initials > substr);
        assert!(substr > subseq);
    }
}

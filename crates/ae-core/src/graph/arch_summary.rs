//! Deterministic architecture summary export & KV-Cache-safe `AGENTS.md` pointer sync (`DEV-30-05`).
//!
//! - `fullSummary`: Complete on-demand Markdown summary for preview & one-click copy (0 steady-state prompt cost).
//! - `agentsBlock`: Ultra-compact, low-churn `<!-- AE:ARCH:BEGIN --> ... <!-- AE:ARCH:END -->` block
//!   containing only stable top-level modules, key stack versions, and MCP query entry guidance so
//!   routine route/file edits never invalidate LLM KV Cache (`D-11`).

use super::endpoints::extract_workspace_endpoints;
use super::{HeadGraph, load_head_graph};
use crate::python::dependencies::{DependencyEntry, extract_workspace_dependencies};
use crate::python::endpoints::ExtractedEndpoint;
use crate::search::has_sensitive_segment;
use crate::storage::StorageDb;
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

pub const ARCH_BEGIN_MARKER: &str = "<!-- AE:ARCH:BEGIN -->";
pub const ARCH_END_MARKER: &str = "<!-- AE:ARCH:END -->";
const AGENTS_FILE_NAME: &str = "AGENTS.md";
const MAX_AGENTS_MD_BYTES: u64 = 512 * 1024;
const MAX_MODULES: usize = 12;
const MAX_HUB_FILES: usize = 8;
const MAX_ENDPOINTS: usize = 25;
const MAX_DEPS: usize = 20;
const MAX_AGENTS_MODULES: usize = 8;
const MAX_AGENTS_STACK: usize = 8;

const KNOWN_FRAMEWORKS: &[&str] = &[
    "fastapi",
    "django",
    "flask",
    "pydantic",
    "sqlalchemy",
    "sqlmodel",
    "express",
    "next",
    "react",
    "vue",
    "svelte",
    "tauri",
    "rusqlite",
    "tree-sitter",
    "axum",
    "actix-web",
    "tokio",
    "vite",
    "typescript",
    "pytest",
    "vitest",
    "jest",
    "spring-boot",
];

fn module_bucket(relative_path: &str) -> String {
    let parts: Vec<&str> = relative_path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 1 {
        return "(root)".to_string();
    }
    if parts.len() >= 3
        && matches!(parts[0], "apps" | "crates" | "packages" | "services" | "modules")
    {
        return format!("{}/{}/", parts[0], parts[1]);
    }
    format!("{}/", parts[0])
}

fn collect_modules(graph: Option<&HeadGraph>) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    if let Some(g) = graph {
        for node in g.nodes.values() {
            if node.kind == "File" && !has_sensitive_segment(&node.file) {
                *counts.entry(module_bucket(&node.file)).or_insert(0) += 1;
            }
        }
    }
    let mut items: Vec<(String, usize)> = counts.into_iter().collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    items.truncate(MAX_MODULES);
    items
}

fn collect_hub_files(graph: Option<&HeadGraph>) -> Vec<(String, usize)> {
    let Some(g) = graph else {
        return Vec::new();
    };
    let mut score: HashMap<String, usize> = HashMap::new();
    for node in g.nodes.values() {
        if node.kind == "File" && !has_sensitive_segment(&node.file) {
            score.entry(node.file.clone()).or_insert(0);
        }
    }
    for edge in &g.edges {
        if let (Some(src), Some(dst)) = (g.nodes.get(&edge.source), g.nodes.get(&edge.target))
            && src.file != dst.file
            && !has_sensitive_segment(&src.file)
            && !has_sensitive_segment(&dst.file)
        {
            *score.entry(dst.file.clone()).or_insert(0) += 2;
            *score.entry(src.file.clone()).or_insert(0) += 1;
        }
    }
    let mut items: Vec<(String, usize)> = score.into_iter().filter(|(_, deg)| *deg > 0).collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    items.truncate(MAX_HUB_FILES);
    items
}

fn rank_dependencies(mut deps: Vec<DependencyEntry>) -> Vec<DependencyEntry> {
    deps.sort_by(|a, b| {
        let a_fw = KNOWN_FRAMEWORKS.contains(&a.package_name.as_str());
        let b_fw = KNOWN_FRAMEWORKS.contains(&b.package_name.as_str());
        b_fw.cmp(&a_fw)
            .then_with(|| b.is_exact.cmp(&a.is_exact))
            .then_with(|| a.ecosystem.cmp(b.ecosystem))
            .then_with(|| a.package_name.cmp(&b.package_name))
    });
    deps
}

fn render_full_summary(
    workspace_name: &str,
    modules: &[(String, usize)],
    hubs: &[(String, usize)],
    endpoints: &[ExtractedEndpoint],
    deps: &[DependencyEntry],
) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Architecture Summary — {workspace_name}\n\n"));

    out.push_str("## Modules\n");
    if modules.is_empty() {
        out.push_str("- (No indexed source modules yet)\n");
    } else {
        for (name, count) in modules {
            out.push_str(&format!("- `{name}` ({count} files)\n"));
        }
    }

    out.push_str("\n## Core Hub Files\n");
    if hubs.is_empty() {
        out.push_str("- (No cross-file dependency hubs yet)\n");
    } else {
        for (file, weight) in hubs {
            out.push_str(&format!("- `{file}` (centrality: {weight})\n"));
        }
    }

    out.push_str("\n## HTTP Endpoints\n");
    if endpoints.is_empty() {
        out.push_str("- (None detected)\n");
    } else {
        for ep in endpoints.iter().take(MAX_ENDPOINTS) {
            out.push_str(&format!(
                "- `{} {}` -> `{}` (`{}`, {})\n",
                ep.http_method, ep.normalized_path, ep.handler_name, ep.relative_path, ep.framework
            ));
        }
        if endpoints.len() > MAX_ENDPOINTS {
            out.push_str(&format!(
                "- ... and {} more (query `list_endpoints` via MCP)\n",
                endpoints.len() - MAX_ENDPOINTS
            ));
        }
    }

    out.push_str("\n## Frameworks & Dependencies\n");
    if deps.is_empty() {
        out.push_str("- (None detected)\n");
    } else {
        for dep in deps.iter().take(MAX_DEPS) {
            let tag = if dep.is_exact { "lock" } else { "manifest" };
            out.push_str(&format!(
                "- `{}` `{}` ({}: `{}`)\n",
                dep.package_name, dep.version_spec, tag, dep.source_file
            ));
        }
    }
    out.trim_end().to_string()
}

fn render_agents_block(modules: &[(String, usize)], deps: &[DependencyEntry]) -> String {
    let mut stable_modules: Vec<&str> = modules
        .iter()
        .take(MAX_AGENTS_MODULES)
        .map(|(m, _)| m.as_str())
        .collect();
    stable_modules.sort_unstable();

    let fw_deps: Vec<&DependencyEntry> = deps
        .iter()
        .filter(|d| KNOWN_FRAMEWORKS.contains(&d.package_name.as_str()))
        .take(MAX_AGENTS_STACK)
        .collect();
    let stack_list: Vec<&DependencyEntry> = if fw_deps.is_empty() {
        deps.iter().take(MAX_AGENTS_STACK).collect()
    } else {
        fw_deps
    };

    let mut out = String::new();
    out.push_str(ARCH_BEGIN_MARKER);
    out.push_str("\n## Workspace Map & Semantic Graph Entry\n");
    if !stable_modules.is_empty() {
        let joined = stable_modules
            .iter()
            .map(|m| format!("`{m}`"))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!("- **Modules**: {joined}\n"));
    }
    if !stack_list.is_empty() {
        let joined = stack_list
            .iter()
            .map(|d| format!("`{} {}`", d.package_name, d.version_spec))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!("- **Key Stack**: {joined}\n"));
    }
    out.push_str("- **Live Queries (MCP)**: Prefer TrailTerm MCP tools (`get_project_overview`, `search_symbols`, `get_symbol_source`, `get_callers`, `get_callees`, `search_workspace_text`, `get_endpoint_chain`, `get_impact_radius`, `get_model_endpoints`; pass `scope: \"linked\"` for read-only cross-repo lookup) over full-repo scans.\n");
    out.push_str(ARCH_END_MARKER);
    out
}

fn agents_md_path(root: &Path) -> Result<PathBuf, DomainError> {
    let canonical_root = root.canonicalize().map_err(|e| {
        DomainError::new(
            ErrorCode::StorageError,
            format!("Cannot resolve workspace root: {e}"),
        )
    })?;
    let candidate = canonical_root.join(AGENTS_FILE_NAME);
    match fs::symlink_metadata(&candidate) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(DomainError::new(
                    ErrorCode::PermissionDenied,
                    "AGENTS.md must be a regular file inside the workspace",
                ));
            }
            if meta.len() > MAX_AGENTS_MD_BYTES {
                return Err(DomainError::new(
                    ErrorCode::InvalidArgument,
                    "AGENTS.md exceeds the 512 KiB safety limit",
                ));
            }
            let resolved = candidate.canonicalize().map_err(|e| {
                DomainError::new(ErrorCode::StorageError, format!("Cannot resolve AGENTS.md: {e}"))
            })?;
            if !resolved.starts_with(&canonical_root) {
                return Err(DomainError::new(
                    ErrorCode::PermissionDenied,
                    "AGENTS.md escapes the workspace root",
                ));
            }
            Ok(resolved)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(candidate),
        Err(err) => Err(DomainError::new(
            ErrorCode::StorageError,
            format!("Cannot inspect AGENTS.md: {err}"),
        )),
    }
}

fn read_agents_md(root: &Path) -> Result<Option<(PathBuf, Vec<u8>, String)>, DomainError> {
    let path = agents_md_path(root)?;
    match fs::read(&path) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes.clone()).map_err(|_| {
                DomainError::new(ErrorCode::InvalidArgument, "AGENTS.md is not valid UTF-8")
            })?;
            Ok(Some((path, bytes, text)))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(DomainError::new(
            ErrorCode::StorageError,
            format!("Failed to read AGENTS.md: {err}"),
        )),
    }
}

fn merge_agents_content(existing: Option<&str>, block: &str) -> Result<(String, &'static str), DomainError> {
    let Some(content) = existing else {
        return Ok((format!("{block}\n"), "create"));
    };
    let newline = if content.contains("\r\n") { "\r\n" } else { "\n" };
    let normalized_block = if newline == "\r\n" {
        block.replace('\n', "\r\n")
    } else {
        block.to_string()
    };

    let begin_matches: Vec<usize> = content.match_indices(ARCH_BEGIN_MARKER).map(|(i, _)| i).collect();
    let end_matches: Vec<usize> = content.match_indices(ARCH_END_MARKER).map(|(i, _)| i).collect();

    match (begin_matches.len(), end_matches.len()) {
        (0, 0) => {
            let trimmed = content.trim_end_matches(['\r', '\n']);
            let merged = if trimmed.is_empty() {
                format!("{normalized_block}{newline}")
            } else {
                format!("{trimmed}{newline}{newline}{normalized_block}{newline}")
            };
            Ok((merged, "append"))
        }
        (1, 1) if begin_matches[0] < end_matches[0] => {
            let start = begin_matches[0];
            let end = end_matches[0] + ARCH_END_MARKER.len();
            let mut merged = String::with_capacity(content.len() + normalized_block.len());
            merged.push_str(&content[..start]);
            merged.push_str(&normalized_block);
            merged.push_str(&content[end..]);
            Ok((merged, "replace"))
        }
        _ => Err(DomainError::new(
            ErrorCode::Conflict,
            "Malformed or duplicate <!-- AE:ARCH:BEGIN --> / <!-- AE:ARCH:END --> markers in AGENTS.md",
        )),
    }
}

fn build_compact_diff(existing: Option<&str>, proposed: &str) -> String {
    let old_lines: Vec<&str> = existing.map(|s| s.lines().collect()).unwrap_or_default();
    let new_lines: Vec<&str> = proposed.lines().collect();
    if old_lines == new_lines {
        return String::new();
    }
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len().saturating_sub(prefix)
        && suffix < new_lines.len().saturating_sub(prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old_end = old_lines.len() - suffix;
    let new_end = new_lines.len() - suffix;
    let ctx_before = prefix.saturating_sub(2);
    let ctx_after_old = (old_end + 2).min(old_lines.len());

    let mut diff = String::new();
    diff.push_str(if existing.is_some() { "--- a/AGENTS.md\n" } else { "--- /dev/null\n" });
    diff.push_str("+++ b/AGENTS.md\n");
    diff.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        ctx_before + 1,
        ctx_after_old.saturating_sub(ctx_before),
        ctx_before + 1,
        (new_end + (ctx_after_old - old_end)).saturating_sub(ctx_before),
    ));
    for line in &old_lines[ctx_before..prefix] {
        diff.push_str(&format!(" {line}\n"));
    }
    for line in &old_lines[prefix..old_end] {
        diff.push_str(&format!("-{line}\n"));
    }
    for line in &new_lines[prefix..new_end] {
        diff.push_str(&format!("+{line}\n"));
    }
    for line in &old_lines[old_end..ctx_after_old] {
        diff.push_str(&format!(" {line}\n"));
    }
    diff.trim_end().to_string()
}

fn generate_summary_pair(
    db: Option<&StorageDb>,
    workspace_id: &str,
    workspace_root: &Path,
) -> (Option<String>, String, String) {
    let graph = db.and_then(|conn| load_head_graph(conn, workspace_id).ok());
    let snapshot_id = graph.as_ref().map(|g| g.snapshot_id.clone());
    let modules = collect_modules(graph.as_ref());
    let hubs = collect_hub_files(graph.as_ref());
    let endpoints: Vec<ExtractedEndpoint> = extract_workspace_endpoints(workspace_root)
        .into_iter()
        .filter(|e| !has_sensitive_segment(&e.relative_path))
        .collect();
    let deps = rank_dependencies(extract_workspace_dependencies(workspace_root));
    let workspace_name = workspace_root
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(workspace_id);
    let full = render_full_summary(workspace_name, &modules, &hubs, &endpoints, &deps);
    let block = render_agents_block(&modules, &deps);
    (snapshot_id, full, block)
}

pub fn preview_architecture_summary(
    db: Option<&StorageDb>,
    workspace_id: &str,
    workspace_root: &Path,
) -> Result<Value, DomainError> {
    let (snapshot_id, full_summary, agents_block) =
        generate_summary_pair(db, workspace_id, workspace_root);
    let block_hash = sha256_prefixed(agents_block.as_bytes());
    let existing = read_agents_md(workspace_root)?;
    let (exists, base_hash, existing_text) = match &existing {
        Some((_, bytes, text)) => (true, sha256_prefixed(bytes), Some(text.as_str())),
        None => (false, "missing".to_string(), None),
    };

    let (mode, changed, diff, marker_error) = match merge_agents_content(existing_text, &agents_block)
    {
        Ok((merged, mode)) => {
            let changed = existing_text != Some(merged.as_str());
            let diff = if changed {
                build_compact_diff(existing_text, &merged)
            } else {
                String::new()
            };
            (mode, changed, diff, None)
        }
        Err(err) => ("blocked", false, String::new(), Some(err.message)),
    };

    Ok(json!({
        "snapshotId": snapshot_id,
        "fullSummary": full_summary,
        "agentsBlock": agents_block,
        "agentsSync": {
            "relativePath": AGENTS_FILE_NAME,
            "exists": exists,
            "mode": mode,
            "changed": changed,
            "baseHash": base_hash,
            "blockHash": block_hash,
            "diff": diff,
            "markerError": marker_error,
        }
    }))
}

pub fn apply_agents_md_sync(
    db: Option<&StorageDb>,
    workspace_id: &str,
    workspace_root: &Path,
    expected_base_hash: &str,
    expected_block_hash: &str,
) -> Result<Value, DomainError> {
    if expected_base_hash.is_empty() || expected_block_hash.is_empty() {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "expected_base_hash and expected_block_hash are required",
        ));
    }
    let (_, _, agents_block) = generate_summary_pair(db, workspace_id, workspace_root);
    let current_block_hash = sha256_prefixed(agents_block.as_bytes());
    if current_block_hash != expected_block_hash {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "Architecture summary changed since preview; please refresh before writing AGENTS.md",
        ));
    }
    let path = agents_md_path(workspace_root)?;
    let existing = read_agents_md(workspace_root)?;
    let (current_base_hash, existing_text) = match &existing {
        Some((_, bytes, text)) => (sha256_prefixed(bytes), Some(text.as_str())),
        None => ("missing".to_string(), None),
    };
    if current_base_hash != expected_base_hash {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "AGENTS.md changed on disk since preview; please refresh before writing",
        ));
    }
    let (merged, mode) = merge_agents_content(existing_text, &agents_block)?;
    let changed = existing_text != Some(merged.as_str());
    if changed {
        fs::write(&path, merged.as_bytes()).map_err(|e| {
            DomainError::new(ErrorCode::StorageError, format!("Failed to write AGENTS.md: {e}"))
        })?;
    }
    let next_hash = sha256_prefixed(merged.as_bytes());
    Ok(json!({
        "relativePath": AGENTS_FILE_NAME,
        "written": changed,
        "mode": mode,
        "baseHash": next_hash,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::python::{PythonIndexOptions, PythonIndexer};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_repo(tag: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = crate::test_temp_dir().join(format!("ae-arch-summary-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(dir.join("app")).unwrap();
        fs::create_dir_all(dir.join("secrets")).unwrap();
        fs::write(
            dir.join("app/routes.py"),
            "from fastapi import FastAPI\nfrom app.service import get_user\napp = FastAPI()\n@app.get('/users')\ndef list_users():\n    return get_user()\n",
        )
        .unwrap();
        fs::write(dir.join("app/service.py"), "def get_user():\n    return {'ok': True}\n").unwrap();
        fs::write(dir.join(".env"), "API_KEY=super-secret-value\n").unwrap();
        fs::write(
            dir.join("uv.lock"),
            "[[package]]\nname = \"fastapi\"\nversion = \"0.115.2\"\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn preview_is_deterministic_excludes_sensitive_and_syncs_bounded_block() {
        let root = make_temp_repo("roundtrip");
        let db_path = root.join(".ae-test.sqlite");
        let mut db = StorageDb::open_read_write(&db_path).unwrap();
        let mut idx = PythonIndexer::new().unwrap();
        let opts = PythonIndexOptions { workspace_id: "ws-arch".into(), ..Default::default() };
        let ws = idx.index_workspace(&root, &opts).unwrap();
        db.publish_snapshot(&ws.to_publish_request(None, None, vec![], vec![])).unwrap();

        let p1 = preview_architecture_summary(Some(&db), "ws-arch", &root).unwrap();
        let p2 = preview_architecture_summary(Some(&db), "ws-arch", &root).unwrap();
        assert_eq!(p1["fullSummary"], p2["fullSummary"]);
        assert_eq!(p1["agentsBlock"], p2["agentsBlock"]);
        let full = p1["fullSummary"].as_str().unwrap();
        assert!(full.contains("GET /users"));
        assert!(full.contains("fastapi"));
        assert!(full.contains("0.115.2"));
        assert!(!full.contains(".env"));
        assert!(!full.contains("super-secret-value"));
        // Lean AGENTS block must NOT contain route list or file counts (KV-Cache safe).
        let block = p1["agentsBlock"].as_str().unwrap();
        assert!(block.contains(ARCH_BEGIN_MARKER) && block.contains(ARCH_END_MARKER));
        assert!(!block.contains("GET /users"));
        assert!(!block.contains("files)"));
        assert_eq!(p1["agentsSync"]["mode"], "create");

        // Pre-existing handwritten AGENTS.md with CRLF should append at end & keep rules verbatim.
        fs::write(root.join("AGENTS.md"), "# Team Rules\r\n- Always run tests.\r\n").unwrap();
        let p_append = preview_architecture_summary(Some(&db), "ws-arch", &root).unwrap();
        assert_eq!(p_append["agentsSync"]["mode"], "append");
        assert!(p_append["agentsSync"]["diff"].as_str().unwrap().contains("+<!-- AE:ARCH:BEGIN -->"));
        let base_hash = p_append["agentsSync"]["baseHash"].as_str().unwrap().to_string();
        let block_hash = p_append["agentsSync"]["blockHash"].as_str().unwrap().to_string();

        // Stale base hash must fail with Conflict.
        let stale = apply_agents_md_sync(Some(&db), "ws-arch", &root, "sha256:stale", &block_hash);
        assert_eq!(stale.unwrap_err().code, ErrorCode::Conflict);

        let res = apply_agents_md_sync(Some(&db), "ws-arch", &root, &base_hash, &block_hash).unwrap();
        assert_eq!(res["written"], true);
        let written = fs::read_to_string(root.join("AGENTS.md")).unwrap();
        assert!(written.starts_with("# Team Rules\r\n- Always run tests.\r\n\r\n<!-- AE:ARCH:BEGIN -->\r\n"));

        // Second sync with trailing custom rule replaces ONLY the marked block.
        fs::write(root.join("AGENTS.md"), format!("{written}\r\n# Footer Rule\r\n")).unwrap();
        let p_rep = preview_architecture_summary(Some(&db), "ws-arch", &root).unwrap();
        assert_eq!(p_rep["agentsSync"]["mode"], "replace");
        assert_eq!(p_rep["agentsSync"]["changed"], false);

        // Malformed unpaired marker is cleanly blocked.
        fs::write(root.join("AGENTS.md"), "# Rules\n<!-- AE:ARCH:BEGIN -->\nunclosed\n").unwrap();
        let p_bad = preview_architecture_summary(Some(&db), "ws-arch", &root).unwrap();
        assert_eq!(p_bad["agentsSync"]["mode"], "blocked");
        assert!(p_bad["agentsSync"]["markerError"].as_str().is_some());
        let bad_apply = apply_agents_md_sync(
            Some(&db),
            "ws-arch",
            &root,
            p_bad["agentsSync"]["baseHash"].as_str().unwrap(),
            &block_hash,
        );
        assert_eq!(bad_apply.unwrap_err().code, ErrorCode::Conflict);

        drop(db);
        let _ = fs::remove_dir_all(root);
    }
}

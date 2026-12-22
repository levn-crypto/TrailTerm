//! Multi-language Traceback / Error Stack Incident Chain Extractor (`DEV-29-09`):
//! Parses Python, JS/TS, Rust, and Java stack frames, strips third-party/stdlib frames,
//! maps in-workspace `file:line` anchors to enclosing semantic graph Callable/File nodes,
//! and emits an ordered red incident chain subgraph + compact terminal debugging brief.

use super::load_head_graph;
use crate::fs::document_service::validate_relative_path;
use crate::search::{has_sensitive_segment, is_excluded_dir_name};
use crate::sessions_reader::redact_secrets;
use crate::storage::StorageDb;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct TraceFrame {
    pub index: usize,
    pub language: &'static str,
    pub raw_path: String,
    pub relative_path: Option<String>,
    pub line: usize,
    pub function_name: Option<String>,
    pub node_id: Option<String>,
    pub node_label: Option<String>,
}

impl TraceFrame {
    pub fn to_json(&self) -> Value {
        json!({
            "index": self.index,
            "language": self.language,
            "rawPath": self.raw_path,
            "relativePath": self.relative_path,
            "line": self.line,
            "functionName": self.function_name,
            "nodeId": self.node_id,
            "nodeLabel": self.node_label,
        })
    }
}

fn is_third_party_or_stdlib(raw_path: &str) -> bool {
    let lower = raw_path.replace('\\', "/").to_ascii_lowercase();
    lower.contains("site-packages/")
        || lower.contains("dist-packages/")
        || lower.contains("node_modules/")
        || lower.contains("/lib/python")
        || (lower.contains("/python") && lower.contains("/lib/"))
        || lower.starts_with("<frozen")
        || lower.starts_with("node:")
        || lower.starts_with("internal/")
        || lower.contains("/rustc/")
        || lower.contains("/.cargo/registry/")
        || lower.starts_with("java.")
        || lower.starts_with("javax.")
        || lower.starts_with("sun.")
        || lower.starts_with("jdk.")
        || lower.starts_with("org.springframework.")
        || lower.starts_with("org.apache.")
}

fn collect_basename_index(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut HashMap<String, Vec<String>>,
) {
    if depth > 8 || out.len() > 4000 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if ft.is_dir() {
            if !is_excluded_dir_name(name) && !name.starts_with(".ae-") {
                collect_basename_index(root, &p, depth + 1, out);
            }
        } else if ft.is_file()
            && let Ok(rel) = p.strip_prefix(root)
        {
            let norm = rel.to_string_lossy().replace('\\', "/");
            if !has_sensitive_segment(&norm) {
                out.entry(name.to_ascii_lowercase()).or_default().push(norm);
            }
        }
    }
}

fn is_workspace_file(root: &Path, rel: &str) -> bool {
    validate_relative_path(rel).is_ok()
        && !rel.chars().any(char::is_control)
        && !has_sensitive_segment(rel)
        && !rel.split('/').any(is_excluded_dir_name)
        && root.join(rel).canonicalize().is_ok_and(|path| {
            path.is_file()
                && path.strip_prefix(root).is_ok_and(|p| {
                    let physical = p.to_string_lossy().replace('\\', "/");
                    !has_sensitive_segment(&physical)
                        && !physical.split('/').any(is_excluded_dir_name)
                })
        })
}

fn resolve_to_workspace_rel(
    root: &Path,
    raw_path: &str,
    java_pkg_hint: Option<&str>,
    basename_idx: &HashMap<String, Vec<String>>,
) -> Option<String> {
    let norm_root = root
        .display()
        .to_string()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/");
    let norm_raw = raw_path
        .trim()
        .trim_start_matches("file://")
        .trim_start_matches(r"\\?\")
        .replace('\\', "/");
    let norm_raw = if cfg!(windows) && norm_raw.as_bytes().get(2) == Some(&b':') {
        &norm_raw[1..]
    } else {
        &norm_raw
    };
    if norm_raw
        .split('/')
        .any(|part| part == ".." || is_excluded_dir_name(part))
    {
        return None;
    }

    // 1. Direct prefix strip against workspace root (case-insensitive on Windows)
    let stripped = if cfg!(windows) {
        let r_low = norm_root.to_ascii_lowercase();
        let p_low = norm_raw.to_ascii_lowercase();
        if p_low.starts_with(&format!("{r_low}/")) {
            Some(norm_raw[norm_root.len() + 1..].to_string())
        } else {
            None
        }
    } else {
        norm_raw
            .strip_prefix(&format!("{norm_root}/"))
            .map(ToOwned::to_owned)
    };
    if let Some(rel) = stripped
        && is_workspace_file(root, &rel)
    {
        return Some(rel);
    }

    // 2. Direct relative path (e.g. "./pkg/service.py" or "src/main.rs")
    let clean_rel = norm_raw.trim_start_matches("./");
    if !clean_rel.starts_with('/') && !clean_rel.contains(':') && is_workspace_file(root, clean_rel)
    {
        return Some(clean_rel.to_string());
    }

    // 3. Basename fallback (especially useful for Java `ChannelController.java:42` or container paths `/app/pkg/service.py`)
    let base = norm_raw.rsplit('/').next()?.to_ascii_lowercase();
    let candidates = basename_idx.get(&base)?;
    if candidates.len() == 1 {
        return is_workspace_file(root, &candidates[0]).then(|| candidates[0].clone());
    }
    if let Some(pkg) = java_pkg_hint {
        let pkg_slash = pkg.replace('.', "/").to_ascii_lowercase();
        let suffix = format!("/{pkg_slash}/{base}");
        if let Some(hit) = candidates.iter().find(|c| {
            format!("/{c}").to_ascii_lowercase().ends_with(&suffix) && is_workspace_file(root, c)
        }) {
            return Some(hit.clone());
        }
    }
    // Match longest trailing path suffix (e.g. container `/app/pkg/service.py` -> `pkg/service.py`)
    candidates
        .iter()
        .filter(|c| {
            norm_raw
                .to_ascii_lowercase()
                .ends_with(&format!("/{}", c.to_ascii_lowercase()))
                && is_workspace_file(root, c)
        })
        .max_by_key(|c| c.len())
        .cloned()
}

fn line_to_byte_offset(root: &Path, rel: &str, line_1based: usize) -> Option<i64> {
    let path = root.join(rel);
    if fs::metadata(&path).ok()?.len() > 8 * 1024 * 1024 || line_1based == 0 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let offset = if line_1based == 1 {
        0
    } else {
        bytes
            .iter()
            .enumerate()
            .filter(|&(_, b)| *b == b'\n')
            .nth(line_1based - 2)?
            .0
            + 1
    };
    let indent = bytes[offset..]
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    Some((offset + indent) as i64)
}

struct ParsedRawFrame {
    language: &'static str,
    raw_path: String,
    line: usize,
    function_name: Option<String>,
    java_pkg_hint: Option<String>,
}

fn parse_raw_frames(raw_stack: &str) -> Vec<ParsedRawFrame> {
    static RE_PY: OnceLock<Regex> = OnceLock::new();
    static RE_JS_FN: OnceLock<Regex> = OnceLock::new();
    static RE_JS_BARE: OnceLock<Regex> = OnceLock::new();
    static RE_JAVA: OnceLock<Regex> = OnceLock::new();
    static RE_RUST: OnceLock<Regex> = OnceLock::new();

    let re_py = RE_PY
        .get_or_init(|| Regex::new(r#"File "([^"]+)", line (\d+)(?:, in ([^\r\n]+))?"#).unwrap());
    let re_js_fn = RE_JS_FN
        .get_or_init(|| Regex::new(r"^\s*at\s+([^\s(]+)\s+\(([^()]+):(\d+):\d+\)").unwrap());
    let re_js_bare =
        RE_JS_BARE.get_or_init(|| Regex::new(r"^\s*at\s+([^\s()]+):(\d+):\d+").unwrap());
    let re_java = RE_JAVA.get_or_init(|| {
        Regex::new(
            r"^\s*at\s+([A-Za-z0-9_$.]+)\.([A-Za-z0-9_$<>]+)\(([A-Za-z0-9_$.]+\.java):(\d+)\)",
        )
        .unwrap()
    });
    let re_rust = RE_RUST.get_or_init(|| {
        Regex::new(r"(?:at\s+|-->\s+)([A-Za-z0-9_.\-/\\:]+\.rs):(\d+)(?::\d+)?").unwrap()
    });

    let mut out = Vec::new();
    for line in raw_stack.lines() {
        if let Some(c) = re_py.captures(line) {
            if let Ok(ln) = c[2].parse::<usize>() {
                out.push(ParsedRawFrame {
                    language: "python",
                    raw_path: c[1].to_string(),
                    line: ln,
                    function_name: c.get(3).map(|m| m.as_str().trim().to_string()),
                    java_pkg_hint: None,
                });
            }
            continue;
        }
        if let Some(c) = re_java.captures(line) {
            if let Ok(ln) = c[4].parse::<usize>() {
                let full_cls = c[1].to_string();
                let fn_name = format!(
                    "{}.{}",
                    full_cls.rsplit('.').next().unwrap_or(&full_cls),
                    &c[2]
                );
                let pkg = full_cls.rsplit_once('.').map(|(p, _)| p.to_string());
                out.push(ParsedRawFrame {
                    language: "java",
                    raw_path: c[3].to_string(),
                    line: ln,
                    function_name: Some(fn_name),
                    java_pkg_hint: pkg,
                });
            }
            continue;
        }
        if let Some(c) = re_js_fn.captures(line) {
            if let Ok(ln) = c[3].parse::<usize>() {
                out.push(ParsedRawFrame {
                    language: "js",
                    raw_path: c[2].to_string(),
                    line: ln,
                    function_name: Some(c[1].to_string()),
                    java_pkg_hint: None,
                });
            }
            continue;
        }
        if let Some(c) = re_rust.captures(line) {
            if let Ok(ln) = c[2].parse::<usize>() {
                out.push(ParsedRawFrame {
                    language: "rust",
                    raw_path: c[1].to_string(),
                    line: ln,
                    function_name: None,
                    java_pkg_hint: None,
                });
            }
            continue;
        }
        if let Some(c) = re_js_bare.captures(line)
            && let Ok(ln) = c[2].parse::<usize>()
        {
            out.push(ParsedRawFrame {
                language: "js",
                raw_path: c[1].to_string(),
                line: ln,
                function_name: None,
                java_pkg_hint: None,
            });
        }
    }
    out
}

pub fn trace_error_stack_json(
    db: Option<&StorageDb>,
    workspace_id: &str,
    workspace_root: &Path,
    raw_stack: &str,
) -> Value {
    let Ok(root) = workspace_root.canonicalize() else {
        return json!({ "frames": [], "filteredExternalFrames": 0, "terminalReferences": "", "subgraph": null });
    };
    let workspace_root = root.as_path();
    let raw_frames = parse_raw_frames(raw_stack);
    let mut basename_idx = HashMap::new();
    collect_basename_index(workspace_root, workspace_root, 0, &mut basename_idx);
    let graph = db.and_then(|d| load_head_graph(d, workspace_id).ok());

    let mut filtered_out = 0usize;
    let mut frames: Vec<TraceFrame> = Vec::new();
    let mut chain_nodes: Vec<Value> = Vec::new();
    let mut seen_nodes: HashSet<String> = HashSet::new();
    let mut chain_ids: Vec<String> = Vec::new();

    for rf in raw_frames.into_iter().take(250) {
        let pkg_check = rf.java_pkg_hint.as_deref().unwrap_or(&rf.raw_path);
        if has_sensitive_segment(&rf.raw_path.replace('\\', "/"))
            || is_third_party_or_stdlib(&rf.raw_path)
            || is_third_party_or_stdlib(pkg_check)
        {
            filtered_out += 1;
            continue;
        }
        let rel = resolve_to_workspace_rel(
            workspace_root,
            &rf.raw_path,
            rf.java_pkg_hint.as_deref(),
            &basename_idx,
        );
        let mut node_id: Option<String> = None;
        let mut node_label: Option<String> = None;

        if let Some(ref rel_path) = rel {
            let mut matched_graph = false;
            let target_byte = line_to_byte_offset(workspace_root, rel_path, rf.line);
            if let Some(ref g) = graph {
                // Pick narrowest enclosing Callable node containing `target_byte`, else File node
                let mut best: Option<&super::GraphNode> = None;
                for n in g.nodes.values() {
                    if n.file != *rel_path {
                        continue;
                    }
                    if let Some(tb) = target_byte
                        && matches!(n.kind.as_str(), "Function" | "Test")
                        && n.byte_start <= tb
                        && tb < n.byte_end
                    {
                        let span = n.byte_end - n.byte_start;
                        let best_span = best.map(|b| b.byte_end - b.byte_start).unwrap_or(i64::MAX);
                        if span < best_span {
                            best = Some(n);
                        }
                    }
                }
                if best.is_none() {
                    best = g
                        .nodes
                        .values()
                        .find(|n| n.file == *rel_path && n.kind == "File");
                }
                if let Some(n) = best {
                    matched_graph = true;
                    node_id = Some(n.id.clone());
                    node_label = Some(n.label.clone());
                    if seen_nodes.insert(n.id.clone()) {
                        let idx_pos = chain_nodes.len();
                        chain_nodes.push(json!({
                            "id": n.id,
                            "label": format!("#{} {}:L{}", frames.len() + 1, n.label, rf.line),
                            "kind": n.kind,
                            "file": n.file,
                            "byteStart": n.byte_start,
                            "byteEnd": n.byte_end,
                            "x": (idx_pos as f64) * 2.2,
                            "y": if idx_pos.is_multiple_of(2) { 0.0 } else { 0.9 },
                            "size": 10,
                            "color": "#dc2626",
                        }));
                    }
                    chain_ids.push(n.id.clone());
                }
            }
            if !matched_graph {
                let synth_id = format!("trace:{rel_path}:{}", rf.line);
                let lbl = match &rf.function_name {
                    Some(f) => format!("{f} ({rel_path}:L{})", rf.line),
                    None => format!("{rel_path}:L{}", rf.line),
                };
                node_id = Some(synth_id.clone());
                node_label = Some(lbl.clone());
                if seen_nodes.insert(synth_id.clone()) {
                    let idx_pos = chain_nodes.len();
                    let byte_pos = target_byte.unwrap_or(0);
                    chain_nodes.push(json!({
                        "id": synth_id,
                        "label": format!("#{} {lbl}", frames.len() + 1),
                        "kind": "TraceFrame",
                        "file": rel_path,
                        "byteStart": byte_pos,
                        "byteEnd": byte_pos,
                        "x": (idx_pos as f64) * 2.2,
                        "y": if idx_pos.is_multiple_of(2) { 0.0 } else { 0.9 },
                        "size": 10,
                        "color": "#dc2626",
                    }));
                }
                chain_ids.push(synth_id);
            }
        }

        frames.push(TraceFrame {
            index: frames.len() + 1,
            language: rf.language,
            raw_path: rf.raw_path,
            relative_path: rel,
            line: rf.line,
            function_name: rf.function_name,
            node_id,
            node_label,
        });
    }

    let mut edges: Vec<Value> = Vec::new();
    for (index, pair) in chain_ids.windows(2).enumerate() {
        if pair[0] != pair[1] {
            edges.push(json!({
                "id": format!("trace-edge-{index}"),
                "source": pair[0],
                "target": pair[1],
                "relation": "TRACE_FLOW",
                "color": "#dc2626",
            }));
        }
    }

    let err_headline = raw_stack
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("at ") && !l.starts_with("File "))
        .unwrap_or("Runtime Error");
    let references = frames.iter().filter_map(|frame| {
        frame.relative_path.as_ref().map(|path| format!("@{path}:L{}", frame.line))
    }).collect::<Vec<_>>().join(" → ");

    json!({
        "errorHeadline": err_headline,
        "filteredExternalFrames": filtered_out,
        "frames": frames.iter().map(TraceFrame::to_json).collect::<Vec<_>>(),
        "incidentNodeIds": chain_ids,
        "terminalReferences": redact_secrets(&references),
        "subgraph": {
            "snapshotId": graph.map(|g| g.snapshot_id).unwrap_or_else(|| "traceback".to_string()),
            "topologyHash": ae_domain::sha256::sha256_prefixed(raw_stack.as_bytes()),
            "mode": "trace",
            "truncated": false,
            "source": "real",
            "nodes": chain_nodes,
            "edges": edges,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn traceback_filters_third_party_and_builds_ordered_red_incident_chain() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ae-tb-{nonce}"));
        fs::create_dir_all(dir.join("pkg")).unwrap();
        fs::write(
            dir.join("pkg/routes.py"),
            "def handle():\n    return svc()\n",
        )
        .unwrap();
        fs::write(
            dir.join("pkg/service.py"),
            "def svc():\n    raise ValueError('boom')\n",
        )
        .unwrap();

        let stack = r#"Traceback (most recent call last):
  File "/usr/lib/python3.11/site-packages/uvicorn/main.py", line 42, in run
  File "/app/pkg/routes.py", line 2, in handle
    return svc()
  File "/app/pkg/service.py", line 2, in svc
    raise ValueError('boom')
ValueError: boom"#;

        let res = trace_error_stack_json(None, "ws-tb", &dir, stack);
        assert_eq!(res["filteredExternalFrames"], 1);
        let frames = res["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0]["relativePath"], "pkg/routes.py");
        assert_eq!(frames[0]["line"], 2);
        assert_eq!(frames[1]["relativePath"], "pkg/service.py");
        assert_eq!(res["subgraph"]["nodes"].as_array().unwrap().len(), 2);
        assert_eq!(res["subgraph"]["edges"].as_array().unwrap().len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn traceback_matches_js_rust_java_and_blocks_traversal_and_sensitive_paths() {
        let dir = std::env::temp_dir().join(format!("ae-mixed-trace-{}", std::process::id()));
        fs::create_dir_all(dir.join("app")).unwrap();
        for name in ["handler.ts", "lib.rs", "Controller.java", ".env_fixture.py"] {
            fs::write(dir.join("app").join(name), "first\nsecond\n").unwrap();
        }
        let stack = "    at run (/container/app/handler.ts:2:1)\n    at app/lib.rs:2:1\n    at org.example.Controller.run(Controller.java:2)\n  File \"app/.env_fixture.py\", line 2\n  File \"../handler.ts\", line 2\n";
        let result = trace_error_stack_json(None, "test", &dir, stack);
        let frames = result["frames"].as_array().unwrap();
        assert_eq!(result["filteredExternalFrames"], 1);
        assert_eq!(frames[0]["relativePath"], "app/handler.ts");
        assert_eq!(frames[1]["relativePath"], "app/lib.rs");
        assert_eq!(frames[2]["relativePath"], "app/Controller.java");
        assert!(frames[3]["relativePath"].is_null());
        assert_eq!(result["subgraph"]["edges"].as_array().unwrap().len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }
}

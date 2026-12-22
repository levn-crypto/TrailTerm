//! Semantic Commit Splitting (`DEV-29-07`):
//! Groups uncommitted workspace files into coherent commit clusters using connected components
//! on the semantic call/import graph projection (allowing 1-hop shared bridge nodes),
//! with module-directory fallback for non-Python files and a clean `misc` bucket for singletons.

use super::staging;
use crate::graph::{HeadGraph, load_head_graph};
use crate::graph::endpoints::extract_workspace_endpoints;
use crate::search::has_sensitive_segment;
use crate::storage::StorageDb;
use ae_domain::error::DomainError;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct SemanticCommitGroup {
    pub group_id: String,
    pub suggested_title: String,
    pub endpoint_hints: Vec<String>,
    pub files: Vec<String>,
    pub reason: &'static str, // "call_chain" | "module" | "misc"
}

impl SemanticCommitGroup {
    pub fn to_json(&self) -> Value {
        json!({
            "groupId": self.group_id,
            "suggestedTitle": self.suggested_title,
            "endpointHints": self.endpoint_hints,
            "files": self.files,
            "reason": self.reason,
        })
    }
}

fn module_bucket(rel: &str) -> Option<String> {
    let segs: Vec<&str> = rel.split('/').collect();
    if segs.len() < 2 {
        return None;
    }
    let skip = ["src", "apps", "desktop", "src-tauri", "crates", "features", "app", "lib"];
    for seg in segs[..segs.len() - 1].iter().rev() {
        if !skip.contains(seg) && seg.len() >= 2 {
            return Some((*seg).to_string());
        }
    }
    Some(segs[0].to_string())
}

fn infer_group_scope(files: &[String]) -> String {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for f in files {
        if let Some(b) = module_bucket(f) {
            *counts.entry(b).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
        .map(|(k, _)| k)
        .unwrap_or_else(|| "workspace".to_string())
}

fn build_file_adjacency(graph: &HeadGraph, dirty_set: &BTreeSet<String>) -> BTreeMap<String, BTreeSet<String>> {
    // 1. Build undirected file-level graph across ALL files in HeadGraph
    let mut full_adj: HashMap<String, BTreeSet<String>> = HashMap::new();
    for e in &graph.edges {
        if !matches!(e.relation.as_str(), "IMPORTS" | "CALLS" | "REFERENCES" | "TESTS") {
            continue;
        }
        let Some(sn) = graph.nodes.get(&e.source) else { continue };
        let Some(tn) = graph.nodes.get(&e.target) else { continue };
        if sn.file == tn.file {
            continue;
        }
        full_adj.entry(sn.file.clone()).or_default().insert(tn.file.clone());
        full_adj.entry(tn.file.clone()).or_default().insert(sn.file.clone());
    }

    // 2. Project onto dirty_set: direct edges OR 1-hop bridge through a shared file
    let mut proj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for u in dirty_set {
        proj.entry(u.clone()).or_default();
        let Some(nbrs) = full_adj.get(u) else { continue };
        for v in nbrs {
            if dirty_set.contains(v) && v != u {
                proj.entry(u.clone()).or_default().insert(v.clone());
                proj.entry(v.clone()).or_default().insert(u.clone());
            } else if let Some(hop2) = full_adj.get(v) {
                // Allow 1-hop shared bridge ONLY if v isn't a giant hub (> 6 neighbors)
                if hop2.len() <= 6 {
                    for w in hop2 {
                        if dirty_set.contains(w) && w != u {
                            proj.entry(u.clone()).or_default().insert(w.clone());
                            proj.entry(w.clone()).or_default().insert(u.clone());
                        }
                    }
                }
            }
        }
    }
    proj
}

pub fn compute_semantic_split_for_files(
    graph_opt: Option<&HeadGraph>,
    workspace_root: &Path,
    dirty_files: &[String],
    locale: &str,
) -> Vec<SemanticCommitGroup> {
    let is_zh = locale.to_ascii_lowercase().starts_with("zh");
    let dirty_set: BTreeSet<String> = dirty_files
        .iter()
        .filter(|p| !has_sensitive_segment(p))
        .cloned()
        .collect();
    if dirty_set.is_empty() {
        return Vec::new();
    }

    let endpoints = extract_workspace_endpoints(workspace_root);
    let mut ep_by_file: HashMap<String, Vec<String>> = HashMap::new();
    for ep in endpoints {
        ep_by_file
            .entry(ep.relative_path)
            .or_default()
            .push(format!("{} {}", ep.http_method, ep.raw_path));
    }
    for list in ep_by_file.values_mut() {
        list.sort();
        list.dedup();
    }

    let proj = graph_opt
        .map(|g| build_file_adjacency(g, &dirty_set))
        .unwrap_or_default();

    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut groups: Vec<SemanticCommitGroup> = Vec::new();
    let mut ungrouped: Vec<String> = Vec::new();

    // 1. Connected components from semantic call/import graph
    for start in &dirty_set {
        if visited.contains(start) {
            continue;
        }
        let mut comp = Vec::new();
        let mut q = VecDeque::new();
        q.push_back(start.clone());
        visited.insert(start.clone());
        while let Some(u) = q.pop_front() {
            comp.push(u.clone());
            if let Some(nbrs) = proj.get(&u) {
                for v in nbrs {
                    if !visited.contains(v) {
                        visited.insert(v.clone());
                        q.push_back(v.clone());
                    }
                }
            }
        }
        comp.sort();
        let mut ep_hints: BTreeSet<String> = BTreeSet::new();
        for f in &comp {
            if let Some(list) = ep_by_file.get(f) {
                for e in list {
                    ep_hints.insert(e.clone());
                }
            }
        }
        if comp.len() >= 2 || !ep_hints.is_empty() {
            let hints: Vec<String> = ep_hints.into_iter().collect();
            let scope = infer_group_scope(&comp);
            let title = if !hints.is_empty() {
                let ep_label = hints.iter().take(2).cloned().collect::<Vec<_>>().join(", ");
                if is_zh {
                    format!("feat({scope}): 更新接口链路 {ep_label}")
                } else {
                    format!("feat({scope}): update endpoint chain {ep_label}")
                }
            } else if is_zh {
                format!("refactor({scope}): 调整 {scope} 模块联动改动（{} 个文件）", comp.len())
            } else {
                format!("refactor({scope}): update {scope} connected changes ({} files)", comp.len())
            };
            groups.push(SemanticCommitGroup {
                group_id: format!("grp-{}", groups.len() + 1),
                suggested_title: title,
                endpoint_hints: hints,
                files: comp,
                reason: "call_chain",
            });
        } else {
            ungrouped.extend(comp);
        }
    }

    // 2. Module-directory grouping for non-graph files (Rust / TS / CSS / etc.)
    let mut by_mod: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut misc: Vec<String> = Vec::new();
    for f in ungrouped {
        if let Some(m) = module_bucket(&f) {
            by_mod.entry(m).or_default().push(f);
        } else {
            misc.push(f);
        }
    }
    for (m, mut list) in by_mod {
        list.sort();
        if list.len() >= 2 {
            let title = if is_zh {
                format!("feat({m}): 更新 {m} 模块（{} 个文件）", list.len())
            } else {
                format!("feat({m}): update {m} module ({} files)", list.len())
            };
            groups.push(SemanticCommitGroup {
                group_id: format!("grp-{}", groups.len() + 1),
                suggested_title: title,
                endpoint_hints: Vec::new(),
                files: list,
                reason: "module",
            });
        } else {
            misc.extend(list);
        }
    }

    if !misc.is_empty() {
        misc.sort();
        let title = if is_zh {
            format!("chore: 其他杂项改动（{} 个文件）", misc.len())
        } else {
            format!("chore: miscellaneous updates ({} files)", misc.len())
        };
        groups.push(SemanticCommitGroup {
            group_id: format!("grp-{}", groups.len() + 1),
            suggested_title: title,
            endpoint_hints: Vec::new(),
            files: misc,
            reason: "misc",
        });
    }

    groups
}

pub fn git_semantic_split(
    db: Option<&StorageDb>,
    workspace_id: &str,
    workspace_root: &Path,
    locale: &str,
) -> Result<Value, DomainError> {
    let scope = staging::preview(workspace_root)?;
    let dirty_vec = scope.files();
    let graph = db.and_then(|d| load_head_graph(d, workspace_id).ok());
    let groups = compute_semantic_split_for_files(graph.as_ref(), workspace_root, &dirty_vec, locale);
    Ok(json!({
        "totalFiles": dirty_vec.len(),
        "groupCount": groups.len(),
        "workspaceId": workspace_id,
        "revision": scope.revision,
        "staged": scope.staged,
        "partial": scope.partial,
        "blocked": scope.blocked,
        "groups": groups.iter().map(SemanticCommitGroup::to_json).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{GraphEdge, GraphNode};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn semantic_split_separates_two_independent_endpoint_chains_and_misc() {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("ae-split-{nonce}"));
        fs::create_dir_all(dir.join("auth")).unwrap();
        fs::create_dir_all(dir.join("orders")).unwrap();
        fs::write(
            dir.join("auth/routes.py"),
            "from fastapi import FastAPI\napp = FastAPI()\n@app.post(\"/api/login\")\ndef login(): pass\n",
        )
        .unwrap();
        fs::write(dir.join("auth/service.py"), "def verify_pwd(): pass\n").unwrap();
        fs::write(
            dir.join("orders/routes.py"),
            "from fastapi import FastAPI\napp = FastAPI()\n@app.get(\"/api/orders\")\ndef list_orders(): pass\n",
        )
        .unwrap();
        fs::write(dir.join("orders/repo.py"), "def fetch_orders(): pass\n").unwrap();
        fs::write(dir.join("README.md"), "# Notes\n").unwrap();

        let mut nodes = HashMap::new();
        for (id, file) in [
            ("n_auth_r", "auth/routes.py"),
            ("n_auth_s", "auth/service.py"),
            ("n_ord_r", "orders/routes.py"),
            ("n_ord_repo", "orders/repo.py"),
        ] {
            nodes.insert(
                id.to_string(),
                GraphNode {
                    id: id.to_string(),
                    label: id.to_string(),
                    kind: "Function".to_string(),
                    file: file.to_string(),
                    byte_start: 0,
                    byte_end: 10,
                },
            );
        }
        let edges = vec![
            GraphEdge {
                id: "e1".into(),
                relation: "CALLS".into(),
                source: "n_auth_r".into(),
                target: "n_auth_s".into(),
            },
            GraphEdge {
                id: "e2".into(),
                relation: "CALLS".into(),
                source: "n_ord_r".into(),
                target: "n_ord_repo".into(),
            },
        ];
        let graph = HeadGraph {
            snapshot_id: "snap-1".into(),
            nodes,
            edges,
        };
        let dirty = vec![
            "auth/routes.py".into(),
            "auth/service.py".into(),
            "orders/routes.py".into(),
            "orders/repo.py".into(),
            "README.md".into(),
        ];

        let groups = compute_semantic_split_for_files(Some(&graph), &dir, &dirty, "zh-CN");
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].files, vec!["auth/routes.py", "auth/service.py"]);
        assert_eq!(groups[0].endpoint_hints, vec!["POST /api/login"]);
        assert_eq!(groups[1].files, vec!["orders/repo.py", "orders/routes.py"]);
        assert_eq!(groups[1].endpoint_hints, vec!["GET /api/orders"]);
        assert_eq!(groups[2].reason, "misc");
        assert_eq!(groups[2].files, vec!["README.md"]);

        let _ = fs::remove_dir_all(&dir);
    }
}

//! Slice 2-4 Graph Analytics Engine: head graph loader, Tarjan cycles, 3 lightweight filters,
//! endpoint chain assembly, and reverse impact radius (`DEV-15` / `DEV-27`).

mod api_calls;
pub mod arch_summary;
pub mod cycles;
pub mod endpoints;
pub mod impact;
pub mod linked_api;
pub mod model_endpoints;
pub mod traceback;

use crate::python::dependencies::extract_workspace_dependencies;
use self::endpoints::extract_workspace_endpoints;
use crate::storage::{StorageDb, storage_err};
use ae_domain::error::{DomainError, ErrorCode};
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct GraphNode {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub file: String,
    pub byte_start: i64,
    pub byte_end: i64,
}

#[derive(Debug, Clone)]
pub struct GraphEdge {
    pub id: String,
    pub relation: String,
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone)]
pub struct HeadGraph {
    pub snapshot_id: String,
    pub nodes: HashMap<String, GraphNode>,
    pub edges: Vec<GraphEdge>,
}

pub fn load_head_graph(db: &StorageDb, workspace_id: &str) -> Result<HeadGraph, DomainError> {
    let (head_opt, _) = db.workspace_head_and_epoch(workspace_id)?;
    let head = head_opt.ok_or_else(|| {
        DomainError::new(
            ErrorCode::SourceUnavailable,
            format!("workspace '{workspace_id}' has no published head snapshot"),
        )
    })?;
    let base = db.snapshot_base(workspace_id, &head)?;

    let mut nodes: HashMap<String, GraphNode> = HashMap::new();
    let mut edges: Vec<GraphEdge> = Vec::new();

    if let Some(base_snap) = base {
        let mut stmt_n = db
            .conn
            .prepare(
                "SELECT identity_id, qualified_name, node_type, relative_path, start_byte, end_byte
                 FROM snapshot_delta_nodes WHERE workspace_id=?1 AND snapshot_id=?2
                 UNION ALL
                 SELECT n.identity_id, n.qualified_name, n.node_type, n.relative_path, n.start_byte, n.end_byte
                 FROM snapshot_nodes n
                 WHERE n.workspace_id=?1 AND n.snapshot_id=?3
                   AND NOT EXISTS (
                     SELECT 1 FROM snapshot_delta_superseded_files sf
                     WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path
                   )",
            )
            .map_err(storage_err)?;
        let rows = stmt_n
            .query_map(params![workspace_id, &head, &base_snap], |r| {
                Ok(GraphNode {
                    id: r.get(0)?,
                    label: r.get(1)?,
                    kind: r.get(2)?,
                    file: r.get(3)?,
                    byte_start: r.get(4)?,
                    byte_end: r.get(5)?,
                })
            })
            .map_err(storage_err)?;
        for row in rows {
            let n = row.map_err(storage_err)?;
            nodes.insert(n.id.clone(), n);
        }

        let mut stmt_e = db
            .conn
            .prepare(
                "SELECT edge_key, relation_type, source_identity, target_identity
                 FROM snapshot_delta_edges WHERE workspace_id=?1 AND snapshot_id=?2
                 UNION ALL
                 SELECT e.edge_key, e.relation_type, e.source_identity, e.target_identity
                 FROM snapshot_edges e
                 WHERE e.workspace_id=?1 AND e.snapshot_id=?3
                   AND NOT EXISTS (
                     SELECT 1 FROM snapshot_delta_removed_edges re
                     WHERE re.workspace_id=?1 AND re.snapshot_id=?2 AND re.edge_key=e.edge_key
                   )",
            )
            .map_err(storage_err)?;
        let erows = stmt_e
            .query_map(params![workspace_id, &head, &base_snap], |r| {
                Ok(GraphEdge {
                    id: r.get(0)?,
                    relation: r.get(1)?,
                    source: r.get(2)?,
                    target: r.get(3)?,
                })
            })
            .map_err(storage_err)?;
        for row in erows {
            let e = row.map_err(storage_err)?;
            if e.source != e.target && nodes.contains_key(&e.source) && nodes.contains_key(&e.target) {
                edges.push(e);
            }
        }
    } else {
        let mut stmt_n = db
            .conn
            .prepare(
                "SELECT identity_id, qualified_name, node_type, relative_path, start_byte, end_byte
                 FROM snapshot_nodes WHERE workspace_id=?1 AND snapshot_id=?2",
            )
            .map_err(storage_err)?;
        for row in stmt_n
            .query_map(params![workspace_id, &head], |r| {
                Ok(GraphNode {
                    id: r.get(0)?,
                    label: r.get(1)?,
                    kind: r.get(2)?,
                    file: r.get(3)?,
                    byte_start: r.get(4)?,
                    byte_end: r.get(5)?,
                })
            })
            .map_err(storage_err)?
        {
            let n = row.map_err(storage_err)?;
            nodes.insert(n.id.clone(), n);
        }

        let mut stmt_e = db
            .conn
            .prepare(
                "SELECT edge_key, relation_type, source_identity, target_identity
                 FROM snapshot_edges WHERE workspace_id=?1 AND snapshot_id=?2",
            )
            .map_err(storage_err)?;
        for row in stmt_e
            .query_map(params![workspace_id, &head], |r| {
                Ok(GraphEdge {
                    id: r.get(0)?,
                    relation: r.get(1)?,
                    source: r.get(2)?,
                    target: r.get(3)?,
                })
            })
            .map_err(storage_err)?
        {
            let e = row.map_err(storage_err)?;
            if e.source != e.target && nodes.contains_key(&e.source) && nodes.contains_key(&e.target) {
                edges.push(e);
            }
        }
    }

    Ok(HeadGraph { snapshot_id: head, nodes, edges })
}

fn is_exempt_from_orphan(node: &GraphNode, route_handlers: &BTreeSet<String>) -> bool {
    if node.kind == "File" || node.kind == "Test" {
        return true;
    }
    let short = node.label.rsplit('.').next().unwrap_or(&node.label);
    if short.starts_with("__") && short.ends_with("__") {
        return true;
    }
    if short == "main" || short.starts_with("test_") || node.file.to_ascii_lowercase().contains("test") {
        return true;
    }
    if route_handlers.contains(short) {
        return true;
    }
    false
}

pub fn compute_dependency_cycles_json(
    db: &StorageDb,
    workspace_id: &str,
    level: &str,
) -> Result<Value, DomainError> {
    let g = load_head_graph(db, workspace_id)?;
    let pairs: Vec<(String, String)> = if level == "symbol" {
        g.edges
            .iter()
            .filter(|e| e.relation == "CALLS" || e.relation == "REFERENCES")
            .map(|e| (e.source.clone(), e.target.clone()))
            .collect()
    } else {
        g.edges
            .iter()
            .filter(|e| e.relation == "IMPORTS")
            .map(|e| (e.source.clone(), e.target.clone()))
            .collect()
    };
    let sccs = cycles::find_tarjan_cycles(&pairs);
    let cycle_node_ids: BTreeSet<String> = sccs.iter().flat_map(|c| c.members.iter().cloned()).collect();
    let cycles_json: Vec<Value> = sccs
        .iter()
        .map(|c| {
            let labels: Vec<String> = c
                .members
                .iter()
                .map(|id| g.nodes.get(id).map(|n| n.label.clone()).unwrap_or_else(|| id.clone()))
                .collect();
            json!({
                "members": c.members,
                "labels": labels,
                "edges": c.edge_pairs.iter().map(|(s, t)| json!({ "source": s, "target": t })).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(json!({
        "snapshotId": g.snapshot_id,
        "level": if level == "symbol" { "symbol" } else { "file" },
        "cycleCount": cycles_json.len(),
        "cycleNodeIds": cycle_node_ids.into_iter().collect::<Vec<_>>(),
        "cycles": cycles_json,
    }))
}

pub fn compute_graph_analytics_json(
    db: &StorageDb,
    workspace_id: &str,
    workspace_root: &Path,
) -> Result<Value, DomainError> {
    let g = load_head_graph(db, workspace_id)?;
    let endpoints = extract_workspace_endpoints(workspace_root);
    let route_handlers: BTreeSet<String> = endpoints.iter().map(|e| e.handler_name.clone()).collect();

    let mut in_deg: BTreeMap<String, usize> = BTreeMap::new();
    for id in g.nodes.keys() {
        in_deg.insert(id.clone(), 0);
    }
    let mut import_pairs = Vec::new();
    let mut call_pairs = Vec::new();
    for e in &g.edges {
        if e.relation == "IMPORTS" {
            import_pairs.push((e.source.clone(), e.target.clone()));
        } else if e.relation == "CALLS" || e.relation == "REFERENCES" {
            call_pairs.push((e.source.clone(), e.target.clone()));
        }
        if let Some(cnt) = in_deg.get_mut(&e.target) {
            *cnt += 1;
        }
    }

    let mut orphan_ids: Vec<String> = g
        .nodes
        .values()
        .filter(|n| !is_exempt_from_orphan(n, &route_handlers) && in_deg.get(&n.id).copied().unwrap_or(0) == 0)
        .map(|n| n.id.clone())
        .collect();
    orphan_ids.sort();

    let mut deg_pairs: Vec<(String, usize)> = in_deg
        .iter()
        .filter(|(_, d)| **d >= 2)
        .map(|(id, d)| (id.clone(), *d))
        .collect();
    deg_pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let top_cap = (g.nodes.len() / 10).clamp(3, 20);
    let hubs: Vec<Value> = deg_pairs
        .into_iter()
        .take(top_cap)
        .map(|(id, deg)| {
            let label = g.nodes.get(&id).map(|n| n.label.clone()).unwrap_or_default();
            json!({ "id": id, "label": label, "inDegree": deg })
        })
        .collect();

    let mut all_cycles = cycles::find_tarjan_cycles(&import_pairs);
    all_cycles.extend(cycles::find_tarjan_cycles(&call_pairs));
    let cycle_node_ids: BTreeSet<String> = all_cycles.iter().flat_map(|c| c.members.iter().cloned()).collect();
    let deps = extract_workspace_dependencies(workspace_root);

    Ok(json!({
        "snapshotId": g.snapshot_id,
        "orphanNodeIds": orphan_ids,
        "hubs": hubs,
        "cycleCount": all_cycles.len(),
        "cycleNodeIds": cycle_node_ids.into_iter().collect::<Vec<_>>(),
        "cycles": all_cycles.iter().map(|c| c.to_json()).collect::<Vec<_>>(),
        "endpointCount": endpoints.len(),
        "dependencies": deps.iter().map(|d| d.to_json()).collect::<Vec<_>>(),
    }))
}

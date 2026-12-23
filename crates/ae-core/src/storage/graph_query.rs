//! Focused neighborhood subgraph, symbol search, and node relation queries (`Slice 2`).
//!
//! All queries work identically across materialized snapshots (`0002`) and single-base
//! sparse delta snapshots (`0007` / `ADR-0001`).

use crate::storage::{StorageDb, storage_err};
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const MAX_NEIGHBORHOOD_NODES: usize = 180;
const MAX_NEIGHBORHOOD_EDGES: usize = 500;
const MAX_RELATION_ITEMS: usize = 80;

#[derive(Debug, Clone)]
struct NodeRow {
    id: String,
    label: String,
    kind: String,
    file: String,
    byte_start: i64,
    byte_end: i64,
}

#[derive(Debug, Clone)]
struct EdgeRow {
    id: String,
    relation: String,
    source: String,
    target: String,
}

impl NodeRow {
    fn to_summary_json(&self) -> Value {
        json!({
            "id": self.id,
            "label": self.label,
            "kind": self.kind,
            "file": self.file,
            "byteStart": self.byte_start,
            "byteEnd": self.byte_end,
        })
    }

    fn color(&self) -> &'static str {
        match self.kind.as_str() {
            "File" => "#38bdf8",
            "Test" => "#f59e0b",
            "Class" => "#a78bfa",
            _ => "#34d399",
        }
    }
}

impl StorageDb {
    fn resolve_head_and_base(&self, workspace_id: &str) -> Result<(String, Option<String>), DomainError> {
        let (head_opt, _) = self.workspace_head_and_epoch(workspace_id)?;
        let head = head_opt.ok_or_else(|| {
            DomainError::new(
                ErrorCode::SourceUnavailable,
                format!("workspace '{workspace_id}' has no published head snapshot"),
            )
        })?;
        let base = self.snapshot_base(workspace_id, &head)?;
        Ok((head, base))
    }

    /// Resolves the head snapshot's `File` node `identity_id` for a workspace-relative path.
    pub fn find_file_node_id(&self, workspace_id: &str, relative_path: &str) -> Result<Option<String>, DomainError> {
        let (head, base) = self.resolve_head_and_base(workspace_id)?;
        if let Some(base_snap) = base {
            if let Some(id) = self
                .conn
                .query_row(
                    "SELECT identity_id FROM snapshot_delta_nodes
                     WHERE workspace_id=?1 AND snapshot_id=?2 AND relative_path=?3 AND node_type='File' LIMIT 1",
                    params![workspace_id, &head, relative_path],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(storage_err)?
            {
                return Ok(Some(id));
            }
            return self
                .conn
                .query_row(
                    "SELECT n.identity_id FROM snapshot_nodes n
                     WHERE n.workspace_id=?1 AND n.snapshot_id=?3 AND n.relative_path=?4 AND n.node_type='File'
                       AND NOT EXISTS (
                         SELECT 1 FROM snapshot_delta_superseded_files sf
                         WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path
                       )
                     LIMIT 1",
                    params![workspace_id, &head, &base_snap, relative_path],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(storage_err);
        }
        self.conn
            .query_row(
                "SELECT identity_id FROM snapshot_nodes
                 WHERE workspace_id=?1 AND snapshot_id=?2 AND relative_path=?3 AND node_type='File' LIMIT 1",
                params![workspace_id, &head, relative_path],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(storage_err)
    }
}

impl StorageDb {
    /// Searches symbols on the head snapshot by case-insensitive substring on qualified name or file path.
    pub fn search_symbols_head_json(
        &self,
        workspace_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Value, DomainError> {
        let (head, base) = self.resolve_head_and_base(workspace_id)?;
        let capped = limit.clamp(1, 100) as i64;
        let q = query.trim().to_lowercase();
        let contains = format!("%{q}%");
        let prefix = format!("{q}%");

        let rows: Vec<NodeRow> = if let Some(base_snap) = base {
            let mut stmt = self
                .conn
                .prepare(
                    "WITH eff AS (
                       SELECT identity_id, qualified_name, node_type, relative_path, start_byte, end_byte
                       FROM snapshot_nodes n
                       WHERE n.workspace_id=?1 AND n.snapshot_id=?3
                         AND (?4='' OR lower(n.qualified_name) LIKE ?5 OR lower(n.relative_path) LIKE ?5)
                         AND NOT EXISTS (
                           SELECT 1 FROM snapshot_delta_superseded_files sf
                           WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path
                         )
                       UNION ALL
                       SELECT identity_id, qualified_name, node_type, relative_path, start_byte, end_byte
                       FROM snapshot_delta_nodes
                       WHERE workspace_id=?1 AND snapshot_id=?2
                         AND (?4='' OR lower(qualified_name) LIKE ?5 OR lower(relative_path) LIKE ?5)
                     )
                     SELECT identity_id, qualified_name, node_type, relative_path, start_byte, end_byte
                     FROM eff
                     ORDER BY
                       CASE WHEN lower(qualified_name)=?4 THEN 0
                            WHEN lower(qualified_name) LIKE ?6 THEN 1
                            WHEN node_type='File' THEN 2
                            ELSE 3 END,
                       length(qualified_name),
                       identity_id
                     LIMIT ?7",
                )
                .map_err(storage_err)?;
            let mapped = stmt
                .query_map(params![workspace_id, &head, &base_snap, &q, &contains, &prefix, capped], map_node_row)
                .map_err(storage_err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(storage_err)?
        } else {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT identity_id, qualified_name, node_type, relative_path, start_byte, end_byte
                     FROM snapshot_nodes
                     WHERE workspace_id=?1 AND snapshot_id=?2
                       AND (?3='' OR lower(qualified_name) LIKE ?4 OR lower(relative_path) LIKE ?4)
                     ORDER BY
                       CASE WHEN lower(qualified_name)=?3 THEN 0
                            WHEN lower(qualified_name) LIKE ?5 THEN 1
                            WHEN node_type='File' THEN 2
                            ELSE 3 END,
                       length(qualified_name),
                       identity_id
                     LIMIT ?6",
                )
                .map_err(storage_err)?;
            let mapped = stmt
                .query_map(params![workspace_id, &head, &q, &contains, &prefix, capped], map_node_row)
                .map_err(storage_err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(storage_err)?
        };

        let items: Vec<Value> = rows.iter().map(NodeRow::to_summary_json).collect();
        Ok(json!({
            "snapshotId": head,
            "query": query,
            "totalReturned": items.len(),
            "items": items,
        }))
    }

    fn fetch_nodes_by_ids(
        &self,
        workspace_id: &str,
        head: &str,
        base: Option<&str>,
        ids: &BTreeSet<String>,
    ) -> Result<HashMap<String, NodeRow>, DomainError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids_json = serde_json::to_string(&ids.iter().collect::<Vec<_>>())
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
        let rows: Vec<NodeRow> = if let Some(base_snap) = base {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT identity_id, qualified_name, node_type, relative_path, start_byte, end_byte
                     FROM snapshot_delta_nodes
                     WHERE workspace_id=?1 AND snapshot_id=?2
                       AND identity_id IN (SELECT value FROM json_each(?4))
                     UNION ALL
                     SELECT n.identity_id, n.qualified_name, n.node_type, n.relative_path, n.start_byte, n.end_byte
                     FROM snapshot_nodes n
                     WHERE n.workspace_id=?1 AND n.snapshot_id=?3
                       AND n.identity_id IN (SELECT value FROM json_each(?4))
                       AND NOT EXISTS (
                         SELECT 1 FROM snapshot_delta_superseded_files sf
                         WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path
                       )",
                )
                .map_err(storage_err)?;
            let mapped = stmt
                .query_map(params![workspace_id, head, base_snap, &ids_json], map_node_row)
                .map_err(storage_err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(storage_err)?
        } else {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT identity_id, qualified_name, node_type, relative_path, start_byte, end_byte
                     FROM snapshot_nodes
                     WHERE workspace_id=?1 AND snapshot_id=?2
                       AND identity_id IN (SELECT value FROM json_each(?3))",
                )
                .map_err(storage_err)?;
            let mapped = stmt
                .query_map(params![workspace_id, head, &ids_json], map_node_row)
                .map_err(storage_err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(storage_err)?
        };
        Ok(rows.into_iter().map(|n| (n.id.clone(), n)).collect())
    }
}

fn map_node_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<NodeRow> {
    Ok(NodeRow {
        id: r.get(0)?,
        label: r.get(1)?,
        kind: r.get(2)?,
        file: r.get(3)?,
        byte_start: r.get(4)?,
        byte_end: r.get(5)?,
    })
}

impl StorageDb {
    fn fetch_file_symbol_ids(
        &self,
        workspace_id: &str,
        head: &str,
        base: Option<&str>,
        relative_path: &str,
        limit: usize,
    ) -> Result<Vec<String>, DomainError> {
        let cap = limit as i64;
        if let Some(base_snap) = base {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT identity_id FROM (
                       SELECT identity_id, start_byte FROM snapshot_delta_nodes
                       WHERE workspace_id=?1 AND snapshot_id=?2 AND relative_path=?4
                       UNION ALL
                       SELECT n.identity_id, n.start_byte FROM snapshot_nodes n
                       WHERE n.workspace_id=?1 AND n.snapshot_id=?3 AND n.relative_path=?4
                         AND NOT EXISTS (
                           SELECT 1 FROM snapshot_delta_superseded_files sf
                           WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path
                         )
                     ) ORDER BY start_byte, identity_id LIMIT ?5",
                )
                .map_err(storage_err)?;
            let mapped = stmt
                .query_map(params![workspace_id, head, base_snap, relative_path, cap], |r| r.get(0))
                .map_err(storage_err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(storage_err)
        } else {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT identity_id FROM snapshot_nodes
                     WHERE workspace_id=?1 AND snapshot_id=?2 AND relative_path=?3
                     ORDER BY start_byte, identity_id LIMIT ?4",
                )
                .map_err(storage_err)?;
            let mapped = stmt
                .query_map(params![workspace_id, head, relative_path, cap], |r| r.get(0))
                .map_err(storage_err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(storage_err)
        }
    }

    fn fetch_incident_edges(
        &self,
        workspace_id: &str,
        head: &str,
        base: Option<&str>,
        frontier: &BTreeSet<String>,
        limit: usize,
    ) -> Result<Vec<EdgeRow>, DomainError> {
        if frontier.is_empty() {
            return Ok(Vec::new());
        }
        let ids_json = serde_json::to_string(&frontier.iter().collect::<Vec<_>>())
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
        let cap = limit as i64;
        let map_edge = |r: &rusqlite::Row<'_>| {
            Ok(EdgeRow {
                id: r.get(0)?,
                relation: r.get(1)?,
                source: r.get(2)?,
                target: r.get(3)?,
            })
        };
        if let Some(base_snap) = base {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT edge_key, relation_type, source_identity, target_identity FROM (
                       SELECT edge_key, relation_type, source_identity, target_identity
                       FROM snapshot_delta_edges
                       WHERE workspace_id=?1 AND snapshot_id=?2
                         AND (source_identity IN (SELECT value FROM json_each(?4))
                              OR target_identity IN (SELECT value FROM json_each(?4)))
                       UNION ALL
                       SELECT e.edge_key, e.relation_type, e.source_identity, e.target_identity
                       FROM snapshot_edges e
                       WHERE e.workspace_id=?1 AND e.snapshot_id=?3
                         AND (e.source_identity IN (SELECT value FROM json_each(?4))
                              OR e.target_identity IN (SELECT value FROM json_each(?4)))
                         AND NOT EXISTS (
                           SELECT 1 FROM snapshot_delta_superseded_edge_nodes se
                           WHERE se.workspace_id=?1 AND se.snapshot_id=?2 AND se.source_identity=e.source_identity
                         )
                     ) ORDER BY edge_key LIMIT ?5",
                )
                .map_err(storage_err)?;
            let mapped = stmt
                .query_map(params![workspace_id, head, base_snap, &ids_json, cap], map_edge)
                .map_err(storage_err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(storage_err)
        } else {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT edge_key, relation_type, source_identity, target_identity
                     FROM snapshot_edges
                     WHERE workspace_id=?1 AND snapshot_id=?2
                       AND (source_identity IN (SELECT value FROM json_each(?3))
                            OR target_identity IN (SELECT value FROM json_each(?3)))
                     ORDER BY edge_key LIMIT ?4",
                )
                .map_err(storage_err)?;
            let mapped = stmt
                .query_map(params![workspace_id, head, &ids_json, cap], map_edge)
                .map_err(storage_err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(storage_err)
        }
    }
}

impl StorageDb {
    /// Returns structured callers, callees, imports, importedBy, tests, references, and file symbols for one node.
    pub fn query_node_relations_json(
        &self,
        workspace_id: &str,
        identity_id: &str,
    ) -> Result<Value, DomainError> {
        let (head, base) = self.resolve_head_and_base(workspace_id)?;
        let mut center_set = BTreeSet::new();
        center_set.insert(identity_id.to_string());
        let center_map = self.fetch_nodes_by_ids(workspace_id, &head, base.as_deref(), &center_set)?;
        let center = center_map.get(identity_id).ok_or_else(|| {
            DomainError::new(ErrorCode::NotFound, format!("symbol '{identity_id}' not found on head snapshot"))
        })?;

        let edges = self.fetch_incident_edges(workspace_id, &head, base.as_deref(), &center_set, 400)?;
        let mut needed_ids = BTreeSet::new();
        for e in &edges {
            needed_ids.insert(e.source.clone());
            needed_ids.insert(e.target.clone());
        }
        let file_symbol_ids = if center.kind == "File" {
            let ids = self.fetch_file_symbol_ids(workspace_id, &head, base.as_deref(), &center.file, MAX_RELATION_ITEMS)?;
            for id in &ids {
                needed_ids.insert(id.clone());
            }
            ids
        } else {
            Vec::new()
        };
        let nodes = self.fetch_nodes_by_ids(workspace_id, &head, base.as_deref(), &needed_ids)?;

        let mut callers = Vec::new();
        let mut callees = Vec::new();
        let mut imports = Vec::new();
        let mut imported_by = Vec::new();
        let mut tests = Vec::new();
        let mut references = Vec::new();
        let mut seen = BTreeSet::new();

        for e in &edges {
            let is_out = e.source == identity_id;
            let other_id = if is_out { &e.target } else { &e.source };
            let Some(other) = nodes.get(other_id) else { continue };
            let dedup_key = (e.relation.as_str(), is_out, other_id.as_str());
            if !seen.insert(dedup_key) {
                continue;
            }
            let summary = other.to_summary_json();
            match (e.relation.as_str(), is_out) {
                ("CALLS", false) if callers.len() < MAX_RELATION_ITEMS => callers.push(summary),
                ("CALLS", true) if callees.len() < MAX_RELATION_ITEMS => callees.push(summary),
                ("IMPORTS", true) if imports.len() < MAX_RELATION_ITEMS => imports.push(summary),
                ("IMPORTS", false) if imported_by.len() < MAX_RELATION_ITEMS => imported_by.push(summary),
                ("TESTS", _) if tests.len() < MAX_RELATION_ITEMS => tests.push(summary),
                ("REFERENCES", _) if references.len() < MAX_RELATION_ITEMS => references.push(summary),
                _ => {}
            }
        }

        let file_symbols: Vec<Value> = file_symbol_ids
            .iter()
            .filter(|id| id.as_str() != identity_id)
            .filter_map(|id| nodes.get(id).map(NodeRow::to_summary_json))
            .collect();

        Ok(json!({
            "snapshotId": head,
            "node": center.to_summary_json(),
            "callers": callers,
            "callees": callees,
            "imports": imports,
            "importedBy": imported_by,
            "tests": tests,
            "references": references,
            "fileSymbols": file_symbols,
        }))
    }
}

impl StorageDb {
    /// Builds a bounded 1–2 hop focused neighborhood subgraph around `center_identity_id`.
    pub fn query_node_neighborhood_json(
        &self,
        workspace_id: &str,
        center_identity_id: &str,
        hops: u8,
    ) -> Result<String, DomainError> {
        let (head, base) = self.resolve_head_and_base(workspace_id)?;
        let max_hops = hops.clamp(1, 2);

        let mut seed = BTreeSet::new();
        seed.insert(center_identity_id.to_string());
        let center_map = self.fetch_nodes_by_ids(workspace_id, &head, base.as_deref(), &seed)?;
        let center = center_map.get(center_identity_id).ok_or_else(|| {
            DomainError::new(
                ErrorCode::NotFound,
                format!("symbol '{center_identity_id}' not found on head snapshot"),
            )
        })?;

        let mut visited: BTreeMap<String, u8> = BTreeMap::new();
        visited.insert(center_identity_id.to_string(), 0);
        let mut frontier: BTreeSet<String> = BTreeSet::new();
        frontier.insert(center_identity_id.to_string());

        let mut truncated = false;
        // When focusing a File node, include declarations inside that file in the initial frontier.
        if center.kind == "File" {
            let file_syms = self.fetch_file_symbol_ids(workspace_id, &head, base.as_deref(), &center.file, 40)?;
            for sym_id in file_syms {
                if visited.len() >= MAX_NEIGHBORHOOD_NODES {
                    truncated = true;
                    break;
                }
                if !visited.contains_key(&sym_id) {
                    visited.insert(sym_id.clone(), 1);
                    frontier.insert(sym_id);
                }
            }
        }

        let mut collected_edges: BTreeMap<String, EdgeRow> = BTreeMap::new();
        for hop in 1..=max_hops {
            if frontier.is_empty() {
                break;
            }
            let edges = self.fetch_incident_edges(
                workspace_id,
                &head,
                base.as_deref(),
                &frontier,
                MAX_NEIGHBORHOOD_EDGES + 1,
            )?;
            let mut next_frontier = BTreeSet::new();
            for e in edges {
                if collected_edges.len() >= MAX_NEIGHBORHOOD_EDGES {
                    truncated = true;
                    break;
                }
                for endpoint in [&e.source, &e.target] {
                    if !visited.contains_key(endpoint) {
                        if visited.len() >= MAX_NEIGHBORHOOD_NODES {
                            truncated = true;
                            continue;
                        }
                        visited.insert(endpoint.clone(), hop);
                        next_frontier.insert(endpoint.clone());
                    }
                }
                if visited.contains_key(&e.source) && visited.contains_key(&e.target) {
                    collected_edges.insert(e.id.clone(), e);
                }
            }
            frontier = next_frontier;
        }

        let visited_ids: BTreeSet<String> = visited.keys().cloned().collect();
        let node_map = self.fetch_nodes_by_ids(workspace_id, &head, base.as_deref(), &visited_ids)?;

        let mut nodes_json = Vec::with_capacity(node_map.len());
        let mut ring_counts = [0usize; 3];
        for (id, hop) in &visited {
            let Some(n) = node_map.get(id) else { continue };
            let h = usize::from((*hop).min(2));
            let idx = ring_counts[h];
            ring_counts[h] += 1;
            let (x, y) = if *hop == 0 {
                (0.0, 0.0)
            } else {
                let angle = (idx as f64) * 2.399_963_229_728_653;
                let radius = (*hop as f64) * 18.0 + (idx as f64).sqrt() * 2.5;
                (angle.cos() * radius, angle.sin() * radius)
            };
            nodes_json.push(json!({
                "id": n.id,
                "label": n.label,
                "kind": n.kind,
                "file": n.file,
                "byteStart": n.byte_start,
                "byteEnd": n.byte_end,
                "x": x,
                "y": y,
                "size": if *hop == 0 { 10.0 } else if n.kind == "File" { 7.0 } else { 5.5 },
                "color": if *hop == 0 { "#fbbf24" } else { n.color() },
            }));
        }

        let edges_json: Vec<Value> = collected_edges
            .values()
            .filter(|e| node_map.contains_key(&e.source) && node_map.contains_key(&e.target))
            .map(|e| {
                let color = match e.relation.as_str() {
                    "IMPORTS" => "#38bdf8",
                    "TESTS" => "#22c55e",
                    _ => "#94a3b8",
                };
                json!({
                    "id": e.id,
                    "source": e.source,
                    "target": e.target,
                    "relation": e.relation,
                    "color": color,
                })
            })
            .collect();

        let payload = json!({
            "source": "real",
            "mode": "neighborhood",
            "focusNodeId": center_identity_id,
            "hops": max_hops,
            "snapshotId": head,
            "truncated": truncated,
            "nodes": nodes_json,
            "edges": edges_json,
        });
        let raw = payload.to_string();
        let mut with_hash = payload;
        with_hash["topologyHash"] = json!(sha256_prefixed(raw.as_bytes()));
        Ok(with_hash.to_string())
    }

    /// Resolves a zero-LSP Go-to-Definition lookup at `(relative_path, byte_offset)` on the head snapshot.
    pub fn find_definition_at_offset_json(
        &self,
        workspace_id: &str,
        relative_path: &str,
        byte_offset: usize,
        source_text: &str,
    ) -> Result<Value, DomainError> {
        let Some(ident) = extract_identifier_at(source_text, byte_offset) else {
            return Ok(json!({
                "status": "unknown",
                "identifier": "",
                "targets": [],
                "reason": "光标处不是合法标识符",
            }));
        };
        let (head, base) = self.resolve_head_and_base(workspace_id)?;
        let file_ids = self.fetch_file_symbol_ids(workspace_id, &head, base.as_deref(), relative_path, 400)?;
        let file_id_set: BTreeSet<String> = file_ids.iter().cloned().collect();
        let file_nodes = self.fetch_nodes_by_ids(workspace_id, &head, base.as_deref(), &file_id_set)?;

        let offset_i64 = byte_offset as i64;
        let file_node = file_nodes.values().find(|n| n.kind == "File");
        let enclosing = file_nodes
            .values()
            .filter(|n| n.kind != "File" && n.byte_start <= offset_i64 && offset_i64 <= n.byte_end)
            .min_by_key(|n| n.byte_end - n.byte_start);

        let mut alias_targets = BTreeSet::new();
        alias_targets.insert(ident.clone());
        for orig in extract_import_aliases(source_text, &ident) {
            alias_targets.insert(orig);
        }

        // Priority 1: outgoing CALLS / REFERENCES / IMPORTS edges from enclosing symbol or file node
        let mut src_set = BTreeSet::new();
        if let Some(enc) = enclosing {
            src_set.insert(enc.id.clone());
        }
        if let Some(f) = file_node {
            src_set.insert(f.id.clone());
        }
        let mut resolved: BTreeMap<String, NodeRow> = BTreeMap::new();
        if !src_set.is_empty() {
            let edges = self.fetch_incident_edges(workspace_id, &head, base.as_deref(), &src_set, 300)?;
            let target_ids: BTreeSet<String> = edges
                .iter()
                .filter(|e| src_set.contains(&e.source) && e.source != e.target)
                .map(|e| e.target.clone())
                .collect();
            let target_nodes = self.fetch_nodes_by_ids(workspace_id, &head, base.as_deref(), &target_ids)?;
            for node in target_nodes.values() {
                if node.kind != "File" && alias_targets.contains(short_symbol_name(&node.label)) {
                    resolved.insert(node.id.clone(), node.clone());
                }
            }
        }

        // Priority 2: declaration inside the same file
        if resolved.is_empty() {
            for node in file_nodes.values() {
                if node.kind != "File" && short_symbol_name(&node.label) == ident {
                    resolved.insert(node.id.clone(), node.clone());
                }
            }
        }

        // Priority 3: exact short-name match across head snapshot
        if resolved.is_empty() {
            let suffix = format!(".{ident}");
            let search = self.search_symbols_head_json(workspace_id, &ident, 20)?;
            if let Some(items) = search["items"].as_array() {
                let mut candidates = Vec::new();
                for item in items {
                    let kind = item["kind"].as_str().unwrap_or("");
                    let label = item["label"].as_str().unwrap_or("");
                    if kind != "File" && (label == ident || label.ends_with(&suffix)) {
                        candidates.push(item.clone());
                    }
                }
                if !candidates.is_empty() {
                    let status = if candidates.len() == 1 { "resolved" } else { "ambiguous" };
                    return Ok(json!({
                        "snapshotId": head,
                        "status": status,
                        "identifier": ident,
                        "targets": candidates,
                        "reason": if status == "resolved" { "按工作区唯一同名符号定位" } else { "存在多个同名符号候选" },
                    }));
                }
            }
        }

        let targets: Vec<Value> = resolved.values().map(NodeRow::to_summary_json).collect();
        let (status, reason) = match targets.len() {
            0 => ("unknown", "未在当前工作区语义快照中找到静态定义（可能为外部依赖或动态绑定）"),
            1 => ("resolved", "已通过本地语义图静态定位"),
            _ => ("ambiguous", "存在多个静态定义候选"),
        };
        Ok(json!({
            "snapshotId": head,
            "status": status,
            "identifier": ident,
            "targets": targets,
            "reason": reason,
        }))
    }
}

fn short_symbol_name(label: &str) -> &str {
    label.rsplit('.').next().unwrap_or(label)
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn extract_identifier_at(text: &str, byte_offset: usize) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut pos = byte_offset.min(bytes.len().saturating_sub(1));
    if !is_ident_byte(bytes[pos]) && pos > 0 && is_ident_byte(bytes[pos - 1]) {
        pos -= 1;
    }
    if !is_ident_byte(bytes[pos]) {
        return None;
    }
    let mut start = pos;
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = pos + 1;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    let token = &text[start..end];
    if token.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(token.to_string())
}

fn extract_import_aliases(text: &str, alias: &str) -> Vec<String> {
    let mut out = Vec::new();
    let needle = format!(" as {alias}");
    for line in text.lines() {
        let trimmed = line.trim();
        if !(trimmed.starts_with("from ") || trimmed.starts_with("import ")) {
            continue;
        }
        if let Some(idx) = trimmed.find(&needle) {
            let after = &trimmed[idx + needle.len()..];
            if after.is_empty() || after.starts_with(',') || after.starts_with(')') || after.starts_with(' ') || after.starts_with('#') {
                let before = trimmed[..idx].trim_end();
                if let Some(orig) = before.rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_').next()
                    && !orig.is_empty()
                {
                    out.push(orig.to_string());
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::python::{PythonIndexOptions, PythonIndexer};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_ws(tag: &str) -> PathBuf {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = crate::test_temp_dir().join(format!("aeditor-gq-{tag}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("pkg")).unwrap();
        fs::create_dir_all(dir.join("tests")).unwrap();
        dir
    }

    #[test]
    fn search_relations_and_neighborhood_work_on_materialized_and_sparse_snapshots() {
        let dir = temp_ws("both");
        let db_path = dir.join("state.sqlite");
        fs::write(dir.join("pkg/__init__.py"), "").unwrap();
        fs::write(dir.join("pkg/math_ops.py"), "def add(a, b):\n    return a + b\n").unwrap();
        fs::write(
            dir.join("pkg/service.py"),
            "from .math_ops import add\n\ndef total(x):\n    return add(x, 1)\n",
        )
        .unwrap();
        fs::write(
            dir.join("tests/test_service.py"),
            "from pkg.service import total\n\ndef test_total():\n    assert total(2) == 3\n",
        )
        .unwrap();

        let opts = PythonIndexOptions {
            workspace_id: "ws-gq".into(),
            lineage: "ws-gq".into(),
            source_root: "auto".into(),
            skip_paths: BTreeSet::new(),
        };
        let mut indexer = PythonIndexer::new().unwrap();
        let indexed = indexer.index_workspace(&dir, &opts).unwrap();
        let mut db = StorageDb::open_read_write(&db_path).unwrap();
        let receipt = db
            .publish_snapshot(&indexed.to_publish_request(Some(1), None, vec![], vec![]))
            .unwrap();

        // 1. Materialized search, relations & neighborhood
        let search = db.search_symbols_head_json("ws-gq", "total", 20).unwrap();
        let total_item = search["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["label"] == "pkg.service.total")
            .expect("total symbol found");
        let total_id = total_item["id"].as_str().unwrap().to_string();

        let rels = db.query_node_relations_json("ws-gq", &total_id).unwrap();
        assert_eq!(rels["callees"].as_array().unwrap().len(), 1);
        assert_eq!(rels["callers"].as_array().unwrap().len(), 1);
        assert_eq!(rels["tests"].as_array().unwrap().len(), 1);

        let nb_raw = db.query_node_neighborhood_json("ws-gq", &total_id, 1).unwrap();
        let nb: Value = serde_json::from_str(&nb_raw).unwrap();
        assert_eq!(nb["focusNodeId"], total_id);
        assert!(nb["nodes"].as_array().unwrap().len() >= 3);
        assert!(nb["edges"].as_array().unwrap().len() >= 2);

        // 2. Sparse delta publish + re-verify search, file lookup, relations & neighborhood
        fs::write(
            dir.join("pkg/service.py"),
            "from .math_ops import add\n\ndef total(x):\n    return add(x, 2)\n\ndef bonus(y):\n    return total(y)\n",
        )
        .unwrap();
        let delta = indexer
            .index_dirty(&dir, &opts, receipt.epoch, &receipt.snapshot_id, &["pkg/service.py"])
            .unwrap()
            .expect("delta produced");
        let sparse_receipt = db.publish_index_delta_sparse(&delta).unwrap();
        indexer.commit_delta(delta);

        let search2 = db.search_symbols_head_json("ws-gq", "bonus", 20).unwrap();
        assert!(search2["items"].as_array().unwrap().iter().any(|v| v["label"] == "pkg.service.bonus"));
        let file_id = db.find_file_node_id("ws-gq", "pkg/service.py").unwrap().expect("file node");
        let file_rels = db.query_node_relations_json("ws-gq", &file_id).unwrap();
        assert_eq!(file_rels["snapshotId"], sparse_receipt.snapshot_id);
        assert!(file_rels["fileSymbols"].as_array().unwrap().len() >= 2);
        let rels2 = db.query_node_relations_json("ws-gq", &total_id).unwrap();
        assert_eq!(rels2["callers"].as_array().unwrap().len(), 2);

        // 3. Zero-LSP Go-to-Definition (including same-file call + import alias)
        let svc_text = fs::read_to_string(dir.join("pkg/service.py")).unwrap();
        let call_offset = svc_text.find("total(y)").expect("call offset");
        let def_res = db
            .find_definition_at_offset_json("ws-gq", "pkg/service.py", call_offset + 1, &svc_text)
            .unwrap();
        assert_eq!(def_res["status"], "resolved");
        assert_eq!(def_res["targets"][0]["label"], "pkg.service.total");

        let add_offset = svc_text.find("add(x, 2)").expect("add call offset");
        let add_def = db
            .find_definition_at_offset_json("ws-gq", "pkg/service.py", add_offset + 1, &svc_text)
            .unwrap();
        assert_eq!(add_def["status"], "resolved");
        assert_eq!(add_def["targets"][0]["label"], "pkg.math_ops.add");

        let _ = fs::remove_dir_all(&dir);
    }
}

//! Serial atomic snapshot publish fence, epoch CAS, and bounded head/source queries.

use crate::python::PreparedIndexDelta;
use crate::storage::{DirtyScope, PublishReceipt, PublishRequest, StorageDb, storage_err};
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::collections::{BTreeSet, HashMap};

const GRAPH_SQL: &str = "
WITH head AS (SELECT snapshot_id FROM workspace_heads WHERE workspace_id=?1),
all_nodes AS MATERIALIZED (SELECT n.* FROM snapshot_nodes n
  WHERE n.workspace_id=?1 AND n.snapshot_id=(SELECT snapshot_id FROM head) ORDER BY identity_id LIMIT 501),
nodes AS MATERIALIZED (SELECT n.*, row_number() OVER (ORDER BY identity_id)-1 AS pos
  FROM all_nodes n ORDER BY identity_id LIMIT 500),
all_edges AS (SELECT e.* FROM snapshot_edges e
  WHERE e.workspace_id=?1 AND e.snapshot_id=(SELECT snapshot_id FROM head)
  AND e.source_identity IN (SELECT identity_id FROM nodes)
  AND e.target_identity IN (SELECT identity_id FROM nodes) ORDER BY edge_key LIMIT 1501),
edges AS (SELECT * FROM all_edges LIMIT 1500)
SELECT json_object('source','real','snapshotId',snapshot_id,
  'truncated',CASE WHEN (SELECT count(*) FROM all_nodes)>500 OR (SELECT count(*) FROM all_edges)>1500
    THEN json('true') ELSE json('false') END,
  'nodes',json((SELECT json_group_array(json_object('id',identity_id,'label',qualified_name,
    'kind',node_type,'file',relative_path,'byteStart',start_byte,'byteEnd',end_byte,
    'x',pos%6,'y',pos/6,'size',7,'color',CASE node_type WHEN 'File' THEN '#60a5fa'
    WHEN 'Test' THEN '#a78bfa' ELSE '#34d399' END)) FROM nodes)),
  'edges',json((SELECT json_group_array(json_object('id',edge_key,'source',source_identity,
    'target',target_identity,'relation',relation_type,'color','#64748b')) FROM edges))) FROM head
";

const SOURCE_SQL: &str = "
SELECT json_object('relativePath',n.relative_path,'snapshotId',n.snapshot_id,
  'identityId',n.identity_id,'fileHash',n.file_hash,'fileVersionId',n.file_version_id,
  'byteStart',n.start_byte,'byteEnd',n.end_byte,'text',CAST(b.source_bytes AS TEXT))
FROM snapshot_nodes n JOIN snapshot_sources s USING(workspace_id,snapshot_id,relative_path)
JOIN source_blobs b ON b.content_hash=s.content_hash
WHERE n.workspace_id=?1 AND n.snapshot_id=?2 AND n.identity_id=?3
  AND length(b.source_bytes)<=1048576
";

impl StorageDb {
    /// Atomically publishes a snapshot inside a single `BEGIN IMMEDIATE` write transaction
    /// enforcing epoch, head CAS, file hash/generation, and graph member consistency fences.
    pub fn publish_snapshot(&mut self, req: &PublishRequest) -> Result<PublishReceipt, DomainError> {
        self.publish(req, None)
    }

    pub fn publish_index_delta(&mut self, delta: &PreparedIndexDelta) -> Result<PublishReceipt, DomainError> {
        if !delta.syntax_errors().is_empty() {
            return Err(DomainError::new(ErrorCode::InvalidArgument, "Python syntax errors block snapshot publication"));
        }
        let parent_is_sparse = delta
            .request
            .expected_head
            .as_deref()
            .and_then(|p| self.snapshot_base(&delta.request.workspace_id, p).ok().flatten())
            .is_some();
        let total_files = delta.reused_files + delta.parsed_files;
        if parent_is_sparse || total_files > crate::storage::delta::SPARSE_FILE_THRESHOLD {
            return self.publish_index_delta_sparse(delta);
        }
        // Small workspaces (<= 64 files, e.g. Phase 0 C-bridge fixtures) stay materialized.
        let previous: i64 = self.conn.pragma_query_value(None, "cache_size", |row| row.get(0)).map_err(storage_err)?;
        self.conn.pragma_update(None, "cache_size", -98_304).map_err(storage_err)?;
        let published = self.publish(&delta.request, Some(&delta.affected_paths));
        let _ = self.conn.pragma_update(None, "cache_size", previous);
        published
    }

    fn publish(&mut self, req: &PublishRequest, affected_paths: Option<&BTreeSet<String>>) -> Result<PublishReceipt, DomainError> {
        if req.workspace_id.is_empty() || req.snapshot_id.is_empty() || req.source_manifest_hash.is_empty() {
            return Err(DomainError::new(ErrorCode::InvalidArgument, "missing workspace/snapshot/manifest ID"));
        }

        // Pre-validate captured files & graph member consistency before taking the write lock.
        let mut file_meta: HashMap<&str, (&str, &str, usize)> = HashMap::with_capacity(req.files.len());
        for f in &req.files {
            if sha256_prefixed(&f.bytes) != f.content_hash {
                return Err(DomainError::new(
                    ErrorCode::InvalidArgument,
                    format!("PUBLISH_SOURCE_MISMATCH: byte hash mismatch for '{}'", f.relative_path),
                ));
            }
            if file_meta
                .insert(f.relative_path.as_str(), (f.file_version_id.as_str(), f.content_hash.as_str(), f.bytes.len()))
                .is_some()
            {
                return Err(DomainError::new(
                    ErrorCode::InvalidArgument,
                    format!("PUBLISH_MEMBER_INCONSISTENT: duplicate file '{}'", f.relative_path),
                ));
            }
        }
        let mut node_versions: HashMap<&str, &str> = HashMap::with_capacity(req.nodes.len());
        for n in &req.nodes {
            let Some(&(fv, fh, len)) = file_meta.get(n.relative_path.as_str()) else {
                return Err(DomainError::new(
                    ErrorCode::InvalidArgument,
                    format!("PUBLISH_MEMBER_INCONSISTENT: node '{}' references uncaptured file '{}'", n.identity_id, n.relative_path),
                ));
            };
            if n.file_version_id != fv || n.file_hash != fh || n.start_byte > n.end_byte || n.end_byte > len {
                return Err(DomainError::new(
                    ErrorCode::InvalidArgument,
                    format!("PUBLISH_MEMBER_INCONSISTENT: node '{}' span/version out of bounds", n.identity_id),
                ));
            }
            if node_versions.insert(n.identity_id.as_str(), n.version_id.as_str()).is_some() {
                return Err(DomainError::new(
                    ErrorCode::Conflict,
                    format!("PUBLISH_IDENTITY_COLLISION: duplicate identity '{}'", n.identity_id),
                ));
            }
        }
        // Delta endpoints and evidence may refer to immutable parent members.
        // Their version bindings are checked by the destination tables' foreign keys.
        for e in req.edges.iter().filter(|_| affected_paths.is_none()) {
            let src_ok = node_versions.get(e.source_identity.as_str()).copied() == Some(e.source_version.as_str());
            let dst_ok = node_versions.get(e.target_identity.as_str()).copied() == Some(e.target_version.as_str());
            if !src_ok || !dst_ok {
                return Err(DomainError::new(
                    ErrorCode::InvalidArgument,
                    format!("PUBLISH_MEMBER_INCONSISTENT: edge '{}' has dangling or mismatched endpoint", e.edge_key),
                ));
            }
            for ev in &e.evidence {
                let Some(&(fv, fh, len)) = file_meta.get(ev.relative_path.as_str()) else {
                    return Err(DomainError::new(
                        ErrorCode::InvalidArgument,
                        format!("PUBLISH_MEMBER_INCONSISTENT: evidence references uncaptured file '{}'", ev.relative_path),
                    ));
                };
                if ev.file_version_id != fv || ev.file_hash != fh || ev.start_byte > ev.end_byte || ev.end_byte > len {
                    return Err(DomainError::new(
                        ErrorCode::InvalidArgument,
                        format!("PUBLISH_MEMBER_INCONSISTENT: evidence span out of bounds in '{}'", ev.relative_path),
                    ));
                }
            }
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_err)?;

        tx.execute(
            "INSERT OR IGNORE INTO workspaces(workspace_id, epoch, last_event_seq) VALUES (?1, 1, 0)",
            params![&req.workspace_id],
        )
        .map_err(storage_err)?;

        let (cur_epoch, cur_event_seq): (i64, i64) = tx
            .query_row(
                "SELECT epoch, last_event_seq FROM workspaces WHERE workspace_id=?1",
                params![&req.workspace_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(storage_err)?;
        if let Some(exp_epoch) = req.expected_epoch
            && exp_epoch != cur_epoch
        {
            return Err(DomainError::new(
                ErrorCode::Conflict,
                format!("PUBLISH_STALE_EPOCH: expected {exp_epoch}, current {cur_epoch}"),
            ));
        }

        let cur_head: Option<String> = tx
            .query_row(
                "SELECT snapshot_id FROM workspace_heads WHERE workspace_id=?1",
                params![&req.workspace_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage_err)?;
        if cur_head != req.expected_head {
            return Err(DomainError::new(
                ErrorCode::Conflict,
                format!("PUBLISH_STALE_HEAD: expected {:?}, current {:?}", req.expected_head, cur_head),
            ));
        }

        let delta_parent = match affected_paths {
            Some(_) => Some(cur_head.as_deref().ok_or_else(|| {
                DomainError::new(ErrorCode::Conflict, "Delta publish requires a parent snapshot")
            })?),
            None => None,
        };

        // Check whether target snapshot already exists (content-addressed immutable revert).
        let existing: Option<(i64, String)> = tx
            .query_row(
                "SELECT snapshot_seq, source_manifest_hash FROM graph_snapshots WHERE workspace_id=?1 AND snapshot_id=?2",
                params![&req.workspace_id, &req.snapshot_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(storage_err)?;

        let (snapshot_seq, reused_existing_snapshot) = if let Some((seq, existing_manifest)) = existing {
            if existing_manifest != req.source_manifest_hash {
                return Err(DomainError::new(
                    ErrorCode::Conflict,
                    "PUBLISH_IDENTITY_COLLISION: existing snapshot_id has different manifest hash",
                ));
            }
            (seq, true)
        } else {
            let changed_files = serde_json::json!(req.files.iter().map(|f| &f.relative_path).collect::<Vec<_>>()).to_string();
            // A delta needs generation metadata only for the files it replaces.
            let mut prev_gens: HashMap<String, (i64, String)> = HashMap::new();
            if let Some(prev_head) = cur_head.as_deref() {
                let mut stmt = tx
                    .prepare("SELECT relative_path, generation, content_hash FROM snapshot_files
                        WHERE workspace_id=?1 AND snapshot_id=?2
                        AND (?3 IS NULL OR relative_path IN (SELECT value FROM json_each(?3)))")
                    .map_err(storage_err)?;
                let rows = stmt
                    .query_map(params![&req.workspace_id, prev_head, delta_parent.map(|_| changed_files.as_str())], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
                    })
                    .map_err(storage_err)?;
                for row in rows {
                    let (p, g, h) = row.map_err(storage_err)?;
                    prev_gens.insert(p, (g, h));
                }
            }

            let next_seq: i64 = tx
                .query_row(
                    "SELECT coalesce(max(snapshot_seq), 0) + 1 FROM graph_snapshots WHERE workspace_id=?1",
                    params![&req.workspace_id],
                    |r| r.get(0),
                )
                .map_err(storage_err)?;
            tx.execute(
                "INSERT INTO graph_snapshots(workspace_id, snapshot_id, snapshot_seq, parent_snapshot_id, source_manifest_hash)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![&req.workspace_id, &req.snapshot_id, next_seq, cur_head.as_deref(), &req.source_manifest_hash],
            )
            .map_err(storage_err)?;

            if let Some(parent) = delta_parent {
                tx.execute(
                    "INSERT INTO snapshot_files
                     SELECT workspace_id, ?2, relative_path, file_version_id, content_hash, generation
                     FROM snapshot_files WHERE workspace_id=?1 AND snapshot_id=?3
                     AND relative_path NOT IN (SELECT value FROM json_each(?4))",
                    params![&req.workspace_id, &req.snapshot_id, parent, &changed_files],
                ).map_err(storage_err)?;
            }
            let mut ins_blob = tx
                .prepare("INSERT OR IGNORE INTO source_blobs(content_hash, source_bytes) VALUES (?1, ?2)")
                .map_err(storage_err)?;
            let mut ins_file = tx
                .prepare(
                    "INSERT INTO snapshot_files(workspace_id, snapshot_id, relative_path, file_version_id, content_hash, generation)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .map_err(storage_err)?;
            for f in &req.files {
                let generation = match (f.generation, prev_gens.get(&f.relative_path)) {
                    (Some(explicit), Some((prev_g, _))) if explicit < *prev_g => {
                        return Err(DomainError::new(
                            ErrorCode::Conflict,
                            format!("PUBLISH_STALE_GENERATION: '{}' generation {explicit} < {prev_g}", f.relative_path),
                        ));
                    }
                    (Some(explicit), _) => explicit,
                    (None, Some((prev_g, prev_h))) => prev_g + i64::from(prev_h != &f.content_hash),
                    (None, None) => 1,
                };
                ins_blob.execute(params![&f.content_hash, &f.bytes]).map_err(storage_err)?;
                ins_file
                    .execute(params![&req.workspace_id, &req.snapshot_id, &f.relative_path, &f.file_version_id, &f.content_hash, generation])
                    .map_err(storage_err)?;
            }
            drop(ins_blob);
            drop(ins_file);

            tx.execute(
                "INSERT INTO snapshot_sources(workspace_id, snapshot_id, relative_path, file_version_id, content_hash)
                 SELECT workspace_id, snapshot_id, relative_path, file_version_id, content_hash FROM snapshot_files
                 WHERE workspace_id=?1 AND snapshot_id=?2",
                params![&req.workspace_id, &req.snapshot_id],
            )
            .map_err(storage_err)?;

            if let Some(parent) = delta_parent {
                tx.execute(
                    "INSERT INTO snapshot_nodes
                     SELECT workspace_id, ?2, identity_id, version_id, node_type, qualified_name, roles_json,
                            signature_hash, declaration_hash, relative_path, file_version_id, file_hash, start_byte, end_byte
                     FROM snapshot_nodes WHERE workspace_id=?1 AND snapshot_id=?3
                     AND relative_path NOT IN (SELECT value FROM json_each(?4))",
                    params![&req.workspace_id, &req.snapshot_id, parent, &changed_files],
                ).map_err(storage_err)?;
            }
            let mut ins_node = tx
                .prepare(
                    "INSERT INTO snapshot_nodes(workspace_id, snapshot_id, identity_id, version_id, node_type, qualified_name,
                      roles_json, signature_hash, declaration_hash, relative_path, file_version_id, file_hash, start_byte, end_byte)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                )
                .map_err(storage_err)?;
            for n in &req.nodes {
                let roles_json = serde_json::to_string(&n.roles).unwrap_or_else(|_| "[]".to_string());
                ins_node
                    .execute(params![
                        &req.workspace_id, &req.snapshot_id, &n.identity_id, &n.version_id, &n.node_type,
                        &n.qualified_name, &roles_json, &n.signature_hash, &n.declaration_hash,
                        &n.relative_path, &n.file_version_id, &n.file_hash, n.start_byte as i64, n.end_byte as i64,
                    ])
                    .map_err(storage_err)?;
            }
            drop(ins_node);

            if let (Some(parent), Some(paths)) = (delta_parent, affected_paths) {
                let affected = serde_json::json!(paths).to_string();
                tx.execute(
                    "INSERT INTO snapshot_edges
                     SELECT workspace_id, ?2, edge_key, edge_version_id, relation_type,
                            source_identity, source_version, target_identity, target_version, assertion
                     FROM snapshot_edges WHERE workspace_id=?1 AND snapshot_id=?3
                     AND source_identity NOT IN (
                       SELECT identity_id FROM snapshot_nodes WHERE workspace_id=?1 AND snapshot_id=?3
                       AND relative_path IN (SELECT value FROM json_each(?4))
                     )",
                    params![&req.workspace_id, &req.snapshot_id, parent, &affected],
                ).map_err(storage_err)?;
                tx.execute(
                    "INSERT INTO snapshot_edge_evidence
                     SELECT p.workspace_id, ?2, p.edge_key, p.relative_path, p.file_version_id, p.file_hash, p.start_byte, p.end_byte
                     FROM snapshot_edge_evidence p JOIN snapshot_edges e
                       ON e.workspace_id=p.workspace_id AND e.snapshot_id=?2 AND e.edge_key=p.edge_key
                     WHERE p.workspace_id=?1 AND p.snapshot_id=?3",
                    params![&req.workspace_id, &req.snapshot_id, parent],
                ).map_err(storage_err)?;
            }
            let mut ins_edge = tx
                .prepare(
                    "INSERT INTO snapshot_edges(workspace_id, snapshot_id, edge_key, edge_version_id, relation_type,
                      source_identity, source_version, target_identity, target_version, assertion)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                )
                .map_err(storage_err)?;
            let mut ins_ev = tx
                .prepare(
                    "INSERT OR IGNORE INTO snapshot_edge_evidence(workspace_id, snapshot_id, edge_key, relative_path,
                      file_version_id, file_hash, start_byte, end_byte)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )
                .map_err(storage_err)?;
            for e in &req.edges {
                ins_edge
                    .execute(params![
                        &req.workspace_id, &req.snapshot_id, &e.edge_key, &e.edge_version_id, &e.relation_type,
                        &e.source_identity, &e.source_version, &e.target_identity, &e.target_version, &e.assertion,
                    ])
                    .map_err(storage_err)?;
                for ev in &e.evidence {
                    ins_ev
                        .execute(params![
                            &req.workspace_id, &req.snapshot_id, &e.edge_key, &ev.relative_path,
                            &ev.file_version_id, &ev.file_hash, ev.start_byte as i64, ev.end_byte as i64,
                        ])
                        .map_err(storage_err)?;
                }
            }
            drop(ins_edge);
            drop(ins_ev);
            (next_seq, false)
        };

        for path in &req.clear_dirty_paths {
            tx.execute(
                "DELETE FROM workspace_dirty_scopes WHERE workspace_id=?1 AND relative_path=?2",
                params![&req.workspace_id, path],
            )
            .map_err(storage_err)?;
        }
        for scope in &req.dirty_scopes {
            tx.execute(
                "INSERT INTO workspace_dirty_scopes(workspace_id, relative_path, reason, hop_depth, generation)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(workspace_id, relative_path) DO UPDATE SET
                   reason=excluded.reason, hop_depth=excluded.hop_depth, generation=excluded.generation",
                params![&req.workspace_id, &scope.relative_path, &scope.reason, scope.hop_depth, scope.generation],
            )
            .map_err(storage_err)?;
        }
        let dirty_scope_count: i64 = tx
            .query_row(
                "SELECT count(*) FROM workspace_dirty_scopes WHERE workspace_id=?1",
                params![&req.workspace_id],
                |r| r.get(0),
            )
            .map_err(storage_err)?;

        let next_event_seq = cur_event_seq + 1;
        let payload = serde_json::json!({
            "schema_version": 1,
            "workspace_id": req.workspace_id,
            "snapshot_id": req.snapshot_id,
            "parent_snapshot_id": cur_head,
        })
        .to_string();
        tx.execute(
            "INSERT INTO workspace_events(workspace_id, event_seq, snapshot_id, event_type, payload_json)
             VALUES (?1, ?2, ?3, 'graph.snapshot.updated', ?4)",
            params![&req.workspace_id, next_event_seq, &req.snapshot_id, &payload],
        )
        .map_err(storage_err)?;
        tx.execute(
            "UPDATE workspaces SET last_event_seq=?1 WHERE workspace_id=?2",
            params![next_event_seq, &req.workspace_id],
        )
        .map_err(storage_err)?;
        tx.execute(
            "INSERT INTO workspace_heads(workspace_id, snapshot_id) VALUES (?1, ?2)
             ON CONFLICT(workspace_id) DO UPDATE SET snapshot_id=excluded.snapshot_id",
            params![&req.workspace_id, &req.snapshot_id],
        )
        .map_err(storage_err)?;

        tx.commit().map_err(storage_err)?;
        Ok(PublishReceipt {
            workspace_id: req.workspace_id.clone(),
            snapshot_id: req.snapshot_id.clone(),
            snapshot_seq,
            event_seq: next_event_seq,
            epoch: cur_epoch,
            reused_existing_snapshot,
            dirty_scope_count: dirty_scope_count as usize,
        })
    }

    /// CAS-advances workspace epoch (e.g. on branch switch) to fence stale indexing jobs.
    pub fn advance_epoch(&mut self, workspace_id: &str, expected_epoch: i64) -> Result<i64, DomainError> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage_err)?;
        let changed = tx
            .execute(
                "UPDATE workspaces SET epoch = epoch + 1 WHERE workspace_id=?1 AND epoch=?2",
                params![workspace_id, expected_epoch],
            )
            .map_err(storage_err)?;
        if changed != 1 {
            return Err(DomainError::new(ErrorCode::Conflict, "PUBLISH_STALE_EPOCH"));
        }
        let next: i64 = tx
            .query_row("SELECT epoch FROM workspaces WHERE workspace_id=?1", params![workspace_id], |r| r.get(0))
            .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;
        Ok(next)
    }

    pub fn workspace_head_and_epoch(&self, workspace_id: &str) -> Result<(Option<String>, i64), DomainError> {
        let head: Option<String> = self
            .conn
            .query_row("SELECT snapshot_id FROM workspace_heads WHERE workspace_id=?1", params![workspace_id], |r| r.get(0))
            .optional()
            .map_err(storage_err)?;
        let epoch: i64 = self
            .conn
            .query_row("SELECT epoch FROM workspaces WHERE workspace_id=?1", params![workspace_id], |r| r.get(0))
            .optional()
            .map_err(storage_err)?
            .unwrap_or(1);
        Ok((head, epoch))
    }

    pub fn query_dirty_scopes(&self, workspace_id: &str) -> Result<Vec<DirtyScope>, DomainError> {
        let mut stmt = self
            .conn
            .prepare("SELECT relative_path, reason, hop_depth, generation FROM workspace_dirty_scopes WHERE workspace_id=?1 ORDER BY relative_path")
            .map_err(storage_err)?;
        let rows = stmt
            .query_map(params![workspace_id], |r| {
                Ok(DirtyScope {
                    relative_path: r.get(0)?,
                    reason: r.get(1)?,
                    hop_depth: r.get(2)?,
                    generation: r.get(3)?,
                })
            })
            .map_err(storage_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(storage_err)?);
        }
        Ok(out)
    }

    /// Queries the current head subgraph JSON (capped at 500 nodes / 1,500 edges, 0 dangling edges).
    pub fn query_head_graph_json(&self, workspace_id: &str) -> Result<String, DomainError> {
        let head: Option<String> = self
            .conn
            .query_row("SELECT snapshot_id FROM workspace_heads WHERE workspace_id=?1", params![workspace_id], |r| r.get(0))
            .optional()
            .map_err(storage_err)?;
        if let Some(h) = head
            && let Some(base) = self.snapshot_base(workspace_id, &h)?
        {
            return self.query_delta_graph_json(workspace_id, &h, &base);
        }
        self.conn
            .query_row(GRAPH_SQL, params![workspace_id], |r| r.get(0))
            .optional()
            .map_err(storage_err)?
            .ok_or_else(|| DomainError::new(ErrorCode::SnapshotExpired, "No published snapshot head in workspace"))
    }

    /// Queries captured snapshot source JSON pinned to `(workspace_id, snapshot_id, identity_id)`.
    pub fn query_snapshot_source_json(
        &self,
        workspace_id: &str,
        snapshot_id: &str,
        identity_id: &str,
    ) -> Result<String, DomainError> {
        if let Some(base) = self.snapshot_base(workspace_id, snapshot_id)? {
            return self.query_delta_source_json(workspace_id, snapshot_id, &base, identity_id);
        }
        self.conn
            .query_row(SOURCE_SQL, params![workspace_id, snapshot_id, identity_id], |r| r.get(0))
            .optional()
            .map_err(storage_err)?
            .ok_or_else(|| DomainError::new(ErrorCode::SnapshotExpired, "Snapshot or node is unavailable"))
    }

    pub fn snapshot_has_multilingual_sources(
        &self,
        workspace_id: &str,
        snapshot_id: &str,
    ) -> Result<bool, DomainError> {
        let base = self.snapshot_base(workspace_id, snapshot_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT relative_path FROM snapshot_delta_files WHERE workspace_id=?1 AND snapshot_id=?2
             UNION ALL
             SELECT f.relative_path FROM snapshot_files f WHERE f.workspace_id=?1 AND f.snapshot_id=?3
             AND NOT EXISTS (
                 SELECT 1 FROM snapshot_delta_superseded_files s
                 WHERE s.workspace_id=?1 AND s.snapshot_id=?2 AND s.relative_path=f.relative_path
             )",
        ).map_err(storage_err)?;
        let mut rows = stmt.query(params![workspace_id, snapshot_id, base.as_deref().unwrap_or(snapshot_id)])
            .map_err(storage_err)?;
        while let Some(row) = rows.next().map_err(storage_err)? {
            let path: String = row.get(0).map_err(storage_err)?;
            if crate::fs::is_multilingual_source(&path) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

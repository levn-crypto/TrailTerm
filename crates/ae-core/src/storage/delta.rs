//! Single-base cumulative sparse delta publish, auto-compaction, and unified read helpers (`ADR-0001`).

use crate::python::PreparedIndexDelta;
use crate::storage::{PublishReceipt, StorageDb, storage_err};
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use std::collections::{BTreeSet, HashMap};

/// Workspaces larger than this file threshold automatically publish sparse deltas.
pub const SPARSE_FILE_THRESHOLD: usize = 64;
/// Maximum delta depth before automatically materializing a fresh checkpoint.
pub const MAX_DELTA_DEPTH: i64 = 32;
/// Maximum cumulative superseded files before automatically materializing a fresh checkpoint.
pub const MAX_SUPERSEDED_FILES: usize = 128;

const GRAPH_DELTA_SQL: &str = "
WITH eff_nodes AS (
  SELECT * FROM (
    SELECT identity_id, version_id, node_type, qualified_name, relative_path, start_byte, end_byte
    FROM snapshot_nodes n
    WHERE n.workspace_id=?1 AND n.snapshot_id=?3
      AND NOT EXISTS (
        SELECT 1 FROM snapshot_delta_superseded_files sf
        WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path
      )
    ORDER BY identity_id LIMIT 501
  )
  UNION ALL
  SELECT * FROM (
    SELECT identity_id, version_id, node_type, qualified_name, relative_path, start_byte, end_byte
    FROM snapshot_delta_nodes
    WHERE workspace_id=?1 AND snapshot_id=?2
    ORDER BY identity_id LIMIT 501
  )
),
all_nodes AS (
  SELECT n.*, row_number() OVER (ORDER BY identity_id)-1 AS pos
  FROM eff_nodes n ORDER BY identity_id LIMIT 501
),
nodes AS (SELECT * FROM all_nodes LIMIT 500),
all_edges AS (
  SELECT edge_key, relation_type, source_identity, target_identity FROM (
    SELECT edge_key, relation_type, source_identity, target_identity
    FROM snapshot_edges e
    WHERE e.workspace_id=?1 AND e.snapshot_id=?3
      AND e.source_identity IN (SELECT identity_id FROM nodes)
      AND e.target_identity IN (SELECT identity_id FROM nodes)
      AND NOT EXISTS (
        SELECT 1 FROM snapshot_delta_superseded_edge_nodes se
        WHERE se.workspace_id=?1 AND se.snapshot_id=?2 AND se.source_identity=e.source_identity
      )
    UNION ALL
    SELECT edge_key, relation_type, source_identity, target_identity
    FROM snapshot_delta_edges
    WHERE workspace_id=?1 AND snapshot_id=?2
      AND source_identity IN (SELECT identity_id FROM nodes)
      AND target_identity IN (SELECT identity_id FROM nodes)
  ) ORDER BY edge_key LIMIT 1501
),
edges AS (SELECT * FROM all_edges LIMIT 1500)
SELECT json_object('source','real','snapshotId',?2,
  'truncated',CASE WHEN (SELECT count(*) FROM all_nodes)>500 OR (SELECT count(*) FROM all_edges)>1500
    THEN json('true') ELSE json('false') END,
  'nodes',json((SELECT json_group_array(json_object('id',identity_id,'label',qualified_name,
    'kind',node_type,'file',relative_path,'byteStart',start_byte,'byteEnd',end_byte,
    'x',pos%6,'y',pos/6,'size',7,'color',CASE node_type WHEN 'File' THEN '#60a5fa'
    WHEN 'Test' THEN '#a78bfa' ELSE '#34d399' END)) FROM nodes)),
  'edges',json((SELECT json_group_array(json_object('id',edge_key,'source',source_identity,
    'target',target_identity,'relation',relation_type,'color','#64748b')) FROM edges)))
";

const SOURCE_DELTA_NODE_SQL: &str = "
SELECT json_object('relativePath',n.relative_path,'snapshotId',n.snapshot_id,
  'identityId',n.identity_id,'fileHash',n.file_hash,'fileVersionId',n.file_version_id,
  'byteStart',n.start_byte,'byteEnd',n.end_byte,'text',CAST(b.source_bytes AS TEXT))
FROM snapshot_delta_nodes n
JOIN snapshot_delta_files f USING(workspace_id,snapshot_id,relative_path)
JOIN source_blobs b ON b.content_hash=f.content_hash
WHERE n.workspace_id=?1 AND n.snapshot_id=?2 AND n.identity_id=?3
  AND length(b.source_bytes)<=1048576
";

const SOURCE_BASE_NODE_SQL: &str = "
SELECT json_object('relativePath',n.relative_path,'snapshotId',?2,
  'identityId',n.identity_id,'fileHash',n.file_hash,'fileVersionId',n.file_version_id,
  'byteStart',n.start_byte,'byteEnd',n.end_byte,'text',CAST(b.source_bytes AS TEXT))
FROM snapshot_nodes n
JOIN snapshot_sources s USING(workspace_id,snapshot_id,relative_path)
JOIN source_blobs b ON b.content_hash=s.content_hash
WHERE n.workspace_id=?1 AND n.snapshot_id=?3 AND n.identity_id=?4
  AND NOT EXISTS (
    SELECT 1 FROM snapshot_delta_superseded_files sf
    WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path
  )
  AND length(b.source_bytes)<=1048576
";

impl StorageDb {
    /// Returns `Some(base_snapshot_id)` if `snapshot_id` is stored as a sparse delta snapshot.
    /// Safely returns `Ok(None)` on legacy `0001..0006` read-only DBs without `snapshot_deltas`.
    pub(crate) fn snapshot_base(
        &self,
        workspace_id: &str,
        snapshot_id: &str,
    ) -> Result<Option<String>, DomainError> {
        let has_table: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='snapshot_deltas')",
                [],
                |r| r.get(0),
            )
            .map_err(storage_err)?;
        if !has_table {
            return Ok(None);
        }
        self.conn
            .query_row(
                "SELECT base_snapshot_id FROM snapshot_deltas WHERE workspace_id=?1 AND snapshot_id=?2",
                params![workspace_id, snapshot_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage_err)
    }

    pub(crate) fn query_delta_graph_json(
        &self,
        workspace_id: &str,
        snapshot_id: &str,
        base_snapshot_id: &str,
    ) -> Result<String, DomainError> {
        self.conn
            .query_row(GRAPH_DELTA_SQL, params![workspace_id, snapshot_id, base_snapshot_id], |r| r.get(0))
            .optional()
            .map_err(storage_err)?
            .ok_or_else(|| DomainError::new(ErrorCode::SnapshotExpired, "No published snapshot head in workspace"))
    }

    pub(crate) fn query_delta_source_json(
        &self,
        workspace_id: &str,
        snapshot_id: &str,
        base_snapshot_id: &str,
        identity_id: &str,
    ) -> Result<String, DomainError> {
        if let Some(hit) = self
            .conn
            .query_row(SOURCE_DELTA_NODE_SQL, params![workspace_id, snapshot_id, identity_id], |r| r.get(0))
            .optional()
            .map_err(storage_err)?
        {
            return Ok(hit);
        }
        self.conn
            .query_row(
                SOURCE_BASE_NODE_SQL,
                params![workspace_id, snapshot_id, base_snapshot_id, identity_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage_err)?
            .ok_or_else(|| DomainError::new(ErrorCode::SnapshotExpired, "Snapshot or node is unavailable"))
    }
}

impl StorageDb {
    /// Atomically publishes a `PreparedIndexDelta` as a single-base cumulative sparse delta
    /// (ADR-0001), automatically compacting to a materialized checkpoint when delta depth
    /// exceeds [`MAX_DELTA_DEPTH`] or cumulative superseded files exceed [`MAX_SUPERSEDED_FILES`].
    pub fn publish_index_delta_sparse(
        &mut self,
        delta: &PreparedIndexDelta,
    ) -> Result<PublishReceipt, DomainError> {
        if !delta.syntax_errors().is_empty() {
            return Err(DomainError::new(
                ErrorCode::InvalidArgument,
                "Python syntax errors block snapshot publication",
            ));
        }
        let req = &delta.request;
        if req.workspace_id.is_empty() || req.snapshot_id.is_empty() || req.source_manifest_hash.is_empty() {
            return Err(DomainError::new(ErrorCode::InvalidArgument, "missing workspace/snapshot/manifest ID"));
        }
        validate_delta_inputs(req)?;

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
        let parent_head = cur_head
            .as_deref()
            .ok_or_else(|| DomainError::new(ErrorCode::Conflict, "Delta publish requires a parent snapshot"))?;

        // Immutable content-addressed revert reuse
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
            let parent_delta: Option<(String, i64)> = tx
                .query_row(
                    "SELECT base_snapshot_id, delta_depth FROM snapshot_deltas WHERE workspace_id=?1 AND snapshot_id=?2",
                    params![&req.workspace_id, parent_head],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(storage_err)?;
            let (base_snap, next_depth, prev_superseded) = match &parent_delta {
                Some((b, d)) => {
                    let cnt: i64 = tx
                        .query_row(
                            "SELECT count(*) FROM snapshot_delta_superseded_files WHERE workspace_id=?1 AND snapshot_id=?2",
                            params![&req.workspace_id, parent_head],
                            |r| r.get(0),
                        )
                        .map_err(storage_err)?;
                    (b.as_str(), d + 1, cnt as usize)
                }
                None => (parent_head, 1, 0usize),
            };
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
                params![&req.workspace_id, &req.snapshot_id, next_seq, parent_head, &req.source_manifest_hash],
            )
            .map_err(storage_err)?;

            let compact = next_depth > MAX_DELTA_DEPTH
                || prev_superseded + req.files.len() > MAX_SUPERSEDED_FILES;
            if compact {
                write_compacted_checkpoint(
                    &tx,
                    req,
                    parent_head,
                    base_snap,
                    parent_delta.is_some(),
                    &delta.affected_paths,
                )?;
            } else {
                write_sparse_delta_rows(
                    &tx,
                    req,
                    parent_head,
                    base_snap,
                    parent_delta.is_some(),
                    next_depth,
                    &delta.affected_paths,
                )?;
            }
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

        let dirty_scope_count: i64 = tx
            .query_row(
                "SELECT count(*) FROM workspace_dirty_scopes WHERE workspace_id=?1",
                params![&req.workspace_id],
                |r| r.get(0),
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
}

fn validate_delta_inputs(req: &crate::storage::PublishRequest) -> Result<(), DomainError> {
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
    let mut seen_nodes: HashMap<&str, &str> = HashMap::with_capacity(req.nodes.len());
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
        if seen_nodes.insert(n.identity_id.as_str(), n.version_id.as_str()).is_some() {
            return Err(DomainError::new(
                ErrorCode::Conflict,
                format!("PUBLISH_IDENTITY_COLLISION: duplicate identity '{}'", n.identity_id),
            ));
        }
    }
    Ok(())
}

fn load_prev_generations(
    tx: &Transaction<'_>,
    ws: &str,
    parent_head: &str,
    base_snap: &str,
    parent_is_delta: bool,
    changed_files: &[&str],
) -> Result<HashMap<String, (i64, String)>, DomainError> {
    let mut out = HashMap::with_capacity(changed_files.len());
    for &rel in changed_files {
        let found: Option<(i64, String)> = if parent_is_delta {
            tx.query_row(
                "SELECT generation, content_hash FROM snapshot_delta_files WHERE workspace_id=?1 AND snapshot_id=?2 AND relative_path=?3",
                params![ws, parent_head, rel],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(storage_err)?
            .or(
                tx.query_row(
                    "SELECT generation, content_hash FROM snapshot_files WHERE workspace_id=?1 AND snapshot_id=?2 AND relative_path=?3",
                    params![ws, base_snap, rel],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(storage_err)?,
            )
        } else {
            tx.query_row(
                "SELECT generation, content_hash FROM snapshot_files WHERE workspace_id=?1 AND snapshot_id=?2 AND relative_path=?3",
                params![ws, base_snap, rel],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(storage_err)?
        };
        if let Some(pair) = found {
            out.insert(rel.to_string(), pair);
        }
    }
    Ok(out)
}

fn write_sparse_delta_rows(
    tx: &Transaction<'_>,
    req: &crate::storage::PublishRequest,
    parent_head: &str,
    base_snap: &str,
    parent_is_delta: bool,
    next_depth: i64,
    affected_paths: &BTreeSet<String>,
) -> Result<(), DomainError> {
    let ws = &req.workspace_id;
    let snap = &req.snapshot_id;
    let changed_refs: Vec<&str> = req.files.iter().map(|f| f.relative_path.as_str()).collect();
    let changed_json = serde_json::json!(&changed_refs).to_string();
    let affected_json = serde_json::json!(affected_paths).to_string();
    let prev_gens = load_prev_generations(tx, ws, parent_head, base_snap, parent_is_delta, &changed_refs)?;

    tx.execute(
        "INSERT INTO snapshot_deltas(workspace_id, snapshot_id, base_snapshot_id, delta_depth) VALUES (?1, ?2, ?3, ?4)",
        params![ws, snap, base_snap, next_depth],
    )
    .map_err(storage_err)?;

    if parent_is_delta {
        tx.execute(
            "INSERT INTO snapshot_delta_superseded_files
             SELECT workspace_id, ?2, relative_path FROM snapshot_delta_superseded_files
             WHERE workspace_id=?1 AND snapshot_id=?3",
            params![ws, snap, parent_head],
        ).map_err(storage_err)?;
        tx.execute(
            "INSERT INTO snapshot_delta_superseded_edge_files
             SELECT workspace_id, ?2, relative_path FROM snapshot_delta_superseded_edge_files
             WHERE workspace_id=?1 AND snapshot_id=?3",
            params![ws, snap, parent_head],
        ).map_err(storage_err)?;
        tx.execute(
            "INSERT INTO snapshot_delta_superseded_edge_nodes
             SELECT workspace_id, ?2, source_identity FROM snapshot_delta_superseded_edge_nodes
             WHERE workspace_id=?1 AND snapshot_id=?3",
            params![ws, snap, parent_head],
        ).map_err(storage_err)?;
        tx.execute(
            "INSERT INTO snapshot_delta_files
             SELECT workspace_id, ?2, relative_path, file_version_id, content_hash, generation
             FROM snapshot_delta_files WHERE workspace_id=?1 AND snapshot_id=?3
               AND relative_path NOT IN (SELECT value FROM json_each(?4))",
            params![ws, snap, parent_head, &changed_json],
        ).map_err(storage_err)?;
        tx.execute(
            "INSERT INTO snapshot_delta_nodes
             SELECT workspace_id, ?2, identity_id, version_id, node_type, qualified_name, roles_json,
                    signature_hash, declaration_hash, relative_path, file_version_id, file_hash, start_byte, end_byte
             FROM snapshot_delta_nodes WHERE workspace_id=?1 AND snapshot_id=?3
               AND relative_path NOT IN (SELECT value FROM json_each(?4))",
            params![ws, snap, parent_head, &changed_json],
        ).map_err(storage_err)?;
        tx.execute(
            "INSERT INTO snapshot_delta_edges
             SELECT workspace_id, ?2, edge_key, edge_version_id, relation_type,
                    source_identity, source_version, target_identity, target_version, assertion
             FROM snapshot_delta_edges WHERE workspace_id=?1 AND snapshot_id=?3
               AND source_identity NOT IN (
                 SELECT identity_id FROM snapshot_nodes WHERE workspace_id=?1 AND snapshot_id=?4
                   AND relative_path IN (SELECT value FROM json_each(?5))
                 UNION
                 SELECT identity_id FROM snapshot_delta_nodes WHERE workspace_id=?1 AND snapshot_id=?3
                   AND relative_path IN (SELECT value FROM json_each(?5))
               )",
            params![ws, snap, parent_head, base_snap, &affected_json],
        ).map_err(storage_err)?;
        tx.execute(
            "INSERT INTO snapshot_delta_edge_evidence
             SELECT p.workspace_id, ?2, p.edge_key, p.relative_path, p.file_version_id, p.file_hash, p.start_byte, p.end_byte
             FROM snapshot_delta_edge_evidence p
             JOIN snapshot_delta_edges e ON e.workspace_id=p.workspace_id AND e.snapshot_id=?2 AND e.edge_key=p.edge_key
             WHERE p.workspace_id=?1 AND p.snapshot_id=?3",
            params![ws, snap, parent_head],
        ).map_err(storage_err)?;
    }

    for rel in &changed_refs {
        tx.execute(
            "INSERT OR IGNORE INTO snapshot_delta_superseded_files(workspace_id, snapshot_id, relative_path) VALUES (?1, ?2, ?3)",
            params![ws, snap, rel],
        ).map_err(storage_err)?;
    }
    for rel in affected_paths {
        tx.execute(
            "INSERT OR IGNORE INTO snapshot_delta_superseded_edge_files(workspace_id, snapshot_id, relative_path) VALUES (?1, ?2, ?3)",
            params![ws, snap, rel],
        ).map_err(storage_err)?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO snapshot_delta_superseded_edge_nodes(workspace_id, snapshot_id, source_identity)
         SELECT ?1, ?2, identity_id FROM snapshot_nodes
         WHERE workspace_id=?1 AND snapshot_id=?3 AND relative_path IN (SELECT value FROM json_each(?4))",
        params![ws, snap, base_snap, &affected_json],
    ).map_err(storage_err)?;

    insert_delta_payload_and_verify_edges(tx, req, base_snap, &prev_gens)
}

fn insert_delta_payload_and_verify_edges(
    tx: &Transaction<'_>,
    req: &crate::storage::PublishRequest,
    base_snap: &str,
    prev_gens: &HashMap<String, (i64, String)>,
) -> Result<(), DomainError> {
    let ws = &req.workspace_id;
    let snap = &req.snapshot_id;
    let mut ins_blob = tx
        .prepare("INSERT OR IGNORE INTO source_blobs(content_hash, source_bytes) VALUES (?1, ?2)")
        .map_err(storage_err)?;
    let mut ins_file = tx
        .prepare(
            "INSERT INTO snapshot_delta_files(workspace_id, snapshot_id, relative_path, file_version_id, content_hash, generation)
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
            .execute(params![ws, snap, &f.relative_path, &f.file_version_id, &f.content_hash, generation])
            .map_err(storage_err)?;
    }
    drop(ins_blob);
    drop(ins_file);

    let mut ins_node = tx
        .prepare(
            "INSERT INTO snapshot_delta_nodes(workspace_id, snapshot_id, identity_id, version_id, node_type, qualified_name,
              roles_json, signature_hash, declaration_hash, relative_path, file_version_id, file_hash, start_byte, end_byte)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )
        .map_err(storage_err)?;
    for n in &req.nodes {
        let roles_json = serde_json::to_string(&n.roles).unwrap_or_else(|_| "[]".to_string());
        ins_node
            .execute(params![
                ws, snap, &n.identity_id, &n.version_id, &n.node_type, &n.qualified_name,
                &roles_json, &n.signature_hash, &n.declaration_hash, &n.relative_path,
                &n.file_version_id, &n.file_hash, n.start_byte as i64, n.end_byte as i64,
            ])
            .map_err(storage_err)?;
    }
    drop(ins_node);

    let mut ins_edge = tx
        .prepare(
            "INSERT INTO snapshot_delta_edges(workspace_id, snapshot_id, edge_key, edge_version_id, relation_type,
              source_identity, source_version, target_identity, target_version, assertion)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .map_err(storage_err)?;
    let mut ins_ev = tx
        .prepare(
            "INSERT OR IGNORE INTO snapshot_delta_edge_evidence(workspace_id, snapshot_id, edge_key, relative_path,
              file_version_id, file_hash, start_byte, end_byte)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .map_err(storage_err)?;
    for e in &req.edges {
        ins_edge
            .execute(params![
                ws, snap, &e.edge_key, &e.edge_version_id, &e.relation_type,
                &e.source_identity, &e.source_version, &e.target_identity, &e.target_version, &e.assertion,
            ])
            .map_err(storage_err)?;
        for ev in &e.evidence {
            ins_ev
                .execute(params![
                    ws, snap, &e.edge_key, &ev.relative_path, &ev.file_version_id,
                    &ev.file_hash, ev.start_byte as i64, ev.end_byte as i64,
                ])
                .map_err(storage_err)?;
        }
    }
    drop(ins_edge);
    drop(ins_ev);

    // Single batch check verifies every delta edge endpoint binds to an exact node version in effective snapshot.
    let bad_edge: Option<String> = tx
        .query_row(
            "SELECT e.edge_key FROM snapshot_delta_edges e
             WHERE e.workspace_id=?1 AND e.snapshot_id=?2
               AND (
                 (NOT EXISTS(SELECT 1 FROM snapshot_delta_nodes n WHERE n.workspace_id=?1 AND n.snapshot_id=?2 AND n.identity_id=e.source_identity AND n.version_id=e.source_version)
                  AND NOT EXISTS(SELECT 1 FROM snapshot_nodes n WHERE n.workspace_id=?1 AND n.snapshot_id=?3 AND n.identity_id=e.source_identity AND n.version_id=e.source_version
                                 AND NOT EXISTS(SELECT 1 FROM snapshot_delta_superseded_files sf WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path)))
                 OR
                 (NOT EXISTS(SELECT 1 FROM snapshot_delta_nodes n WHERE n.workspace_id=?1 AND n.snapshot_id=?2 AND n.identity_id=e.target_identity AND n.version_id=e.target_version)
                  AND NOT EXISTS(SELECT 1 FROM snapshot_nodes n WHERE n.workspace_id=?1 AND n.snapshot_id=?3 AND n.identity_id=e.target_identity AND n.version_id=e.target_version
                                 AND NOT EXISTS(SELECT 1 FROM snapshot_delta_superseded_files sf WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path)))
               )
             LIMIT 1",
            params![ws, snap, base_snap],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage_err)?;
    if let Some(edge_key) = bad_edge {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            format!("PUBLISH_MEMBER_INCONSISTENT: delta edge '{edge_key}' endpoint mismatch"),
        ));
    }
    Ok(())
}

fn write_compacted_checkpoint(
    tx: &Transaction<'_>,
    req: &crate::storage::PublishRequest,
    parent_head: &str,
    base_snap: &str,
    parent_is_delta: bool,
    affected_paths: &BTreeSet<String>,
) -> Result<(), DomainError> {
    let ws = &req.workspace_id;
    let snap = &req.snapshot_id;
    let changed_refs: Vec<&str> = req.files.iter().map(|f| f.relative_path.as_str()).collect();
    let changed_json = serde_json::json!(&changed_refs).to_string();
    let affected_json = serde_json::json!(affected_paths).to_string();
    let prev_gens = load_prev_generations(tx, ws, parent_head, base_snap, parent_is_delta, &changed_refs)?;

    // Copy base files not superseded by parent delta or new changes
    tx.execute(
        "INSERT INTO snapshot_files
         SELECT workspace_id, ?2, relative_path, file_version_id, content_hash, generation
         FROM snapshot_files WHERE workspace_id=?1 AND snapshot_id=?3
           AND relative_path NOT IN (SELECT value FROM json_each(?5))
           AND (?4 IS NULL OR relative_path NOT IN (
             SELECT relative_path FROM snapshot_delta_superseded_files WHERE workspace_id=?1 AND snapshot_id=?4
           ))",
        params![ws, snap, base_snap, parent_is_delta.then_some(parent_head), &changed_json],
    ).map_err(storage_err)?;
    if parent_is_delta {
        tx.execute(
            "INSERT INTO snapshot_files
             SELECT workspace_id, ?2, relative_path, file_version_id, content_hash, generation
             FROM snapshot_delta_files WHERE workspace_id=?1 AND snapshot_id=?3
               AND relative_path NOT IN (SELECT value FROM json_each(?4))",
            params![ws, snap, parent_head, &changed_json],
        ).map_err(storage_err)?;
    }
    for f in &req.files {
        let generation = match (f.generation, prev_gens.get(&f.relative_path)) {
            (Some(e), Some((pg, _))) if e < *pg => {
                return Err(DomainError::new(ErrorCode::Conflict, "PUBLISH_STALE_GENERATION"));
            }
            (Some(e), _) => e,
            (None, Some((pg, ph))) => pg + i64::from(ph != &f.content_hash),
            (None, None) => 1,
        };
        tx.execute("INSERT OR IGNORE INTO source_blobs(content_hash, source_bytes) VALUES (?1, ?2)", params![&f.content_hash, &f.bytes]).map_err(storage_err)?;
        tx.execute(
            "INSERT INTO snapshot_files(workspace_id, snapshot_id, relative_path, file_version_id, content_hash, generation) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![ws, snap, &f.relative_path, &f.file_version_id, &f.content_hash, generation],
        ).map_err(storage_err)?;
    }
    tx.execute(
        "INSERT INTO snapshot_sources SELECT workspace_id, snapshot_id, relative_path, file_version_id, content_hash FROM snapshot_files WHERE workspace_id=?1 AND snapshot_id=?2",
        params![ws, snap],
    ).map_err(storage_err)?;

    tx.execute(
        "INSERT INTO snapshot_nodes
         SELECT workspace_id, ?2, identity_id, version_id, node_type, qualified_name, roles_json,
                signature_hash, declaration_hash, relative_path, file_version_id, file_hash, start_byte, end_byte
         FROM snapshot_nodes WHERE workspace_id=?1 AND snapshot_id=?3
           AND relative_path NOT IN (SELECT value FROM json_each(?5))
           AND (?4 IS NULL OR relative_path NOT IN (
             SELECT relative_path FROM snapshot_delta_superseded_files WHERE workspace_id=?1 AND snapshot_id=?4
           ))",
        params![ws, snap, base_snap, parent_is_delta.then_some(parent_head), &changed_json],
    ).map_err(storage_err)?;
    if parent_is_delta {
        tx.execute(
            "INSERT INTO snapshot_nodes
             SELECT workspace_id, ?2, identity_id, version_id, node_type, qualified_name, roles_json,
                    signature_hash, declaration_hash, relative_path, file_version_id, file_hash, start_byte, end_byte
             FROM snapshot_delta_nodes WHERE workspace_id=?1 AND snapshot_id=?3
               AND relative_path NOT IN (SELECT value FROM json_each(?4))",
            params![ws, snap, parent_head, &changed_json],
        ).map_err(storage_err)?;
    }
    for n in &req.nodes {
        let roles_json = serde_json::to_string(&n.roles).unwrap_or_else(|_| "[]".to_string());
        tx.execute(
            "INSERT INTO snapshot_nodes VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![ws, snap, &n.identity_id, &n.version_id, &n.node_type, &n.qualified_name, &roles_json,
                &n.signature_hash, &n.declaration_hash, &n.relative_path, &n.file_version_id, &n.file_hash, n.start_byte as i64, n.end_byte as i64],
        ).map_err(storage_err)?;
    }

    // Compact edges: kept base edges + kept parent delta edges + new edges
    tx.execute(
        "INSERT INTO snapshot_edges
         SELECT workspace_id, ?2, edge_key, edge_version_id, relation_type,
                source_identity, source_version, target_identity, target_version, assertion
         FROM snapshot_edges WHERE workspace_id=?1 AND snapshot_id=?3
           AND source_identity NOT IN (
             SELECT identity_id FROM snapshot_nodes WHERE workspace_id=?1 AND snapshot_id=?3 AND relative_path IN (SELECT value FROM json_each(?5))
           )
           AND (?4 IS NULL OR source_identity NOT IN (
             SELECT source_identity FROM snapshot_delta_superseded_edge_nodes WHERE workspace_id=?1 AND snapshot_id=?4
           ))",
        params![ws, snap, base_snap, parent_is_delta.then_some(parent_head), &affected_json],
    ).map_err(storage_err)?;
    tx.execute(
        "INSERT INTO snapshot_edge_evidence
         SELECT p.workspace_id, ?2, p.edge_key, p.relative_path, p.file_version_id, p.file_hash, p.start_byte, p.end_byte
         FROM snapshot_edge_evidence p JOIN snapshot_edges e
           ON e.workspace_id=p.workspace_id AND e.snapshot_id=?2 AND e.edge_key=p.edge_key
         WHERE p.workspace_id=?1 AND p.snapshot_id=?3",
        params![ws, snap, base_snap],
    ).map_err(storage_err)?;
    if parent_is_delta {
        tx.execute(
            "INSERT INTO snapshot_edges
             SELECT workspace_id, ?2, edge_key, edge_version_id, relation_type,
                    source_identity, source_version, target_identity, target_version, assertion
             FROM snapshot_delta_edges WHERE workspace_id=?1 AND snapshot_id=?3
               AND source_identity NOT IN (
                 SELECT identity_id FROM snapshot_nodes WHERE workspace_id=?1 AND snapshot_id=?4 AND relative_path IN (SELECT value FROM json_each(?5))
                 UNION
                 SELECT identity_id FROM snapshot_delta_nodes WHERE workspace_id=?1 AND snapshot_id=?3 AND relative_path IN (SELECT value FROM json_each(?5))
               )",
            params![ws, snap, parent_head, base_snap, &affected_json],
        ).map_err(storage_err)?;
        tx.execute(
            "INSERT OR IGNORE INTO snapshot_edge_evidence
             SELECT p.workspace_id, ?2, p.edge_key, p.relative_path, p.file_version_id, p.file_hash, p.start_byte, p.end_byte
             FROM snapshot_delta_edge_evidence p JOIN snapshot_edges e
               ON e.workspace_id=p.workspace_id AND e.snapshot_id=?2 AND e.edge_key=p.edge_key
             WHERE p.workspace_id=?1 AND p.snapshot_id=?3",
            params![ws, snap, parent_head],
        ).map_err(storage_err)?;
    }
    for e in &req.edges {
        tx.execute(
            "INSERT INTO snapshot_edges VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![ws, snap, &e.edge_key, &e.edge_version_id, &e.relation_type,
                &e.source_identity, &e.source_version, &e.target_identity, &e.target_version, &e.assertion],
        ).map_err(storage_err)?;
        for ev in &e.evidence {
            tx.execute(
                "INSERT OR IGNORE INTO snapshot_edge_evidence VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![ws, snap, &e.edge_key, &ev.relative_path, &ev.file_version_id, &ev.file_hash, ev.start_byte as i64, ev.end_byte as i64],
            ).map_err(storage_err)?;
        }
    }
    Ok(())
}

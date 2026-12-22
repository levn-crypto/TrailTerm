//! Native in-process Context review and delivery attempt state machine (`migrations/0004..0005`).

use crate::storage::{StorageDb, storage_err};
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

const DEFAULT_SESSION_ID: &str = "desktop-session";

fn now_iso_ms() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("ts-{ms}")
}

impl StorageDb {
    /// Builds and persists a `DRAFT` Context package pinned to `(workspace_id, snapshot_id, identity_id)`.
    pub fn context_draft(
        &mut self,
        workspace_id: &str,
        snapshot_id: &str,
        identity_id: &str,
    ) -> Result<Value, DomainError> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage_err)?;
        let manifest: String = tx
            .query_row(
                "SELECT source_manifest_hash FROM graph_snapshots WHERE workspace_id=?1 AND snapshot_id=?2",
                params![workspace_id, snapshot_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage_err)?
            .ok_or_else(|| DomainError::new(ErrorCode::SnapshotExpired, "snapshot not found"))?;

        let base_snap: Option<String> = tx
            .query_row(
                "SELECT base_snapshot_id FROM snapshot_deltas WHERE workspace_id=?1 AND snapshot_id=?2",
                params![workspace_id, snapshot_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();

        let node_row = if let Some(base) = base_snap.as_deref() {
            let from_delta = tx
                .query_row(
                    "SELECT n.version_id, n.node_type, n.qualified_name, n.relative_path,
                            n.file_version_id, n.file_hash, n.start_byte, n.end_byte, b.source_bytes
                     FROM snapshot_delta_nodes n
                     JOIN snapshot_delta_files f USING(workspace_id, snapshot_id, relative_path)
                     JOIN source_blobs b ON b.content_hash = f.content_hash
                     WHERE n.workspace_id=?1 AND n.snapshot_id=?2 AND n.identity_id=?3",
                    params![workspace_id, snapshot_id, identity_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
                )
                .optional()
                .map_err(storage_err)?;
            match from_delta {
                Some(hit) => Some(hit),
                None => tx
                    .query_row(
                        "SELECT n.version_id, n.node_type, n.qualified_name, n.relative_path,
                                n.file_version_id, n.file_hash, n.start_byte, n.end_byte, b.source_bytes
                         FROM snapshot_nodes n
                         JOIN snapshot_sources s USING(workspace_id, snapshot_id, relative_path)
                         JOIN source_blobs b ON b.content_hash = s.content_hash
                         WHERE n.workspace_id=?1 AND n.snapshot_id=?3 AND n.identity_id=?4
                           AND NOT EXISTS (
                             SELECT 1 FROM snapshot_delta_superseded_files sf
                             WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path
                           )",
                        params![workspace_id, snapshot_id, base, identity_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
                    )
                    .optional()
                    .map_err(storage_err)?,
            }
        } else {
            tx.query_row(
                "SELECT n.version_id, n.node_type, n.qualified_name, n.relative_path,
                        n.file_version_id, n.file_hash, n.start_byte, n.end_byte, b.source_bytes
                 FROM snapshot_nodes n
                 JOIN snapshot_sources s USING(workspace_id, snapshot_id, relative_path)
                 JOIN source_blobs b ON b.content_hash = s.content_hash
                 WHERE n.workspace_id=?1 AND n.snapshot_id=?2 AND n.identity_id=?3",
                params![workspace_id, snapshot_id, identity_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
            )
            .optional()
            .map_err(storage_err)?
        };
        let (ver, ntype, qname, rel, fver, fhash, sbyte, ebyte, bytes): (
            String, String, String, String, String, String, i64, i64, Vec<u8>,
        ) = node_row.ok_or_else(|| DomainError::new(ErrorCode::NotFound, "node not found in snapshot"))?;

        if sha256_prefixed(&bytes) != fhash {
            return Err(DomainError::new(ErrorCode::SourceUnavailable, "captured file SHA-256 mismatch"));
        }
        let start = usize::try_from(sbyte).unwrap_or(0);
        let end = usize::try_from(ebyte).unwrap_or(0);
        if start > end || end > bytes.len() {
            return Err(DomainError::new(ErrorCode::SourceUnavailable, "node byte range out of bounds"));
        }
        let snippet = std::str::from_utf8(&bytes[start..end])
            .map_err(|_| DomainError::new(ErrorCode::SourceUnavailable, "invalid UTF-8 source slice"))?;

        let payload_obj = json!({
            "schema_version": 1,
            "workspace_id": workspace_id,
            "snapshot_id": snapshot_id,
            "source_manifest_hash": manifest,
            "target": {
                "identity_id": identity_id,
                "version_id": ver,
                "type": ntype,
                "qualified_name": qname,
                "relative_path": rel,
                "file_version_id": fver,
                "content_hash": fhash,
                "byte_range": { "start": start, "end": end },
                "untrusted_data": true,
                "source_text": snippet
            }
        });
        let payload = serde_json::to_string(&payload_obj).map_err(|e| DomainError::new(ErrorCode::InternalError, e.to_string()))?;
        let content_hash = sha256_prefixed(payload.as_bytes());
        let ts = now_iso_ms();
        let raw_id_seed = format!("{workspace_id}:{snapshot_id}:{identity_id}:{ts}:{content_hash}");
        let id_hex = &sha256_prefixed(raw_id_seed.as_bytes())[7..39];
        let context_id = format!("desktop-{id_hex}");
        let tokens_used = i64::try_from(payload.len().div_ceil(4)).unwrap_or(0);

        tx.execute(
            "INSERT INTO context_packages(
                context_id, context_revision, workspace_id, snapshot_id, source_manifest_hash,
                auth_revision, content_hash, review_state, budget_mode, estimated,
                tokenizer_id, estimator_version, token_budget, tokens_used, degraded,
                payload_json, created_at, reviewed_at
             ) VALUES (?1, 1, ?2, ?3, ?4, 1, ?5, 'DRAFT', 'package_only', 1, 'utf8_byte_upper_bound', 'v1', 8000, ?6, 0, ?7, ?8, NULL)",
            params![&context_id, workspace_id, snapshot_id, &manifest, &content_hash, tokens_used, &payload, &ts],
        )
        .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;

        Ok(json!({
            "id": context_id,
            "hash": content_hash,
            "snapshotId": snapshot_id,
            "revision": 1,
            "payload": payload,
            "state": "DRAFT",
            "receipt": null,
        }))
    }

    /// Approves a `DRAFT` Context package bound to `(context_id, expected_hash)`.
    pub fn context_review(
        &mut self,
        workspace_id: &str,
        context_id: &str,
        expected_hash: &str,
    ) -> Result<Value, DomainError> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage_err)?;
        let ts = now_iso_ms();
        let changed = tx
            .execute(
                "UPDATE context_packages SET review_state='REVIEWED', reviewed_at=?1
                 WHERE workspace_id=?2 AND context_id=?3 AND context_revision=1
                   AND content_hash=?4 AND review_state='DRAFT'",
                params![&ts, workspace_id, context_id, expected_hash],
            )
            .map_err(storage_err)?;
        if changed != 1 {
            return Err(DomainError::new(
                ErrorCode::InvalidArgument,
                "context draft not found, already reviewed, or content_hash mismatch",
            ));
        }
        tx.commit().map_err(storage_err)?;
        self.context_status(workspace_id, context_id, expected_hash)
    }

    /// Queries the current Context review/delivery status for `(workspace_id, context_id, expected_hash)`.
    pub fn context_status(
        &self,
        workspace_id: &str,
        context_id: &str,
        expected_hash: &str,
    ) -> Result<Value, DomainError> {
        let pkg: Option<(i64, String, String, String)> = self
            .conn
            .query_row(
                "SELECT context_revision, snapshot_id, review_state, payload_json
                 FROM context_packages
                 WHERE workspace_id=?1 AND context_id=?2 AND content_hash=?3
                 ORDER BY context_revision DESC LIMIT 1",
                params![workspace_id, context_id, expected_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(storage_err)?;
        let Some((rev, snap, review_state, payload)) = pkg else {
            return Err(DomainError::new(ErrorCode::InvalidArgument, "context package or hash not found"));
        };
        let attempt: Option<(String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT state, protocol_message_id FROM delivery_attempts
                 WHERE workspace_id=?1 AND context_id=?2 AND context_revision=?3 AND content_hash=?4
                 ORDER BY rowid DESC LIMIT 1",
                params![workspace_id, context_id, rev, expected_hash],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(storage_err)?;
        let (state, receipt) = match attempt {
            Some((st, rcpt)) => (st, rcpt),
            None => (review_state, None),
        };
        Ok(json!({
            "id": context_id,
            "hash": expected_hash,
            "snapshotId": snap,
            "revision": rev,
            "payload": payload,
            "state": state,
            "receipt": receipt,
        }))
    }

    /// Atomically validates pre-delivery invariants (`REVIEWED`, `content_hash`, current `head`,
    /// no unresolved `UNKNOWN`) and claims a fresh `PREPARED -> DISPATCHING` attempt.
    /// Returns `Some(payload)` for a fresh claim, or `None` if an existing terminal/unknown attempt exists.
    pub fn context_claim(
        &mut self,
        workspace_id: &str,
        context_id: &str,
        expected_hash: &str,
        session_id: Option<&str>,
    ) -> Result<Option<String>, DomainError> {
        let sess = session_id.unwrap_or(DEFAULT_SESSION_ID);
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage_err)?;
        let pkg: Option<(i64, String, String, String)> = tx
            .query_row(
                "SELECT context_revision, snapshot_id, review_state, payload_json
                 FROM context_packages
                 WHERE workspace_id=?1 AND context_id=?2 AND content_hash=?3
                 ORDER BY context_revision DESC LIMIT 1",
                params![workspace_id, context_id, expected_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(storage_err)?;
        let Some((rev, snap, review_state, payload)) = pkg else {
            return Err(DomainError::new(ErrorCode::InvalidArgument, "context package or hash not found"));
        };
        if review_state != "REVIEWED" {
            return Err(DomainError::new(ErrorCode::InvalidArgument, "context must be REVIEWED before delivery"));
        }
        if sha256_prefixed(payload.as_bytes()) != expected_hash {
            return Err(DomainError::new(ErrorCode::InvalidArgument, "CONTENT_HASH_MISMATCH"));
        }
        let head: Option<String> = tx
            .query_row(
                "SELECT snapshot_id FROM workspace_heads WHERE workspace_id=?1",
                params![workspace_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage_err)?;
        if head.as_deref() != Some(snap.as_str()) {
            return Err(DomainError::new(
                ErrorCode::SourceStale,
                "SOURCE_STALE: workspace head has moved past this Context snapshot",
            ));
        }

        // Check existing delivery attempt for this (context_id, rev, session)
        let existing: Option<String> = tx
            .query_row(
                "SELECT state FROM delivery_attempts
                 WHERE workspace_id=?1 AND context_id=?2 AND context_revision=?3 AND session_id=?4
                 ORDER BY rowid DESC LIMIT 1",
                params![workspace_id, context_id, rev, sess],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage_err)?;
        if let Some(st) = existing
            && matches!(st.as_str(), "CONFIRMED" | "UNKNOWN" | "DISPATCHING")
        {
            return Ok(None);
        }

        let ts = now_iso_ms();
        let attempt_id = format!("att-{}-{}-{}", &context_id[..context_id.len().min(16)], rev, ts);
        let idem_key = format!("idem:{workspace_id}:{context_id}:{rev}:{sess}:{expected_hash}");
        tx.execute(
            "INSERT INTO delivery_attempts(
                attempt_id, idempotency_key, context_id, context_revision, content_hash,
                session_id, workspace_id, auth_revision, transport_mode, state,
                transport_written, confirmation_source, protocol_message_id, error_code, error_message,
                user_confirmed_resend, created_at, updated_at, allow_stale
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, 'structured', 'PREPARED', 0, NULL, NULL, NULL, NULL, 0, ?8, ?8, 0)",
            params![&attempt_id, &idem_key, context_id, rev, expected_hash, sess, workspace_id, &ts],
        )
        .map_err(storage_err)?;
        tx.execute(
            "UPDATE delivery_attempts SET state='DISPATCHING', updated_at=?1 WHERE attempt_id=?2",
            params![&ts, &attempt_id],
        )
        .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;
        Ok(Some(payload))
    }

    pub fn context_mark_written(
        &mut self,
        workspace_id: &str,
        context_id: &str,
        expected_hash: &str,
    ) -> Result<Value, DomainError> {
        let ts = now_iso_ms();
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage_err)?;
        tx.execute(
            "UPDATE delivery_attempts SET transport_written=1, updated_at=?1
             WHERE workspace_id=?2 AND context_id=?3 AND content_hash=?4 AND state='DISPATCHING'",
            params![&ts, workspace_id, context_id, expected_hash],
        )
        .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;
        self.context_status(workspace_id, context_id, expected_hash)
    }

    pub fn context_confirm(
        &mut self,
        workspace_id: &str,
        context_id: &str,
        expected_hash: &str,
        receipt: &str,
    ) -> Result<Value, DomainError> {
        let ts = now_iso_ms();
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage_err)?;
        let changed = tx
            .execute(
                "UPDATE delivery_attempts
                 SET state='CONFIRMED', transport_written=1, confirmation_source='protocol_ack',
                     protocol_message_id=?1, updated_at=?2
                 WHERE workspace_id=?3 AND context_id=?4 AND content_hash=?5
                   AND state IN ('DISPATCHING', 'UNKNOWN')",
                params![receipt, &ts, workspace_id, context_id, expected_hash],
            )
            .map_err(storage_err)?;
        if changed != 1 {
            return Err(DomainError::new(ErrorCode::InvalidArgument, "no active delivery attempt to confirm"));
        }
        tx.commit().map_err(storage_err)?;
        self.context_status(workspace_id, context_id, expected_hash)
    }

    pub fn context_mark_unknown(
        &mut self,
        workspace_id: &str,
        context_id: &str,
        expected_hash: &str,
        transport_written: bool,
    ) -> Result<Value, DomainError> {
        let ts = now_iso_ms();
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage_err)?;
        tx.execute(
            "UPDATE delivery_attempts
             SET state='UNKNOWN', transport_written=max(transport_written, ?1),
                 confirmation_source='transport_uncertain', updated_at=?2
             WHERE workspace_id=?3 AND context_id=?4 AND content_hash=?5 AND state='DISPATCHING'",
            params![i64::from(transport_written), &ts, workspace_id, context_id, expected_hash],
        )
        .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;
        self.context_status(workspace_id, context_id, expected_hash)
    }

    pub fn context_mark_failed(
        &mut self,
        workspace_id: &str,
        context_id: &str,
        expected_hash: &str,
        error_code: &str,
        error_message: &str,
    ) -> Result<Value, DomainError> {
        let ts = now_iso_ms();
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage_err)?;
        tx.execute(
            "UPDATE delivery_attempts
             SET state='FAILED', error_code=?1, error_message=?2, updated_at=?3
             WHERE workspace_id=?4 AND context_id=?5 AND content_hash=?6 AND state='DISPATCHING' AND transport_written=0",
            params![error_code, error_message, &ts, workspace_id, context_id, expected_hash],
        )
        .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;
        self.context_status(workspace_id, context_id, expected_hash)
    }

    /// Startup crash recovery: converts any orphaned `DISPATCHING` attempts to `UNKNOWN` (`crash_recovery`).
    pub fn context_recover_on_startup(&mut self, workspace_id: &str) -> Result<usize, DomainError> {
        let ts = now_iso_ms();
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage_err)?;
        let recovered = tx
            .execute(
                "UPDATE delivery_attempts
                 SET state='UNKNOWN', confirmation_source='crash_recovery', updated_at=?1
                 WHERE workspace_id=?2 AND state='DISPATCHING'",
                params![&ts, workspace_id],
            )
            .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;
        Ok(recovered)
    }
}

//! Durable cursor-based event replay with empty-page watermark advancement and retention floor.

use crate::storage::{StorageDb, storage_err};
use ae_domain::error::{DomainError, ErrorCode};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRecord {
    pub workspace_id: String,
    pub event_seq: String,
    pub snapshot_id: String,
    pub event_type: String,
    pub payload_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventReplayPage {
    pub events: Vec<EventRecord>,
    pub subscription_watermark: String,
    pub global_watermark: String,
    pub replay_until: String,
    pub retention_floor: String,
    pub has_more: bool,
    pub scanned_count: usize,
}

impl StorageDb {
    /// Advances `workspace_event_retention.retention_floor` and prunes events below it.
    pub fn set_retention_floor(
        &mut self,
        workspace_id: &str,
        retention_floor: i64,
        updated_at: &str,
    ) -> Result<usize, DomainError> {
        if retention_floor < 1 {
            return Err(DomainError::new(ErrorCode::InvalidArgument, "retention_floor must be >= 1"));
        }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage_err)?;
        tx.execute(
            "INSERT INTO workspace_event_retention(workspace_id, retention_floor, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(workspace_id) DO UPDATE SET retention_floor=excluded.retention_floor, updated_at=excluded.updated_at",
            params![workspace_id, retention_floor, updated_at],
        )
        .map_err(storage_err)?;
        let deleted = tx
            .execute(
                "DELETE FROM workspace_events WHERE workspace_id=?1 AND event_seq < ?2",
                params![workspace_id, retention_floor],
            )
            .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;
        Ok(deleted)
    }

    /// Replays durable events in `(after_seq, replay_until]` with bounded `scan_limit`.
    /// Advances `subscription_watermark` even when filtered `events` is empty (`contracts/events.md`).
    pub fn replay_events(
        &self,
        workspace_id: &str,
        after_seq: i64,
        scan_limit: usize,
        replay_until: Option<i64>,
        event_type_filter: Option<&str>,
    ) -> Result<EventReplayPage, DomainError> {
        if after_seq < 0 || scan_limit == 0 {
            return Err(DomainError::new(ErrorCode::InvalidArgument, "invalid after_seq or scan_limit"));
        }
        let global_watermark: i64 = self
            .conn
            .query_row("SELECT last_event_seq FROM workspaces WHERE workspace_id=?1", params![workspace_id], |r| r.get(0))
            .optional()
            .map_err(storage_err)?
            .unwrap_or(0);
        let retention_floor: i64 = self
            .conn
            .query_row(
                "SELECT retention_floor FROM workspace_event_retention WHERE workspace_id=?1",
                params![workspace_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage_err)?
            .unwrap_or(1);
        if after_seq.saturating_add(1) < retention_floor && global_watermark >= retention_floor {
            return Err(DomainError::new(
                ErrorCode::SnapshotExpired,
                format!("RESYNC_REQUIRED: cursor {after_seq} below retention_floor {retention_floor}"),
            ));
        }

        let until = replay_until.unwrap_or(global_watermark).min(global_watermark);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT event_seq, snapshot_id, event_type, payload_json
                 FROM workspace_events
                 WHERE workspace_id=?1 AND event_seq > ?2 AND event_seq <= ?3
                 ORDER BY event_seq ASC LIMIT ?4",
            )
            .map_err(storage_err)?;
        let rows = stmt
            .query_map(params![workspace_id, after_seq, until, scan_limit as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(storage_err)?;

        let mut events = Vec::new();
        let mut watermark = after_seq;
        let mut scanned_count = 0usize;
        for row in rows {
            let (seq, snap, etype, payload) = row.map_err(storage_err)?;
            scanned_count += 1;
            watermark = seq;
            if event_type_filter.is_none_or(|wanted| wanted == etype) {
                events.push(EventRecord {
                    workspace_id: workspace_id.to_string(),
                    event_seq: seq.to_string(),
                    snapshot_id: snap,
                    event_type: etype,
                    payload_json: payload,
                });
            }
        }
        let has_more = scanned_count == scan_limit && watermark < until;
        Ok(EventReplayPage {
            events,
            subscription_watermark: watermark.to_string(),
            global_watermark: global_watermark.to_string(),
            replay_until: until.to_string(),
            retention_floor: retention_floor.to_string(),
            has_more,
            scanned_count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{CapturedFile, DirtyScope, IndexedNode, PublishRequest};
    use ae_domain::sha256::sha256_prefixed;

    fn sample_req(snap: &str, expected_head: Option<&str>, expected_epoch: Option<i64>, content: &[u8]) -> PublishRequest {
        let ch = sha256_prefixed(content);
        let fv = format!("fv-{snap}");
        PublishRequest {
            workspace_id: "ws-1".into(),
            snapshot_id: snap.into(),
            source_manifest_hash: format!("mf-{ch}"),
            expected_epoch,
            expected_head: expected_head.map(ToOwned::to_owned),
            files: vec![CapturedFile {
                relative_path: "a.py".into(),
                file_version_id: fv.clone(),
                content_hash: ch.clone(),
                generation: None,
                bytes: content.to_vec(),
            }],
            nodes: vec![IndexedNode {
                identity_id: "sha256:0000000000000000000000000000000000000000000000000000000000000001".into(),
                version_id: format!("v-{ch}"),
                node_type: "File".into(),
                qualified_name: "a.py".into(),
                roles: vec![],
                signature_hash: ch.clone(),
                declaration_hash: ch.clone(),
                relative_path: "a.py".into(),
                file_version_id: fv,
                file_hash: ch,
                start_byte: 0,
                end_byte: content.len(),
            }],
            edges: vec![],
            dirty_scopes: vec![],
            clear_dirty_paths: vec![],
        }
    }

    #[test]
    fn storage_fences_revert_dirty_scopes_and_event_replay_work_end_to_end() {
        let mut db = StorageDb::open_in_memory().unwrap();
        // Verify load_extension is disabled via SQLite DBCONFIG
        assert!(db.conn.query_row("SELECT load_extension('nonexistent')", [], |r| r.get::<_, String>(0)).is_err());

        let r1 = db.publish_snapshot(&sample_req("sha256:snap1", None, Some(1), b"x = 1\n")).unwrap();
        assert_eq!((r1.snapshot_seq, r1.event_seq, r1.reused_existing_snapshot), (1, 1, false));

        // Stale head rejected
        assert_eq!(
            db.publish_snapshot(&sample_req("sha256:snap2", None, Some(1), b"x = 2\n")).unwrap_err().code,
            ErrorCode::Conflict
        );

        // Publish snap2 with a dirty scope, then revert back to immutable snap1
        let mut req2 = sample_req("sha256:snap2", Some("sha256:snap1"), Some(1), b"x = 2\n");
        req2.dirty_scopes.push(DirtyScope { relative_path: "b.py".into(), reason: "hop_limit".into(), hop_depth: 3, generation: 1 });
        let r2 = db.publish_snapshot(&req2).unwrap();
        assert_eq!((r2.snapshot_seq, r2.dirty_scope_count), (2, 1));

        let mut revert = sample_req("sha256:snap1", Some("sha256:snap2"), Some(1), b"x = 1\n");
        revert.clear_dirty_paths.push("b.py".into());
        let r3 = db.publish_snapshot(&revert).unwrap();
        assert!(r3.reused_existing_snapshot);
        assert_eq!(r3.dirty_scope_count, 0);

        // Advance epoch and verify stale epoch is rejected
        let next_epoch = db.advance_epoch("ws-1", 1).unwrap();
        assert_eq!(next_epoch, 2);
        assert_eq!(
            db.publish_snapshot(&sample_req("sha256:snap3", Some("sha256:snap1"), Some(1), b"x = 3\n")).unwrap_err().code,
            ErrorCode::Conflict
        );

        // Empty-page filtered replay (101..110 empty, 115 match, replay_until=120) + RESYNC_REQUIRED
        for seq in 101..=120i64 {
            let etype = if seq == 115 { "graph.snapshot.updated" } else { "index.progress" };
            db.conn.execute(
                "INSERT INTO workspace_events VALUES('ws-1',?1,'sha256:snap1',?2,'{}')",
                params![seq, etype],
            ).unwrap();
        }
        db.conn.execute("UPDATE workspaces SET last_event_seq=120 WHERE workspace_id='ws-1'", []).unwrap();
        let p1 = db.replay_events("ws-1", 100, 10, Some(120), Some("graph.snapshot.updated")).unwrap();
        assert!(p1.events.is_empty() && p1.subscription_watermark == "110" && p1.has_more);
        let p2 = db.replay_events("ws-1", 110, 10, Some(120), Some("graph.snapshot.updated")).unwrap();
        assert_eq!(p2.events.len(), 1);
        assert_eq!(p2.events[0].event_seq, "115");
        assert_eq!(p2.subscription_watermark, "120");
        assert!(!p2.has_more);

        db.set_retention_floor("ws-1", 115, "2026-12-03T00:00:00Z").unwrap();
        let err = db.replay_events("ws-1", 100, 10, Some(120), None).unwrap_err();
        assert_eq!(err.code, ErrorCode::SnapshotExpired);
        assert!(err.message.contains("RESYNC_REQUIRED"));
        db.verify_integrity().unwrap();
    }
}

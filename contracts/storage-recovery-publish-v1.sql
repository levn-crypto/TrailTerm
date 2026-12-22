-- P0-04 probe: apply after storage-snapshot-graph-v1.sql to an empty database.
-- Advance last_event_seq after writing the snapshot, graph, head and publication event.
BEGIN IMMEDIATE;
ALTER TABLE graph_snapshots ADD COLUMN recovery_payload TEXT
    CHECK (recovery_payload IS NULL OR json_valid(recovery_payload));

CREATE VIEW snapshot_recovery_records AS
SELECT n.workspace_id,n.snapshot_id,'node' AS kind,
       json_array(n.identity_id,n.version_id,n.node_type,n.qualified_name,n.roles_json,
                  n.signature_hash,n.declaration_hash,n.relative_path,n.file_version_id,
                  n.file_hash,n.start_byte,n.end_byte) AS payload
FROM snapshot_nodes n
UNION ALL
SELECT e.workspace_id,e.snapshot_id,'edge',
       json_array(e.edge_key,e.edge_version_id,e.relation_type,e.source_identity,
                  e.source_version,e.target_identity,e.target_version,e.assertion)
FROM snapshot_edges e
UNION ALL
SELECT p.workspace_id,p.snapshot_id,'evidence',
       json_array(p.edge_key,p.relative_path,p.file_version_id,p.file_hash,p.start_byte,p.end_byte)
FROM snapshot_edge_evidence p
UNION ALL
SELECT f.workspace_id,f.snapshot_id,'file',
       json_array(f.relative_path,f.file_version_id,f.content_hash,f.generation,hex(b.source_bytes))
FROM snapshot_files f
JOIN snapshot_sources s USING(workspace_id,snapshot_id,relative_path,file_version_id,content_hash)
JOIN source_blobs b USING(content_hash);

CREATE TRIGGER publish_snapshot_recovery
AFTER UPDATE OF last_event_seq ON workspaces
WHEN NEW.last_event_seq <> OLD.last_event_seq
BEGIN
    SELECT CASE WHEN NEW.last_event_seq <> OLD.last_event_seq + 1 OR NOT EXISTS (
        SELECT 1 FROM workspace_heads h
        JOIN graph_snapshots s USING(workspace_id,snapshot_id)
        JOIN workspace_events e USING(workspace_id,snapshot_id)
        WHERE h.workspace_id=NEW.workspace_id AND e.event_seq=NEW.last_event_seq
          AND e.event_type='snapshot_published' AND s.recovery_payload IS NULL
          AND (
              (OLD.last_event_seq=0 AND s.parent_snapshot_id IS NULL)
              OR EXISTS (
                  SELECT 1 FROM graph_snapshots parent
                  JOIN workspace_events previous USING(workspace_id,snapshot_id)
                  WHERE parent.workspace_id=s.workspace_id AND parent.snapshot_id=s.parent_snapshot_id
                    AND parent.recovery_payload IS NOT NULL AND previous.event_seq=OLD.last_event_seq
                    AND previous.event_type='snapshot_published'
              )
          )
    ) THEN RAISE(ROLLBACK,'snapshot recovery publication order') END;
    UPDATE graph_snapshots
    SET recovery_payload=json_object(
        'format',1,'kind',CASE WHEN parent_snapshot_id IS NULL THEN 'checkpoint' ELSE 'delta' END,
        'parent',parent_snapshot_id,'event_seq',NEW.last_event_seq,
        'add',json(COALESCE((
            SELECT json_group_array(json_array(diff.kind,json(diff.payload)))
            FROM (
                SELECT kind,payload FROM snapshot_recovery_records
                WHERE workspace_id=graph_snapshots.workspace_id AND snapshot_id=graph_snapshots.snapshot_id
                EXCEPT
                SELECT kind,payload FROM snapshot_recovery_records
                WHERE workspace_id=graph_snapshots.workspace_id AND snapshot_id=graph_snapshots.parent_snapshot_id
                ORDER BY kind,payload
            ) diff
        ),'[]')),
        'remove',json(COALESCE((
            SELECT json_group_array(json_array(diff.kind,json(diff.payload)))
            FROM (
                SELECT kind,payload FROM snapshot_recovery_records
                WHERE workspace_id=graph_snapshots.workspace_id AND snapshot_id=graph_snapshots.parent_snapshot_id
                EXCEPT
                SELECT kind,payload FROM snapshot_recovery_records
                WHERE workspace_id=graph_snapshots.workspace_id AND snapshot_id=graph_snapshots.snapshot_id
                ORDER BY kind,payload
            ) diff
        ),'[]'))
    )
    WHERE workspace_id=NEW.workspace_id AND snapshot_id=(
        SELECT snapshot_id FROM workspace_heads WHERE workspace_id=NEW.workspace_id
    );
END;
COMMIT;
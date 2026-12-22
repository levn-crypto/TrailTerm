-- Phase 0: prune one batch of detached leaf snapshots.
-- Bind :workspace_id and :now once; rollback on any SQL error.
PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;

CREATE TEMP TABLE gc_snapshots (snapshot_id TEXT PRIMARY KEY NOT NULL);
CREATE TEMP TABLE gc_blobs (content_hash TEXT PRIMARY KEY NOT NULL);
WITH RECURSIVE
roots(snapshot_id) AS (
    SELECT snapshot_id FROM workspace_heads WHERE workspace_id = :workspace_id
    UNION
    SELECT snapshot_id FROM snapshot_pins WHERE workspace_id = :workspace_id AND expires_at > :now
),
reachable(snapshot_id) AS (
    SELECT snapshot_id FROM roots
    UNION
    SELECT s.parent_snapshot_id FROM graph_snapshots s
    JOIN reachable r ON r.snapshot_id = s.snapshot_id
    WHERE s.workspace_id = :workspace_id AND s.parent_snapshot_id IS NOT NULL
)
INSERT INTO gc_snapshots
SELECT s.snapshot_id FROM graph_snapshots s
WHERE s.workspace_id = :workspace_id
  AND NOT EXISTS (SELECT 1 FROM reachable WHERE snapshot_id = s.snapshot_id)
  AND NOT EXISTS (
      SELECT 1 FROM graph_snapshots child
      WHERE child.workspace_id = s.workspace_id AND child.parent_snapshot_id = s.snapshot_id
  )
  AND NOT EXISTS (
      SELECT 1 FROM workspace_events e
      WHERE e.workspace_id = s.workspace_id AND e.snapshot_id = s.snapshot_id
  );

INSERT INTO gc_blobs
SELECT DISTINCT content_hash FROM snapshot_sources
WHERE workspace_id = :workspace_id AND snapshot_id IN (SELECT snapshot_id FROM gc_snapshots);

DELETE FROM snapshot_edge_evidence
WHERE workspace_id = :workspace_id AND snapshot_id IN (SELECT snapshot_id FROM gc_snapshots);
DELETE FROM snapshot_edges
WHERE workspace_id = :workspace_id AND snapshot_id IN (SELECT snapshot_id FROM gc_snapshots);
DELETE FROM snapshot_nodes
WHERE workspace_id = :workspace_id AND snapshot_id IN (SELECT snapshot_id FROM gc_snapshots);
DELETE FROM snapshot_sources
WHERE workspace_id = :workspace_id AND snapshot_id IN (SELECT snapshot_id FROM gc_snapshots);
DELETE FROM snapshot_files
WHERE workspace_id = :workspace_id AND snapshot_id IN (SELECT snapshot_id FROM gc_snapshots);
DELETE FROM snapshot_pins
WHERE workspace_id = :workspace_id AND expires_at <= :now
  AND snapshot_id IN (SELECT snapshot_id FROM gc_snapshots);
DELETE FROM graph_snapshots
WHERE workspace_id = :workspace_id AND snapshot_id IN (SELECT snapshot_id FROM gc_snapshots);
DELETE FROM source_blobs
WHERE content_hash IN (SELECT content_hash FROM gc_blobs)
  AND NOT EXISTS (
      SELECT 1 FROM snapshot_sources s WHERE s.content_hash = source_blobs.content_hash
  );

DROP TABLE gc_blobs;
DROP TABLE gc_snapshots;
COMMIT;
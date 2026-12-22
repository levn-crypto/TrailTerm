-- Execute with the write transaction held. :now and :workspace_id are bound by the writer.
-- Only leaves are eligible. A later GC pass can visit a parent after its unreachable children are removed.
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
SELECT s.snapshot_id FROM graph_snapshots s
WHERE s.workspace_id = :workspace_id
  AND NOT EXISTS (SELECT 1 FROM reachable WHERE snapshot_id = s.snapshot_id)
  AND NOT EXISTS (
      SELECT 1 FROM graph_snapshots child
      WHERE child.workspace_id = s.workspace_id AND child.parent_snapshot_id = s.snapshot_id
  )
ORDER BY s.snapshot_id;
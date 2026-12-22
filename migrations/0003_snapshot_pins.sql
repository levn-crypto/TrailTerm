-- P0-04 probe extension. Apply after the recovery publication migration.
PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;
CREATE TABLE snapshot_pins (
    workspace_id TEXT NOT NULL,
    pin_id TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    expires_at INTEGER NOT NULL CHECK (typeof(expires_at) = 'integer' AND expires_at > 0),
    PRIMARY KEY (workspace_id, pin_id),
    FOREIGN KEY (workspace_id, snapshot_id) REFERENCES graph_snapshots(workspace_id, snapshot_id)
);
CREATE INDEX snapshot_pins_expiry ON snapshot_pins (workspace_id, expires_at, snapshot_id);
COMMIT;
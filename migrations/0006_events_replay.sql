-- Phase 0 P0-05 publish fence, event retention floor, and dirty scope tracking (v1).
-- Apply after storage.sql and storage-snapshot-graph-v1.sql.
PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;

CREATE TABLE workspace_event_retention (
    workspace_id TEXT PRIMARY KEY NOT NULL REFERENCES workspaces(workspace_id),
    retention_floor INTEGER NOT NULL DEFAULT 1 CHECK (retention_floor >= 1),
    updated_at TEXT NOT NULL
);

CREATE TABLE workspace_dirty_scopes (
    workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
    relative_path TEXT NOT NULL,
    reason TEXT NOT NULL,
    hop_depth INTEGER NOT NULL CHECK (hop_depth >= 0),
    generation INTEGER NOT NULL CHECK (generation >= 0),
    PRIMARY KEY (workspace_id, relative_path)
);

CREATE INDEX workspace_events_type_seq
    ON workspace_events (workspace_id, event_type, event_seq);

COMMIT;

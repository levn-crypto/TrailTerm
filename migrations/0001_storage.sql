-- Phase 0 v1 storage probe subset. See DEV-05 for full migrations.
PRAGMA foreign_keys = ON;

CREATE TABLE workspaces (
    workspace_id TEXT PRIMARY KEY NOT NULL,
    epoch INTEGER NOT NULL CHECK (epoch >= 0),
    last_event_seq INTEGER NOT NULL DEFAULT 0 CHECK (last_event_seq >= 0)
);

CREATE TABLE graph_snapshots (
    workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
    snapshot_id TEXT NOT NULL,
    snapshot_seq INTEGER NOT NULL CHECK (snapshot_seq > 0),
    parent_snapshot_id TEXT,
    source_manifest_hash TEXT NOT NULL,
    PRIMARY KEY (workspace_id, snapshot_id),
    UNIQUE (workspace_id, snapshot_seq),
    FOREIGN KEY (workspace_id, parent_snapshot_id)
        REFERENCES graph_snapshots(workspace_id, snapshot_id)
);

CREATE TABLE workspace_heads (
    workspace_id TEXT PRIMARY KEY NOT NULL,
    snapshot_id TEXT NOT NULL,
    FOREIGN KEY (workspace_id, snapshot_id)
        REFERENCES graph_snapshots(workspace_id, snapshot_id)
);

CREATE TABLE snapshot_files (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    file_version_id TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK (generation >= 0),
    PRIMARY KEY (workspace_id, snapshot_id, relative_path),
    FOREIGN KEY (workspace_id, snapshot_id)
        REFERENCES graph_snapshots(workspace_id, snapshot_id)
);

CREATE TABLE workspace_events (
    workspace_id TEXT NOT NULL,
    event_seq INTEGER NOT NULL CHECK (event_seq > 0),
    snapshot_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    PRIMARY KEY (workspace_id, event_seq),
    FOREIGN KEY (workspace_id, snapshot_id)
        REFERENCES graph_snapshots(workspace_id, snapshot_id)
);

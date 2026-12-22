-- Slice 2.5-1: Local AI Safety Checkpoints (DEV-29.1), reusing source_blobs content-addressed dedup.
PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;

CREATE TABLE IF NOT EXISTS local_checkpoints (
    workspace_id TEXT NOT NULL,
    checkpoint_id TEXT NOT NULL,
    label TEXT NOT NULL,
    trigger_kind TEXT NOT NULL CHECK (trigger_kind IN ('manual', 'auto_batch', 'pre_restore')),
    base_git_head TEXT,
    snapshot_id TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (workspace_id, checkpoint_id)
);

CREATE TABLE IF NOT EXISTS local_checkpoint_files (
    workspace_id TEXT NOT NULL,
    checkpoint_id TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    existed INTEGER NOT NULL CHECK (existed IN (0, 1)),
    content_hash TEXT REFERENCES source_blobs(content_hash),
    PRIMARY KEY (workspace_id, checkpoint_id, relative_path),
    FOREIGN KEY (workspace_id, checkpoint_id)
        REFERENCES local_checkpoints(workspace_id, checkpoint_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_local_checkpoints_ws_time
    ON local_checkpoints (workspace_id, created_at DESC);

COMMIT;

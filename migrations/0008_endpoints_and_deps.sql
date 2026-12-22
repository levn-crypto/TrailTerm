PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;

CREATE TABLE IF NOT EXISTS snapshot_endpoints (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    endpoint_id TEXT NOT NULL,
    framework TEXT NOT NULL CHECK (framework IN ('fastapi','flask','django','express','nextjs','spring')),
    http_method TEXT NOT NULL,
    raw_path TEXT NOT NULL,
    normalized_path TEXT NOT NULL,
    handler_identity TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    start_byte INTEGER NOT NULL CHECK (start_byte >= 0),
    end_byte INTEGER NOT NULL CHECK (end_byte >= start_byte),
    resolution_status TEXT NOT NULL CHECK (resolution_status IN ('resolved','partial','unknown')),
    metadata_json TEXT NOT NULL,
    PRIMARY KEY (workspace_id, snapshot_id, endpoint_id),
    FOREIGN KEY (workspace_id, snapshot_id) REFERENCES graph_snapshots(workspace_id, snapshot_id)
);

CREATE INDEX IF NOT EXISTS idx_endpoints_lookup
    ON snapshot_endpoints (workspace_id, snapshot_id, http_method, normalized_path);

CREATE TABLE IF NOT EXISTS snapshot_dependencies (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    ecosystem TEXT NOT NULL CHECK (ecosystem IN ('python','node','rust','java')),
    package_name TEXT NOT NULL,
    version_spec TEXT NOT NULL,
    is_exact INTEGER NOT NULL CHECK (is_exact IN (0, 1)),
    source_file TEXT NOT NULL,
    PRIMARY KEY (workspace_id, snapshot_id, ecosystem, package_name, source_file),
    FOREIGN KEY (workspace_id, snapshot_id) REFERENCES graph_snapshots(workspace_id, snapshot_id)
);

COMMIT;

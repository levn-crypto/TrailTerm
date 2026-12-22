-- ADR-0001: Single-base cumulative sparse delta snapshots (`S1-04` Option 1).
-- Materialized checkpoints live in `snapshot_*` tables; sparse delta snapshots store
-- only changed files/nodes and affected-source edges relative to a materialized `base_snapshot_id`.
PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;

CREATE INDEX IF NOT EXISTS snapshot_nodes_by_path
    ON snapshot_nodes (workspace_id, snapshot_id, relative_path);

CREATE TABLE IF NOT EXISTS snapshot_deltas (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    base_snapshot_id TEXT NOT NULL,
    delta_depth INTEGER NOT NULL CHECK (delta_depth >= 1),
    PRIMARY KEY (workspace_id, snapshot_id),
    CHECK (snapshot_id <> base_snapshot_id),
    FOREIGN KEY (workspace_id, snapshot_id)
        REFERENCES graph_snapshots(workspace_id, snapshot_id),
    FOREIGN KEY (workspace_id, base_snapshot_id)
        REFERENCES graph_snapshots(workspace_id, snapshot_id)
);

CREATE TABLE IF NOT EXISTS snapshot_delta_superseded_files (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    PRIMARY KEY (workspace_id, snapshot_id, relative_path),
    FOREIGN KEY (workspace_id, snapshot_id)
        REFERENCES snapshot_deltas(workspace_id, snapshot_id)
);

CREATE TABLE IF NOT EXISTS snapshot_delta_superseded_edge_files (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    PRIMARY KEY (workspace_id, snapshot_id, relative_path),
    FOREIGN KEY (workspace_id, snapshot_id)
        REFERENCES snapshot_deltas(workspace_id, snapshot_id)
);

CREATE TABLE IF NOT EXISTS snapshot_delta_superseded_edge_nodes (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    source_identity TEXT NOT NULL,
    PRIMARY KEY (workspace_id, snapshot_id, source_identity),
    FOREIGN KEY (workspace_id, snapshot_id)
        REFERENCES snapshot_deltas(workspace_id, snapshot_id)
);

CREATE TABLE IF NOT EXISTS snapshot_delta_files (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    file_version_id TEXT NOT NULL,
    content_hash TEXT NOT NULL REFERENCES source_blobs(content_hash),
    generation INTEGER NOT NULL CHECK (generation >= 1),
    PRIMARY KEY (workspace_id, snapshot_id, relative_path),
    FOREIGN KEY (workspace_id, snapshot_id)
        REFERENCES snapshot_deltas(workspace_id, snapshot_id)
);

CREATE TABLE IF NOT EXISTS snapshot_delta_nodes (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    identity_id TEXT NOT NULL,
    version_id TEXT NOT NULL,
    node_type TEXT NOT NULL,
    qualified_name TEXT NOT NULL,
    roles_json TEXT NOT NULL,
    signature_hash TEXT NOT NULL,
    declaration_hash TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    file_version_id TEXT NOT NULL,
    file_hash TEXT NOT NULL,
    start_byte INTEGER NOT NULL CHECK (start_byte >= 0),
    end_byte INTEGER NOT NULL CHECK (end_byte >= start_byte),
    PRIMARY KEY (workspace_id, snapshot_id, identity_id),
    UNIQUE (workspace_id, snapshot_id, identity_id, version_id),
    FOREIGN KEY (workspace_id, snapshot_id, relative_path)
        REFERENCES snapshot_delta_files(workspace_id, snapshot_id, relative_path)
);

CREATE TABLE IF NOT EXISTS snapshot_delta_edges (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    edge_key TEXT NOT NULL,
    edge_version_id TEXT NOT NULL,
    relation_type TEXT NOT NULL,
    source_identity TEXT NOT NULL,
    source_version TEXT NOT NULL,
    target_identity TEXT NOT NULL,
    target_version TEXT NOT NULL,
    assertion TEXT NOT NULL,
    PRIMARY KEY (workspace_id, snapshot_id, edge_key),
    UNIQUE (workspace_id, snapshot_id, relation_type, source_identity, target_identity),
    FOREIGN KEY (workspace_id, snapshot_id)
        REFERENCES snapshot_deltas(workspace_id, snapshot_id)
);

CREATE TABLE IF NOT EXISTS snapshot_delta_edge_evidence (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    edge_key TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    file_version_id TEXT NOT NULL,
    file_hash TEXT NOT NULL REFERENCES source_blobs(content_hash),
    start_byte INTEGER NOT NULL CHECK (start_byte >= 0),
    end_byte INTEGER NOT NULL CHECK (end_byte >= start_byte),
    PRIMARY KEY (workspace_id, snapshot_id, edge_key, relative_path, start_byte, end_byte),
    FOREIGN KEY (workspace_id, snapshot_id, edge_key)
        REFERENCES snapshot_delta_edges(workspace_id, snapshot_id, edge_key)
);

CREATE INDEX IF NOT EXISTS snapshot_delta_edges_inbound
    ON snapshot_delta_edges (workspace_id, snapshot_id, target_identity, relation_type);
CREATE INDEX IF NOT EXISTS snapshot_delta_edges_outbound
    ON snapshot_delta_edges (workspace_id, snapshot_id, source_identity, relation_type);

COMMIT;

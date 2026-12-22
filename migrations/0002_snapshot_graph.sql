-- P0-04 snapshot graph and captured source. Apply after storage.sql on a fresh probe database.
-- The writer hashes bytes before insertion and publishes all rows and the head in one transaction.
PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;

CREATE TABLE source_blobs (
    content_hash TEXT PRIMARY KEY NOT NULL,
    source_bytes BLOB NOT NULL CHECK (typeof(source_bytes) = 'blob')
);

CREATE UNIQUE INDEX snapshot_file_origin ON snapshot_files
    (workspace_id, snapshot_id, relative_path, file_version_id, content_hash);

CREATE TABLE snapshot_sources (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    file_version_id TEXT NOT NULL,
    content_hash TEXT NOT NULL REFERENCES source_blobs(content_hash),
    PRIMARY KEY (workspace_id, snapshot_id, relative_path),
    UNIQUE (workspace_id, snapshot_id, relative_path, file_version_id, content_hash),
    FOREIGN KEY (workspace_id, snapshot_id, relative_path, file_version_id, content_hash)
        REFERENCES snapshot_files(workspace_id, snapshot_id, relative_path, file_version_id, content_hash)
);

CREATE TABLE snapshot_nodes (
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
    FOREIGN KEY (workspace_id, snapshot_id, relative_path, file_version_id, file_hash)
        REFERENCES snapshot_sources(workspace_id, snapshot_id, relative_path, file_version_id, content_hash)
);

CREATE TABLE snapshot_edges (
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
    FOREIGN KEY (workspace_id, snapshot_id, source_identity, source_version)
        REFERENCES snapshot_nodes(workspace_id, snapshot_id, identity_id, version_id),
    FOREIGN KEY (workspace_id, snapshot_id, target_identity, target_version)
        REFERENCES snapshot_nodes(workspace_id, snapshot_id, identity_id, version_id)
);

CREATE TABLE snapshot_edge_evidence (
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    edge_key TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    file_version_id TEXT NOT NULL,
    file_hash TEXT NOT NULL,
    start_byte INTEGER NOT NULL CHECK (start_byte >= 0),
    end_byte INTEGER NOT NULL CHECK (end_byte >= start_byte),
    PRIMARY KEY (workspace_id, snapshot_id, edge_key, relative_path, start_byte, end_byte),
    FOREIGN KEY (workspace_id, snapshot_id, edge_key)
        REFERENCES snapshot_edges(workspace_id, snapshot_id, edge_key),
    FOREIGN KEY (workspace_id, snapshot_id, relative_path, file_version_id, file_hash)
        REFERENCES snapshot_sources(workspace_id, snapshot_id, relative_path, file_version_id, content_hash)
);

CREATE INDEX snapshot_edges_inbound ON snapshot_edges (workspace_id, snapshot_id, target_identity, relation_type);
CREATE INDEX snapshot_edges_outbound ON snapshot_edges (workspace_id, snapshot_id, source_identity, relation_type);

PRAGMA user_version = 1;
COMMIT;
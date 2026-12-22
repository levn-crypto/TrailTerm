//! In-process SQLite 3.54.1 storage, atomic publish fence, and event replay (`S1-02`).

pub mod context;
pub mod delta;
pub mod events;
pub mod graph_query;
pub mod publish;

use ae_domain::error::{DomainError, ErrorCode};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
use std::time::Duration;

/// Expected bundled SQLite version number (`3.54.1`, includes WAL-reset fix >= 3.51.3).
pub const EXPECTED_SQLITE_VERSION: i32 = 3054001;

const MIGRATIONS: [(&str, &str); 9] = [
    ("0001_storage.sql", include_str!("../../../../migrations/0001_storage.sql")),
    ("0002_snapshot_graph.sql", include_str!("../../../../migrations/0002_snapshot_graph.sql")),
    ("0003_snapshot_pins.sql", include_str!("../../../../migrations/0003_snapshot_pins.sql")),
    ("0004_context_delivery.sql", include_str!("../../../../migrations/0004_context_delivery.sql")),
    ("0005_context_delivery_integrity.sql", include_str!("../../../../migrations/0005_context_delivery_integrity.sql")),
    ("0006_events_replay.sql", include_str!("../../../../migrations/0006_events_replay.sql")),
    ("0007_snapshot_delta.sql", include_str!("../../../../migrations/0007_snapshot_delta.sql")),
    ("0008_endpoints_and_deps.sql", include_str!("../../../../migrations/0008_endpoints_and_deps.sql")),
    ("0009_checkpoints_and_notes.sql", include_str!("../../../../migrations/0009_checkpoints_and_notes.sql")),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedFile {
    pub relative_path: String,
    pub file_version_id: String,
    pub content_hash: String,
    pub generation: Option<i64>,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedNode {
    pub identity_id: String,
    pub version_id: String,
    pub node_type: String,
    pub qualified_name: String,
    pub roles: Vec<String>,
    pub signature_hash: String,
    pub declaration_hash: String,
    pub relative_path: String,
    pub file_version_id: String,
    pub file_hash: String,
    pub start_byte: usize,
    pub end_byte: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedEdgeEvidence {
    pub relative_path: String,
    pub file_version_id: String,
    pub file_hash: String,
    pub start_byte: usize,
    pub end_byte: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedEdge {
    pub edge_key: String,
    pub edge_version_id: String,
    pub relation_type: String,
    pub source_identity: String,
    pub source_version: String,
    pub target_identity: String,
    pub target_version: String,
    pub assertion: String,
    pub evidence: Vec<IndexedEdgeEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirtyScope {
    pub relative_path: String,
    pub reason: String,
    pub hop_depth: i64,
    pub generation: i64,
}

#[derive(Debug, Clone)]
pub struct PublishRequest {
    pub workspace_id: String,
    pub snapshot_id: String,
    pub source_manifest_hash: String,
    pub expected_epoch: Option<i64>,
    pub expected_head: Option<String>,
    pub files: Vec<CapturedFile>,
    pub nodes: Vec<IndexedNode>,
    pub edges: Vec<IndexedEdge>,
    pub dirty_scopes: Vec<DirtyScope>,
    pub clear_dirty_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishReceipt {
    pub workspace_id: String,
    pub snapshot_id: String,
    pub snapshot_seq: i64,
    pub event_seq: i64,
    pub epoch: i64,
    pub reused_existing_snapshot: bool,
    pub dirty_scope_count: usize,
}

pub struct StorageDb {
    pub(crate) conn: Connection,
}

impl StorageDb {
    /// Opens or creates a writable WAL SQLite database with hardened security settings
    /// and applies the 6 official schema migrations if the database is empty.
    pub fn open_read_write(path: &Path) -> Result<Self, DomainError> {
        verify_sqlite_runtime()?;
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let conn = Connection::open_with_flags(path, flags).map_err(storage_err)?;
        harden_connection(&conn, true)?;
        let mut db = Self { conn };
        db.ensure_migrated()?;
        Ok(db)
    }

    /// Opens an existing SQLite database in strictly read-only mode.
    pub fn open_read_only(path: &Path) -> Result<Self, DomainError> {
        verify_sqlite_runtime()?;
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let conn = Connection::open_with_flags(path, flags).map_err(storage_err)?;
        harden_connection(&conn, false)?;
        Ok(Self { conn })
    }

    /// Opens an isolated in-memory database (for fast unit tests).
    pub fn open_in_memory() -> Result<Self, DomainError> {
        verify_sqlite_runtime()?;
        let conn = Connection::open_in_memory().map_err(storage_err)?;
        harden_connection(&conn, true)?;
        let mut db = Self { conn };
        db.ensure_migrated()?;
        Ok(db)
    }

    fn ensure_migrated(&mut self) -> Result<(), DomainError> {
        let has_workspaces: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='workspaces')",
                [],
                |row| row.get(0),
            )
            .map_err(storage_err)?;
        if !has_workspaces {
            for (name, sql) in MIGRATIONS {
                self.conn.execute_batch(sql).map_err(|e| {
                    DomainError::new(
                        ErrorCode::StorageError,
                        format!("migration '{name}' failed: {e}"),
                    )
                })?;
            }
            return Ok(());
        }
        // Upgrade pre-existing 0001..0006 DBs cleanly with additive 0007 sparse delta tables.
        let has_deltas: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='snapshot_deltas')",
                [],
                |row| row.get(0),
            )
            .map_err(storage_err)?;
        if !has_deltas {
            let (name, sql) = MIGRATIONS[6];
            self.conn.execute_batch(sql).map_err(|e| {
                DomainError::new(
                    ErrorCode::StorageError,
                    format!("migration '{name}' failed: {e}"),
                )
            })?;
        }
        Ok(())
    }

    /// Runs `PRAGMA wal_checkpoint(TRUNCATE)` on a writable WAL database.
    pub fn checkpoint_truncate(&mut self) -> Result<(), DomainError> {
        self.conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(storage_err)
    }

    /// Verifies `PRAGMA foreign_key_check` (0 rows) and `PRAGMA integrity_check == "ok"`.
    pub fn verify_integrity(&self) -> Result<(), DomainError> {
        let fk_count: i64 = self
            .conn
            .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r.get(0))
            .map_err(storage_err)?;
        if fk_count != 0 {
            return Err(DomainError::new(
                ErrorCode::StorageError,
                format!("foreign key check found {fk_count} violations"),
            ));
        }
        let ic: String = self
            .conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .map_err(storage_err)?;
        if ic != "ok" {
            return Err(DomainError::new(
                ErrorCode::StorageError,
                format!("integrity_check failed: {ic}"),
            ));
        }
        Ok(())
    }
}

fn verify_sqlite_runtime() -> Result<(), DomainError> {
    let ver = rusqlite::version_number();
    if ver != EXPECTED_SQLITE_VERSION {
        return Err(DomainError::new(
            ErrorCode::StorageError,
            format!("unexpected SQLite version {ver}; expected {EXPECTED_SQLITE_VERSION} (3.54.1)"),
        ));
    }
    Ok(())
}

fn harden_connection(conn: &Connection, writable: bool) -> Result<(), DomainError> {
    // rusqlite disables load_extension by default (feature `load_extension` is not enabled).
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .map_err(storage_err)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)
        .map_err(storage_err)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY, true)
        .map_err(storage_err)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false)
        .map_err(storage_err)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DDL, false)
        .map_err(storage_err)?;
    conn.busy_timeout(Duration::from_millis(500)).map_err(storage_err)?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY;")
        .map_err(storage_err)?;
    if writable {
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
            .map_err(storage_err)?;
    }
    Ok(())
}

pub(crate) fn storage_err(err: rusqlite::Error) -> DomainError {
    DomainError::new(ErrorCode::StorageError, err.to_string())
}

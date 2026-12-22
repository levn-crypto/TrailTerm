//! Core dependency-inversion ports (`DEV-01-03`).

use ae_domain::error::DomainError;

/// Monotonic/wall clock port for deterministic testing.
pub trait Clock {
    fn now_unix_ms(&self) -> u64;
}

/// Request and correlation identifier generator port.
pub trait IdGenerator {
    fn next_id(&self) -> String;
}

/// Restricted workspace-scoped file I/O port.
pub trait FileAccess {
    fn read_file(&self, workspace_id: &str, relative_path: &str) -> Result<Vec<u8>, DomainError>;
    fn write_file_atomic(
        &self,
        workspace_id: &str,
        relative_path: &str,
        bytes: &[u8],
    ) -> Result<(), DomainError>;
}

/// Child process spawn descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
}

/// Process spawning port (Core-only per `DEV-01-04`).
pub trait ProcessSpawner {
    fn spawn(&self, spec: &SpawnSpec) -> Result<u32, DomainError>;
}

/// Persistent workspace event append port.
pub trait EventStore {
    fn append_event(
        &self,
        workspace_id: &str,
        snapshot_id: Option<&str>,
        event_type: &str,
        payload_json: &str,
    ) -> Result<u64, DomainError>;
}

//! Verified bridge access to an explicitly configured local SQLite snapshot store.
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::hex_lower;
use std::{fs, path::PathBuf, process::{Command, Stdio}};

#[derive(Clone)]
pub struct SnapshotStore {
    bridge: PathBuf,
    database: PathBuf,
    workspace: String,
}

impl SnapshotStore {
    pub fn open(
        bridge: PathBuf,
        database: PathBuf,
        workspace: String,
        expected_hash: &str,
    ) -> Result<Self, DomainError> {
        if !bridge.is_absolute() || !database.is_absolute() || workspace.is_empty() {
            return Err(unavailable("Snapshot store requires absolute paths and a workspace ID"));
        }
        let bridge = bridge.canonicalize().map_err(|_| unavailable("Snapshot bridge is missing"))?;
        let database = database.canonicalize().map_err(|_| unavailable("Snapshot database is missing"))?;
        if !database.is_file() || !bridge.is_file() {
            return Err(unavailable("Snapshot store paths must refer to files"));
        }
        let bytes = fs::read(&bridge).map_err(|_| unavailable("Snapshot bridge cannot be read"))?;
        if !hex_lower(&ae_domain::sha256::sha256_bytes(&bytes)).eq_ignore_ascii_case(expected_hash) {
            return Err(unavailable("Snapshot bridge SHA-256 does not match the configured value"));
        }
        Ok(Self { bridge, database, workspace })
    }

    pub fn graph(&self) -> Result<String, DomainError> {
        self.query("graph", &[])
    }

    pub fn source(&self, snapshot_id: &str, identity_id: &str) -> Result<String, DomainError> {
        for identity in [snapshot_id, identity_id] {
            let digest = identity.strip_prefix("sha256:").unwrap_or("");
            if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(DomainError::new(ErrorCode::InvalidArgument, "Invalid snapshot or node ID"));
            }
        }
        self.query("source", &[snapshot_id, identity_id])
    }

    pub fn context_operation(&self, method: &str, args: &[&str]) -> Result<String, DomainError> {
        let mode = match method {
            "draft" => "context-draft",
            "review" => "context-review",
            "status" => "context-status",
            "claim" => "context-claim",
            "written" => "context-written",
            "confirm" => "context-confirm",
            "unknown" => "context-unknown",
            "failed" => "context-failed",
            "recover" => "context-recover",
            _ => return Err(unavailable("Unsupported Context operation")),
        };
        self.query(mode, args)
    }

    /// Publish a host-generated capture. The bridge compares its expected head inside the transaction.
    pub fn append(&self, capture: &std::path::Path, sql: &std::path::Path) -> Result<(), DomainError> {
        let mut command = Command::new(&self.bridge);
        command.arg("append").arg(&self.database).arg(capture).arg(sql);
        self.run(command).map(|_| ())
    }

    fn query(&self, method: &str, arguments: &[&str]) -> Result<String, DomainError> {
        let mut command = Command::new(&self.bridge);
        command.arg(method).arg(&self.database).arg(&self.workspace)
            .args(arguments);
        self.run(command)
    }

    fn run(&self, mut command: Command) -> Result<String, DomainError> {
        command.stdin(Stdio::null()).env_clear();
        for key in ["SystemRoot", "TEMP", "TMP"] {
            if let Some(val) = std::env::var_os(key) {
                command.env(key, val);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let output = command.output().map_err(|_| unavailable("Could not start snapshot bridge"))?;
        match output.status.code() {
            Some(0) => String::from_utf8(output.stdout)
                .map_err(|_| unavailable("Snapshot bridge returned invalid UTF-8")),
            Some(3) => Err(DomainError::new(
                ErrorCode::SnapshotExpired, "Snapshot or node is unavailable in this workspace")),
            Some(4) => Err(DomainError::new(ErrorCode::InvalidArgument, "Context revision, review, or delivery state no longer matches")),
            _ => {
                let detail = String::from_utf8_lossy(&output.stderr);
                let msg = detail.trim();
                if msg.is_empty() {
                    Err(unavailable("SQLite snapshot query failed"))
                } else {
                    Err(unavailable(&format!("SQLite snapshot query failed: {msg}")))
                }
            }
        }
    }
}

fn unavailable(message: &str) -> DomainError {
    DomainError::new(ErrorCode::SourceUnavailable, message)
}


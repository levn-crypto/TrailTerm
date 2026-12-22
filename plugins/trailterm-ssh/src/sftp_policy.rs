//! Per-SFTP-session authorization. The server retains PendingWrite, never the client.
//! Consume the result immediately on the same serialized session before dispatch.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const CONFIRM_FOR: Duration = Duration::from_secs(30);

/// Operations describe the exact remote paths. Non-replacing creates/renames
/// must use exclusive server semantics. Never downgrade them to replace on error.
#[derive(Debug, PartialEq, Eq)]
pub enum Write {
    CreateExclusive(String),
    MakeDirectory(String),
    RenameExclusive { from: String, to: String },
    DeleteFile(String),
    RemoveEmptyDirectory(String),
    ReplaceFile(String),
    ReplaceByRename { from: String, to: String },
    SetPermissions { path: String, mode: u32 },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Denied {
    ReadOnly,
    Expired,
    WrongSession,
    InvalidPath,
    InvalidMode,
}

#[derive(Debug)]
pub enum Permission {
    Execute(Write),
    Confirm(PendingWrite),
}

#[derive(Debug)]
pub struct PendingWrite {
    epoch: Arc<()>,
    issued: Instant,
    operation: Write,
}

impl PendingWrite {
    pub fn operation(&self) -> &Write {
        &self.operation
    }
}

#[derive(Default)]
pub struct Policy {
    epoch: Option<Arc<()>>,
}

impl Policy {
    pub fn is_read_only(&self) -> bool {
        self.epoch.is_none()
    }

    /// Called after explicit user action. Re-lock on disconnect or host switch.
    pub fn unlock(&mut self) {
        self.epoch = Some(Arc::new(()));
    }
    pub fn lock(&mut self) {
        self.epoch = None;
    }

    pub fn request(&self, operation: Write) -> Result<Permission, Denied> {
        let epoch = self.epoch.as_ref().ok_or(Denied::ReadOnly)?;
        use Write::*;
        let confirm = match &operation {
            CreateExclusive(path) | MakeDirectory(path) => {
                validate(path)?;
                false
            }
            RenameExclusive { from, to } | ReplaceByRename { from, to } => {
                validate(from)?;
                validate(to)?;
                if from == to {
                    return Err(Denied::InvalidPath);
                }
                matches!(operation, ReplaceByRename { .. })
            }
            DeleteFile(path) | RemoveEmptyDirectory(path) | ReplaceFile(path) => {
                validate(path)?;
                true
            }
            SetPermissions { path, mode } => {
                validate(path)?;
                if *mode > 0o777 {
                    return Err(Denied::InvalidMode);
                }
                true
            }
        };
        Ok(if confirm {
            Permission::Confirm(PendingWrite {
                epoch: epoch.clone(),
                issued: Instant::now(),
                operation,
            })
        } else {
            Permission::Execute(operation)
        })
    }

    /// The pending value cannot be cloned or re-used. No path is accepted from
    /// the confirmation request. A re-lock invalidates all outstanding prompts.
    pub fn confirm(&self, pending: PendingWrite) -> Result<Write, Denied> {
        let epoch = self.epoch.as_ref().ok_or(Denied::ReadOnly)?;
        if !Arc::ptr_eq(epoch, &pending.epoch) {
            return Err(Denied::WrongSession);
        }
        if pending.issued.elapsed() >= CONFIRM_FOR {
            return Err(Denied::Expired);
        }
        Ok(pending.operation)
    }
}

// Require the backend to resolve paths before presenting any destructive action.
// Symlink handling and remote entry identity checks belong to the SFTP adapter.
fn validate(path: &str) -> Result<(), Denied> {
    let relative = path.strip_prefix('/').ok_or(Denied::InvalidPath)?;
    if path.len() > 4096
        || path.chars().any(char::is_control)
        || relative
            .split('/')
            .any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(Denied::InvalidPath);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Write::*, *};

    fn pending(policy: &Policy, operation: Write) -> PendingWrite {
        let Permission::Confirm(prompt) = policy.request(operation).unwrap() else {
            panic!("missing confirmation")
        };
        prompt
    }

    #[test]
    fn all_mutations_locked_by_default() {
        let policy = Policy::default();
        assert!(policy.is_read_only());
        for operation in [
            CreateExclusive("/a".into()),
            MakeDirectory("/b".into()),
            RenameExclusive {
                from: "/a".into(),
                to: "/b".into(),
            },
            ReplaceByRename {
                from: "/a".into(),
                to: "/b".into(),
            },
            RemoveEmptyDirectory("/b".into()),
            DeleteFile("/a".into()),
            ReplaceFile("/a".into()),
            SetPermissions {
                path: "/a".into(),
                mode: 0o600,
            },
        ] {
            assert_eq!(policy.request(operation).unwrap_err(), Denied::ReadOnly);
        }
    }

    #[test]
    fn confirmation_bound_to_operation_and_unlock_period() {
        let mut policy = Policy::default();
        policy.unlock();
        let mut other = Policy::default();
        other.unlock();
        let prompt = pending(&policy, DeleteFile("/a".into()));
        assert_eq!(other.confirm(prompt), Err(Denied::WrongSession));
        let first = pending(&policy, ReplaceFile("/a".into()));
        let second = pending(&policy, RemoveEmptyDirectory("/b".into()));
        policy.lock();
        assert_eq!(policy.confirm(first), Err(Denied::ReadOnly));
        policy.unlock();
        assert_eq!(policy.confirm(second), Err(Denied::WrongSession));
        let mut late = pending(&policy, DeleteFile("/file".into()));
        late.issued -= CONFIRM_FOR;
        assert_eq!(policy.confirm(late), Err(Denied::Expired));
        let prompt = pending(
            &policy,
            ReplaceByRename {
                from: "/a".into(),
                to: "/b".into(),
            },
        );
        assert_eq!(
            policy.confirm(prompt),
            Ok(ReplaceByRename {
                from: "/a".into(),
                to: "/b".into()
            })
        );
    }

    #[test]
    fn no_recursive_root_or_ambiguous_paths() {
        let mut policy = Policy::default();
        policy.unlock();
        for path in ["/", "relative", "/a/..", "/a/.", "/a//b", "/a\0", "/a\nb"] {
            assert_eq!(
                policy.request(DeleteFile(path.into())).unwrap_err(),
                Denied::InvalidPath
            );
        }
        assert_eq!(
            policy
                .request(SetPermissions {
                    path: "/a".into(),
                    mode: 0o4755
                })
                .unwrap_err(),
            Denied::InvalidMode
        );
        assert!(matches!(
            policy.request(CreateExclusive("/文件 名".into())),
            Ok(Permission::Execute(_))
        ));
    }
}

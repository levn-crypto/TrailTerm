#![forbid(unsafe_code)]
#![cfg(any(target_os = "macos", target_os = "linux"))]
//! System credentials for the desktop and DB plugin. JSON files only store
//! opaque references. A new slot per write preserves the old one until commit.

use ae_domain::sha256::{hex_lower, sha256_bytes};
use keyring::{Entry, Error};

const PREFIX: &str = "keyring:v1:";

#[derive(Clone, Copy)]
pub enum Scope<'a> {
    CommitApi(&'a str),
    Database(&'a str),
}

fn storage_error(error: Error) -> String {
    if matches!(error, Error::NoEntry) {
        return "系统凭据不存在或与当前配置不匹配，请重新输入密钥".into();
    }
    // Never include backend diagnostics or credential data in UI errors.
    #[cfg(target_os = "macos")]
    let help = "请解锁 macOS 登录钥匙串并允许访问";
    #[cfg(target_os = "linux")]
    let help = "请启动并解锁 Linux Secret Service（如 GNOME Keyring），并检查会话 D-Bus";
    format!("系统凭据存储不可用，{help}。不会回退到明文存储。")
}

impl Scope<'_> {
    fn entry(self, reference: &str) -> Result<Entry, String> {
        let slot = reference
            .strip_prefix(PREFIX)
            .filter(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            .ok_or("凭据格式不受支持，请重新输入密钥")?;
        let (service, binding) = match self {
            Self::CommitApi(url) => ("dev.trailterm.commit-api", url.trim()),
            Self::Database(id) => ("dev.trailterm.db", id),
        };
        // Do not put a URL, login name or connection ID into keyring metadata.
        let account = format!("{}-{slot}", hex_lower(&sha256_bytes(binding.as_bytes())));
        Entry::new(service, &account).map_err(storage_error)
    }

    pub fn save(self, secret: &str) -> Result<String, String> {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(|_| "无法生成系统凭据 ID")?;
        let reference = format!("{PREFIX}{}", hex_lower(&nonce));
        self.entry(&reference)?
            .set_password(secret)
            .map_err(storage_error)?;
        Ok(reference)
    }

    pub fn read(self, reference: &str) -> Result<String, String> {
        self.entry(reference)?.get_password().map_err(storage_error)
    }

    fn remove(self, reference: &str) -> Result<(), String> {
        if !reference.starts_with(PREFIX) {
            return Ok(()); // Empty or a Windows DPAPI blob.
        }
        match self.entry(reference)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(e) => Err(storage_error(e)),
        }
    }
}

/// Publish a new reference before retiring the old slot. A failed write must
/// leave the old secret readable and remove only the newly allocated slot.
pub fn commit_change(
    old: (Scope<'_>, &str),
    new: (Scope<'_>, &str),
    write: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if old.1 == new.1 {
        return write();
    }
    if let Err(error) = write() {
        return match new.0.remove(new.1) {
            Ok(()) => Err(error),
            Err(e) => Err(format!("{error}；新凭据清理失败：{e}")),
        };
    }
    old.0
        .remove(old.1)
        .map_err(|e| format!("配置已保存，但旧凭据清理失败：{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_foreign_or_malformed_references_before_contacting_the_store() {
        for bad in [
            "",
            "dpapi2:abc",
            "b64:abc",
            "keyring:v1:",
            "keyring:v1:../x",
        ] {
            assert!(Scope::Database("test").read(bad).is_err());
        }
    }

    #[test]
    #[ignore = "requires an unlocked native test keyring"]
    fn native_keyring_rollback_preserves_original() {
        let scope = Scope::Database("unit-test");
        let old = scope.save("first").unwrap();
        let new = scope.save("second").unwrap();
        assert!(commit_change((scope, &old), (scope, &new), || Err("disk full".into())).is_err());
        assert_eq!(scope.read(&old).unwrap(), "first");
        assert!(scope.read(&new).is_err());
        assert!(Scope::Database("other").read(&old).is_err());
        assert!(Scope::CommitApi("unit-test").read(&old).is_err());
        commit_change((scope, &old), (scope, ""), || Ok(())).unwrap();
        assert!(scope.read(&old).is_err());
    }
}

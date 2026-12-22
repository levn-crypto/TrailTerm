#![forbid(unsafe_code)]
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
use trailterm_ssh::known_hosts::{Decision, Endpoint, Error, HostKey, PendingTrust, check};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "trailterm-trust-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn file(&self) -> PathBuf {
        self.0.join("known_hosts.json")
    }
    fn pending(&self, host: &str, port: u16, id: char) -> PendingTrust {
        let endpoint = Endpoint::new(host, port).unwrap();
        match check(&self.0, endpoint, key(id)).unwrap() {
            Decision::Confirm(pending) => pending,
            Decision::Trusted => panic!("unexpected silent trust"),
        }
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        for file in [
            "known_hosts.lock",
            "known_hosts.json",
            "known_hosts.json.tmp",
        ] {
            let _ = fs::remove_file(self.0.join(file));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn key(id: char) -> HostKey {
    HostKey::new(
        "ssh-ed25519",
        &format!("SHA256:{}A", id.to_string().repeat(42)),
    )
    .unwrap()
}

#[test]
fn first_use_requires_explicit_confirmation_and_reloads_from_disk() {
    let d = Sandbox::new();
    drop(d.pending("Server.Example.", 22, 'A'));
    assert!(!d.file().exists());
    let pending = d.pending("SERVER.example", 22, 'A');
    assert_eq!(pending.endpoint().host(), "server.example");
    assert_eq!(pending.key().algorithm(), "ssh-ed25519");
    pending.confirm().unwrap();
    let endpoint = Endpoint::new("server.example", 22).unwrap();
    assert!(matches!(
        check(&d.0, endpoint.clone(), key('A')),
        Ok(Decision::Trusted)
    ));
    d.pending("server.example", 2222, 'B').confirm().unwrap();
    assert!(matches!(
        check(&d.0, endpoint, key('A')),
        Ok(Decision::Trusted)
    ));
}

#[test]
fn changed_fingerprint_or_algorithm_has_no_confirmation_path() {
    let d = Sandbox::new();
    d.pending("[2001:db8::1]", 22, 'A').confirm().unwrap();
    let endpoint = Endpoint::new("2001:0db8::1", 22).unwrap();
    let before = fs::read(d.file()).unwrap();
    let other = HostKey::new("ssh-rsa", key('A').fingerprint()).unwrap();
    for received in [key('B'), other] {
        assert_eq!(
            check(&d.0, endpoint.clone(), received.clone()).unwrap_err(),
            Error::Changed {
                expected: key('A'),
                received
            }
        );
    }
    assert_eq!(before, fs::read(d.file()).unwrap());
}

#[test]
fn two_pending_panes_cannot_replace_the_winning_key() {
    let d = Sandbox::new();
    let first = d.pending("host", 22, 'A');
    let same = d.pending("host", 22, 'A');
    let stale = d.pending("host", 22, 'B');
    first.confirm().unwrap();
    same.confirm().unwrap();
    assert!(matches!(stale.confirm(), Err(Error::Changed { .. })));
    assert!(matches!(
        check(&d.0, Endpoint::new("host", 22).unwrap(), key('A')),
        Ok(Decision::Trusted)
    ));
}

#[test]
fn racing_confirmations_allow_only_one_distinct_key() {
    use std::{sync::Barrier, thread};
    let d = Sandbox::new();
    let left = d.pending("host", 22, 'A');
    let right = d.pending("host", 22, 'B');
    let barrier = Barrier::new(2);
    let (a, b) = thread::scope(|s| {
        let handle = s.spawn(|| {
            barrier.wait();
            left.confirm()
        });
        barrier.wait();
        let other = right.confirm();
        (handle.join().unwrap(), other)
    });
    assert_ne!(a.is_ok(), b.is_ok());
    let (accepted, rejected) = if a.is_ok() { ('A', 'B') } else { ('B', 'A') };
    let host = Endpoint::new("host", 22).unwrap();
    assert!(matches!(
        check(&d.0, host.clone(), key(accepted)),
        Ok(Decision::Trusted)
    ));
    assert!(matches!(
        check(&d.0, host, key(rejected)),
        Err(Error::Changed { .. })
    ));
}

#[test]
fn damaged_or_duplicate_records_fail_closed() {
    let d = Sandbox::new();
    d.pending("host", 22, 'A').confirm().unwrap();
    let data = fs::read_to_string(d.file()).unwrap();
    let row = data.lines().nth(1).unwrap();
    for bad in [
        vec![],
        b"[]".to_vec(),
        vec![0xff],
        vec![0; 1024 * 1024 + 1],
        format!("[\n{row},\n{row}\n]\n").into_bytes(),
        data.replace("22,", "0022,").into_bytes(),
    ] {
        fs::write(d.file(), &bad).unwrap();
        assert!(matches!(
            check(&d.0, Endpoint::new("new", 22).unwrap(), key('B')),
            Err(Error::Corrupt)
        ));
        assert_eq!(bad, fs::read(d.file()).unwrap());
    }
}

#[test]
fn locked_files_and_failed_writes_never_grant_trust() {
    let d = Sandbox::new();
    d.pending("host", 22, 'A').confirm().unwrap();
    let pending = d.pending("other", 22, 'B');
    let before = fs::read(d.file()).unwrap();
    let held = fs::File::options()
        .write(true)
        .open(d.0.join("known_hosts.lock"))
        .unwrap();
    held.try_lock().unwrap();
    assert!(matches!(
        check(&d.0, Endpoint::new("host", 22).unwrap(), key('A')),
        Err(Error::Storage)
    ));
    drop(held);
    fs::write(d.0.join("known_hosts.json.tmp"), b"previous").unwrap();
    assert_eq!(pending.confirm(), Err(Error::Storage));
    assert_eq!(before, fs::read(d.file()).unwrap());
}

#[test]
fn reject_ambiguous_addresses_and_noncanonical_digests() {
    for bad in [
        "",
        "user@host",
        "host:22",
        "a..b",
        "a\"b",
        "127.1",
        "127.0.0.01",
        "bad\nhost",
        "[invalid]",
    ] {
        assert!(Endpoint::new(bad, 22).is_err());
    }
    assert!(Endpoint::new("host", 0).is_err());
    assert!(HostKey::new("ssh-ed25519", "SHA256:abc").is_err());
    assert!(HostKey::new("bad\"key", key('A').fingerprint()).is_err());
    assert!(HostKey::new("ssh-ed25519", &format!("SHA256:{}B", "a".repeat(42))).is_err());
}

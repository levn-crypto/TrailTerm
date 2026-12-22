//! Trust on first use. Only the SSH handler may supply the negotiated public key.
//! Keep PendingTrust with the suspended handshake, never deserialize it from the UI.
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    net::IpAddr,
    path::{Path, PathBuf},
};

const LIMIT: usize = 1024 * 1024;
type Pins = BTreeMap<Endpoint, HostKey>;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Endpoint {
    host: String,
    port: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostKey {
    algorithm: String,
    fingerprint: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidEndpoint,
    InvalidKey,
    Corrupt,
    Storage,
    Changed {
        expected: HostKey,
        received: HostKey,
    },
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}

impl Endpoint {
    /// Use the original requested endpoint, never a reverse DNS name.
    pub fn new(host: &str, port: u16) -> Result<Self, Error> {
        if port == 0 {
            return Err(Error::InvalidEndpoint);
        }
        let host = if let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            inner
                .parse::<std::net::Ipv6Addr>()
                .map_err(|_| Error::InvalidEndpoint)?
                .to_string()
        } else if let Ok(addr) = host.parse::<IpAddr>() {
            addr.to_string()
        } else {
            let dns = host.strip_suffix('.').unwrap_or(host);
            if dns.len() > 253
                || dns.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                || dns.split('.').any(|part| {
                    part.is_empty()
                        || part.len() > 63
                        || part.starts_with('-')
                        || part.ends_with('-')
                        || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                return Err(Error::InvalidEndpoint);
            }
            dns.to_ascii_lowercase()
        };
        Ok(Self { host, port })
    }

    pub fn host(&self) -> &str {
        &self.host
    }
    pub fn port(&self) -> u16 {
        self.port
    }
}

impl HostKey {
    /// Accept only the canonical, unpadded OpenSSH SHA-256 representation.
    /// Algorithm negotiation and computing the digest belong to the SSH library.
    pub fn new(algorithm: &str, fingerprint: &str) -> Result<Self, Error> {
        let value = fingerprint
            .strip_prefix("SHA256:")
            .ok_or(Error::InvalidKey)?;
        if algorithm.is_empty()
            || algorithm.len() > 128
            || !algorithm
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.@+".contains(&b))
            || value.len() != 43
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b))
            || !b"AEIMQUYcgkosw048".contains(&value.as_bytes()[42])
        {
            return Err(Error::InvalidKey);
        }
        Ok(Self {
            algorithm: algorithm.to_owned(),
            fingerprint: fingerprint.to_owned(),
        })
    }

    pub fn algorithm(&self) -> &str {
        &self.algorithm
    }
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

#[derive(Debug)]
pub enum Decision {
    Trusted,
    Confirm(PendingTrust),
}

/// Single-use, tied to one data directory, endpoint and observed key.
/// On cancellation or disconnect, drop the pending value with the handshake.
#[derive(Debug)]
pub struct PendingTrust {
    dir: PathBuf,
    endpoint: Endpoint,
    received: HostKey,
}

impl PendingTrust {
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }
    pub fn key(&self) -> &HostKey {
        &self.received
    }

    pub fn confirm(self) -> Result<(), Error> {
        let _lock = lock(&self.dir)?;
        let mut pins = read(&self.dir)?;
        if matches_pin(&pins, &self.endpoint, &self.received)? {
            return Ok(());
        }
        pins.insert(self.endpoint, self.received);
        persist(&self.dir, &pins)
    }
}

/// Pass only the host-provided plugin data directory, never a client-supplied path.
pub fn check(dir: &Path, endpoint: Endpoint, received: HostKey) -> Result<Decision, Error> {
    let _lock = lock(dir)?;
    if matches_pin(&read(dir)?, &endpoint, &received)? {
        Ok(Decision::Trusted)
    } else {
        Ok(Decision::Confirm(PendingTrust {
            dir: dir.to_owned(),
            endpoint,
            received,
        }))
    }
}

fn matches_pin(pins: &Pins, endpoint: &Endpoint, received: &HostKey) -> Result<bool, Error> {
    match pins.get(endpoint) {
        None => Ok(false),
        Some(pin) if pin == received => Ok(true),
        Some(pin) => Err(Error::Changed {
            expected: pin.clone(),
            received: received.clone(),
        }),
    }
}

pub fn regular(path: &Path) -> Result<bool, Error> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && !is_link(&m) => Ok(true),
        Ok(_) => Err(Error::Storage),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Error::Storage),
    }
}

#[cfg(windows)]
pub fn is_link(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
}
#[cfg(not(windows))]
pub fn is_link(meta: &fs::Metadata) -> bool {
    meta.is_symlink()
}

fn lock(dir: &Path) -> Result<File, Error> {
    let meta = fs::symlink_metadata(dir)?;
    if !dir.is_absolute() || !meta.is_dir() || is_link(&meta) {
        return Err(Error::Storage);
    }
    let path = dir.join("known_hosts.lock");
    regular(&path)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    file.try_lock().map_err(|_| Error::Storage)?;
    Ok(file)
}

// Canonical JSON subset: one array of [host, port, key type, fingerprint] per line.
// Constructors prohibit any character requiring JSON escaping. Reject unknown
// formats and duplicate endpoints instead of silently dropping existing pins.
fn row(endpoint: &Endpoint, key: &HostKey) -> String {
    format!(
        r#"["{}",{},"{}","{}"]"#,
        endpoint.host, endpoint.port, key.algorithm, key.fingerprint
    )
}

fn read(dir: &Path) -> Result<Pins, Error> {
    let path = dir.join("known_hosts.json");
    let mut pins = Pins::new();
    if !regular(&path)? {
        return Ok(pins);
    }
    let mut data = Vec::new();
    File::open(path)?
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut data)?;
    if data.len() > LIMIT {
        return Err(Error::Corrupt);
    }
    let text = std::str::from_utf8(&data).map_err(|_| Error::Corrupt)?;
    if text == "[\n\n]\n" {
        return Ok(pins);
    }
    let body = text
        .strip_prefix("[\n")
        .and_then(|s| s.strip_suffix("\n]\n"))
        .ok_or(Error::Corrupt)?;
    for line in body.split(",\n") {
        let mut fields = line
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .ok_or(Error::Corrupt)?
            .split(',');
        let host = fields.next().ok_or(Error::Corrupt)?.trim_matches('"');
        let port = fields
            .next()
            .ok_or(Error::Corrupt)?
            .parse()
            .map_err(|_| Error::Corrupt)?;
        let algorithm = fields.next().ok_or(Error::Corrupt)?.trim_matches('"');
        let fingerprint = fields.next().ok_or(Error::Corrupt)?.trim_matches('"');
        let endpoint = Endpoint::new(host, port).map_err(|_| Error::Corrupt)?;
        let key = HostKey::new(algorithm, fingerprint).map_err(|_| Error::Corrupt)?;
        if line != row(&endpoint, &key) || pins.insert(endpoint, key).is_some() {
            return Err(Error::Corrupt);
        }
    }
    Ok(pins)
}

fn persist(dir: &Path, pins: &Pins) -> Result<(), Error> {
    let mut data = String::from("[\n");
    for (i, (endpoint, key)) in pins.iter().enumerate() {
        if i != 0 {
            data.push_str(",\n");
        }
        data.push_str(&row(endpoint, key));
    }
    data.push_str("\n]\n");
    if data.len() > LIMIT {
        return Err(Error::Storage);
    }
    let tmp = dir.join("known_hosts.json.tmp");
    let mut file = File::create_new(&tmp)?;
    let result = (|| -> io::Result<()> {
        file.write_all(data.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, dir.join("known_hosts.json"))
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result.map_err(Into::into)
}

pub fn lookup(dir: &Path, endpoint: &Endpoint) -> Result<Option<HostKey>, Error> {
    let _guard = lock(dir)?;
    Ok(read(dir)?.remove(endpoint))
}
pub fn forget(dir: &Path, endpoint: &Endpoint, fingerprint: &str) -> Result<(), Error> {
    let _guard = lock(dir)?;
    let mut pins = read(dir)?;
    let old = pins.remove(endpoint).ok_or(Error::InvalidKey)?;
    if old.fingerprint() != fingerprint {
        return Err(Error::InvalidKey);
    }
    persist(dir, &pins)
}

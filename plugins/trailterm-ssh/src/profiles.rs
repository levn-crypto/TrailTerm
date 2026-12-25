//! Host profile persistence with unique-nonce atomic writes and DPAPI credential binding.
//! Never returns plaintext or ciphertext secrets to any frontend API.

use crate::vault;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use trailterm_ssh::known_hosts::Endpoint;

const MAX_HOSTS: usize = 200;
const MAX_STORE_BYTES: usize = 8 * 1024 * 1024;
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredHost {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_method: String, // "password" | "key"
    #[serde(default)]
    pub key_name: Option<String>,
    #[serde(default)]
    pub sealed_secret: String, // DPAPI base64 bound to (id, host, port, username, auth_method)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSummary {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_method: String,
    pub key_name: Option<String>,
    pub has_secret: bool,
}

impl From<&StoredHost> for HostSummary {
    fn from(h: &StoredHost) -> Self {
        Self {
            id: h.id.clone(),
            name: h.name.clone(),
            host: h.host.clone(),
            port: h.port,
            username: h.username.clone(),
            auth_method: h.auth_method.clone(),
            key_name: h.key_name.clone(),
            has_secret: !h.sealed_secret.is_empty(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveHostReq {
    pub id: Option<String>,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_method: String, // "password" | "key"
    #[serde(default)]
    pub password: Option<String>, // password or key passphrase
    #[serde(default)]
    pub private_key_pem: Option<String>, // optional pasted or imported key
    #[serde(default)]
    pub import_id: Option<String>, // server-staged key from native picker (never sent to WebView)
    #[serde(default)]
    pub key_name: Option<String>,
    #[serde(default)]
    pub clear_secret: bool,
    #[serde(default)]
    pub keep_secret: bool,
}

#[derive(Debug, Clone)]
pub struct ResolvedAuth {
    pub host: StoredHost,
    pub password: String,
    pub private_key_pem: Option<String>,
}

pub fn binding_key(id: &str, host: &str, port: u16, username: &str, auth_method: &str) -> String {
    format!("{id}\t{host}\t{port}\t{username}\t{auth_method}")
}

fn gen_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("h_{nanos:x}_{seq}")
}

fn store_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("hosts.json")
}

pub fn load_hosts(data_dir: &Path) -> Result<Vec<StoredHost>, String> {
    let path = store_path(data_dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let meta = fs::symlink_metadata(&path).map_err(|e| format!("stat hosts: {e}"))?;
    if !meta.is_file() || meta.len() as usize > MAX_STORE_BYTES {
        return Err("hosts store invalid or too large".to_string());
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("read hosts: {e}"))?;
    serde_json::from_str::<Vec<StoredHost>>(&raw).map_err(|e| format!("parse hosts: {e}"))
}

fn save_hosts_atomic(data_dir: &Path, hosts: &[StoredHost]) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|e| format!("mkdir data_dir: {e}"))?;
    let json = serde_json::to_vec_pretty(hosts).map_err(|e| format!("serialize hosts: {e}"))?;
    if json.len() > MAX_STORE_BYTES {
        return Err("hosts store size limit exceeded".to_string());
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp = data_dir.join(format!("hosts.{pid}.{seq}.tmp"));
    let write_res = File::create_new(&tmp).and_then(|mut f| {
        f.write_all(&json)?;
        f.sync_all()
    });
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write temp hosts: {e}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("chmod temp hosts: {e}"));
        }
    }
    if let Err(e) = fs::rename(&tmp, store_path(data_dir)) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("commit hosts: {e}"));
    }
    Ok(())
}

pub fn list_summaries(data_dir: &Path) -> Result<Vec<HostSummary>, String> {
    Ok(load_hosts(data_dir)?.iter().map(HostSummary::from).collect())
}

pub fn save_host(data_dir: &Path, req: SaveHostReq) -> Result<HostSummary, String> {
    let name = req.name.trim().to_string();
    let username = req.username.trim().to_string();
    if name.is_empty() || name.len() > 120 || name.chars().any(char::is_control) {
        return Err("主机名称无效".to_string());
    }
    if username.is_empty() || username.len() > 120 || username.chars().any(char::is_control) {
        return Err("用户名无效".to_string());
    }
    if req.auth_method != "password" && req.auth_method != "key" {
        return Err("认证方式仅支持 password 或 key".to_string());
    }
    let ep = Endpoint::new(req.host.trim(), req.port)
        .map_err(|_| "主机地址或端口格式无效".to_string())?;
    let norm_host = ep.host().to_string();
    let norm_port = ep.port();

    let mut hosts = load_hosts(data_dir)?;
    let existing = req
        .id
        .as_deref()
        .and_then(|id| hosts.iter().find(|h| h.id == id))
        .cloned();
    if existing.is_none() && hosts.len() >= MAX_HOSTS {
        return Err("主机配置数量已达上限".to_string());
    }

    let id = existing
        .as_ref()
        .map(|h| h.id.clone())
        .unwrap_or_else(gen_id);
    let binding = binding_key(&id, &norm_host, norm_port, &username, &req.auth_method);

    let same_binding = existing.as_ref().is_some_and(|old| {
        old.host == norm_host
            && old.port == norm_port
            && old.username == username
            && old.auth_method == req.auth_method
    });

    let old_secret = existing.as_ref().map(|o| (o.sealed_secret.clone(), binding_key(&o.id, &o.host, o.port, &o.username, &o.auth_method)));
    let (sealed_secret, key_name, newly_allocated) = if req.clear_secret {
        (String::new(), None, false)
    } else if req.keep_secret && same_binding {
        let old = existing.as_ref().unwrap();
        (old.sealed_secret.clone(), old.key_name.clone(), false)
    } else if req.auth_method == "password" {
        let pw = req.password.unwrap_or_default();
        if pw.is_empty() {
            (String::new(), None, false)
        } else {
            let payload = vault::pack_secret(&pw, &[]);
            (vault::dpapi_protect(&payload, &binding)?, None, true)
        }
    } else {
        let pem = req.private_key_pem.unwrap_or_default();
        let pass = req.password.unwrap_or_default();
        if pem.trim().is_empty() {
            (String::new(), None, false)
        } else {
            let payload = vault::pack_secret(&pass, pem.as_bytes());
            let sealed = vault::dpapi_protect(&payload, &binding)?;
            (sealed, req.key_name.or_else(|| Some("private.key".to_string())), true)
        }
    };

    let item = StoredHost {
        id: id.clone(),
        name,
        host: norm_host,
        port: norm_port,
        username,
        auth_method: req.auth_method,
        key_name,
        sealed_secret: sealed_secret.clone(),
    };
    let summary = HostSummary::from(&item);
    if let Some(slot) = hosts.iter_mut().find(|h| h.id == id) {
        *slot = item;
    } else {
        hosts.push(item);
    }
    if let Err(err) = save_hosts_atomic(data_dir, &hosts) {
        if newly_allocated {
            vault::delete_secret(&sealed_secret, &binding);
        }
        return Err(err);
    }
    if let Some((prev_secret, prev_binding)) = old_secret
        && !prev_secret.is_empty()
        && prev_secret != sealed_secret
    {
        vault::delete_secret(&prev_secret, &prev_binding);
    }
    Ok(summary)
}

pub fn delete_host(data_dir: &Path, id: &str) -> Result<bool, String> {
    let mut hosts = load_hosts(data_dir)?;
    let removed = hosts.iter().find(|h| h.id == id).cloned();
    let Some(removed) = removed else {
        return Ok(false);
    };
    hosts.retain(|h| h.id != id);
    save_hosts_atomic(data_dir, &hosts)?;
    if !removed.sealed_secret.is_empty() {
        let old_binding = binding_key(&removed.id, &removed.host, removed.port, &removed.username, &removed.auth_method);
        vault::delete_secret(&removed.sealed_secret, &old_binding);
    }
    Ok(true)
}

pub fn resolve_host(
    data_dir: &Path,
    id: &str,
    runtime_password: Option<&str>,
    runtime_key_pem: Option<&str>,
) -> Result<ResolvedAuth, String> {
    let hosts = load_hosts(data_dir)?;
    let h = hosts
        .into_iter()
        .find(|x| x.id == id)
        .ok_or_else(|| "主机配置不存在".to_string())?;
    let binding = binding_key(&h.id, &h.host, h.port, &h.username, &h.auth_method);

    if let Some(pem) = runtime_key_pem.filter(|s| !s.trim().is_empty()) {
        return Ok(ResolvedAuth {
            host: h,
            password: runtime_password.unwrap_or("").to_string(),
            private_key_pem: Some(pem.to_string()),
        });
    }
    if h.auth_method == "password"
        && let Some(pw) = runtime_password.filter(|s| !s.is_empty())
    {
        return Ok(ResolvedAuth {
            host: h,
            password: pw.to_string(),
            private_key_pem: None,
        });
    }
    if h.sealed_secret.is_empty() {
        return Err("NEEDS_CREDENTIAL".to_string());
    }
    let payload = vault::dpapi_unprotect(&h.sealed_secret, &binding)
        .map_err(|_| "凭据解密失败，请重新保存凭据".to_string())?;
    let (secret, key_bytes) = vault::unpack_secret(&payload)?;
    let pem = if key_bytes.is_empty() {
        None
    } else {
        Some(String::from_utf8(key_bytes).map_err(|_| "私钥编码无效".to_string())?)
    };
    Ok(ResolvedAuth {
        host: h,
        password: secret,
        private_key_pem: pem,
    })
}

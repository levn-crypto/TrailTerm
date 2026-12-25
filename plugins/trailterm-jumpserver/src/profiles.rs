//! JumpServer connection profile store with unique-nonce atomic writes & DPAPI secret binding.

use crate::vault;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_PROFILES: usize = 50;
static SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredProfile {
    pub id: String,
    pub name: String,
    pub base_url: String, // normalized e.g. "https://jumpserver.example.com"
    pub access_key_id: String,
    #[serde(default)]
    pub org_id: String, // optional X-JMS-ORG UUID
    #[serde(default)]
    pub sealed_secret: String, // DPAPI base64 of AccessKey Secret
    #[serde(default)]
    pub pinned_cert_sha256: Option<String>, // optional TOFU leaf cert pin for intranet self-signed HTTPS
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSummary {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub access_key_id: String,
    pub org_id: String,
    pub has_secret: bool,
    pub pinned_cert_sha256: Option<String>,
}

impl From<&StoredProfile> for ProfileSummary {
    fn from(p: &StoredProfile) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            base_url: p.base_url.clone(),
            access_key_id: p.access_key_id.clone(),
            org_id: p.org_id.clone(),
            has_secret: !p.sealed_secret.is_empty(),
            pinned_cert_sha256: p.pinned_cert_sha256.clone(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveProfileReq {
    pub id: Option<String>,
    pub name: String,
    pub base_url: String,
    pub access_key_id: String,
    #[serde(default)]
    pub access_key_secret: Option<String>,
    #[serde(default)]
    pub org_id: String,
    #[serde(default)]
    pub keep_secret: bool,
}

#[derive(Debug, Clone)]
pub struct ResolvedProfile {
    pub profile: StoredProfile,
    pub access_key_secret: String,
}

#[derive(Debug, Clone)]
pub struct ParsedBaseUrl {
    pub is_https: bool,
    pub host: String,
    pub port: u16,
    pub host_header: String,
    pub base_path: String,
}

pub fn parse_base_url(raw: &str) -> Result<ParsedBaseUrl, String> {
    let trimmed = raw
        .trim()
        .split('#')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("")
        .trim_end_matches('/');
    let (is_https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("JumpServer 地址必须以 https:// 或 http:// 开头".to_string());
    };
    if rest.is_empty() || rest.contains('@') || rest.chars().any(char::is_control) || rest.contains(' ') {
        return Err("JumpServer 地址格式无效".to_string());
    }
    let (authority, raw_path) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{}", p.trim_end_matches('/'))),
        None => (rest, String::new()),
    };
    // If the user pasted a JumpServer browser URL like https://host/ui/#/..., strip UI sub-paths
    let mut path_part = raw_path;
    for suffix in ["/ui", "/luna", "/koko", "/core", "/api/v1", "/api"] {
        if let Some(pos) = path_part.find(suffix) {
            let tail = &path_part[pos + suffix.len()..];
            if tail.is_empty() || tail.starts_with('/') {
                path_part.truncate(pos);
                break;
            }
        }
    }
    let path_part = path_part.trim_end_matches('/').to_string();
    let default_port = if is_https { 443 } else { 80 };
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (h, tail) = bracketed
            .split_once(']')
            .ok_or("IPv6 地址缺少 ]")?;
        let port = if let Some(ps) = tail.strip_prefix(':') {
            ps.parse::<u16>().map_err(|_| "端口无效")?
        } else if tail.is_empty() {
            default_port
        } else {
            return Err("地址格式无效".to_string());
        };
        (h.to_string(), port)
    } else if let Some((h, ps)) = authority.rsplit_once(':') {
        let port = ps.parse::<u16>().map_err(|_| "端口无效")?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };
    if host.is_empty() || port == 0 {
        return Err("主机名或端口无效".to_string());
    }
    let host_header = if port == default_port {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    Ok(ParsedBaseUrl {
        is_https,
        host,
        port,
        host_header,
        base_path: path_part,
    })
}

fn binding_key(id: &str, base_url: &str, access_key_id: &str) -> String {
    format!("{id}\t{base_url}\t{access_key_id}")
}

fn gen_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let s = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("jms_{nanos:x}_{s}")
}

fn store_path(dir: &Path) -> std::path::PathBuf {
    dir.join("jumpservers.json")
}

pub fn load_profiles(dir: &Path) -> Result<Vec<StoredProfile>, String> {
    let path = store_path(dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let meta = fs::symlink_metadata(&path).map_err(|e| format!("stat store: {e}"))?;
    if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
        return Err("配置文件异常或过大".to_string());
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("read store: {e}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("parse store: {e}"))
}

fn save_atomic(dir: &Path, items: &[StoredProfile]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("mkdir: {e}"))?;
    let bytes = serde_json::to_vec_pretty(items).map_err(|e| format!("serialize: {e}"))?;
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("jumpservers.{}.{}.tmp", std::process::id(), seq));
    let res = File::create_new(&tmp).and_then(|mut f| {
        f.write_all(&bytes)?;
        f.sync_all()
    });
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write temp: {e}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("chmod temp: {e}"));
        }
    }
    if let Err(e) = fs::rename(&tmp, store_path(dir)) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("commit store: {e}"));
    }
    Ok(())
}

pub fn list_summaries(dir: &Path) -> Result<Vec<ProfileSummary>, String> {
    Ok(load_profiles(dir)?.iter().map(ProfileSummary::from).collect())
}

pub fn save_profile(dir: &Path, req: SaveProfileReq) -> Result<ProfileSummary, String> {
    let name = req.name.trim().to_string();
    let ak_id = req.access_key_id.trim().to_string();
    let org_id = req.org_id.trim().to_string();
    if name.is_empty() || name.len() > 100 || name.chars().any(char::is_control) {
        return Err("配置名称无效".to_string());
    }
    if ak_id.is_empty() || ak_id.len() > 128 || ak_id.chars().any(char::is_control) {
        return Err("AccessKey ID 不能为空".to_string());
    }
    let parsed = parse_base_url(&req.base_url)?;
    let norm_url = format!(
        "{}://{}{}",
        if parsed.is_https { "https" } else { "http" },
        parsed.host_header,
        parsed.base_path
    );

    let mut list = load_profiles(dir)?;
    let existing = req
        .id
        .as_deref()
        .and_then(|id| list.iter().find(|p| p.id == id))
        .cloned();
    if existing.is_none() && list.len() >= MAX_PROFILES {
        return Err("JumpServer 配置数量已达上限".to_string());
    }
    let id = existing.as_ref().map(|p| p.id.clone()).unwrap_or_else(gen_id);
    let same_binding = existing
        .as_ref()
        .is_some_and(|old| old.base_url == norm_url && old.access_key_id == ak_id);
    let binding = binding_key(&id, &norm_url, &ak_id);

    let old_secret = existing
        .as_ref()
        .map(|o| (o.sealed_secret.clone(), binding_key(&o.id, &o.base_url, &o.access_key_id)));
    let (sealed_secret, newly_allocated) = if req.keep_secret && same_binding {
        (existing.as_ref().unwrap().sealed_secret.clone(), false)
    } else {
        let secret = req.access_key_secret.unwrap_or_default();
        if secret.trim().is_empty() {
            return Err("AccessKey Secret 不能为空".to_string());
        }
        (vault::dpapi_protect(secret.trim(), &binding)?, true)
    };
    let pinned_cert = existing
        .as_ref()
        .filter(|old| old.base_url == norm_url)
        .and_then(|old| old.pinned_cert_sha256.clone());

    let stored = StoredProfile {
        id: id.clone(),
        name,
        base_url: norm_url,
        access_key_id: ak_id,
        org_id,
        sealed_secret: sealed_secret.clone(),
        pinned_cert_sha256: pinned_cert,
    };
    let summary = ProfileSummary::from(&stored);
    if let Some(slot) = list.iter_mut().find(|p| p.id == id) {
        *slot = stored;
    } else {
        list.push(stored);
    }
    if let Err(err) = save_atomic(dir, &list) {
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

pub fn set_cert_pin(dir: &Path, id: &str, sha256_hex: Option<String>) -> Result<(), String> {
    let mut list = load_profiles(dir)?;
    let slot = list
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or_else(|| "配置不存在".to_string())?;
    slot.pinned_cert_sha256 = sha256_hex;
    save_atomic(dir, &list)
}

pub fn delete_profile(dir: &Path, id: &str) -> Result<bool, String> {
    let mut list = load_profiles(dir)?;
    let removed = list.iter().find(|p| p.id == id).cloned();
    let Some(removed) = removed else {
        return Ok(false);
    };
    list.retain(|p| p.id != id);
    save_atomic(dir, &list)?;
    if !removed.sealed_secret.is_empty() {
        let old_binding = binding_key(&removed.id, &removed.base_url, &removed.access_key_id);
        vault::delete_secret(&removed.sealed_secret, &old_binding);
    }
    Ok(true)
}

pub fn resolve_profile(dir: &Path, id: &str) -> Result<ResolvedProfile, String> {
    let list = load_profiles(dir)?;
    let profile = list
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| "JumpServer 配置不存在".to_string())?;
    if profile.sealed_secret.is_empty() {
        return Err("缺少加密凭据，请重新编辑保存".to_string());
    }
    let binding = binding_key(&profile.id, &profile.base_url, &profile.access_key_id);
    let secret = vault::dpapi_unprotect(&profile.sealed_secret, &binding)
        .map_err(|_| "凭据解密失败，请重新保存 AccessKey Secret".to_string())?;
    Ok(ResolvedProfile {
        profile,
        access_key_secret: secret,
    })
}

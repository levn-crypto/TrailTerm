//! JumpServer v2.28 (and v3/v4 compatible) OpenAPI HTTPS client + KoKo WSS terminal session hub.
//! Strictly `#![forbid(unsafe_code)]` with WebPKI TLS verification & optional TOFU cert SHA-256 pinning.

use crate::profiles::{ParsedBaseUrl, ResolvedProfile, parse_base_url};
use crate::ws;
use crate::zmodem_runner::{UploadStreamer, ZActions, ZmodemRunner};
use std::path::PathBuf;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ring::{digest, hmac};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore, SignatureScheme};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

const IO_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_HTTP_RESP: usize = 4 * 1024 * 1024;
const RING_BACKLOG: usize = 16 * 1024;
const MAX_SESSIONS: usize = 12;

static SEQ: AtomicU64 = AtomicU64::new(1);

fn next_id(prefix: &str) -> String {
    let s = SEQ.fetch_add(1, Ordering::Relaxed);
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{prefix}_{n:x}_{s}")
}

fn sha256_hex(data: &[u8]) -> String {
    let d = digest::digest(&digest::SHA256, data);
    let mut out = String::with_capacity(64);
    for b in d.as_ref() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Strict WebPKI verifier that also supports an explicitly user-pinned leaf cert SHA-256
/// for intranet self-signed JumpServer deployments (never blindly accepts invalid certs).
#[derive(Debug)]
struct PinnedOrWebPkiVerifier {
    inner: Arc<rustls::client::WebPkiServerVerifier>,
    pinned_sha256: Option<String>,
    observed_untrusted: Arc<StdMutex<Option<String>>>,
}

impl ServerCertVerifier for PinnedOrWebPkiVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let leaf_fp = sha256_hex(end_entity.as_ref());
        if let Some(pin) = &self.pinned_sha256 {
            if pin.eq_ignore_ascii_case(&leaf_fp) {
                return Ok(ServerCertVerified::assertion());
            }
            *self.observed_untrusted.lock().unwrap() = Some(format!("CHANGED:{pin}:{leaf_fp}"));
            return Err(TlsError::General("pinned TLS certificate changed".to_string()));
        }
        match self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        ) {
            Ok(v) => Ok(v),
            Err(e) => {
                *self.observed_untrusted.lock().unwrap() = Some(format!("UNTRUSTED:{leaf_fp}"));
                Err(e)
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

pub enum MaybeTls {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for MaybeTls {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match &mut *self {
            MaybeTls::Plain(s) => Pin::new(s).poll_read(cx, buf),
            MaybeTls::Tls(s) => Pin::new(&mut **s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for MaybeTls {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match &mut *self {
            MaybeTls::Plain(s) => Pin::new(s).poll_write(cx, buf),
            MaybeTls::Tls(s) => Pin::new(&mut **s).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match &mut *self {
            MaybeTls::Plain(s) => Pin::new(s).poll_flush(cx),
            MaybeTls::Tls(s) => Pin::new(&mut **s).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match &mut *self {
            MaybeTls::Plain(s) => Pin::new(s).poll_shutdown(cx),
            MaybeTls::Tls(s) => Pin::new(&mut **s).poll_shutdown(cx),
        }
    }
}

async fn open_transport(
    host: &str,
    port: u16,
    is_https: bool,
    pinned_cert: Option<String>,
) -> Result<MaybeTls, String> {
    let tcp = tokio::time::timeout(IO_TIMEOUT, TcpStream::connect((host, port)))
        .await
        .map_err(|_| format!("连接 {host}:{port} 超时"))?
        .map_err(|e| format!("无法连接 {host}:{port}: {e}"))?;
    let _ = tcp.set_nodelay(true);
    if !is_https {
        return Ok(MaybeTls::Plain(tcp));
    }
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let webpki = rustls::client::WebPkiServerVerifier::builder_with_provider(
        Arc::new(roots),
        Arc::clone(&provider),
    )
    .build()
    .map_err(|e| format!("init tls verifier: {e}"))?;
    let observed = Arc::new(StdMutex::new(None));
    let verifier = Arc::new(PinnedOrWebPkiVerifier {
        inner: webpki,
        pinned_sha256: pinned_cert,
        observed_untrusted: Arc::clone(&observed),
    });
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("tls versions: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let server_name = ServerName::try_from(host.to_string())
        .map_err(|_| format!("无效的 TLS 服务器主机名: {host}"))?;
    let connector = TlsConnector::from(Arc::new(cfg));
    match tokio::time::timeout(IO_TIMEOUT, connector.connect(server_name, tcp)).await {
        Ok(Ok(tls)) => Ok(MaybeTls::Tls(Box::new(tls))),
        Ok(Err(e)) => {
            if let Some(tag) = observed.lock().unwrap().take() {
                return Err(format!("TLS_CERT_{tag}"));
            }
            Err(format!("TLS 握手失败: {e}"))
        }
        Err(_) => Err("TLS 握手超时".to_string()),
    }
}

/// Formats current UTC timestamp as RFC 7231 IMF-fixdate (e.g. `Thu, 17 Dec 2026 03:20:00 GMT`).
pub fn http_date_gmt() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let wday = ((days + 4).rem_euclid(7)) as usize; // 1970-01-01 was Thursday (4)
    let wd_names = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    // Howard Hinnant civil-from-days algorithm
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    let mon_names = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        wd_names[wday],
        d,
        mon_names[(m - 1) as usize],
        year,
        hour,
        min,
        sec
    )
}

pub fn build_http_signature_auth(
    ak_id: &str,
    ak_secret: &str,
    method: &str,
    request_target: &str,
    date_gmt: &str,
) -> String {
    let signing = format!(
        "(request-target): {} {}\naccept: application/json\ndate: {}",
        method.to_ascii_lowercase(),
        request_target,
        date_gmt
    );
    let key = hmac::Key::new(hmac::HMAC_SHA256, ak_secret.as_bytes());
    let sig = B64.encode(hmac::sign(&key, signing.as_bytes()).as_ref());
    format!(
        r#"Signature keyId="{ak_id}",algorithm="hmac-sha256",headers="(request-target) accept date",signature="{sig}""#
    )
}

fn decode_chunked(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < raw.len() {
        let Some(crlf) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = std::str::from_utf8(&raw[pos..pos + crlf])
            .map_err(|_| "chunk size utf8 error")?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_line, 16).map_err(|_| "bad chunk size")?;
        pos += crlf + 2;
        if size == 0 {
            break;
        }
        if pos + size > raw.len() || out.len() + size > MAX_HTTP_RESP {
            return Err("chunked body truncated or too large".to_string());
        }
        out.extend_from_slice(&raw[pos..pos + size]);
        pos += size;
        if pos + 2 <= raw.len() && &raw[pos..pos + 2] == b"\r\n" {
            pos += 2;
        }
    }
    Ok(out)
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn resolve_same_host_redirect(
    current: &ParsedBaseUrl,
    location: &str,
) -> Result<(ParsedBaseUrl, String), String> {
    let loc = location.trim();
    if loc.is_empty() || loc.contains('\r') || loc.contains('\n') {
        return Err("重定向 Location 头无效".to_string());
    }
    if loc.starts_with('/') && !loc.starts_with("//") {
        return Ok((current.clone(), loc.to_string()));
    }
    let (next_https, rest) = if let Some(r) = loc.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = loc.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("不支持的重定向目标: {loc}"));
    };
    let (authority, path_and_query) = match rest.find(['/', '?']) {
        Some(idx) => {
            let tail = &rest[idx..];
            let p = if tail.starts_with('?') {
                format!("/{tail}")
            } else {
                tail.to_string()
            };
            (&rest[..idx], p)
        }
        None => (rest, "/".to_string()),
    };
    let next_base = parse_base_url(&format!(
        "{}://{authority}",
        if next_https { "https" } else { "http" }
    ))?;
    if !next_base.host.eq_ignore_ascii_case(&current.host) {
        return Err(format!("安全策略已拦截跨域重定向: {loc}"));
    }
    if current.is_https && !next_base.is_https {
        // Never downgrade HTTPS to plaintext HTTP (e.g. behind TLS-terminating Nginx)
        return Ok((current.clone(), path_and_query));
    }
    Ok((next_base, path_and_query))
}

pub async fn jms_api_request(
    resolved: &ResolvedProfile,
    method: &str,
    path_and_query: &str,
    body_json: Option<&Value>,
) -> Result<(u16, Value), String> {
    let mut current = parse_base_url(&resolved.profile.base_url)?;
    let mut full_target = format!("{}{}", current.base_path, path_and_query);
    let body_bytes = match body_json {
        Some(v) => serde_json::to_vec(v).map_err(|e| format!("encode json: {e}"))?,
        None => Vec::new(),
    };

    const MAX_REDIRECTS: usize = 3;
    let mut trace: Vec<String> = Vec::new();
    for hop in 0..=MAX_REDIRECTS {
        trace.push(format!(
            "{}://{}{}",
            if current.is_https { "https" } else { "http" },
            current.host_header,
            full_target
        ));
        let mut stream = open_transport(
            &current.host,
            current.port,
            current.is_https,
            resolved.profile.pinned_cert_sha256.clone(),
        )
        .await?;

        let date_gmt = http_date_gmt();
        let auth = build_http_signature_auth(
            &resolved.profile.access_key_id,
            &resolved.access_key_secret,
            method,
            &full_target,
            &date_gmt,
        );
        let mut req = format!(
            "{method} {full_target} HTTP/1.1\r\n\
             Host: {}\r\n\
             Accept: application/json\r\n\
             Date: {date_gmt}\r\n\
             Authorization: {auth}\r\n\
             Connection: close\r\n",
            current.host_header
        );
        if !resolved.profile.org_id.is_empty() {
            req.push_str(&format!("X-JMS-ORG: {}\r\n", resolved.profile.org_id));
        }
        if body_json.is_some() {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body_bytes.len()
            ));
        }
        req.push_str("\r\n");

        tokio::time::timeout(IO_TIMEOUT, async {
            stream.write_all(req.as_bytes()).await?;
            if !body_bytes.is_empty() {
                stream.write_all(&body_bytes).await?;
            }
            stream.flush().await
        })
        .await
        .map_err(|_| "请求 JumpServer 超时".to_string())?
        .map_err(|e| format!("发送请求失败: {e}"))?;

        let mut raw = Vec::new();
        let mut buf = [0u8; 8192];
        tokio::time::timeout(IO_TIMEOUT, async {
            loop {
                let n = stream.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                if raw.len() + n > MAX_HTTP_RESP {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "response too large",
                    ));
                }
                raw.extend_from_slice(&buf[..n]);
            }
            Ok::<(), std::io::Error>(())
        })
        .await
        .map_err(|_| "读取 JumpServer 响应超时".to_string())?
        .map_err(|e| format!("读取响应失败: {e}"))?;

        let hdr_end = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or("JumpServer 返回了无效 HTTP 响应")?;
        let head = std::str::from_utf8(&raw[..hdr_end]).map_err(|_| "响应头非 UTF-8")?;
        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut is_chunked = false;
        let mut location: Option<String> = None;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                if key.eq_ignore_ascii_case("transfer-encoding")
                    && v.to_ascii_lowercase().contains("chunked")
                {
                    is_chunked = true;
                } else if key.eq_ignore_ascii_case("location") {
                    location = Some(v.trim().to_string());
                }
            }
        }
        let can_follow = matches!(status, 307 | 308)
            || (matches!(status, 301..=303) && method.eq_ignore_ascii_case("GET"));
        if can_follow && hop < MAX_REDIRECTS
            && let Some(loc) = location.as_deref()
        {
            trace.push(format!("HTTP {status} -> {loc}"));
            let (next_base, next_target) = resolve_same_host_redirect(&current, loc)?;
            current = next_base;
            full_target = next_target;
            continue;
        }
        let body_raw = &raw[hdr_end + 4..];
        let body_decoded = if is_chunked {
            decode_chunked(body_raw)?
        } else {
            body_raw.to_vec()
        };
        let mut val = if body_decoded.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&body_decoded)
                .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&body_decoded).chars().take(240).collect::<String>() }))
        };
        if !(200..300).contains(&status)
            && let Some(obj) = val.as_object_mut()
        {
            obj.insert("trace".to_string(), json!(trace.join(" => ")));
            if let Some(loc) = location {
                obj.insert("location".to_string(), json!(loc));
            }
        }
        return Ok((status, val));
    }
    Err("JumpServer 重定向次数过多".to_string())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmsUserDto {
    pub id: String,
    pub username: String,
    pub name: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmsAssetDto {
    pub id: String,
    pub hostname: String,
    pub ip: String,
    pub platform: String,
    pub comment: String,
    pub org_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmsSystemUserDto {
    pub id: String,
    pub name: String,
    pub username: String,
    pub protocol: String,
    pub is_v3_account: bool,
}

pub async fn fetch_user_profile(resolved: &ResolvedProfile) -> Result<JmsUserDto, String> {
    let (status, val) = jms_api_request(resolved, "GET", "/api/v1/users/profile/", None).await?;
    if status == 401 || status == 403 {
        return Err("AccessKey 认证失败，请检查 AccessKey ID / Secret 是否正确且已启用".to_string());
    }
    if !(200..300).contains(&status) {
        return Err(format!("JumpServer 返回 HTTP {status}: {val}"));
    }
    Ok(JmsUserDto {
        id: val["id"].as_str().unwrap_or("").to_string(),
        username: val["username"].as_str().unwrap_or("").to_string(),
        name: val["name"].as_str().unwrap_or("").to_string(),
    })
}

fn parse_assets_from_value(val: &Value, search: &str) -> Vec<JmsAssetDto> {
    let arr = val
        .as_array()
        .or_else(|| val.get("results").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default();
    let q = search.trim().to_ascii_lowercase();
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = std::collections::HashSet::new();
    for item in arr {
        // Support both flat asset objects AND Luna tree nodes ({ meta: { type: "asset", asset: {...} } })
        let a = if let Some(meta) = item.get("meta") {
            let mtype = meta["type"].as_str().unwrap_or("");
            if mtype != "asset" {
                continue;
            }
            meta.get("asset").unwrap_or(&item)
        } else {
            &item
        };
        let id = a["id"]
            .as_str()
            .or_else(|| item["id"].as_str())
            .unwrap_or("")
            .to_string();
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let hostname = a["hostname"]
            .as_str()
            .or_else(|| a["name"].as_str())
            .or_else(|| item["name"].as_str())
            .unwrap_or(&id)
            .to_string();
        let ip = a["ip"]
            .as_str()
            .or_else(|| a["address"].as_str())
            .unwrap_or("")
            .to_string();
        let platform = a["platform"]
            .as_str()
            .or_else(|| a["platform"]["name"].as_str())
            .unwrap_or("")
            .to_string();
        let comment = a["comment"].as_str().unwrap_or("").to_string();
        let org_id = a["org_id"].as_str().unwrap_or("").to_string();
        if !q.is_empty() {
            let hay = format!("{hostname} {ip} {platform} {comment}").to_ascii_lowercase();
            if !hay.contains(&q) {
                continue;
            }
        }
        out.push(JmsAssetDto {
            id,
            hostname,
            ip,
            platform,
            comment,
            org_id,
        });
    }
    out
}

pub async fn fetch_assets(
    resolved: &ResolvedProfile,
    search: &str,
    _user_id: &str,
) -> Result<Vec<JmsAssetDto>, String> {
    let mut query = "limit=150&offset=0".to_string();
    if !search.trim().is_empty() {
        query.push_str("&search=");
        query.push_str(&url_encode(search.trim()));
    }
    let candidates = [
        format!("/api/v1/perms/users/assets/?{query}"),
        "/api/v1/perms/users/nodes/all-with-assets/tree/?cache_policy=2".to_string(),
        format!("/api/v1/perms/users/self/assets/?{query}"),
    ];
    let mut errors = Vec::new();
    for path in candidates {
        let (status, resp) = jms_api_request(resolved, "GET", &path, None).await?;
        if (200..300).contains(&status) {
            return Ok(parse_assets_from_value(&resp, search));
        }
        errors.push(format!("HTTP {status} {resp}"));
        if status == 401 || status == 403 {
            return Err(format!("获取资产列表失败 (HTTP {status}): {resp}"));
        }
    }
    Err(format!("获取资产列表失败: {}", errors.join(" | ")))
}

pub async fn fetch_system_users(
    resolved: &ResolvedProfile,
    asset_id: &str,
    _user_id: &str,
) -> Result<Vec<JmsSystemUserDto>, String> {
    let enc_asset = url_encode(asset_id);
    let v2_paths = [
        format!("/api/v1/perms/users/assets/{enc_asset}/system-users/"),
        format!("/api/v1/perms/users/self/assets/{enc_asset}/system-users/"),
    ];
    let mut last_err = String::new();
    for path_v2 in v2_paths {
        let (status, val) = jms_api_request(resolved, "GET", &path_v2, None).await?;
        if (200..300).contains(&status) {
            let arr = val
                .as_array()
                .or_else(|| val.get("results").and_then(Value::as_array))
                .cloned()
                .unwrap_or_default();
            let mut out = Vec::new();
            for u in arr {
                let id = u["id"].as_str().unwrap_or("").to_string();
                if id.is_empty() {
                    continue;
                }
                out.push(JmsSystemUserDto {
                    id,
                    name: u["name"].as_str().unwrap_or("").to_string(),
                    username: u["username"].as_str().unwrap_or("").to_string(),
                    protocol: u["protocol"].as_str().unwrap_or("ssh").to_string(),
                    is_v3_account: false,
                });
            }
            return Ok(out);
        }
        last_err = format!("获取系统用户失败 (HTTP {status}): {val}");
        if status == 401 || status == 403 {
            return Err(last_err);
        }
    }
    // v3/v4 fallback: permed_accounts
    for path_v3 in [
        format!("/api/v1/perms/users/assets/{enc_asset}/"),
        format!("/api/v1/perms/users/self/assets/{enc_asset}/"),
    ] {
        let (st3, val3) = jms_api_request(resolved, "GET", &path_v3, None).await?;
        if (200..300).contains(&st3)
            && let Some(accs) = val3.get("permed_accounts").and_then(Value::as_array)
        {
            let mut out = Vec::new();
            for a in accs {
                let id = a["id"].as_str().or_else(|| a["alias"].as_str()).unwrap_or("").to_string();
                if id.is_empty() {
                    continue;
                }
                out.push(JmsSystemUserDto {
                    id,
                    name: a["name"].as_str().unwrap_or("").to_string(),
                    username: a["username"].as_str().unwrap_or("").to_string(),
                    protocol: "ssh".to_string(),
                    is_v3_account: true,
                });
            }
            return Ok(out);
        }
    }
    Err(last_err)
}

pub async fn create_connection_token(
    resolved: &ResolvedProfile,
    asset_id: &str,
    system_user_id: &str,
    is_v3_account: bool,
) -> Result<String, String> {
    let body = if is_v3_account {
        json!({ "asset": asset_id, "account": system_user_id, "protocol": "ssh" })
    } else {
        json!({ "asset": asset_id, "system_user": system_user_id })
    };
    let (status, val) = jms_api_request(
        resolved,
        "POST",
        "/api/v1/authentication/connection-token/",
        Some(&body),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(format!("申请一次性连接令牌失败 (HTTP {status}): {val}"));
    }
    let tok = val["token"]
        .as_str()
        .or_else(|| val["id"].as_str())
        .or_else(|| val["secret"].as_str())
        .unwrap_or("")
        .to_string();
    if tok.is_empty() {
        return Err(format!("JumpServer 未返回有效的连接令牌: {val}"));
    }
    Ok(tok)
}

#[derive(Debug, Clone)]
pub enum TermOut {
    Bytes(Vec<u8>),
    Event(String),
}

pub enum TermCmd {
    Data(String),
    Resize(u32, u32),
    ZmodemAcceptDownload(PathBuf),
    ZmodemAcceptUpload(PathBuf),
    ZmodemCancel,
    Close,
}

struct ActiveTermSession {
    profile_id: String,
    cmd_tx: mpsc::Sender<TermCmd>,
    out_tx: broadcast::Sender<TermOut>,
    backlog: Arc<StdMutex<VecDeque<u8>>>,
    pending_dl_name: Arc<StdMutex<Option<String>>>,
}

struct WsTicket {
    session_id: String,
    expires: Instant,
}

async fn try_koko_ws_upgrade(
    resolved: &ResolvedProfile,
    initial_base: &ParsedBaseUrl,
    initial_path: &str,
) -> Result<MaybeTls, String> {
    let mut current = initial_base.clone();
    let mut ws_path = initial_path.to_string();
    for hop in 0..=2 {
        let mut stream = open_transport(
            &current.host,
            current.port,
            current.is_https,
            resolved.profile.pinned_cert_sha256.clone(),
        )
        .await?;

        let ws_key = ws::random_ws_key();
        let expected_accept = ws::accept_key(&ws_key);
        let date_gmt = http_date_gmt();
        let auth = build_http_signature_auth(
            &resolved.profile.access_key_id,
            &resolved.access_key_secret,
            "GET",
            &ws_path,
            &date_gmt,
        );
        let origin = format!(
            "{}://{}",
            if current.is_https { "https" } else { "http" },
            current.host_header
        );
        let mut upgrade_req = format!(
            "GET {ws_path} HTTP/1.1\r\n\
             Host: {}\r\n\
             Origin: {origin}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             Accept: application/json\r\n\
             Date: {date_gmt}\r\n\
             Authorization: {auth}\r\n",
            current.host_header
        );
        if !resolved.profile.org_id.is_empty() {
            upgrade_req.push_str(&format!("X-JMS-ORG: {}\r\n", resolved.profile.org_id));
        }
        upgrade_req.push_str("\r\n");

        tokio::time::timeout(IO_TIMEOUT, async {
            stream.write_all(upgrade_req.as_bytes()).await?;
            stream.flush().await
        })
        .await
        .map_err(|_| "KoKo WebSocket 握手超时".to_string())?
        .map_err(|e| format!("发送 KoKo WS 握手失败: {e}"))?;

        let mut hdr_buf = Vec::with_capacity(1024);
        let mut byte = [0u8; 1];
        tokio::time::timeout(IO_TIMEOUT, async {
            while hdr_buf.len() < 16384 {
                let n = stream.read(&mut byte).await?;
                if n == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "eof",
                    ));
                }
                hdr_buf.push(byte[0]);
                if hdr_buf.ends_with(b"\r\n\r\n") {
                    return Ok(());
                }
            }
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "ws header too big",
            ))
        })
        .await
        .map_err(|_| "读取 KoKo WS 响应超时".to_string())?
        .map_err(|e| format!("KoKo WS 握手失败: {e}"))?;

        let hdr_str = std::str::from_utf8(&hdr_buf).map_err(|_| "KoKo 响应头无效")?;
        let mut lines = hdr_str.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status_code: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut accept_ok = false;
        let mut location: Option<String> = None;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                if key.eq_ignore_ascii_case("sec-websocket-accept") && v.trim() == expected_accept {
                    accept_ok = true;
                } else if key.eq_ignore_ascii_case("location") {
                    location = Some(v.trim().to_string());
                }
            }
        }
        if matches!(status_code, 301 | 302 | 307 | 308) && hop < 2
            && let Some(loc) = location.as_deref()
        {
            let (next_base, next_path) = resolve_same_host_redirect(&current, loc)?;
            current = next_base;
            ws_path = next_path;
            continue;
        }
        if status_code != 101 {
            let extra = location
                .map(|l| format!(" (Location: {l})"))
                .unwrap_or_default();
            return Err(format!("KoKo 拒绝建立终端连接 [{ws_path}]: {status_line}{extra}"));
        }
        if !accept_ok {
            return Err("KoKo WebSocket Sec-WebSocket-Accept 校验失败".to_string());
        }
        return Ok(stream);
    }
    Err("KoKo WebSocket 重定向次数过多".to_string())
}

pub struct JmsSessionHub {
    sessions: AsyncMutex<HashMap<String, Arc<ActiveTermSession>>>,
    tickets: StdMutex<HashMap<String, WsTicket>>,
}

impl JmsSessionHub {
    pub fn new() -> Self {
        Self {
            sessions: AsyncMutex::new(HashMap::new()),
            tickets: StdMutex::new(HashMap::new()),
        }
    }

    pub fn issue_ticket(&self, session_id: &str) -> String {
        let mut map = self.tickets.lock().unwrap();
        let now = Instant::now();
        map.retain(|_, v| v.expires > now);
        let t = next_id("jwst");
        map.insert(
            t.clone(),
            WsTicket {
                session_id: session_id.to_string(),
                expires: now + Duration::from_secs(15),
            },
        );
        t
    }

    pub fn consume_ticket(&self, ticket: &str) -> Option<String> {
        let mut map = self.tickets.lock().unwrap();
        let rec = map.remove(ticket)?;
        (rec.expires > Instant::now()).then_some(rec.session_id)
    }

    pub async fn attach(
        &self,
        session_id: &str,
    ) -> Result<(mpsc::Sender<TermCmd>, broadcast::Receiver<TermOut>, Vec<u8>), String> {
        let guard = self.sessions.lock().await;
        let sess = guard
            .get(session_id)
            .ok_or_else(|| "会话未连接或已关闭".to_string())?;
        let rx = sess.out_tx.subscribe();
        let snap: Vec<u8> = sess.backlog.lock().unwrap().iter().copied().collect();
        Ok((sess.cmd_tx.clone(), rx, snap))
    }

    pub async fn pending_download_name(&self, session_id: &str) -> Option<String> {
        let guard = self.sessions.lock().await;
        guard
            .get(session_id)
            .and_then(|s| s.pending_dl_name.lock().unwrap().clone())
    }

    pub async fn send_cmd(&self, session_id: &str, cmd: TermCmd) -> Result<(), String> {
        let tx = {
            let guard = self.sessions.lock().await;
            guard
                .get(session_id)
                .map(|s| s.cmd_tx.clone())
                .ok_or_else(|| "会话未连接或已关闭".to_string())?
        };
        tx.send(cmd)
            .await
            .map_err(|_| "会话已结束".to_string())
    }

    pub async fn disconnect(&self, session_id: &str) {
        if let Some(sess) = self.sessions.lock().await.remove(session_id) {
            let _ = sess.cmd_tx.send(TermCmd::Close).await;
        }
    }

    pub async fn disconnect_by_profile(&self, profile_id: &str) {
        let removed: Vec<(String, Arc<ActiveTermSession>)> = {
            let mut guard = self.sessions.lock().await;
            let ids: Vec<String> = guard
                .iter()
                .filter(|(_, s)| s.profile_id == profile_id)
                .map(|(k, _)| k.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| guard.remove(&id).map(|s| (id, s)))
                .collect()
        };
        if !removed.is_empty() {
            let removed_ids: std::collections::HashSet<&str> =
                removed.iter().map(|(id, _)| id.as_str()).collect();
            self.tickets
                .lock()
                .unwrap()
                .retain(|_, v| !removed_ids.contains(v.session_id.as_str()));
            for (_, sess) in removed {
                let _ = sess.cmd_tx.send(TermCmd::Close).await;
            }
        }
    }

    /// Connects to JumpServer KoKo over 443 WSS using an ephemeral Connection Token
    /// (with automatic v2.28 `/koko/ws/terminal/` fallback).
    pub async fn open_koko_terminal(
        &self,
        resolved: &ResolvedProfile,
        conn_token: Option<&str>,
        asset_id: &str,
        system_user_id: &str,
        cols: u32,
        rows: u32,
    ) -> Result<(String, String), String> {
        if self.sessions.lock().await.len() >= MAX_SESSIONS {
            return Err(format!("单面板最多同时保持 {MAX_SESSIONS} 个堡垒机会话"));
        }
        let base = parse_base_url(&resolved.profile.base_url)?;
        let mut ws_candidates = Vec::new();
        if let Some(tok) = conn_token.filter(|t| !t.is_empty()) {
            let et = url_encode(tok);
            ws_candidates.push(format!("{}/koko/ws/token/?target_id={et}&type=token", base.base_path));
            ws_candidates.push(format!("{}/koko/ws/terminal/?target_id={et}&type=token", base.base_path));
            ws_candidates.push(format!("{}/koko/ws/terminal/?token={et}", base.base_path));
        }
        ws_candidates.push(format!(
            "{}/koko/ws/terminal/?target_id={}&type=asset&system_user_id={}",
            base.base_path,
            url_encode(asset_id),
            url_encode(system_user_id)
        ));
        let mut upgraded_stream: Option<MaybeTls> = None;
        let mut ws_errs = Vec::new();
        for initial_path in ws_candidates {
            match try_koko_ws_upgrade(resolved, &base, &initial_path).await {
                Ok(s) => {
                    upgraded_stream = Some(s);
                    break;
                }
                Err(e) => ws_errs.push(e),
            }
        }
        let stream = upgraded_stream.ok_or_else(|| ws_errs.join(" | "))?;

        let (cmd_tx, mut cmd_rx) = mpsc::channel::<TermCmd>(256);
        let (out_tx, _) = broadcast::channel::<TermOut>(256);
        let backlog = Arc::new(StdMutex::new(VecDeque::with_capacity(RING_BACKLOG)));
        let pending_dl_name = Arc::new(StdMutex::new(None));

        let out_tx_c = out_tx.clone();
        let backlog_c = Arc::clone(&backlog);
        let pending_dl_c = Arc::clone(&pending_dl_name);
        let init_cols = cols.clamp(20, 400);
        let init_rows = rows.clamp(6, 160);
        let (mut rd, mut wr) = tokio::io::split(stream);

        tokio::spawn(async move {
            let mut koko_id = String::new();
            let mut initialized = false;
            let mut ping_iv = tokio::time::interval(Duration::from_secs(20));
            ping_iv.tick().await;
            let mut zmodem = ZmodemRunner::new();
            let mut uploader: Option<UploadStreamer> = None;
            let mut last_up_prog = Instant::now();

            let push_out = |bytes: &[u8]| {
                if bytes.is_empty() {
                    return;
                }
                {
                    let mut ring = backlog_c.lock().unwrap();
                    for &b in bytes {
                        if ring.len() >= RING_BACKLOG {
                            ring.pop_front();
                        }
                        ring.push_back(b);
                    }
                }
                let _ = out_tx_c.send(TermOut::Bytes(bytes.to_vec()));
            };

            async fn apply_zmodem(
                acts: ZActions,
                wr: &mut tokio::io::WriteHalf<MaybeTls>,
                out_tx: &broadcast::Sender<TermOut>,
                push_out: &impl Fn(&[u8]),
                uploader: &mut Option<UploadStreamer>,
                zmodem: &ZmodemRunner,
                pending_dl: &StdMutex<Option<String>>,
            ) -> bool {
                *pending_dl.lock().unwrap() = zmodem.pending_download_name();
                if !acts.passthrough_term.is_empty() {
                    push_out(&acts.passthrough_term);
                }
                for ev in acts.ui_events {
                    let _ = out_tx.send(TermOut::Event(ev));
                }
                for bin in acts.send_ws_bin {
                    if ws::write_frame(wr, 0x2, &bin, true).await.is_err() {
                        return false;
                    }
                }
                if let Some(job) = acts.start_upload {
                    match UploadStreamer::open(job) {
                        Ok(s) => *uploader = Some(s),
                        Err(e) => {
                            let _ = ws::write_frame(wr, 0x2, crate::zmodem::ABORT_SEQ, true).await;
                            let _ = out_tx.send(TermOut::Event(
                                json!({ "type": "zmodem", "kind": "cancelled", "message": e }).to_string(),
                            ));
                        }
                    }
                }
                true
            }

            loop {
                tokio::select! {
                    frame = ws::read_frame(&mut rd, false) => {
                        match frame {
                            Ok(Some((0x1, payload))) => {
                                if let Ok(msg) = serde_json::from_slice::<Value>(&payload) {
                                    let mtype = msg["type"].as_str().unwrap_or("");
                                    if let Some(id) = msg["id"].as_str().filter(|s| !s.is_empty())
                                        && koko_id.is_empty()
                                    {
                                        koko_id = id.to_string();
                                    }
                                    match mtype {
                                        "CONNECT" if !initialized => {
                                            initialized = true;
                                            let init_payload = json!({
                                                "id": koko_id,
                                                "type": "TERMINAL_INIT",
                                                "data": format!("{{\"cols\":{init_cols},\"rows\":{init_rows}}}")
                                            })
                                            .to_string();
                                            if ws::write_frame(&mut wr, 0x1, init_payload.as_bytes(), true).await.is_err() {
                                                break;
                                            }
                                        }
                                        "TERMINAL_DATA" => {
                                            if let Some(s) = msg["data"].as_str() {
                                                let acts = zmodem.feed(s.as_bytes(), false);
                                                if !apply_zmodem(acts, &mut wr, &out_tx_c, &push_out, &mut uploader, &zmodem, &pending_dl_c).await {
                                                    break;
                                                }
                                            }
                                        }
                                        "TERMINAL_ERROR" => {
                                            let err_txt = msg["err"]
                                                .as_str()
                                                .or_else(|| msg["data"].as_str())
                                                .unwrap_or("JumpServer terminal error");
                                            push_out(format!("\r\n\x1b[31m[JumpServer] {err_txt}\x1b[0m\r\n").as_bytes());
                                        }
                                        "CLOSE" => break,
                                        _ => {}
                                    }
                                }
                            }
                            Ok(Some((0x2, payload))) => {
                                let acts = zmodem.feed(&payload, true);
                                if !apply_zmodem(acts, &mut wr, &out_tx_c, &push_out, &mut uploader, &zmodem, &pending_dl_c).await {
                                    break;
                                }
                            }
                            Ok(Some((0x9, ping))) => {
                                let wrote = ws::write_frame(&mut wr, 0xA, &ping, true).await;
                                if wrote.is_err() { break; }
                            }
                            Ok(Some((0x8, _))) | Ok(None) | Err(_) => break,
                            _ => {}
                        }
                    }
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(TermCmd::Data(s)) => {
                                if zmodem.is_active() || uploader.is_some() {
                                    if s.contains('\x03') {
                                        uploader = None;
                                        let acts = zmodem.cancel("用户取消了 ZMODEM 传输");
                                        if !apply_zmodem(acts, &mut wr, &out_tx_c, &push_out, &mut uploader, &zmodem, &pending_dl_c).await {
                                            break;
                                        }
                                    }
                                    continue;
                                }
                                let msg = json!({ "id": koko_id, "type": "TERMINAL_DATA", "data": s }).to_string();
                                if ws::write_frame(&mut wr, 0x1, msg.as_bytes(), true).await.is_err() {
                                    break;
                                }
                            }
                            Some(TermCmd::Resize(c, r)) => {
                                let c = c.clamp(20, 400);
                                let r = r.clamp(6, 160);
                                let msg = json!({
                                    "id": koko_id,
                                    "type": "TERMINAL_RESIZE",
                                    "data": format!("{{\"cols\":{c},\"rows\":{r}}}")
                                }).to_string();
                                if ws::write_frame(&mut wr, 0x1, msg.as_bytes(), true).await.is_err() {
                                    break;
                                }
                            }
                            Some(TermCmd::ZmodemAcceptDownload(save_path)) => {
                                let acts = zmodem.accept_download(save_path);
                                if !apply_zmodem(acts, &mut wr, &out_tx_c, &push_out, &mut uploader, &zmodem, &pending_dl_c).await {
                                    break;
                                }
                            }
                            Some(TermCmd::ZmodemAcceptUpload(local_path)) => {
                                let acts = zmodem.accept_upload(local_path);
                                if !apply_zmodem(acts, &mut wr, &out_tx_c, &push_out, &mut uploader, &zmodem, &pending_dl_c).await {
                                    break;
                                }
                            }
                            Some(TermCmd::ZmodemCancel) => {
                                uploader = None;
                                let acts = zmodem.cancel("已取消 ZMODEM 传输");
                                if !apply_zmodem(acts, &mut wr, &out_tx_c, &push_out, &mut uploader, &zmodem, &pending_dl_c).await {
                                    break;
                                }
                            }
                            Some(TermCmd::Close) | None => {
                                let msg = json!({ "id": koko_id, "type": "CLOSE", "data": "" }).to_string();
                                let _ = ws::write_frame(&mut wr, 0x1, msg.as_bytes(), true).await;
                                let _ = ws::write_frame(&mut wr, 0x8, &[], true).await;
                                break;
                            }
                        }
                    }
                    _ = tokio::task::yield_now(), if uploader.is_some() => {
                        let Some(u) = uploader.as_mut() else { continue };
                        match u.next_frame() {
                            Ok(Some(bin)) => {
                                if ws::write_frame(&mut wr, 0x2, &bin, true).await.is_err() {
                                    break;
                                }
                                if last_up_prog.elapsed() >= Duration::from_millis(120) || u.sent >= u.file_size {
                                    last_up_prog = Instant::now();
                                    let _ = out_tx_c.send(TermOut::Event(json!({
                                        "type": "zmodem",
                                        "kind": "progress",
                                        "dir": "upload",
                                        "fileName": u.file_name,
                                        "done": u.sent,
                                        "total": u.file_size,
                                    }).to_string()));
                                }
                            }
                            Ok(None) => {
                                uploader = None;
                            }
                            Err(e) => {
                                uploader = None;
                                let acts = zmodem.cancel(&e);
                                if !apply_zmodem(acts, &mut wr, &out_tx_c, &push_out, &mut uploader, &zmodem, &pending_dl_c).await {
                                    break;
                                }
                            }
                        }
                    }
                    _ = ping_iv.tick() => {
                        let acts = zmodem.check_timeout();
                        if !apply_zmodem(acts, &mut wr, &out_tx_c, &push_out, &mut uploader, &zmodem, &pending_dl_c).await {
                            break;
                        }
                        if !koko_id.is_empty() && !zmodem.is_active() {
                            let ping_msg = json!({ "id": koko_id, "type": "PING", "data": "" }).to_string();
                            if ws::write_frame(&mut wr, 0x1, ping_msg.as_bytes(), true).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
            let _ = zmodem.cancel("会话已断开");
            *pending_dl_c.lock().unwrap() = None;
        });

        let sid = next_id("jmst");
        self.sessions.lock().await.insert(
            sid.clone(),
            Arc::new(ActiveTermSession {
                profile_id: resolved.profile.id.clone(),
                cmd_tx,
                out_tx,
                backlog,
                pending_dl_name,
            }),
        );
        let ticket = self.issue_ticket(&sid);
        Ok((sid, ticket))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_signature_format_matches_jumpserver_httpsig() {
        let auth = build_http_signature_auth(
            "ak-123",
            "secret-456",
            "GET",
            "/api/v1/users/profile/",
            "Thu, 17 Dec 2026 03:20:00 GMT",
        );
        assert!(auth.starts_with(r#"Signature keyId="ak-123",algorithm="hmac-sha256",headers="(request-target) accept date",signature=""#));
        assert!(auth.ends_with('"'));
    }

    #[test]
    fn chunked_decoder_reassembles_chunks_cleanly() {
        let raw = b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(raw).unwrap(), b"Wikipedia");
    }

    #[test]
    fn redirect_allows_same_host_and_blocks_cross_host_or_downgrade() {
        let https_base = parse_base_url("https://jms.example.com").unwrap();
        let (b1, p1) =
            resolve_same_host_redirect(&https_base, "/api/v1/perms/users/my/assets/?limit=150")
                .unwrap();
        assert!(b1.is_https);
        assert_eq!(p1, "/api/v1/perms/users/my/assets/?limit=150");

        // Behind TLS-terminating proxy: keep HTTPS instead of downgrading to HTTP
        let (b2, p2) =
            resolve_same_host_redirect(&https_base, "http://jms.example.com/api/v1/test/").unwrap();
        assert!(b2.is_https);
        assert_eq!(b2.port, 443);
        assert_eq!(p2, "/api/v1/test/");

        // HTTP -> HTTPS upgrade on same host is allowed
        let http_base = parse_base_url("http://jms.example.com").unwrap();
        let (b3, _) =
            resolve_same_host_redirect(&http_base, "https://jms.example.com/api/v1/test/").unwrap();
        assert!(b3.is_https);
        assert_eq!(b3.port, 443);

        // Cross-host redirect must be blocked to prevent credential leakage
        assert!(resolve_same_host_redirect(&https_base, "https://evil.example.com/x").is_err());

        // Browser UI URL normalization
        let ui_url = parse_base_url("https://jms.example.com/ui/#/profile/apikey").unwrap();
        assert_eq!(ui_url.host, "jms.example.com");
        assert_eq!(ui_url.base_path, "");
    }

    #[test]
    fn parses_both_flat_assets_and_luna_tree_nodes() {
        let tree = json!([
            { "id": "node-1", "name": "Default", "meta": { "type": "node" } },
            {
                "id": "asset-1",
                "name": "prod-web-01",
                "meta": {
                    "type": "asset",
                    "asset": {
                        "id": "asset-1",
                        "hostname": "prod-web-01",
                        "ip": "10.0.0.10",
                        "platform": "Linux",
                        "comment": "nginx"
                    }
                }
            }
        ]);
        let list = parse_assets_from_value(&tree, "");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].hostname, "prod-web-01");
        assert_eq!(list[0].ip, "10.0.0.10");
        assert_eq!(parse_assets_from_value(&tree, "10.0.0.10").len(), 1);
        assert_eq!(parse_assets_from_value(&tree, "missing").len(), 0);
    }
}

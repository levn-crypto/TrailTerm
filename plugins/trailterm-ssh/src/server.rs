//! Async loopback HTTP + RFC 6455 WebSocket server for TrailTerm Lite SSH.
//! Enforces Host/Origin/Token checks, strict CSP, one-time WS tickets, and zero-secret API responses.

use crate::profiles::{self, SaveHostReq};
use crate::ssh_session::{ConnectOutcome, SessionHub};
use crate::vault::{self, constant_time_eq};
use crate::ws;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use trailterm_ssh::known_hosts::{self, Endpoint};

const UI_HTML: &str = include_str!("ui.html");
const APP_JS: &str = concat!(include_str!("../../shared/terminal-delivery.js"), "\n", include_str!("app.js"));
const XTERM_JS: &str = include_str!("../assets/xterm.js");
const XTERM_CSS: &str = include_str!("../assets/xterm.css");
const ADDON_FIT_JS: &str = include_str!("../assets/addon-fit.js");

const MAX_JSON_BODY: usize = 2 * 1024 * 1024;
const MAX_UPLOAD_BODY: usize = 64 * 1024 * 1024;
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);

pub struct AppConfig {
    pub data_dir: PathBuf,
    pub plugin_token: String,
    pub theme: String,
    pub locale: String,
}

struct StagedKey {
    name: String,
    pem: String,
    created: Instant,
}

struct ServerState {
    authority: String,
    origin: String,
    csp: String,
    cfg: AppConfig,
    hub: SessionHub,
    staged_keys: StdMutex<HashMap<String, StagedKey>>,
}

struct ParsedReq {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex, 16)
            {
                out.push(val);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(qs: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in qs.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(percent_decode(k), percent_decode(v));
        }
    }
    map
}

async fn read_request(stream: &mut TcpStream) -> Result<ParsedReq, String> {
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = tokio::time::timeout(HEADER_TIMEOUT, async {
        loop {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok::<usize, String>(pos + 4);
            }
            if raw.len() > 32 * 1024 {
                return Err("headers too large".to_string());
            }
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("eof".to_string());
            }
            raw.extend_from_slice(&chunk[..n]);
        }
    })
    .await
    .map_err(|_| "header timeout".to_string())??;

    let head_str = std::str::from_utf8(&raw[..header_end - 4]).map_err(|_| "bad utf8")?;
    let mut lines = head_str.split("\r\n");
    let req_line = lines.next().ok_or("empty request")?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next().ok_or("no method")?.to_string();
    let target = parts.next().ok_or("no target")?;
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), parse_query(q)),
        None => (target.to_string(), HashMap::new()),
    };

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let max_body = if path == "/api/sftp/upload" {
        MAX_UPLOAD_BODY
    } else {
        MAX_JSON_BODY
    };
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_len > max_body {
        return Err("request body too large".to_string());
    }

    let mut body = Vec::with_capacity(content_len);
    body.extend_from_slice(&raw[header_end..]);
    while body.len() < content_len {
        let mut tmp = vec![0u8; (content_len - body.len()).min(64 * 1024)];
        let n = stream.read(&mut tmp).await.map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);

    Ok(ParsedReq {
        method,
        path,
        query,
        headers,
        body,
    })
}

async fn write_resp(
    stream: &mut TcpStream,
    csp: &str,
    status: &str,
    mime: &str,
    body: &[u8],
) {
    let head = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {mime}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: {csp}\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
}

async fn write_json(stream: &mut TcpStream, csp: &str, status: &str, val: &Value) {
    let bytes = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
    write_resp(stream, csp, status, "application/json; charset=utf-8", &bytes).await;
}

impl ServerState {
    fn check_host(&self, req: &ParsedReq) -> bool {
        req.headers
            .get("host")
            .is_some_and(|h| h.eq_ignore_ascii_case(&self.authority))
    }

    fn check_api_auth(&self, req: &ParsedReq) -> bool {
        if !self.check_host(req) {
            return false;
        }
        if let Some(origin) = req.headers.get("origin")
            && !origin.eq_ignore_ascii_case(&self.origin)
        {
            return false;
        }
        req.headers
            .get("x-trailterm-plugin-token")
            .is_some_and(|t| constant_time_eq(t.as_bytes(), self.cfg.plugin_token.as_bytes()))
    }

    async fn handle_api(&self, req: ParsedReq) -> (&'static str, Value) {
        let ok = |v: Value| ("200 OK", json!({ "ok": true, "data": v }));
        let err = |msg: String| ("400 Bad Request", json!({ "ok": false, "error": msg }));
        let body_json = || -> Result<Value, String> {
            if req.body.is_empty() {
                Ok(json!({}))
            } else {
                serde_json::from_slice(&req.body).map_err(|e| format!("JSON 格式错误: {e}"))
            }
        };

        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/health") => ok(json!({ "ready": true, "protocol": 1 })),
            ("GET", "/api/hosts") => match profiles::list_summaries(&self.cfg.data_dir) {
                Ok(list) => ok(json!({ "hosts": list })),
                Err(e) => err(e),
            },
            ("POST", "/api/hosts/pick-key") => {
                let zh = self.cfg.locale.eq_ignore_ascii_case("zh");
                match tokio::task::spawn_blocking(move || vault::pick_private_key_file(zh)).await {
                    Ok(Ok((name, bytes))) => {
                        let Ok(pem) = String::from_utf8(bytes) else {
                            return err("私钥文件必须为 UTF-8 文本格式".to_string());
                        };
                        let import_id = format!(
                            "imp_{:x}",
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_nanos()
                        );
                        let mut map = self.staged_keys.lock().unwrap();
                        let now = Instant::now();
                        map.retain(|_, v| now.duration_since(v.created) < Duration::from_secs(300));
                        map.insert(
                            import_id.clone(),
                            StagedKey {
                                name: name.clone(),
                                pem,
                                created: now,
                            },
                        );
                        ok(json!({ "importId": import_id, "keyName": name }))
                    }
                    Ok(Err(e)) if e == "cancelled" => ok(json!({ "cancelled": true })),
                    Ok(Err(e)) => err(e),
                    Err(e) => err(format!("key picker failed: {e}")),
                }
            }
            ("POST", "/api/hosts/save") => {
                let mut parsed: SaveHostReq = match serde_json::from_slice(&req.body) {
                    Ok(v) => v,
                    Err(e) => return err(format!("参数错误: {e}")),
                };
                if let Some(import_id) = parsed.import_id.take() {
                    if let Some(staged) = self.staged_keys.lock().unwrap().remove(&import_id) {
                        parsed.private_key_pem = Some(staged.pem);
                        parsed.key_name = Some(staged.name);
                    } else {
                        return err("导入的私钥已过期，请重新选择".to_string());
                    }
                }
                let dir = self.cfg.data_dir.clone();
                match tokio::task::spawn_blocking(move || profiles::save_host(&dir, parsed)).await {
                    Ok(Ok(summary)) => ok(json!({ "host": summary })),
                    Ok(Err(e)) => err(e),
                    Err(e) => err(format!("save failed: {e}")),
                }
            }
            ("POST", "/api/hosts/delete") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let id = v["id"].as_str().unwrap_or("");
                self.hub.disconnect_by_host(id).await;
                match profiles::delete_host(&self.cfg.data_dir, id) {
                    Ok(deleted) => ok(json!({ "deleted": deleted })),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/hosts/fingerprint") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let host = v["host"].as_str().unwrap_or("");
                let port = v["port"].as_u64().unwrap_or(22) as u16;
                let Ok(ep) = Endpoint::new(host, port) else {
                    return err("无效的主机或端口".to_string());
                };
                match known_hosts::lookup(&self.cfg.data_dir, &ep) {
                    Ok(Some(hk)) => ok(json!({
                        "trusted": true,
                        "algorithm": hk.algorithm(),
                        "fingerprint": hk.fingerprint()
                    })),
                    Ok(None) => ok(json!({ "trusted": false })),
                    Err(e) => err(format!("读取主机指纹失败: {e:?}")),
                }
            }
            ("POST", "/api/hosts/fingerprint/reset") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let host = v["host"].as_str().unwrap_or("");
                let port = v["port"].as_u64().unwrap_or(22) as u16;
                let fp = v["expectedFingerprint"].as_str().unwrap_or("");
                let Ok(ep) = Endpoint::new(host, port) else {
                    return err("无效的主机或端口".to_string());
                };
                match known_hosts::forget(&self.cfg.data_dir, &ep, fp) {
                    Ok(()) => ok(json!({ "removed": true })),
                    Err(e) => err(format!("重置指纹失败: {e:?}")),
                }
            }
            _ => self.handle_session_api(req).await,
        }
    }

    async fn handle_session_api(&self, req: ParsedReq) -> (&'static str, Value) {
        let ok = |v: Value| ("200 OK", json!({ "ok": true, "data": v }));
        let err = |msg: String| ("400 Bad Request", json!({ "ok": false, "error": msg }));
        let body_json = || -> Result<Value, String> {
            if req.body.is_empty() {
                Ok(json!({}))
            } else {
                serde_json::from_slice(&req.body).map_err(|e| format!("JSON 格式错误: {e}"))
            }
        };

        match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/api/ssh/connect") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                if let Some(trust_id) = v["trustId"].as_str().filter(|s| !s.is_empty())
                    && let Err(e) = self.hub.accept_pending_trust(trust_id)
                {
                    return err(e);
                }
                let host_id = v["hostId"].as_str().unwrap_or("").to_string();
                let runtime_pw = v["runtimePassword"].as_str().map(ToOwned::to_owned);
                let cols = v["cols"].as_u64().unwrap_or(96) as u32;
                let rows = v["rows"].as_u64().unwrap_or(28) as u32;
                let dir = self.cfg.data_dir.clone();
                let auth = match tokio::task::spawn_blocking(move || {
                    profiles::resolve_host(&dir, &host_id, runtime_pw.as_deref(), None)
                })
                .await
                {
                    Ok(Ok(a)) => a,
                    Ok(Err(e)) => return err(e),
                    Err(e) => return err(format!("resolve failed: {e}")),
                };
                match self.hub.connect(auth, cols, rows).await {
                    Ok(outcome) => {
                        let mut val = serde_json::to_value(&outcome).unwrap_or(json!({}));
                        if let ConnectOutcome::Connected { ref session_id, .. } = outcome {
                            val["wsTicket"] = json!(self.hub.issue_ws_ticket(session_id));
                        }
                        ok(val)
                    }
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/ssh/ws-ticket") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                if self.hub.attach_pty(sid).await.is_err() {
                    return err("会话未连接".to_string());
                }
                ok(json!({ "wsTicket": self.hub.issue_ws_ticket(sid) }))
            }
            ("POST", "/api/ssh/disconnect") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                self.hub.disconnect(sid).await;
                ok(json!({ "disconnected": true }))
            }
            ("POST", "/api/sftp/readonly") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                let ro = v["readOnly"].as_bool().unwrap_or(true);
                match self.hub.sftp_set_readonly(sid, ro).await {
                    Ok(now_ro) => ok(json!({ "readOnly": now_ro })),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/sftp/list") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                let path = v["path"].as_str().unwrap_or("");
                match self.hub.sftp_list(sid, path).await {
                    Ok(res) => ok(serde_json::to_value(res).unwrap_or(json!({}))),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/sftp/preview") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                let path = v["path"].as_str().unwrap_or("");
                match self.hub.sftp_preview(sid, path).await {
                    Ok((text, truncated, size)) => {
                        ok(json!({ "text": text, "truncated": truncated, "size": size }))
                    }
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/sftp/mkdir") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                let path = v["path"].as_str().unwrap_or("");
                match self.hub.sftp_mkdir(sid, path).await {
                    Ok(()) => ok(json!({ "created": true })),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/sftp/rename") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                let from = v["from"].as_str().unwrap_or("");
                let to = v["to"].as_str().unwrap_or("");
                match self.hub.sftp_rename(sid, from, to).await {
                    Ok(()) => ok(json!({ "renamed": true })),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/sftp/delete") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                let path = v["path"].as_str().unwrap_or("");
                let is_dir = v["isDir"].as_bool().unwrap_or(false);
                let confirm_id = v["confirmId"].as_str();
                match self.hub.sftp_delete(sid, path, is_dir, confirm_id).await {
                    Ok(None) => ok(json!({ "deleted": true })),
                    Ok(Some(cid)) => ok(json!({ "needsConfirm": true, "confirmId": cid })),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/sftp/download") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                let path = v["path"].as_str().unwrap_or("");
                let fname = v["fileName"].as_str().unwrap_or("download.bin").to_string();
                let zh = self.cfg.locale.eq_ignore_ascii_case("zh");
                let local_path = match tokio::task::spawn_blocking(move || {
                    vault::pick_save_file_path(&fname, zh)
                })
                .await
                {
                    Ok(Ok(p)) => p,
                    Ok(Err(e)) if e == "cancelled" => return ok(json!({ "cancelled": true })),
                    Ok(Err(e)) => return err(e),
                    Err(e) => return err(format!("save dialog failed: {e}")),
                };
                match self.hub.sftp_download_to_path(sid, path, &local_path).await {
                    Ok(bytes) => ok(json!({ "bytes": bytes, "saved": true })),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/sftp/upload") => {
                let sid = req.query.get("sessionId").map(String::as_str).unwrap_or("");
                let path = req.query.get("path").map(String::as_str).unwrap_or("");
                let confirm_id = req.query.get("confirmId").map(String::as_str).filter(|s| !s.is_empty());
                match self.hub.sftp_upload(sid, path, &req.body, confirm_id).await {
                    Ok(None) => ok(json!({ "uploaded": true, "bytes": req.body.len() })),
                    Ok(Some(cid)) => ok(json!({ "needsConfirm": true, "confirmId": cid })),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/clipboard/copy") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let text = v["text"].as_str().unwrap_or("").to_string();
                match tokio::task::spawn_blocking(move || vault::copy_to_clipboard(&text)).await {
                    Ok(Ok(())) => ok(json!({ "copied": true })),
                    Ok(Err(e)) => err(e),
                    Err(e) => err(format!("clipboard failed: {e}")),
                }
            }
            _ => ("404 Not Found", json!({ "ok": false, "error": "Not Found" })),
        }
    }
}

async fn handle_connection(mut stream: TcpStream, state: Arc<ServerState>) {
    let Ok(req) = read_request(&mut stream).await else {
        return;
    };
    if !state.check_host(&req) {
        write_resp(&mut stream, &state.csp, "403 Forbidden", "text/plain; charset=utf-8", b"Forbidden").await;
        return;
    }

    // 1. WebSocket upgrade (one-time ticket + strict Origin check)
    if req.method == "GET" && req.path == "/ws" {
        let origin_ok = req
            .headers
            .get("origin")
            .is_some_and(|o| o.eq_ignore_ascii_case(&state.origin));
        let upgrade_ok = req
            .headers
            .get("upgrade")
            .is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
        let ws_key = req.headers.get("sec-websocket-key").cloned();
        let ticket = req.query.get("ticket").cloned();
        if let (true, true, Some(key), Some(t)) = (origin_ok, upgrade_ok, ws_key, ticket)
            && let Some(sid) = state.hub.consume_ws_ticket(&t)
            && let Ok((pty_tx, out_rx, backlog)) = state.hub.attach_pty(&sid).await
        {
            ws::run_pty_ws(stream, &key, pty_tx, out_rx, backlog).await;
            return;
        }
        write_resp(&mut stream, &state.csp, "403 Forbidden", "text/plain; charset=utf-8", b"Forbidden").await;
        return;
    }

    // 2. Bootstrap HTML & static assets (CSP script-src 'self')
    if req.method == "GET" {
        match req.path.as_str() {
            "/" => {
                let tok = req.query.get("token").map(String::as_str).unwrap_or("");
                if !constant_time_eq(tok.as_bytes(), state.cfg.plugin_token.as_bytes()) {
                    write_resp(&mut stream, &state.csp, "403 Forbidden", "text/plain; charset=utf-8", b"Forbidden").await;
                    return;
                }
                let html = UI_HTML
                    .replace("__THEME__", &state.cfg.theme)
                    .replace("__LOCALE__", &state.cfg.locale);
                write_resp(&mut stream, &state.csp, "200 OK", "text/html; charset=utf-8", html.as_bytes()).await;
                return;
            }
            "/app.js" => {
                write_resp(&mut stream, &state.csp, "200 OK", "application/javascript; charset=utf-8", APP_JS.as_bytes()).await;
                return;
            }
            "/xterm.js" => {
                write_resp(&mut stream, &state.csp, "200 OK", "application/javascript; charset=utf-8", XTERM_JS.as_bytes()).await;
                return;
            }
            "/addon-fit.js" => {
                write_resp(&mut stream, &state.csp, "200 OK", "application/javascript; charset=utf-8", ADDON_FIT_JS.as_bytes()).await;
                return;
            }
            "/xterm.css" => {
                write_resp(&mut stream, &state.csp, "200 OK", "text/css; charset=utf-8", XTERM_CSS.as_bytes()).await;
                return;
            }
            _ => {}
        }
    }

    // 3. Authenticated API endpoints
    if req.path.starts_with("/api/") {
        if !state.check_api_auth(&req) {
            write_json(&mut stream, &state.csp, "403 Forbidden", &json!({ "ok": false, "error": "Unauthorized" })).await;
            return;
        }
        let (status, payload) = state.handle_api(req).await;
        write_json(&mut stream, &state.csp, status, &payload).await;
        return;
    }

    write_resp(&mut stream, &state.csp, "404 Not Found", "text/plain; charset=utf-8", b"Not Found").await;
}

pub async fn serve(listener: TcpListener, cfg: AppConfig) -> std::io::Result<()> {
    let port = listener.local_addr()?.port();
    let authority = format!("127.0.0.1:{port}");
    let origin = format!("http://{authority}");
    let csp = format!(
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
         connect-src 'self' ws://{authority}; img-src 'self' data:; \
         frame-ancestors http://tauri.localhost https://tauri.localhost http://127.0.0.1:1420; \
         base-uri 'none'; form-action 'none'"
    );
    let hub = SessionHub::new(cfg.data_dir.clone());
    let state = Arc::new(ServerState {
        authority,
        origin,
        csp,
        cfg,
        hub,
        staged_keys: StdMutex::new(HashMap::new()),
    });

    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        let _ = stream.set_nodelay(true);
        let st = Arc::clone(&state);
        tokio::spawn(handle_connection(stream, st));
    }
}

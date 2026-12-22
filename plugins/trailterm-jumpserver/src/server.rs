//! Loopback HTTP + RFC 6455 WebSocket server for TrailTerm JumpServer plugin.
//! Enforces Host/Origin/Token checks, strict CSP, one-time WS tickets, and zero-secret API responses.

use crate::jms_client::{self, JmsSessionHub, TermCmd, TermOut};
use crate::profiles::{self, SaveProfileReq};
use crate::vault::{self, constant_time_eq};
use crate::ws;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const UI_HTML: &str = include_str!("ui.html");
const APP_JS: &str = concat!(include_str!("../../shared/terminal-delivery.js"), "\n", include_str!("app.js"));
const XTERM_JS: &str = include_str!("../assets/xterm.js");
const XTERM_CSS: &str = include_str!("../assets/xterm.css");
const ADDON_FIT_JS: &str = include_str!("../assets/addon-fit.js");

const MAX_BODY: usize = 512 * 1024;
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);

pub struct AppConfig {
    pub data_dir: PathBuf,
    pub plugin_token: String,
    pub theme: String,
    pub locale: String,
}

struct ServerState {
    authority: String,
    origin: String,
    csp: String,
    cfg: AppConfig,
    hub: JmsSessionHub,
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
            let n = stream.read(&mut chunk).await.map_err(|e| e.to_string())?;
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
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_len > MAX_BODY {
        return Err("body too large".to_string());
    }
    let mut body = Vec::with_capacity(content_len);
    body.extend_from_slice(&raw[header_end..]);
    while body.len() < content_len {
        let mut tmp = vec![0u8; (content_len - body.len()).min(32 * 1024)];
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

async fn write_resp(stream: &mut TcpStream, csp: &str, status: &str, mime: &str, body: &[u8]) {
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

    async fn resolve(&self, profile_id: &str) -> Result<profiles::ResolvedProfile, String> {
        let dir = self.cfg.data_dir.clone();
        let pid = profile_id.to_string();
        tokio::task::spawn_blocking(move || profiles::resolve_profile(&dir, &pid))
            .await
            .map_err(|e| format!("resolve task failed: {e}"))?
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
            ("GET", "/api/profiles") => match profiles::list_summaries(&self.cfg.data_dir) {
                Ok(list) => ok(json!({ "profiles": list })),
                Err(e) => err(e),
            },
            ("POST", "/api/profiles/save") => {
                let parsed: SaveProfileReq = match serde_json::from_slice(&req.body) {
                    Ok(v) => v,
                    Err(e) => return err(format!("参数错误: {e}")),
                };
                let dir = self.cfg.data_dir.clone();
                match tokio::task::spawn_blocking(move || profiles::save_profile(&dir, parsed)).await {
                    Ok(Ok(summary)) => ok(json!({ "profile": summary })),
                    Ok(Err(e)) => err(e),
                    Err(e) => err(format!("save failed: {e}")),
                }
            }
            ("POST", "/api/profiles/delete") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let id = v["id"].as_str().unwrap_or("");
                self.hub.disconnect_by_profile(id).await;
                match profiles::delete_profile(&self.cfg.data_dir, id) {
                    Ok(deleted) => ok(json!({ "deleted": deleted })),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/profiles/pin-cert") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let id = v["profileId"].as_str().unwrap_or("");
                let sha = v["sha256"].as_str().map(ToOwned::to_owned);
                match profiles::set_cert_pin(&self.cfg.data_dir, id, sha) {
                    Ok(()) => ok(json!({ "pinned": true })),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/jms/verify") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let pid = v["profileId"].as_str().unwrap_or("");
                let resolved = match self.resolve(pid).await { Ok(r) => r, Err(e) => return err(e) };
                match jms_client::fetch_user_profile(&resolved).await {
                    Ok(user) => ok(json!({ "user": user })),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/jms/assets") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let pid = v["profileId"].as_str().unwrap_or("");
                let search = v["search"].as_str().unwrap_or("");
                let user_id = v["userId"].as_str().unwrap_or("");
                let resolved = match self.resolve(pid).await { Ok(r) => r, Err(e) => return err(e) };
                match jms_client::fetch_assets(&resolved, search, user_id).await {
                    Ok(assets) => ok(json!({ "assets": assets })),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/jms/system-users") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let pid = v["profileId"].as_str().unwrap_or("");
                let asset_id = v["assetId"].as_str().unwrap_or("");
                let user_id = v["userId"].as_str().unwrap_or("");
                let resolved = match self.resolve(pid).await { Ok(r) => r, Err(e) => return err(e) };
                match jms_client::fetch_system_users(&resolved, asset_id, user_id).await {
                    Ok(users) => ok(json!({ "systemUsers": users })),
                    Err(e) => err(e),
                }
            }
            ("POST", "/api/jms/connect") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let pid = v["profileId"].as_str().unwrap_or("");
                let asset_id = v["assetId"].as_str().unwrap_or("");
                let sys_id = v["systemUserId"].as_str().unwrap_or("");
                let is_v3 = v["isV3Account"].as_bool().unwrap_or(false);
                let cols = v["cols"].as_u64().unwrap_or(96) as u32;
                let rows = v["rows"].as_u64().unwrap_or(28) as u32;
                let resolved = match self.resolve(pid).await { Ok(r) => r, Err(e) => return err(e) };
                let token_res = jms_client::create_connection_token(&resolved, asset_id, sys_id, is_v3).await;
                let conn_token = token_res.as_deref().ok();
                match self
                    .hub
                    .open_koko_terminal(&resolved, conn_token, asset_id, sys_id, cols, rows)
                    .await
                {
                    Ok((session_id, ws_ticket)) => ok(json!({
                        "sessionId": session_id,
                        "wsTicket": ws_ticket
                    })),
                    Err(ws_err) => {
                        if let Err(tok_err) = token_res {
                            err(format!("{tok_err} | {ws_err}"))
                        } else {
                            err(ws_err)
                        }
                    }
                }
            }
            ("POST", "/api/jms/disconnect") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                self.hub.disconnect(sid).await;
                ok(json!({ "disconnected": true }))
            }
            ("POST", "/api/jms/zmodem/accept-download") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                let Some(def_name) = self.hub.pending_download_name(sid).await else {
                    return err("当前没有待确认的 ZMODEM 下载任务".to_string());
                };
                match tokio::task::spawn_blocking(move || vault::pick_save_file(&def_name)).await {
                    Ok(Ok(Some(path))) => match self.hub.send_cmd(sid, TermCmd::ZmodemAcceptDownload(path)).await {
                        Ok(()) => ok(json!({ "accepted": true })),
                        Err(e) => err(e),
                    },
                    Ok(Ok(None)) => {
                        let _ = self.hub.send_cmd(sid, TermCmd::ZmodemCancel).await;
                        ok(json!({ "accepted": false }))
                    }
                    Ok(Err(e)) => {
                        let _ = self.hub.send_cmd(sid, TermCmd::ZmodemCancel).await;
                        err(e)
                    }
                    Err(e) => err(format!("file dialog failed: {e}")),
                }
            }
            ("POST", "/api/jms/zmodem/accept-upload") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                match tokio::task::spawn_blocking(vault::pick_open_file).await {
                    Ok(Ok(Some(path))) => match self.hub.send_cmd(sid, TermCmd::ZmodemAcceptUpload(path)).await {
                        Ok(()) => ok(json!({ "accepted": true })),
                        Err(e) => err(e),
                    },
                    Ok(Ok(None)) => {
                        let _ = self.hub.send_cmd(sid, TermCmd::ZmodemCancel).await;
                        ok(json!({ "accepted": false }))
                    }
                    Ok(Err(e)) => {
                        let _ = self.hub.send_cmd(sid, TermCmd::ZmodemCancel).await;
                        err(e)
                    }
                    Err(e) => err(format!("file dialog failed: {e}")),
                }
            }
            ("POST", "/api/jms/zmodem/cancel") => {
                let v = match body_json() { Ok(v) => v, Err(e) => return err(e) };
                let sid = v["sessionId"].as_str().unwrap_or("");
                let _ = self.hub.send_cmd(sid, TermCmd::ZmodemCancel).await;
                ok(json!({ "cancelled": true }))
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

async fn run_loopback_ws(
    mut stream: TcpStream,
    sec_ws_key: &str,
    cmd_tx: tokio::sync::mpsc::Sender<TermCmd>,
    mut out_rx: tokio::sync::broadcast::Receiver<TermOut>,
    backlog: Vec<u8>,
) {
    let accept = ws::accept_key(sec_ws_key);
    let handshake = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    if stream.write_all(handshake.as_bytes()).await.is_err() {
        return;
    }
    let (mut rd, mut wr) = stream.into_split();
    if !backlog.is_empty() && ws::write_frame(&mut wr, 0x2, &backlog, false).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            out = out_rx.recv() => {
                match out {
                    Ok(TermOut::Bytes(chunk)) => {
                        if ws::write_frame(&mut wr, 0x2, &chunk, false).await.is_err() {
                            break;
                        }
                    }
                    Ok(TermOut::Event(ev)) => {
                        if ws::write_frame(&mut wr, 0x1, ev.as_bytes(), false).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        let _ = ws::write_frame(&mut wr, 0x8, &[], false).await;
                        break;
                    }
                }
            }
            frame = ws::read_frame(&mut rd, true) => {
                match frame {
                    Ok(Some((0x2, data))) => {
                        let text = String::from_utf8_lossy(&data).into_owned();
                        let sent = cmd_tx.send(TermCmd::Data(text)).await;
                        if sent.is_err() { break; }
                    }
                    Ok(Some((0x1, data))) => {
                        if let Ok(v) = serde_json::from_slice::<Value>(&data)
                            && v["type"].as_str() == Some("resize")
                        {
                            let cols = v["cols"].as_u64().unwrap_or(96) as u32;
                            let rows = v["rows"].as_u64().unwrap_or(28) as u32;
                            let _ = cmd_tx.send(TermCmd::Resize(cols, rows)).await;
                        }
                    }
                    Ok(Some((0x9, ping))) => {
                        let wrote = ws::write_frame(&mut wr, 0xA, &ping, false).await;
                        if wrote.is_err() { break; }
                    }
                    Ok(Some((0x8, _))) | Ok(None) | Err(_) => break,
                    _ => {}
                }
            }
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
            && let Some(sid) = state.hub.consume_ticket(&t)
            && let Ok((cmd_tx, out_rx, backlog)) = state.hub.attach(&sid).await
        {
            run_loopback_ws(stream, &key, cmd_tx, out_rx, backlog).await;
            return;
        }
        write_resp(&mut stream, &state.csp, "403 Forbidden", "text/plain; charset=utf-8", b"Forbidden").await;
        return;
    }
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
    let state = Arc::new(ServerState {
        authority,
        origin,
        csp,
        cfg,
        hub: JmsSessionHub::new(),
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

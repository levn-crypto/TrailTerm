#![forbid(unsafe_code)]

mod crypto;
mod models;
mod mysql_driver;
mod postgres_driver;
mod redis_driver;
mod security;
mod sqlite_driver;
mod vector_driver;

use models::{ConnectionSummary, DbEngine, SaveConnectionReq};
use security::{constant_time_eq, delete_connection, load_connections, resolve_connection, save_connection};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

const UI_HTML: &str = include_str!("ui.html");
const APP_JS: &str = include_str!("app.js");
const TERMINAL_DELIVERY_JS: &str = include_str!("../../shared/terminal-delivery.js");
const CSP_HEADER: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; frame-ancestors http://tauri.localhost https://tauri.localhost http://127.0.0.1:1420; base-uri 'none'; form-action 'none'";
const MAX_HTTP_BODY: usize = 2 * 1024 * 1024;
const MAX_HTTP_HEADERS: usize = 64;
const MAX_HEADER_LINE_BYTES: u64 = 8192;

struct HttpRequest {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn parse_query(qs: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in qs.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        }
    }
    map
}

fn read_http_request(stream: &TcpStream) -> Result<HttpRequest, String> {
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    let n = reader
        .by_ref()
        .take(MAX_HEADER_LINE_BYTES + 1)
        .read_line(&mut req_line)
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("empty".to_string());
    }
    if req_line.len() as u64 > MAX_HEADER_LINE_BYTES {
        return Err("request line too long".to_string());
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Err("bad request line".to_string());
    }
    let method = parts[0].to_string();
    let raw_target = parts[1];
    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), parse_query(q)),
        None => (raw_target.to_string(), HashMap::new()),
    };
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        let read_n = reader
            .by_ref()
            .take(MAX_HEADER_LINE_BYTES + 1)
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        if read_n == 0 {
            break;
        }
        if line.len() as u64 > MAX_HEADER_LINE_BYTES {
            return Err("header line too long".to_string());
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if headers.len() >= MAX_HTTP_HEADERS {
            return Err("too many headers".to_string());
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_len > MAX_HTTP_BODY {
        return Err("body too large".to_string());
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body).map_err(|e| e.to_string())?;
    }
    Ok(HttpRequest {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn is_origin_allowed(origin_hdr: Option<&str>, expected_host: &str) -> bool {
    let expected_origin = format!("http://{expected_host}");
    match origin_hdr {
        None => true,
        Some(origin) => origin.eq_ignore_ascii_case(&expected_origin),
    }
}

fn write_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: {CSP_HEADER}\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn write_json(stream: &mut TcpStream, status: &str, val: &Value) {
    let bytes = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
    write_response(stream, status, "application/json; charset=utf-8", &bytes);
}

fn parse_json_body(body: &[u8]) -> Result<Value, String> {
    if body.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(body).map_err(|e| format!("JSON 请求体无效: {e}"))
}

fn handle_api(method: &str, path: &str, body: &[u8]) -> Result<Value, String> {
    match (method, path) {
        ("POST", "/api/clipboard/copy") => {
            let v = parse_json_body(body)?;
            let text = v["text"].as_str().ok_or("缺少复制文本")?;
            security::copy_to_system_clipboard(text)?;
            Ok(json!({ "ok": true }))
        }
        ("GET", "/api/connections") => {
            let items: Vec<ConnectionSummary> = load_connections()?.iter().map(ConnectionSummary::from).collect();
            Ok(json!({ "connections": items }))
        }
        ("POST", "/api/connections") => {
            let req: SaveConnectionReq = serde_json::from_slice(body).map_err(|e| format!("参数无效: {e}"))?;
            let saved = save_connection(req)?;
            Ok(json!({ "connection": ConnectionSummary::from(&saved) }))
        }
        ("POST", "/api/connections/delete") => {
            let v = parse_json_body(body)?;
            let id = v["id"].as_str().ok_or("缺少连接 ID")?;
            delete_connection(id)?;
            Ok(json!({ "ok": true }))
        }
        ("POST", "/api/connections/test") => {
            let v = parse_json_body(body)?;
            let (conn, secret) = if let Some(id) = v["id"].as_str()
                && !id.trim().is_empty()
                && v.get("engine").is_none()
            {
                resolve_connection(id)?
            } else {
                let req: SaveConnectionReq = serde_json::from_value(v).map_err(|e| format!("连接参数无效: {e}"))?;
                let fallback_secret = match req.id.as_deref() {
                    Some(id) if !id.is_empty() && req.secret.as_deref().unwrap_or("").is_empty() && !req.clear_secret => {
                        resolve_connection(id).map(|(_, s)| s).unwrap_or_default()
                    }
                    _ => req.secret.clone().unwrap_or_default(),
                };
                let c = models::StoredConnection {
                    id: req.id.unwrap_or_default(),
                    name: req.name,
                    engine: req.engine,
                    host: req.host,
                    port: req.port,
                    username: req.username,
                    database: req.database,
                    file_path: req.file_path,
                    base_url: req.base_url,
                    read_only: req.read_only,
                    secret_enc: None,
                };
                (c, fallback_secret)
            };
            let msg = match conn.engine {
                DbEngine::Sqlite => sqlite_driver::test_connection(&conn)?,
                DbEngine::Postgres => postgres_driver::test_connection(&conn, &secret)?,
                DbEngine::Mysql => mysql_driver::test_connection(&conn, &secret)?,
                DbEngine::Redis => redis_driver::test_connection(&conn, &secret)?,
                DbEngine::Qdrant | DbEngine::Milvus | DbEngine::Chroma => {
                    vector_driver::test_connection(&conn, &secret)?
                }
            };
            Ok(json!({ "ok": true, "message": msg }))
        }
        ("POST", "/api/sql/schema") => {
            let v = parse_json_body(body)?;
            let (conn, secret) = resolve_connection(v["connectionId"].as_str().ok_or("缺少 connectionId")?)?;
            let db_override = v["database"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let (databases, active_db, tables) = match conn.engine {
                DbEngine::Sqlite => (Vec::new(), None, sqlite_driver::list_schema(&conn)?),
                DbEngine::Postgres => (Vec::new(), None, postgres_driver::list_schema(&conn, &secret)?),
                DbEngine::Mysql => {
                    let dbs = mysql_driver::list_databases(&conn, &secret).unwrap_or_default();
                    let chosen = db_override
                        .map(ToString::to_string)
                        .or_else(|| (!conn.database.is_empty()).then(|| conn.database.clone()))
                        .or_else(|| dbs.first().cloned());
                    let tbls = mysql_driver::list_schema(&conn, &secret, chosen.as_deref())?;
                    (dbs, chosen, tbls)
                }
                _ => return Err("该连接不是关系型 SQL 数据库".to_string()),
            };
            Ok(json!({ "tables": tables, "databases": databases, "activeDatabase": active_db }))
        }
        ("POST", "/api/sql/ddl") => {
            let v = parse_json_body(body)?;
            let (conn, secret) = resolve_connection(v["connectionId"].as_str().ok_or("缺少 connectionId")?)?;
            let schema = v["schema"].as_str().unwrap_or("");
            let table = v["table"].as_str().ok_or("缺少表名")?;
            let ddl = match conn.engine {
                DbEngine::Sqlite => sqlite_driver::get_table_ddl(&conn, table)?,
                DbEngine::Postgres => postgres_driver::get_table_ddl(&conn, &secret, schema, table)?,
                DbEngine::Mysql => mysql_driver::get_table_ddl(&conn, &secret, schema, table)?,
                _ => return Err("该连接不支持 DDL 导出".to_string()),
            };
            Ok(json!({ "ddl": ddl }))
        }
        ("POST", "/api/sql/browse") => {
            let v = parse_json_body(body)?;
            let (conn, secret) = resolve_connection(v["connectionId"].as_str().ok_or("缺少 connectionId")?)?;
            let schema = v["schema"].as_str().unwrap_or("");
            let table = v["table"].as_str().ok_or("缺少表名")?;
            let limit = v["limit"].as_u64().unwrap_or(100) as usize;
            let offset = v["offset"].as_u64().unwrap_or(0) as usize;
            let res = match conn.engine {
                DbEngine::Sqlite => sqlite_driver::browse_table(&conn, table, limit, offset)?,
                DbEngine::Postgres => postgres_driver::browse_table(&conn, &secret, schema, table, limit, offset)?,
                DbEngine::Mysql => mysql_driver::browse_table(&conn, &secret, schema, table, limit, offset)?,
                _ => return Err("该连接不支持表数据浏览".to_string()),
            };
            serde_json::to_value(res).map_err(|e| e.to_string())
        }
        ("POST", "/api/sql/query") => {
            let v = parse_json_body(body)?;
            let (conn, secret) = resolve_connection(v["connectionId"].as_str().ok_or("缺少 connectionId")?)?;
            let sql = v["sql"].as_str().ok_or("缺少 sql")?;
            let db_override = v["database"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let confirmed = v["confirmed"].as_bool().unwrap_or(false);
            let res = match conn.engine {
                DbEngine::Sqlite => sqlite_driver::execute_sql(&conn, sql, confirmed)?,
                DbEngine::Postgres => postgres_driver::execute_sql(&conn, &secret, sql, confirmed)?,
                DbEngine::Mysql => mysql_driver::execute_sql(&conn, &secret, sql, db_override, confirmed)?,
                _ => return Err("该连接不支持 SQL 执行".to_string()),
            };
            serde_json::to_value(res).map_err(|e| e.to_string())
        }
        ("POST", "/api/redis/scan") => {
            let v = parse_json_body(body)?;
            let (conn, secret) = resolve_connection(v["connectionId"].as_str().ok_or("缺少 connectionId")?)?;
            redis_driver::scan_keys(
                &conn,
                &secret,
                v["pattern"].as_str().unwrap_or("*"),
                v["cursor"].as_str().unwrap_or("0"),
                v["count"].as_u64().unwrap_or(80) as usize,
            )
        }
        ("POST", "/api/redis/key") => {
            let v = parse_json_body(body)?;
            let (conn, secret) = resolve_connection(v["connectionId"].as_str().ok_or("缺少 connectionId")?)?;
            let key = v["key"].as_str().ok_or("缺少 key")?;
            redis_driver::inspect_key(&conn, &secret, key)
        }
        ("POST", "/api/redis/exec") => {
            let v = parse_json_body(body)?;
            let (conn, secret) = resolve_connection(v["connectionId"].as_str().ok_or("缺少 connectionId")?)?;
            let cmd = v["command"].as_str().ok_or("缺少 command")?;
            let confirmed = v["confirmed"].as_bool().unwrap_or(false);
            redis_driver::exec_command(&conn, &secret, cmd, confirmed)
        }
        ("POST", "/api/vector/collections") => {
            let v = parse_json_body(body)?;
            let (conn, secret) = resolve_connection(v["connectionId"].as_str().ok_or("缺少 connectionId")?)?;
            if !conn.engine.is_vector() {
                return Err("该连接不是向量数据库".to_string());
            }
            let cols = vector_driver::list_collections(&conn, &secret)?;
            Ok(json!({ "collections": cols }))
        }
        ("POST", "/api/vector/browse") => {
            let v = parse_json_body(body)?;
            let (conn, secret) = resolve_connection(v["connectionId"].as_str().ok_or("缺少 connectionId")?)?;
            let col = v["collection"].as_str().ok_or("缺少 collection")?;
            let limit = v["limit"].as_u64().unwrap_or(30) as usize;
            let points = vector_driver::browse_points(&conn, &secret, col, limit)?;
            Ok(json!({ "points": points }))
        }
        ("POST", "/api/vector/search") => {
            let v = parse_json_body(body)?;
            let (conn, secret) = resolve_connection(v["connectionId"].as_str().ok_or("缺少 connectionId")?)?;
            let col = v["collection"].as_str().ok_or("缺少 collection")?;
            let limit = v["limit"].as_u64().unwrap_or(10) as usize;
            let vec_arr: Vec<f64> = v["vector"]
                .as_array()
                .ok_or("缺少查询向量数组")?
                .iter()
                .filter_map(Value::as_f64)
                .collect();
            let points = vector_driver::search_similar(&conn, &secret, col, &vec_arr, limit)?;
            Ok(json!({ "points": points }))
        }
        _ => Err(format!("未知接口: {method} {path}")),
    }
}

fn handle_client(mut stream: TcpStream, expected_host: &str, token: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    let Ok(req) = read_http_request(&stream) else {
        return;
    };
    let host_hdr = req.headers.get("host").map(String::as_str).unwrap_or("");
    if host_hdr != expected_host {
        write_response(&mut stream, "403 Forbidden", "text/plain; charset=utf-8", b"Forbidden host");
        return;
    }
    if req.method == "GET" && req.path == "/" {
        let qtok = req.query.get("token").map(String::as_str).unwrap_or("");
        if !constant_time_eq(qtok, token) {
            write_response(&mut stream, "401 Unauthorized", "text/plain; charset=utf-8", b"Unauthorized");
            return;
        }
        write_response(&mut stream, "200 OK", "text/html; charset=utf-8", UI_HTML.as_bytes());
        return;
    }
    if req.method == "GET" && req.path == "/app.js" {
        let js = APP_JS.replace("/* TERMINAL_DELIVERY */", TERMINAL_DELIVERY_JS);
        write_response(&mut stream, "200 OK", "application/javascript; charset=utf-8", js.as_bytes());
        return;
    }
    if req.path.starts_with("/api/") {
        if !is_origin_allowed(req.headers.get("origin").map(String::as_str), expected_host) {
            write_json(&mut stream, "403 Forbidden", &json!({ "error": "Forbidden origin" }));
            return;
        }
        let htok = req.headers.get("x-trailterm-token").map(String::as_str).unwrap_or("");
        if !constant_time_eq(htok, token) {
            write_json(&mut stream, "401 Unauthorized", &json!({ "error": "Unauthorized" }));
            return;
        }
        match handle_api(&req.method, &req.path, &req.body) {
            Ok(val) => write_json(&mut stream, "200 OK", &val),
            Err(err) => write_json(&mut stream, "400 Bad Request", &json!({ "error": err })),
        }
        return;
    }
    write_response(&mut stream, "404 Not Found", "text/plain; charset=utf-8", b"Not found");
}

fn main() {
    let token = std::env::var("TRAILTERM_PLUGIN_TOKEN").unwrap_or_default();
    if token.trim().is_empty() {
        eprintln!("Missing TRAILTERM_PLUGIN_TOKEN");
        std::process::exit(1);
    }
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback failed");
    let port = listener.local_addr().expect("local_addr failed").port();
    let expected_host = Arc::new(format!("127.0.0.1:{port}"));
    let token_arc = Arc::new(token);

    let handshake = json!({ "ready": true, "port": port, "protocol": 1 });
    println!("{handshake}");
    let _ = std::io::stdout().flush();

    for incoming in listener.incoming().flatten() {
        let h = expected_host.clone();
        let t = token_arc.clone();
        std::thread::spawn(move || handle_client(incoming, &h, &t));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ae_domain::sha256::hex_lower;
    use models::StoredConnection;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn crypto_rfc_vectors_pass() {
        assert_eq!(crypto::md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            hex_lower(&crypto::sha1_bytes(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex_lower(&crypto::hmac_sha256(b"key", b"The quick brown fox jumps over the lazy dog")),
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
        assert_eq!(
            hex_lower(&crypto::pbkdf2_hmac_sha256(b"password", b"salt", 2)),
            "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
        );
        let enc = crypto::base64_encode(b"TrailTerm-DB");
        assert_eq!(crypto::base64_decode(&enc).unwrap(), b"TrailTerm-DB");
    }

    #[test]
    fn sql_and_redis_safety_guards_work() {
        assert!(security::check_sql_safety("SELECT * FROM users", true, false).unwrap().is_none());
        assert!(security::check_sql_safety("SELECT 1; DROP TABLE users", true, false).is_err());
        assert!(security::check_sql_safety("INSERT INTO t VALUES (1)", true, false).is_err());
        assert!(security::check_sql_safety("DELETE FROM users", false, false).unwrap().is_some());
        assert!(security::check_sql_safety("DELETE FROM users", false, true).unwrap().is_none());
        assert!(security::check_sql_safety("DELETE FROM users WHERE id = 1", false, false).unwrap().is_none());

        let get_cmd = redis_driver::split_redis_command("GET \"user:1\"");
        assert_eq!(get_cmd, vec!["GET", "user:1"]);
        assert!(security::check_redis_safety(&get_cmd, true, false).unwrap().is_none());
        let set_cmd = redis_driver::split_redis_command("SET a b");
        assert!(security::check_redis_safety(&set_cmd, true, false).is_err());
        let flush = redis_driver::split_redis_command("FLUSHDB");
        assert!(security::check_redis_safety(&flush, false, false).unwrap().is_some());
    }

    #[test]
    fn sqlite_end_to_end_readonly_and_danger_guard() {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let db_path = std::env::temp_dir().join(format!("trailterm-db-test-{nonce}.sqlite"));
        let mut conn = StoredConnection {
            id: "t1".into(),
            name: "test".into(),
            engine: DbEngine::Sqlite,
            host: String::new(),
            port: 0,
            username: String::new(),
            database: String::new(),
            file_path: db_path.to_string_lossy().into_owned(),
            base_url: String::new(),
            read_only: false,
            secret_enc: None,
        };
        sqlite_driver::execute_sql(&conn, "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)", false).unwrap();
        sqlite_driver::execute_sql(&conn, "INSERT INTO items (name) VALUES ('alpha'), ('beta')", false).unwrap();
        let tables = sqlite_driver::list_schema(&conn).unwrap();
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].name, "items");

        let drop_check = sqlite_driver::execute_sql(&conn, "DROP TABLE items", false).unwrap();
        assert!(drop_check.requires_confirm);

        conn.read_only = true;
        assert!(sqlite_driver::execute_sql(&conn, "DELETE FROM items WHERE id = 1", true).is_err());
        let rows = sqlite_driver::browse_table(&conn, "items", 10, 0).unwrap();
        assert_eq!(rows.rows.len(), 2);
        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn ui_csp_and_origin_guards_are_strict() {
        assert!(UI_HTML.contains(r#"<script src="/app.js"></script>"#));
        assert!(!UI_HTML.contains("HOST_ORIGINS"));
        assert!(APP_JS.contains("esc(tbl.name)"));
        assert!(CSP_HEADER.contains("script-src 'self'"));
        assert!(CSP_HEADER.contains("frame-ancestors"));
        assert!(!CSP_HEADER.contains("default-src 'self' 'unsafe-inline'"));
        assert!(is_origin_allowed(None, "127.0.0.1:12345"));
        assert!(is_origin_allowed(Some("http://127.0.0.1:12345"), "127.0.0.1:12345"));
        assert!(is_origin_allowed(Some("HTTP://127.0.0.1:12345"), "127.0.0.1:12345"));
        assert!(!is_origin_allowed(Some("https://evil.example"), "127.0.0.1:12345"));
        assert!(!is_origin_allowed(Some("http://127.0.0.1:54321"), "127.0.0.1:12345"));
    }
}

//! Pure-Rust PostgreSQL Wire Protocol v3 client (Trust / Cleartext / MD5 / SCRAM-SHA-256)
//! with automatic `pgvector` column detection.

use crate::crypto::{base64_decode, base64_encode, hmac_sha256, md5_hex, pbkdf2_hmac_sha256, random_bytes};
use crate::models::{ColumnInfo, QueryResultDto, StoredConnection, TableSchemaDto};
use crate::security::{check_sql_safety, quote_ident_double};
use ae_domain::sha256::sha256_bytes;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const MAX_ROWS: usize = 500;

struct PgClient {
    stream: TcpStream,
}

impl PgClient {
    fn connect(conn: &StoredConnection, password: &str) -> Result<Self, String> {
        let host = if conn.host.is_empty() { "127.0.0.1" } else { &conn.host };
        let port = if conn.port == 0 { 5432 } else { conn.port };
        let addr = format!("{host}:{port}")
            .to_socket_addrs()
            .map_err(|e| format!("解析 PostgreSQL 地址失败: {e}"))?
            .next()
            .ok_or_else(|| "无法解析 PostgreSQL 主机地址".to_string())?;
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|e| format!("连接 PostgreSQL 失败 ({host}:{port}): {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
        let mut client = Self { stream };
        client.startup(conn, password)?;
        Ok(client)
    }

    fn write_msg(&mut self, tag: Option<u8>, payload: &[u8]) -> Result<(), String> {
        let len = (payload.len() + 4) as u32;
        if let Some(t) = tag {
            self.stream.write_all(&[t]).map_err(|e| e.to_string())?;
        }
        self.stream
            .write_all(&len.to_be_bytes())
            .map_err(|e| e.to_string())?;
        self.stream.write_all(payload).map_err(|e| e.to_string())?;
        self.stream.flush().map_err(|e| e.to_string())
    }

    fn read_msg(&mut self) -> Result<(u8, Vec<u8>), String> {
        let mut hdr = [0u8; 5];
        self.stream
            .read_exact(&mut hdr)
            .map_err(|e| format!("读取 PostgreSQL 响应失败: {e}"))?;
        let tag = hdr[0];
        let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
        if !(4..=32 * 1024 * 1024).contains(&len) {
            return Err("PostgreSQL 响应包长度异常".to_string());
        }
        let mut body = vec![0u8; len - 4];
        self.stream
            .read_exact(&mut body)
            .map_err(|e| format!("读取 PostgreSQL 数据体失败: {e}"))?;
        Ok((tag, body))
    }

    fn parse_error(body: &[u8]) -> String {
        let mut msg = String::new();
        let mut i = 0;
        while i < body.len() && body[i] != 0 {
            let kind = body[i];
            i += 1;
            let end = body[i..].iter().position(|&b| b == 0).unwrap_or(body.len() - i);
            let val = String::from_utf8_lossy(&body[i..i + end]);
            if kind == b'M' {
                msg = val.into_owned();
            }
            i += end + 1;
        }
        if msg.is_empty() {
            "PostgreSQL 返回错误".to_string()
        } else {
            msg
        }
    }

    fn startup(&mut self, conn: &StoredConnection, password: &str) -> Result<(), String> {
        let user = if conn.username.is_empty() { "postgres" } else { &conn.username };
        let db = if conn.database.is_empty() { user } else { &conn.database };
        let mut buf = Vec::new();
        buf.extend_from_slice(&196_608u32.to_be_bytes()); // protocol 3.0
        for (k, v) in [("user", user), ("database", db), ("application_name", "trailterm-db")] {
            buf.extend_from_slice(k.as_bytes());
            buf.push(0);
            buf.extend_from_slice(v.as_bytes());
            buf.push(0);
        }
        buf.push(0);
        self.write_msg(None, &buf)?;

        loop {
            let (tag, body) = self.read_msg()?;
            match tag {
                b'R' => self.handle_auth(&body, user, password)?,
                b'Z' => break,
                b'E' => return Err(Self::parse_error(&body)),
                b'S' | b'K' | b'N' => {}
                _ => {}
            }
        }
        Ok(())
    }
}

impl PgClient {
    fn handle_auth(&mut self, body: &[u8], user: &str, password: &str) -> Result<(), String> {
        if body.len() < 4 {
            return Err("PostgreSQL 认证包截断".to_string());
        }
        let code = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
        match code {
            0 => Ok(()), // AuthenticationOk
            3 => {
                // CleartextPassword
                let mut payload = password.as_bytes().to_vec();
                payload.push(0);
                self.write_msg(Some(b'p'), &payload)
            }
            5 => {
                // MD5Password
                if body.len() < 8 {
                    return Err("PostgreSQL MD5 salt 缺失".to_string());
                }
                let inner = md5_hex(format!("{password}{user}").as_bytes());
                let mut outer_in = inner.into_bytes();
                outer_in.extend_from_slice(&body[4..8]);
                let mut payload = format!("md5{}", md5_hex(&outer_in)).into_bytes();
                payload.push(0);
                self.write_msg(Some(b'p'), &payload)
            }
            10 => self.scram_sha256_auth(password),
            other => Err(format!("不支持的 PostgreSQL 认证方式 (code={other})")),
        }
    }

    fn scram_sha256_auth(&mut self, password: &str) -> Result<(), String> {
        let nonce = base64_encode(&random_bytes(18)?);
        let client_first_bare = format!("n=,r={nonce}");
        let client_first = format!("n,,{client_first_bare}");
        let mut init_payload = Vec::new();
        init_payload.extend_from_slice(b"SCRAM-SHA-256\0");
        init_payload.extend_from_slice(&(client_first.len() as u32).to_be_bytes());
        init_payload.extend_from_slice(client_first.as_bytes());
        self.write_msg(Some(b'p'), &init_payload)?;

        let (tag, body) = self.read_msg()?;
        if tag == b'E' {
            return Err(Self::parse_error(&body));
        }
        if tag != b'R' || body.len() < 4 || u32::from_be_bytes([body[0], body[1], body[2], body[3]]) != 11 {
            return Err("SCRAM-SHA-256 握手响应异常".to_string());
        }
        let server_first = String::from_utf8_lossy(&body[4..]).to_string();
        let mut srv_nonce = "";
        let mut salt_b64 = "";
        let mut iter = 4096u32;
        for part in server_first.split(',') {
            if let Some(v) = part.strip_prefix("r=") {
                srv_nonce = v;
            } else if let Some(v) = part.strip_prefix("s=") {
                salt_b64 = v;
            } else if let Some(v) = part.strip_prefix("i=") {
                iter = v.parse().unwrap_or(4096);
            }
        }
        if !srv_nonce.starts_with(&nonce) || salt_b64.is_empty() {
            return Err("SCRAM-SHA-256 服务端参数校验失败".to_string());
        }
        let salt = base64_decode(salt_b64)?;
        let salted = pbkdf2_hmac_sha256(password.as_bytes(), &salt, iter);
        let client_key = hmac_sha256(&salted, b"Client Key");
        let stored_key = sha256_bytes(&client_key);
        let client_final_no_proof = format!("c=biws,r={srv_nonce}");
        let auth_msg = format!("{client_first_bare},{server_first},{client_final_no_proof}");
        let client_sig = hmac_sha256(&stored_key, auth_msg.as_bytes());
        let mut proof = [0u8; 32];
        for i in 0..32 {
            proof[i] = client_key[i] ^ client_sig[i];
        }
        let client_final = format!("{client_final_no_proof},p={}", base64_encode(&proof));
        self.write_msg(Some(b'p'), client_final.as_bytes())?;

        // Read AuthSASLFinal (code=12); AuthenticationOk (code=0) follows in startup loop.
        let (ftag, fbody) = self.read_msg()?;
        if ftag == b'E' {
            return Err(Self::parse_error(&fbody));
        }
        Ok(())
    }
}

impl PgClient {
    fn simple_query(&mut self, sql: &str) -> Result<QueryResultDto, String> {
        let started = Instant::now();
        let mut payload = sql.as_bytes().to_vec();
        payload.push(0);
        self.write_msg(Some(b'Q'), &payload)?;

        let mut columns = Vec::new();
        let mut rows = Vec::new();
        let mut affected_rows = None;
        let mut truncated = false;
        let mut err_msg = None;

        loop {
            let (tag, body) = self.read_msg()?;
            match tag {
                b'T' if body.len() >= 2 => {
                    columns.clear();
                    let count = u16::from_be_bytes([body[0], body[1]]) as usize;
                    let mut pos = 2;
                    for _ in 0..count {
                        let end = body[pos..].iter().position(|&b| b == 0).unwrap_or(0);
                        columns.push(String::from_utf8_lossy(&body[pos..pos + end]).into_owned());
                        pos += end + 1 + 18;
                        if pos > body.len() {
                            break;
                        }
                    }
                }
                b'D' if body.len() >= 2 => {
                    if rows.len() >= MAX_ROWS {
                        truncated = true;
                        continue;
                    }
                    let count = u16::from_be_bytes([body[0], body[1]]) as usize;
                    let mut pos = 2;
                    let mut row = Vec::with_capacity(count);
                    for _ in 0..count {
                        if pos + 4 > body.len() {
                            break;
                        }
                        let flen = i32::from_be_bytes([body[pos], body[pos + 1], body[pos + 2], body[pos + 3]]);
                        pos += 4;
                        if flen < 0 {
                            row.push(Value::Null);
                        } else {
                            let ulen = flen as usize;
                            let end = (pos + ulen).min(body.len());
                            let txt = String::from_utf8_lossy(&body[pos..end]);
                            if txt.len() > 2048 {
                                row.push(Value::String(format!(
                                    "{}… ({} B)",
                                    &txt[..txt.floor_char_boundary(2048)],
                                    txt.len()
                                )));
                            } else {
                                row.push(Value::String(txt.into_owned()));
                            }
                            pos = end;
                        }
                    }
                    rows.push(row);
                }
                b'C' => {
                    let tag_str = String::from_utf8_lossy(&body).trim_end_matches('\0').to_string();
                    if let Some(last) = tag_str.split_whitespace().last()
                        && let Ok(n) = last.parse::<u64>()
                    {
                        affected_rows = Some(n);
                    }
                }
                b'E' => err_msg = Some(Self::parse_error(&body)),
                b'Z' => break,
                _ => {}
            }
        }
        if let Some(e) = err_msg {
            return Err(e);
        }
        Ok(QueryResultDto {
            columns,
            rows,
            affected_rows,
            elapsed_ms: started.elapsed().as_millis() as u64,
            truncated,
            requires_confirm: false,
            confirm_reason: None,
        })
    }
}

pub fn test_connection(conn: &StoredConnection, secret: &str) -> Result<String, String> {
    let mut client = PgClient::connect(conn, secret)?;
    let res = client.simple_query("SELECT current_setting('server_version')")?;
    let ver = res
        .rows
        .first()
        .and_then(|r| r.first())
        .and_then(Value::as_str)
        .unwrap_or("PostgreSQL");
    Ok(format!("PostgreSQL {ver} 连接成功"))
}

pub fn list_schema(conn: &StoredConnection, secret: &str) -> Result<Vec<TableSchemaDto>, String> {
    let mut client = PgClient::connect(conn, secret)?;
    let t_res = client.simple_query(
        "SELECT table_schema, table_name, table_type FROM information_schema.tables \
         WHERE table_schema NOT IN ('pg_catalog','information_schema') \
         ORDER BY table_schema, table_name LIMIT 300",
    )?;
    let c_res = client.simple_query(
        "SELECT table_schema, table_name, column_name, udt_name, is_nullable \
         FROM information_schema.columns \
         WHERE table_schema NOT IN ('pg_catalog','information_schema') \
         ORDER BY table_schema, table_name, ordinal_position LIMIT 3000",
    )?;
    let mut col_map: BTreeMap<(String, String), Vec<ColumnInfo>> = BTreeMap::new();
    for row in c_res.rows {
        let s = row.first().and_then(Value::as_str).unwrap_or("public").to_string();
        let t = row.get(1).and_then(Value::as_str).unwrap_or("").to_string();
        let cname = row.get(2).and_then(Value::as_str).unwrap_or("").to_string();
        let dtype = row.get(3).and_then(Value::as_str).unwrap_or("").to_string();
        let nullable = row.get(4).and_then(Value::as_str).unwrap_or("YES") == "YES";
        col_map.entry((s, t)).or_default().push(ColumnInfo {
            name: cname,
            data_type: dtype,
            nullable,
            key: String::new(),
        });
    }
    let mut out = Vec::new();
    for row in t_res.rows {
        let schema = row.first().and_then(Value::as_str).unwrap_or("public").to_string();
        let name = row.get(1).and_then(Value::as_str).unwrap_or("").to_string();
        let kind = row.get(2).and_then(Value::as_str).unwrap_or("BASE TABLE").to_string();
        let columns = col_map.remove(&(schema.clone(), name.clone())).unwrap_or_default();
        let vector_columns: Vec<String> = columns
            .iter()
            .filter(|c| c.data_type.eq_ignore_ascii_case("vector") || c.data_type.eq_ignore_ascii_case("halfvec"))
            .map(|c| c.name.clone())
            .collect();
        out.push(TableSchemaDto {
            schema,
            name,
            kind,
            columns,
            ddl: None,
            vector_columns,
        });
    }
    Ok(out)
}

pub fn get_table_ddl(
    conn: &StoredConnection,
    secret: &str,
    schema: &str,
    table: &str,
) -> Result<String, String> {
    let mut client = PgClient::connect(conn, secret)?;
    let sch = if schema.is_empty() { "public" } else { schema };
    let esc_s = sch.replace('\'', "''");
    let esc_t = table.replace('\'', "''");
    let cols = client.simple_query(&format!(
        "SELECT column_name, udt_name, character_maximum_length, is_nullable, column_default \
         FROM information_schema.columns \
         WHERE table_schema = '{esc_s}' AND table_name = '{esc_t}' \
         ORDER BY ordinal_position"
    ))?;
    let idxs = client
        .simple_query(&format!(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = '{esc_s}' AND tablename = '{esc_t}'"
        ))
        .ok();
    let mut defs = Vec::new();
    for r in cols.rows {
        let name = r.first().and_then(Value::as_str).unwrap_or("");
        let mut ty = r.get(1).and_then(Value::as_str).unwrap_or("text").to_string();
        if let Some(len) = r.get(2).and_then(Value::as_str)
            && !len.is_empty()
        {
            ty = format!("{ty}({len})");
        }
        let not_null = r.get(3).and_then(Value::as_str).unwrap_or("YES") == "NO";
        let def = r.get(4).and_then(Value::as_str).unwrap_or("");
        let mut line = format!("  {} {}", quote_ident_double(name), ty);
        if not_null {
            line.push_str(" NOT NULL");
        }
        if !def.is_empty() {
            line.push_str(&format!(" DEFAULT {def}"));
        }
        defs.push(line);
    }
    let mut out = format!(
        "CREATE TABLE {}.{} (\n{}\n);",
        quote_ident_double(sch),
        quote_ident_double(table),
        defs.join(",\n")
    );
    if let Some(ix) = idxs {
        for r in ix.rows {
            if let Some(def) = r.first().and_then(Value::as_str) {
                out.push_str(&format!("\n{def};"));
            }
        }
    }
    Ok(out)
}

pub fn browse_table(
    conn: &StoredConnection,
    secret: &str,
    schema: &str,
    table: &str,
    limit: usize,
    offset: usize,
) -> Result<QueryResultDto, String> {
    let lim = limit.clamp(1, MAX_ROWS);
    let target = if schema.is_empty() {
        quote_ident_double(table)
    } else {
        format!("{}.{}", quote_ident_double(schema), quote_ident_double(table))
    };
    let sql = format!("SELECT * FROM {target} LIMIT {lim} OFFSET {offset}");
    execute_sql(conn, secret, &sql, true)
}

pub fn execute_sql(
    conn: &StoredConnection,
    secret: &str,
    sql: &str,
    confirmed: bool,
) -> Result<QueryResultDto, String> {
    if let Some(reason) = check_sql_safety(sql, conn.read_only, confirmed)? {
        return Ok(QueryResultDto {
            columns: Vec::new(),
            rows: Vec::new(),
            affected_rows: None,
            elapsed_ms: 0,
            truncated: false,
            requires_confirm: true,
            confirm_reason: Some(reason),
        });
    }
    let mut client = PgClient::connect(conn, secret)?;
    if conn.read_only {
        let _ = client.simple_query("SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY");
    }
    client.simple_query(sql)
}

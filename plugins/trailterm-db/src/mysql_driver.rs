//! Pure-Rust MySQL / MariaDB Protocol v10 client
//! (`mysql_native_password` + `caching_sha2_password` fast & RSA-OAEP-SHA1 full auth).

use crate::crypto::{rsa_oaep_sha1_encrypt_pem, sha1_bytes};
use crate::models::{ColumnInfo, QueryResultDto, StoredConnection, TableSchemaDto};
use crate::security::{check_sql_safety, quote_ident_backtick};
use ae_domain::sha256::sha256_bytes;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const MAX_ROWS: usize = 500;
const CAP_LONG_PASSWORD: u32 = 0x0000_0001;
const CAP_LONG_FLAG: u32 = 0x0000_0004;
const CAP_CONNECT_WITH_DB: u32 = 0x0000_0008;
const CAP_PROTOCOL_41: u32 = 0x0000_0200;
const CAP_TRANSACTIONS: u32 = 0x0000_2000;
const CAP_SECURE_CONN: u32 = 0x0000_8000;
const CAP_PLUGIN_AUTH: u32 = 0x0008_0000;
const CAP_PLUGIN_AUTH_LENENC: u32 = 0x0020_0000;
const CAP_DEPRECATE_EOF: u32 = 0x0100_0000;

struct MysqlClient {
    stream: TcpStream,
    seq: u8,
    server_version: String,
    deprecate_eof: bool,
}

fn mysql_native_auth(password: &str, scramble: &[u8]) -> Vec<u8> {
    if password.is_empty() {
        return Vec::new();
    }
    let stage1 = sha1_bytes(password.as_bytes());
    let stage2 = sha1_bytes(&stage1);
    let mut buf = Vec::with_capacity(scramble.len() + 20);
    buf.extend_from_slice(scramble);
    buf.extend_from_slice(&stage2);
    let stage3 = sha1_bytes(&buf);
    stage1.iter().zip(stage3.iter()).map(|(a, b)| a ^ b).collect()
}

fn caching_sha2_auth(password: &str, scramble: &[u8]) -> Vec<u8> {
    if password.is_empty() {
        return Vec::new();
    }
    let stage1 = sha256_bytes(password.as_bytes());
    let stage2 = sha256_bytes(&stage1);
    let mut buf = Vec::with_capacity(32 + scramble.len());
    buf.extend_from_slice(&stage2);
    buf.extend_from_slice(scramble);
    let stage3 = sha256_bytes(&buf);
    stage1.iter().zip(stage3.iter()).map(|(a, b)| a ^ b).collect()
}

fn read_lenenc_int(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let first = *buf.get(*pos)?;
    *pos += 1;
    match first {
        0..=0xfa => Some(first as u64),
        0xfc => {
            if *pos + 2 > buf.len() { return None; }
            let v = u16::from_le_bytes([buf[*pos], buf[*pos + 1]]) as u64;
            *pos += 2;
            Some(v)
        }
        0xfd => {
            if *pos + 3 > buf.len() { return None; }
            let v = (buf[*pos] as u64) | ((buf[*pos + 1] as u64) << 8) | ((buf[*pos + 2] as u64) << 16);
            *pos += 3;
            Some(v)
        }
        0xfe => {
            if *pos + 8 > buf.len() { return None; }
            let v = u64::from_le_bytes(buf[*pos..*pos + 8].try_into().ok()?);
            *pos += 8;
            Some(v)
        }
        _ => None,
    }
}

fn parse_mysql_err(pkt: &[u8]) -> String {
    if pkt.len() < 3 {
        return "MySQL 返回错误".to_string();
    }
    let code = u16::from_le_bytes([pkt[1], pkt[2]]);
    let msg_start = if pkt.get(3) == Some(&b'#') && pkt.len() >= 9 { 9 } else { 3 };
    let msg = String::from_utf8_lossy(&pkt[msg_start..]).trim().to_string();
    format!("MySQL 错误 {code}: {msg}")
}

impl MysqlClient {
    fn read_packet(&mut self) -> Result<Vec<u8>, String> {
        let mut hdr = [0u8; 4];
        self.stream
            .read_exact(&mut hdr)
            .map_err(|e| format!("读取 MySQL 包头失败: {e}"))?;
        let len = (hdr[0] as usize) | ((hdr[1] as usize) << 8) | ((hdr[2] as usize) << 16);
        self.seq = hdr[3].wrapping_add(1);
        let mut payload = vec![0u8; len];
        self.stream
            .read_exact(&mut payload)
            .map_err(|e| format!("读取 MySQL 包体失败: {e}"))?;
        Ok(payload)
    }

    fn write_packet(&mut self, payload: &[u8]) -> Result<(), String> {
        let len = payload.len();
        let mut frame = Vec::with_capacity(4 + len);
        frame.push((len & 0xff) as u8);
        frame.push(((len >> 8) & 0xff) as u8);
        frame.push(((len >> 16) & 0xff) as u8);
        frame.push(self.seq);
        frame.extend_from_slice(payload);
        self.seq = self.seq.wrapping_add(1);
        self.stream.write_all(&frame).map_err(|e| e.to_string())?;
        self.stream.flush().map_err(|e| e.to_string())
    }
}

impl MysqlClient {
    fn connect(conn: &StoredConnection, password: &str) -> Result<Self, String> {
        let host = if conn.host.is_empty() { "127.0.0.1" } else { &conn.host };
        let port = if conn.port == 0 { 3306 } else { conn.port };
        let addr = format!("{host}:{port}")
            .to_socket_addrs()
            .map_err(|e| format!("解析 MySQL 地址失败: {e}"))?
            .next()
            .ok_or_else(|| "无法解析 MySQL 主机地址".to_string())?;
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|e| format!("连接 MySQL 失败 ({host}:{port}): {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
        let mut client = Self {
            stream,
            seq: 0,
            server_version: String::new(),
            deprecate_eof: false,
        };
        let pkt = client.read_packet()?;
        if pkt.first() == Some(&0xff) {
            return Err(parse_mysql_err(&pkt));
        }
        if pkt.first() != Some(&10) {
            return Err("不支持的 MySQL 握手协议版本".to_string());
        }
        let ver_end = pkt[1..].iter().position(|&b| b == 0).unwrap_or(0) + 1;
        client.server_version = String::from_utf8_lossy(&pkt[1..ver_end]).into_owned();
        let mut pos = ver_end + 1 + 4; // skip nul + conn_id
        if pos + 8 + 1 + 2 + 1 + 2 + 2 + 1 + 10 > pkt.len() {
            return Err("MySQL 握手包截断".to_string());
        }
        let mut scramble = pkt[pos..pos + 8].to_vec();
        pos += 8 + 1;
        let cap_low = u16::from_le_bytes([pkt[pos], pkt[pos + 1]]) as u32;
        pos += 2 + 1 + 2;
        let cap_high = u16::from_le_bytes([pkt[pos], pkt[pos + 1]]) as u32;
        let server_caps = cap_low | (cap_high << 16);
        pos += 2;
        let auth_len = pkt[pos] as usize;
        pos += 1 + 10;
        let part2_len = if auth_len > 8 { (auth_len - 8).max(13) } else { 13 };
        let part2_end = (pos + part2_len).min(pkt.len());
        let part2 = &pkt[pos..part2_end];
        let part2_trim = part2.strip_suffix(&[0]).unwrap_or(part2);
        scramble.extend_from_slice(part2_trim);
        pos = part2_end;
        let plugin_name = if pos < pkt.len() {
            let end = pkt[pos..].iter().position(|&b| b == 0).unwrap_or(pkt.len() - pos);
            String::from_utf8_lossy(&pkt[pos..pos + end]).into_owned()
        } else {
            "mysql_native_password".to_string()
        };

        let mut client_caps = CAP_LONG_PASSWORD
            | CAP_LONG_FLAG
            | CAP_PROTOCOL_41
            | CAP_TRANSACTIONS
            | CAP_SECURE_CONN;
        if server_caps & CAP_PLUGIN_AUTH != 0 {
            client_caps |= CAP_PLUGIN_AUTH;
        }
        if server_caps & CAP_PLUGIN_AUTH_LENENC != 0 {
            client_caps |= CAP_PLUGIN_AUTH_LENENC;
        }
        if server_caps & CAP_DEPRECATE_EOF != 0 {
            client_caps |= CAP_DEPRECATE_EOF;
            client.deprecate_eof = true;
        }
        if !conn.database.is_empty() {
            client_caps |= CAP_CONNECT_WITH_DB;
        }
        let auth_resp = if plugin_name == "caching_sha2_password" {
            caching_sha2_auth(password, &scramble)
        } else if plugin_name == "mysql_clear_password" {
            let mut v = password.as_bytes().to_vec();
            v.push(0);
            v
        } else {
            mysql_native_auth(password, &scramble)
        };
        let user = if conn.username.is_empty() { "root" } else { &conn.username };
        let mut resp = Vec::new();
        resp.extend_from_slice(&client_caps.to_le_bytes());
        resp.extend_from_slice(&(16u32 * 1024 * 1024).to_le_bytes());
        resp.push(45); // utf8mb4_general_ci
        resp.extend_from_slice(&[0u8; 23]);
        resp.extend_from_slice(user.as_bytes());
        resp.push(0);
        resp.push(auth_resp.len() as u8);
        resp.extend_from_slice(&auth_resp);
        if !conn.database.is_empty() {
            resp.extend_from_slice(conn.database.as_bytes());
            resp.push(0);
        }
        if client_caps & CAP_PLUGIN_AUTH != 0 {
            resp.extend_from_slice(plugin_name.as_bytes());
            resp.push(0);
        }
        client.write_packet(&resp)?;
        client.finish_auth(&plugin_name, password, &scramble)?;
        Ok(client)
    }
}

impl MysqlClient {
    fn finish_auth(&mut self, initial_plugin: &str, password: &str, initial_scramble: &[u8]) -> Result<(), String> {
        let mut plugin = initial_plugin.to_string();
        let mut scramble = initial_scramble.to_vec();
        loop {
            let pkt = self.read_packet()?;
            match pkt.first().copied() {
                Some(0x00) => return Ok(()),
                Some(0xff) => return Err(parse_mysql_err(&pkt)),
                Some(0xfe) => {
                    // AuthSwitchRequest
                    let end = pkt[1..].iter().position(|&b| b == 0).unwrap_or(0) + 1;
                    plugin = String::from_utf8_lossy(&pkt[1..end]).into_owned();
                    let raw_scr = &pkt[(end + 1).min(pkt.len())..];
                    scramble = raw_scr.strip_suffix(&[0]).unwrap_or(raw_scr).to_vec();
                    let reply = if plugin == "caching_sha2_password" {
                        caching_sha2_auth(password, &scramble)
                    } else if plugin == "mysql_clear_password" {
                        let mut v = password.as_bytes().to_vec();
                        v.push(0);
                        v
                    } else if plugin == "sha256_password" {
                        vec![0x01] // request RSA public key
                    } else {
                        mysql_native_auth(password, &scramble)
                    };
                    self.write_packet(&reply)?;
                }
                Some(0x01) if plugin == "sha256_password" => {
                    let pem = String::from_utf8_lossy(&pkt[1..]).into_owned();
                    let mut pwd_nul = password.as_bytes().to_vec();
                    pwd_nul.push(0);
                    let xored: Vec<u8> = pwd_nul
                        .iter()
                        .enumerate()
                        .map(|(i, b)| b ^ scramble[i % scramble.len()])
                        .collect();
                    let encrypted = rsa_oaep_sha1_encrypt_pem(&pem, &xored)?;
                    self.write_packet(&encrypted)?;
                    continue;
                }
                Some(0x01) if plugin == "caching_sha2_password" => {
                    if pkt.get(1) == Some(&0x03) {
                        // Fast auth success; wait for trailing OK packet
                        continue;
                    }
                    if pkt.get(1) == Some(&0x04) {
                        // Full auth needed over non-TLS: request server RSA public key
                        self.write_packet(&[0x02])?;
                        let key_pkt = self.read_packet()?;
                        if key_pkt.first() == Some(&0xff) {
                            return Err(parse_mysql_err(&key_pkt));
                        }
                        let pem = String::from_utf8_lossy(&key_pkt[1..]).into_owned();
                        let mut pwd_nul = password.as_bytes().to_vec();
                        pwd_nul.push(0);
                        let xored: Vec<u8> = pwd_nul
                            .iter()
                            .enumerate()
                            .map(|(i, b)| b ^ scramble[i % scramble.len()])
                            .collect();
                        let encrypted = rsa_oaep_sha1_encrypt_pem(&pem, &xored)?;
                        self.write_packet(&encrypted)?;
                        continue;
                    }
                    return Err("MySQL caching_sha2_password 响应异常".to_string());
                }
                _ => return Err("MySQL 认证响应格式无法识别".to_string()),
            }
        }
    }

    fn query(&mut self, sql: &str) -> Result<QueryResultDto, String> {
        let started = Instant::now();
        self.seq = 0;
        let mut cmd = Vec::with_capacity(1 + sql.len());
        cmd.push(0x03); // COM_QUERY
        cmd.extend_from_slice(sql.as_bytes());
        self.write_packet(&cmd)?;

        let first = self.read_packet()?;
        match first.first().copied() {
            Some(0xff) => return Err(parse_mysql_err(&first)),
            Some(0x00) => {
                let mut pos = 1;
                let affected = read_lenenc_int(&first, &mut pos).unwrap_or(0);
                return Ok(QueryResultDto {
                    columns: Vec::new(),
                    rows: Vec::new(),
                    affected_rows: Some(affected),
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    truncated: false,
                    requires_confirm: false,
                    confirm_reason: None,
                });
            }
            _ => {}
        }
        let mut pos = 0;
        let col_count = read_lenenc_int(&first, &mut pos).unwrap_or(0) as usize;
        let mut columns = Vec::with_capacity(col_count);
        for _ in 0..col_count {
            let cpkt = self.read_packet()?;
            columns.push(parse_column_name(&cpkt));
        }
        if !self.deprecate_eof {
            let _ = self.read_packet()?;
        }
        let mut rows = Vec::new();
        let mut truncated = false;
        loop {
            let rpkt = self.read_packet()?;
            if rpkt.first() == Some(&0xff) {
                return Err(parse_mysql_err(&rpkt));
            }
            if rpkt.first() == Some(&0xfe) && rpkt.len() < 9 {
                break;
            }
            if rows.len() >= MAX_ROWS {
                truncated = true;
                continue;
            }
            rows.push(parse_text_row(&rpkt, col_count));
        }
        Ok(QueryResultDto {
            columns,
            rows,
            affected_rows: None,
            elapsed_ms: started.elapsed().as_millis() as u64,
            truncated,
            requires_confirm: false,
            confirm_reason: None,
        })
    }
}

fn skip_lenenc_str(buf: &[u8], pos: &mut usize) -> String {
    let Some(len) = read_lenenc_int(buf, pos) else {
        return String::new();
    };
    let end = (*pos + len as usize).min(buf.len());
    let s = String::from_utf8_lossy(&buf[*pos..end]).into_owned();
    *pos = end;
    s
}

fn parse_column_name(pkt: &[u8]) -> String {
    let mut pos = 0;
    let _catalog = skip_lenenc_str(pkt, &mut pos);
    let _schema = skip_lenenc_str(pkt, &mut pos);
    let _table = skip_lenenc_str(pkt, &mut pos);
    let _org_table = skip_lenenc_str(pkt, &mut pos);
    skip_lenenc_str(pkt, &mut pos)
}

fn parse_text_row(pkt: &[u8], col_count: usize) -> Vec<Value> {
    let mut pos = 0;
    let mut vals = Vec::with_capacity(col_count);
    for _ in 0..col_count {
        if pos >= pkt.len() {
            vals.push(Value::Null);
            continue;
        }
        if pkt[pos] == 0xfb {
            pos += 1;
            vals.push(Value::Null);
            continue;
        }
        let s = skip_lenenc_str(pkt, &mut pos);
        if s.len() > 2048 {
            vals.push(Value::String(format!(
                "{}… ({} B)",
                &s[..s.floor_char_boundary(2048)],
                s.len()
            )));
        } else {
            vals.push(Value::String(s));
        }
    }
    vals
}

pub fn test_connection(conn: &StoredConnection, secret: &str) -> Result<String, String> {
    let client = MysqlClient::connect(conn, secret)?;
    Ok(format!("MySQL {} 连接成功", client.server_version))
}

pub fn list_databases(conn: &StoredConnection, secret: &str) -> Result<Vec<String>, String> {
    let mut client = MysqlClient::connect(conn, secret)?;
    let res = client.query("SHOW DATABASES")?;
    let system = ["information_schema", "mysql", "performance_schema", "sys"];
    let mut dbs: Vec<String> = res
        .rows
        .into_iter()
        .filter_map(|r| r.first().and_then(Value::as_str).map(ToString::to_string))
        .filter(|d| !system.contains(&d.as_str()))
        .collect();
    if !conn.database.is_empty() && !dbs.contains(&conn.database) {
        dbs.insert(0, conn.database.clone());
    }
    Ok(dbs)
}

pub fn list_schema(
    conn: &StoredConnection,
    secret: &str,
    db_override: Option<&str>,
) -> Result<Vec<TableSchemaDto>, String> {
    let mut client = MysqlClient::connect(conn, secret)?;
    let chosen_db = db_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| (!conn.database.trim().is_empty()).then_some(conn.database.trim()));
    let filter = match chosen_db {
        Some(db) => format!("table_schema = '{}'", db.replace('\'', "''")),
        None => "table_schema NOT IN ('information_schema','mysql','performance_schema','sys')".to_string(),
    };
    let t_res = client.query(&format!(
        "SELECT table_schema, table_name, table_type FROM information_schema.tables \
         WHERE {filter} ORDER BY table_schema, table_name LIMIT 300"
    ))?;
    let c_res = client.query(&format!(
        "SELECT table_schema, table_name, column_name, column_type, is_nullable, column_key \
         FROM information_schema.columns WHERE {filter} \
         ORDER BY table_schema, table_name, ordinal_position LIMIT 3000"
    ))?;
    let mut col_map: BTreeMap<(String, String), Vec<ColumnInfo>> = BTreeMap::new();
    for row in c_res.rows {
        let s = row.first().and_then(Value::as_str).unwrap_or("").to_string();
        let t = row.get(1).and_then(Value::as_str).unwrap_or("").to_string();
        col_map.entry((s, t)).or_default().push(ColumnInfo {
            name: row.get(2).and_then(Value::as_str).unwrap_or("").to_string(),
            data_type: row.get(3).and_then(Value::as_str).unwrap_or("").to_string(),
            nullable: row.get(4).and_then(Value::as_str).unwrap_or("YES") == "YES",
            key: row.get(5).and_then(Value::as_str).unwrap_or("").to_string(),
        });
    }
    let mut out = Vec::new();
    for row in t_res.rows {
        let schema = row.first().and_then(Value::as_str).unwrap_or("").to_string();
        let name = row.get(1).and_then(Value::as_str).unwrap_or("").to_string();
        let kind = row.get(2).and_then(Value::as_str).unwrap_or("BASE TABLE").to_string();
        let columns = col_map.remove(&(schema.clone(), name.clone())).unwrap_or_default();
        let vector_columns: Vec<String> = columns
            .iter()
            .filter(|c| c.data_type.to_ascii_lowercase().starts_with("vector"))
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
    let mut client = MysqlClient::connect(conn, secret)?;
    let target = if schema.is_empty() {
        quote_ident_backtick(table)
    } else {
        format!("{}.{}", quote_ident_backtick(schema), quote_ident_backtick(table))
    };
    let res = client.query(&format!("SHOW CREATE TABLE {target}"))?;
    let ddl = res
        .rows
        .first()
        .and_then(|r| r.get(1))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok(ddl)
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
        quote_ident_backtick(table)
    } else {
        format!("{}.{}", quote_ident_backtick(schema), quote_ident_backtick(table))
    };
    let sql = format!("SELECT * FROM {target} LIMIT {lim} OFFSET {offset}");
    execute_sql(conn, secret, &sql, (!schema.is_empty()).then_some(schema), true)
}

pub fn execute_sql(
    conn: &StoredConnection,
    secret: &str,
    sql: &str,
    db_override: Option<&str>,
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
    let mut conn_eff = conn.clone();
    if let Some(db) = db_override.map(str::trim).filter(|s| !s.is_empty()) {
        conn_eff.database = db.to_string();
    }
    let mut client = MysqlClient::connect(&conn_eff, secret)?;
    if conn.read_only {
        let _ = client.query("SET SESSION TRANSACTION READ ONLY");
    }
    client.query(sql)
}

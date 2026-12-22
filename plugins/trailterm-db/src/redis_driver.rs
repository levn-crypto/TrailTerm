//! Pure-Rust Redis RESP2 client with safe SCAN browsing, structured key inspection,
//! and backend-enforced read-only / dangerous command guards.

use crate::models::{RedisKeyItem, StoredConnection};
use crate::security::check_redis_safety;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
enum RespVal {
    Simple(String),
    Error(String),
    Int(i64),
    Bulk(Option<Vec<u8>>),
    Array(Option<Vec<RespVal>>),
}

impl RespVal {
    fn as_text(&self) -> String {
        match self {
            RespVal::Simple(s) | RespVal::Error(s) => s.clone(),
            RespVal::Int(i) => i.to_string(),
            RespVal::Bulk(Some(b)) => String::from_utf8_lossy(b).into_owned(),
            RespVal::Bulk(None) | RespVal::Array(None) => "(nil)".to_string(),
            RespVal::Array(Some(arr)) => arr.iter().map(Self::as_text).collect::<Vec<_>>().join(", "),
        }
    }

    fn to_json(&self) -> Value {
        match self {
            RespVal::Simple(s) => Value::String(s.clone()),
            RespVal::Error(e) => json!({ "error": e }),
            RespVal::Int(i) => Value::from(*i),
            RespVal::Bulk(None) | RespVal::Array(None) => Value::Null,
            RespVal::Bulk(Some(b)) => {
                let s = String::from_utf8_lossy(b);
                if s.len() > 8192 {
                    Value::String(format!("{}… ({} B)", &s[..s.floor_char_boundary(8192)], s.len()))
                } else {
                    Value::String(s.into_owned())
                }
            }
            RespVal::Array(Some(arr)) => Value::Array(arr.iter().map(Self::to_json).collect()),
        }
    }
}

struct RedisClient {
    reader: BufReader<TcpStream>,
}

impl RedisClient {
    fn connect(conn: &StoredConnection, secret: &str) -> Result<Self, String> {
        let host = if conn.host.is_empty() { "127.0.0.1" } else { &conn.host };
        let port = if conn.port == 0 { 6379 } else { conn.port };
        let addr = format!("{host}:{port}")
            .to_socket_addrs()
            .map_err(|e| format!("解析 Redis 地址失败: {e}"))?
            .next()
            .ok_or_else(|| "无法解析 Redis 主机地址".to_string())?;
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|e| format!("连接 Redis 失败 ({host}:{port}): {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        let mut client = Self {
            reader: BufReader::new(stream),
        };
        if !secret.is_empty() {
            let auth_res = if !conn.username.is_empty() {
                client.command(&["AUTH", &conn.username, secret])?
            } else {
                client.command(&["AUTH", secret])?
            };
            if let RespVal::Error(e) = auth_res {
                return Err(format!("Redis 认证失败: {e}"));
            }
        }
        if !conn.database.is_empty() && conn.database != "0" {
            let sel = client.command(&["SELECT", &conn.database])?;
            if let RespVal::Error(e) = sel {
                return Err(format!("Redis 切换库失败: {e}"));
            }
        }
        Ok(client)
    }

    fn command(&mut self, args: &[&str]) -> Result<RespVal, String> {
        let mut out = format!("*{}\r\n", args.len()).into_bytes();
        for a in args {
            out.extend_from_slice(format!("${}\r\n", a.len()).as_bytes());
            out.extend_from_slice(a.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        self.reader
            .get_mut()
            .write_all(&out)
            .map_err(|e| format!("发送 Redis 命令失败: {e}"))?;
        self.reader.get_mut().flush().map_err(|e| e.to_string())?;
        self.read_val()
    }

    fn read_line_crlf(&mut self) -> Result<String, String> {
        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .map_err(|e| format!("读取 Redis 响应失败: {e}"))?;
        if n == 0 {
            return Err("Redis 连接已断开".to_string());
        }
        Ok(line.trim_end_matches(['\r', '\n']).to_string())
    }

    fn read_val(&mut self) -> Result<RespVal, String> {
        let line = self.read_line_crlf()?;
        let Some(first) = line.as_bytes().first().copied() else {
            return Err("Redis 返回空响应".to_string());
        };
        let rest = &line[1..];
        match first {
            b'+' => Ok(RespVal::Simple(rest.to_string())),
            b'-' => Ok(RespVal::Error(rest.to_string())),
            b':' => Ok(RespVal::Int(rest.parse().unwrap_or(0))),
            b'$' => {
                let len: i64 = rest.parse().unwrap_or(-1);
                if len < 0 {
                    return Ok(RespVal::Bulk(None));
                }
                let mut buf = vec![0u8; len as usize];
                self.reader.read_exact(&mut buf).map_err(|e| e.to_string())?;
                let mut crlf = [0u8; 2];
                let _ = self.reader.read_exact(&mut crlf);
                Ok(RespVal::Bulk(Some(buf)))
            }
            b'*' => {
                let count: i64 = rest.parse().unwrap_or(-1);
                if count < 0 {
                    return Ok(RespVal::Array(None));
                }
                let mut items = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    items.push(self.read_val()?);
                }
                Ok(RespVal::Array(Some(items)))
            }
            _ => Ok(RespVal::Simple(line)),
        }
    }
}

pub fn test_connection(conn: &StoredConnection, secret: &str) -> Result<String, String> {
    let mut client = RedisClient::connect(conn, secret)?;
    let pong = client.command(&["PING"])?;
    if let RespVal::Error(e) = pong {
        return Err(e);
    }
    let dbsize = client.command(&["DBSIZE"]).ok().map(|v| v.as_text()).unwrap_or_default();
    Ok(format!("Redis 连接成功（当前库约 {dbsize} 个 Key）"))
}

pub fn scan_keys(
    conn: &StoredConnection,
    secret: &str,
    pattern: &str,
    cursor: &str,
    count: usize,
) -> Result<Value, String> {
    let mut client = RedisClient::connect(conn, secret)?;
    let pat = if pattern.trim().is_empty() { "*" } else { pattern.trim() };
    let cur = if cursor.trim().is_empty() { "0" } else { cursor.trim() };
    let cnt = count.clamp(10, 200).to_string();
    let res = client.command(&["SCAN", cur, "MATCH", pat, "COUNT", &cnt])?;
    let RespVal::Array(Some(parts)) = res else {
        return Err("Redis SCAN 返回格式异常".to_string());
    };
    let next_cursor = parts.first().map(RespVal::as_text).unwrap_or_else(|| "0".to_string());
    let mut keys = Vec::new();
    if let Some(RespVal::Array(Some(raw_keys))) = parts.get(1) {
        for rk in raw_keys.iter().take(150) {
            let k = rk.as_text();
            let ktype = client.command(&["TYPE", &k]).map(|v| v.as_text()).unwrap_or_else(|_| "unknown".to_string());
            let ttl = match client.command(&["TTL", &k]) {
                Ok(RespVal::Int(n)) => n,
                _ => -1,
            };
            keys.push(RedisKeyItem { key: k, key_type: ktype, ttl });
        }
    }
    Ok(json!({ "cursor": next_cursor, "keys": keys }))
}

pub fn inspect_key(conn: &StoredConnection, secret: &str, key: &str) -> Result<Value, String> {
    let mut client = RedisClient::connect(conn, secret)?;
    let ktype = client.command(&["TYPE", key])?.as_text();
    let ttl = match client.command(&["TTL", key]) {
        Ok(RespVal::Int(n)) => n,
        _ => -1,
    };
    let value = match ktype.as_str() {
        "string" => client.command(&["GET", key])?.to_json(),
        "hash" => {
            let raw = client.command(&["HGETALL", key])?;
            let mut map = serde_json::Map::new();
            if let RespVal::Array(Some(arr)) = raw {
                for pair in arr.chunks(2) {
                    if pair.len() == 2 {
                        map.insert(pair[0].as_text(), pair[1].to_json());
                    }
                }
            }
            Value::Object(map)
        }
        "list" => client.command(&["LRANGE", key, "0", "199"])?.to_json(),
        "set" => client.command(&["SMEMBERS", key])?.to_json(),
        "zset" => client.command(&["ZRANGE", key, "0", "199", "WITHSCORES"])?.to_json(),
        "stream" => client.command(&["XRANGE", key, "-", "+", "COUNT", "50"])?.to_json(),
        _ => Value::Null,
    };
    Ok(json!({ "key": key, "type": ktype, "ttl": ttl, "value": value }))
}

pub fn split_redis_command(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == '\\' && let Some(next) = chars.next() {
                cur.push(next);
            } else if c == q {
                quote = None;
            } else {
                cur.push(c);
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn exec_command(
    conn: &StoredConnection,
    secret: &str,
    command_line: &str,
    confirmed: bool,
) -> Result<Value, String> {
    let tokens = split_redis_command(command_line);
    if let Some(reason) = check_redis_safety(&tokens, conn.read_only, confirmed)? {
        return Ok(json!({ "requiresConfirm": true, "confirmReason": reason }));
    }
    let started = Instant::now();
    let mut client = RedisClient::connect(conn, secret)?;
    let refs: Vec<&str> = tokens.iter().map(String::as_str).collect();
    let res = client.command(&refs)?;
    if let RespVal::Error(e) = res {
        return Err(e);
    }
    Ok(json!({
        "requiresConfirm": false,
        "elapsedMs": started.elapsed().as_millis() as u64,
        "result": res.to_json()
    }))
}

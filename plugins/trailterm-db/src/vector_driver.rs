//! Vector Database REST driver for Qdrant, Milvus (RESTful v2), and Chroma (v2/v1).
//! Credentials are passed via `curl --config -` stdin so API keys never appear in process args.

use crate::models::{DbEngine, StoredConnection, VectorCollectionDto, VectorPointDto};
use crate::security::configure_hidden_command;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn resolve_base_url(conn: &StoredConnection) -> Result<String, String> {
    let raw = if !conn.base_url.trim().is_empty() {
        conn.base_url.trim().trim_end_matches('/').to_string()
    } else {
        let host = if conn.host.is_empty() { "127.0.0.1" } else { &conn.host };
        let default_port = match conn.engine {
            DbEngine::Qdrant => 6333,
            DbEngine::Milvus => 19530,
            DbEngine::Chroma => 8000,
            _ => 6333,
        };
        let port = if conn.port == 0 { default_port } else { conn.port };
        format!("http://{host}:{port}")
    };
    if !raw.starts_with("http://") && !raw.starts_with("https://") {
        return Err("向量数据库地址必须以 http:// 或 https:// 开头".to_string());
    }
    Ok(raw)
}

fn validate_url_segment<'a>(seg: &'a str, label: &str) -> Result<&'a str, String> {
    if seg.is_empty()
        || seg == "."
        || seg == ".."
        || seg.contains("..")
        || seg.bytes().any(|b| matches!(b, b'/' | b'\\' | b'?' | b'#' | b'%' | b'\r' | b'\n' | b'\0') || b < 0x20)
    {
        return Err(format!("无效的{label}"));
    }
    Ok(seg)
}

fn escape_curl_config_value(val: &str) -> String {
    val.replace('\\', "\\\\").replace('"', "\\\"")
}

fn build_curl_config(
    method: &str,
    url: &str,
    headers: &[(&str, String)],
    has_body: bool,
) -> Result<String, String> {
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("向量数据库地址必须以 http:// 或 https:// 开头".to_string());
    }
    if url.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0') || b < 0x20) {
        return Err("向量数据库地址包含非法控制字符".to_string());
    }
    let mut cfg = String::new();
    cfg.push_str(&format!("url = \"{}\"\n", escape_curl_config_value(url)));
    cfg.push_str(&format!("request = \"{}\"\n", escape_curl_config_value(method)));
    cfg.push_str("proto = \"=http,https\"\n");
    cfg.push_str("proto-redir = \"=http,https\"\n");
    cfg.push_str("max-time = 15\n");
    cfg.push_str("max-filesize = 16777216\n");
    cfg.push_str("silent\nshow-error\n");
    for (k, v) in headers {
        if k.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0') || b < 0x20)
            || v.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0') || b < 0x20)
        {
            return Err("请求头包含非法控制字符".to_string());
        }
        cfg.push_str(&format!("header = \"{}: {}\"\n", k, escape_curl_config_value(v)));
    }
    if has_body {
        cfg.push_str("header = \"Content-Type: application/json\"\n");
    }
    Ok(cfg)
}

fn http_json(
    method: &str,
    url: &str,
    headers: &[(&str, String)],
    body: Option<&Value>,
) -> Result<Value, String> {
    let curl = if cfg!(target_os = "windows") { "curl.exe" } else { "curl" };
    let body_str = body.map(|b| b.to_string());
    let cfg = build_curl_config(method, url, headers, body_str.is_some())?;

    let mut cmd = Command::new(curl);
    configure_hidden_command(&mut cmd);
    cmd.args(["--config", "-", "-w", "\n%{http_code}"]);
    if let Some(ref b) = body_str {
        cmd.args(["--data-raw", b]);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("调用 HTTP 客户端失败: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(cfg.as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("等待向量库响应失败: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("向量数据库请求失败: {err}"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (resp_body, status_str) = text.rsplit_once('\n').unwrap_or((&text, "0"));
    let status: u16 = status_str.trim().parse().unwrap_or(0);
    if !(200..300).contains(&status) {
        let preview: String = resp_body.chars().take(240).collect();
        return Err(format!("向量数据库返回 HTTP {status}: {preview}"));
    }
    serde_json::from_str(resp_body.trim()).map_err(|e| format!("解析向量库 JSON 响应失败: {e}"))
}

fn auth_headers(conn: &StoredConnection, secret: &str) -> Vec<(&'static str, String)> {
    let mut h = Vec::new();
    if secret.is_empty() {
        return h;
    }
    match conn.engine {
        DbEngine::Qdrant => h.push(("api-key", secret.to_string())),
        DbEngine::Milvus => {
            let token = if conn.username.is_empty() {
                secret.to_string()
            } else {
                format!("{}:{secret}", conn.username)
            };
            h.push(("Authorization", format!("Bearer {token}")));
        }
        DbEngine::Chroma => {
            h.push(("Authorization", format!("Bearer {secret}")));
            h.push(("X-Chroma-Token", secret.to_string()));
        }
        _ => {}
    }
    h
}

pub fn test_connection(conn: &StoredConnection, secret: &str) -> Result<String, String> {
    let cols = list_collections(conn, secret)?;
    Ok(format!("{:?} 连接成功（{} 个集合）", conn.engine, cols.len()))
}

fn preview_vec(val: Option<&Value>) -> (Option<usize>, Option<Vec<f64>>) {
    let Some(arr) = val.and_then(Value::as_array) else {
        return (None, None);
    };
    let nums: Vec<f64> = arr.iter().take(12).filter_map(Value::as_f64).collect();
    (Some(arr.len()), Some(nums))
}

pub fn list_collections(
    conn: &StoredConnection,
    secret: &str,
) -> Result<Vec<VectorCollectionDto>, String> {
    let base = resolve_base_url(conn)?;
    let headers = auth_headers(conn, secret);
    match conn.engine {
        DbEngine::Qdrant => {
            let root = http_json("GET", &format!("{base}/collections"), &headers, None)?;
            let names: Vec<String> = root["result"]["collections"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| c["name"].as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let mut out = Vec::with_capacity(names.len());
            for name in names.into_iter().take(100) {
                let Ok(safe_name) = validate_url_segment(&name, "集合名") else { continue };
                let info = http_json("GET", &format!("{base}/collections/{safe_name}"), &headers, None).ok();
                let res = info.as_ref().map(|v| &v["result"]);
                let vecs = res.map(|r| &r["config"]["params"]["vectors"]);
                let dim = vecs
                    .and_then(|v| v["size"].as_u64())
                    .or_else(|| vecs.and_then(Value::as_object).and_then(|m| m.values().next()).and_then(|v| v["size"].as_u64()));
                let dist = vecs
                    .and_then(|v| v["distance"].as_str().map(ToString::to_string))
                    .or_else(|| vecs.and_then(Value::as_object).and_then(|m| m.values().next()).and_then(|v| v["distance"].as_str().map(ToString::to_string)));
                out.push(VectorCollectionDto {
                    name,
                    points_count: res.and_then(|r| r["points_count"].as_u64()),
                    dimension: dim,
                    distance: dist,
                    status: res.and_then(|r| r["status"].as_str().map(ToString::to_string)),
                });
            }
            Ok(out)
        }
        DbEngine::Milvus => {
            let db_name = if conn.database.is_empty() { "default" } else { &conn.database };
            let root = http_json(
                "POST",
                &format!("{base}/v2/vectordb/collections/list"),
                &headers,
                Some(&json!({ "dbName": db_name })),
            )?;
            let names: Vec<String> = root["data"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).map(ToString::to_string).collect())
                .unwrap_or_default();
            let mut out = Vec::with_capacity(names.len());
            for name in names.into_iter().take(100) {
                let desc = http_json(
                    "POST",
                    &format!("{base}/v2/vectordb/collections/describe"),
                    &headers,
                    Some(&json!({ "dbName": db_name, "collectionName": name })),
                ).ok();
                let stats = http_json(
                    "POST",
                    &format!("{base}/v2/vectordb/collections/get_stats"),
                    &headers,
                    Some(&json!({ "dbName": db_name, "collectionName": name })),
                ).ok();
                let dim = desc.as_ref().and_then(|d| {
                    d["data"]["fields"].as_array()?.iter().find_map(|f| {
                        f["params"].as_array()?.iter().find_map(|p| {
                            (p["key"].as_str() == Some("dim")).then(|| p["value"].as_str()?.parse::<u64>().ok())?
                        })
                    })
                });
                let count = stats.as_ref().and_then(|s| s["data"]["rowCount"].as_u64().or_else(|| s["data"]["rowCount"].as_str()?.parse().ok()));
                out.push(VectorCollectionDto {
                    name,
                    points_count: count,
                    dimension: dim,
                    distance: None,
                    status: desc.as_ref().and_then(|d| d["data"]["load"].as_str().map(ToString::to_string)),
                });
            }
            Ok(out)
        }
        DbEngine::Chroma => {
            let tenant = "default_tenant";
            let db = validate_url_segment(
                if conn.database.is_empty() { "default_database" } else { &conn.database },
                "数据库名",
            )?;
            let v2_url = format!("{base}/api/v2/tenants/{tenant}/databases/{db}/collections");
            let list = http_json("GET", &v2_url, &headers, None)
                .or_else(|_| http_json("GET", &format!("{base}/api/v1/collections"), &headers, None))?;
            let arr = list.as_array().cloned().unwrap_or_default();
            Ok(arr
                .into_iter()
                .filter_map(|c| {
                    let name = c["name"].as_str()?.to_string();
                    let id = c["id"].as_str().unwrap_or(&name);
                    let dist = c["metadata"]["hnsw:space"].as_str().map(ToString::to_string);
                    Some(VectorCollectionDto {
                        name: if id == name { name } else { format!("{name} ({id})") },
                        points_count: None,
                        dimension: c["dimension"].as_u64(),
                        distance: dist,
                        status: Some("ready".to_string()),
                    })
                })
                .collect())
        }
        _ => Err("不支持的向量数据库引擎".to_string()),
    }
}

fn extract_chroma_id(collection: &str) -> &str {
    if let Some(idx) = collection.rfind(" (")
        && let Some(inner) = collection[idx + 2..].strip_suffix(')')
    {
        return inner;
    }
    collection
}

pub fn browse_points(
    conn: &StoredConnection,
    secret: &str,
    collection: &str,
    limit: usize,
) -> Result<Vec<VectorPointDto>, String> {
    let base = resolve_base_url(conn)?;
    let headers = auth_headers(conn, secret);
    let lim = limit.clamp(1, 100);
    match conn.engine {
        DbEngine::Qdrant => {
            let safe_col = validate_url_segment(collection, "集合名")?;
            let resp = http_json(
                "POST",
                &format!("{base}/collections/{safe_col}/points/scroll"),
                &headers,
                Some(&json!({ "limit": lim, "with_payload": true, "with_vector": true })),
            )?;
            let pts = resp["result"]["points"].as_array().cloned().unwrap_or_default();
            Ok(pts
                .into_iter()
                .map(|p| {
                    let vec_val = if p["vector"].is_array() {
                        Some(&p["vector"])
                    } else {
                        p["vector"].as_object().and_then(|m| m.values().next())
                    };
                    let (dim, prev) = preview_vec(vec_val);
                    VectorPointDto {
                        id: p["id"].as_str().map(ToString::to_string).unwrap_or_else(|| p["id"].to_string()),
                        score: None,
                        vector_dim: dim,
                        vector_preview: prev,
                        payload: p["payload"].clone(),
                    }
                })
                .collect())
        }
        DbEngine::Milvus => {
            let db_name = if conn.database.is_empty() { "default" } else { &conn.database };
            let resp = http_json(
                "POST",
                &format!("{base}/v2/vectordb/entities/query"),
                &headers,
                Some(&json!({ "dbName": db_name, "collectionName": collection, "filter": "", "limit": lim })),
            )?;
            let rows = resp["data"].as_array().cloned().unwrap_or_default();
            Ok(rows
                .into_iter()
                .enumerate()
                .map(|(i, mut obj)| {
                    let id = obj.get("id").or_else(|| obj.get("pk")).map(|v| v.to_string()).unwrap_or_else(|| i.to_string());
                    let mut dim = None;
                    let mut prev = None;
                    if let Some(map) = obj.as_object_mut() {
                        let vec_keys: Vec<String> = map
                            .iter()
                            .filter(|(_, v)| v.as_array().is_some_and(|a| a.len() >= 8 && a[0].is_f64()))
                            .map(|(k, _)| k.clone())
                            .collect();
                        for vk in vec_keys {
                            if let Some(v) = map.remove(&vk) {
                                let (d, p) = preview_vec(Some(&v));
                                dim = d;
                                prev = p;
                            }
                        }
                    }
                    VectorPointDto { id, score: None, vector_dim: dim, vector_preview: prev, payload: obj }
                })
                .collect())
        }
        DbEngine::Chroma => {
            let cid = validate_url_segment(extract_chroma_id(collection), "集合 ID")?;
            let db = validate_url_segment(
                if conn.database.is_empty() { "default_database" } else { &conn.database },
                "数据库名",
            )?;
            let body = json!({ "limit": lim, "include": ["metadatas", "documents", "embeddings"] });
            let resp = http_json(
                "POST",
                &format!("{base}/api/v2/tenants/default_tenant/databases/{db}/collections/{cid}/get"),
                &headers,
                Some(&body),
            )
            .or_else(|_| http_json("POST", &format!("{base}/api/v1/collections/{cid}/get"), &headers, Some(&body)))?;
            let ids = resp["ids"].as_array().cloned().unwrap_or_default();
            let metas = resp["metadatas"].as_array();
            let docs = resp["documents"].as_array();
            let embeds = resp["embeddings"].as_array();
            Ok(ids
                .into_iter()
                .enumerate()
                .map(|(i, idv)| {
                    let (dim, prev) = preview_vec(embeds.and_then(|e| e.get(i)));
                    let payload = json!({
                        "document": docs.and_then(|d| d.get(i)).cloned().unwrap_or(Value::Null),
                        "metadata": metas.and_then(|m| m.get(i)).cloned().unwrap_or(Value::Null),
                    });
                    VectorPointDto {
                        id: idv.as_str().map(ToString::to_string).unwrap_or_else(|| idv.to_string()),
                        score: None,
                        vector_dim: dim,
                        vector_preview: prev,
                        payload,
                    }
                })
                .collect())
        }
        _ => Err("不支持的向量数据库引擎".to_string()),
    }
}

pub fn search_similar(
    conn: &StoredConnection,
    secret: &str,
    collection: &str,
    vector: &[f64],
    limit: usize,
) -> Result<Vec<VectorPointDto>, String> {
    if vector.is_empty() {
        return Err("查询向量不能为空".to_string());
    }
    let base = resolve_base_url(conn)?;
    let headers = auth_headers(conn, secret);
    let lim = limit.clamp(1, 100);
    match conn.engine {
        DbEngine::Qdrant => {
            let safe_col = validate_url_segment(collection, "集合名")?;
            let resp = http_json(
                "POST",
                &format!("{base}/collections/{safe_col}/points/search"),
                &headers,
                Some(&json!({ "vector": vector, "limit": lim, "with_payload": true })),
            )?;
            let pts = resp["result"].as_array().cloned().unwrap_or_default();
            Ok(pts
                .into_iter()
                .map(|p| VectorPointDto {
                    id: p["id"].as_str().map(ToString::to_string).unwrap_or_else(|| p["id"].to_string()),
                    score: p["score"].as_f64(),
                    vector_dim: Some(vector.len()),
                    vector_preview: None,
                    payload: p["payload"].clone(),
                })
                .collect())
        }
        DbEngine::Milvus => {
            let db_name = if conn.database.is_empty() { "default" } else { &conn.database };
            let resp = http_json(
                "POST",
                &format!("{base}/v2/vectordb/entities/search"),
                &headers,
                Some(&json!({ "dbName": db_name, "collectionName": collection, "data": [vector], "limit": lim })),
            )?;
            let pts = resp["data"].as_array().cloned().unwrap_or_default();
            Ok(pts
                .into_iter()
                .map(|p| VectorPointDto {
                    id: p["id"].as_str().map(ToString::to_string).unwrap_or_else(|| p["id"].to_string()),
                    score: p["distance"].as_f64(),
                    vector_dim: Some(vector.len()),
                    vector_preview: None,
                    payload: p,
                })
                .collect())
        }
        DbEngine::Chroma => {
            let cid = validate_url_segment(extract_chroma_id(collection), "集合 ID")?;
            let db = validate_url_segment(
                if conn.database.is_empty() { "default_database" } else { &conn.database },
                "数据库名",
            )?;
            let body = json!({ "query_embeddings": [vector], "n_results": lim, "include": ["metadatas", "documents", "distances"] });
            let resp = http_json(
                "POST",
                &format!("{base}/api/v2/tenants/default_tenant/databases/{db}/collections/{cid}/query"),
                &headers,
                Some(&body),
            )
            .or_else(|_| http_json("POST", &format!("{base}/api/v1/collections/{cid}/query"), &headers, Some(&body)))?;
            let ids = resp["ids"][0].as_array().cloned().unwrap_or_default();
            let dists = resp["distances"][0].as_array();
            let docs = resp["documents"][0].as_array();
            let metas = resp["metadatas"][0].as_array();
            Ok(ids
                .into_iter()
                .enumerate()
                .map(|(i, idv)| VectorPointDto {
                    id: idv.as_str().map(ToString::to_string).unwrap_or_else(|| idv.to_string()),
                    score: dists.and_then(|d| d.get(i)).and_then(Value::as_f64),
                    vector_dim: Some(vector.len()),
                    vector_preview: None,
                    payload: json!({
                        "document": docs.and_then(|d| d.get(i)).cloned().unwrap_or(Value::Null),
                        "metadata": metas.and_then(|m| m.get(i)).cloned().unwrap_or(Value::Null),
                    }),
                })
                .collect())
        }
        _ => Err("不支持的向量数据库引擎".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_segments_and_curl_config_reject_injection() {
        assert_eq!(validate_url_segment("docs_v1", "集合名").unwrap(), "docs_v1");
        assert!(validate_url_segment("../admin", "集合名").is_err());
        assert!(validate_url_segment("a/b", "集合名").is_err());
        assert!(validate_url_segment("a?x=1", "集合名").is_err());
        assert!(validate_url_segment("a\r\nb", "集合名").is_err());

        let cfg = build_curl_config(
            "POST",
            "https://vec.example.invalid/collections",
            &[("api-key", r#"k\"v"#.to_string())],
            true,
        )
        .unwrap();
        assert!(cfg.contains("proto = \"=http,https\""));
        assert!(cfg.contains("proto-redir = \"=http,https\""));
        assert!(cfg.contains(r#"header = "api-key: k\\\"v""#));
        assert!(build_curl_config("GET", "file:///etc/passwd", &[], false).is_err());
        assert!(build_curl_config("GET", "http://127.0.0.1:6333\r\nheader = x: y", &[], false).is_err());
        assert!(build_curl_config("GET", "http://127.0.0.1:6333", &[("api-key", "a\nb".into())], false).is_err());
    }
}

#![forbid(unsafe_code)]
//! TrailTerm lightweight stdio MCP proxy (`S1-03`).
//! Strictly depends only on `ae-domain` and `serde_json`, never `ae-core` or `storage`.

use ae_domain::app::HealthCheck;
use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_LINE_BYTES: u64 = 1_048_576;

fn run() -> Result<(), DomainError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--health" => {
            let health = HealthCheck {
                ok: true,
                component: "ae-proxy",
                version: env!("CARGO_PKG_VERSION"),
                schema_version: 1,
            };
            println!(
                "{{\"ok\":{},\"component\":\"{}\",\"version\":\"{}\",\"schema_version\":{}}}",
                health.ok, health.component, health.version, health.schema_version
            );
            Ok(())
        }
        [flag] if flag == "--version" => {
            println!("ae-proxy {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        [flag] if flag == "--stdio" => run_stdio_proxy(),
        [] => Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "expected --health, --version, or --stdio",
        )),
        _ => Err(DomainError::new(
            ErrorCode::InvalidArgument,
            format!("unsupported arguments: {}", args.join(" ")),
        )),
    }
}

enum CoreBinding {
    Connected { endpoint: SocketAddr, token: String },
    Standby,
}

fn resolve_core_binding() -> Result<CoreBinding, DomainError> {
    let endpoint_raw = match std::env::var("AE_CORE_ENDPOINT") {
        Ok(v) if !v.trim().is_empty() && !v.trim().starts_with("${") => v,
        _ => return Ok(CoreBinding::Standby),
    };
    let endpoint: SocketAddr = endpoint_raw.trim().parse().map_err(|_| {
        DomainError::new(ErrorCode::InvalidArgument, "invalid AE_CORE_ENDPOINT socket address")
    })?;
    if !endpoint.ip().is_loopback() {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "AE_CORE_ENDPOINT must be a loopback address",
        ));
    }
    let token = std::env::var("AE_SESSION_TOKEN").map_err(|_| {
        DomainError::new(ErrorCode::PermissionDenied, "missing AE_SESSION_TOKEN")
    })?;
    if token.trim().is_empty() || token.trim().starts_with("${") {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "missing AE_SESSION_TOKEN",
        ));
    }
    Ok(CoreBinding::Connected { endpoint, token })
}

fn run_stdio_proxy() -> Result<(), DomainError> {
    let binding = resolve_core_binding()?;
    let audit_log = std::env::var_os("AE_AUDIT_LOG").map(PathBuf::from);

    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut out = stdout.lock();

    loop {
        let mut buf = Vec::new();
        let n = reader
            .by_ref()
            .take(MAX_LINE_BYTES + 1)
            .read_until(b'\n', &mut buf)
            .map_err(|e| DomainError::new(ErrorCode::InternalError, e.to_string()))?;
        if n == 0 {
            break;
        }
        if buf.len() as u64 > MAX_LINE_BYTES {
            write_json_line(
                &mut out,
                &json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32600, "message": "request exceeds 1 MiB limit" }
                }),
            )?;
            continue;
        }
        let line = String::from_utf8_lossy(&buf);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            write_json_line(
                &mut out,
                &json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": "parse error" }
                }),
            )?;
            continue;
        };
        if let Some(resp) = handle_jsonrpc(&binding, audit_log.as_ref(), &req) {
            write_json_line(&mut out, &resp)?;
        }
    }
    Ok(())
}

fn handle_jsonrpc(
    binding: &CoreBinding,
    audit_log: Option<&PathBuf>,
    req: &Value,
) -> Option<Value> {
    // JSON-RPC notification (e.g. notifications/initialized) has no `id` -> no response.
    let id_val = req.get("id").cloned()?;
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let req_id_str = match &id_val {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let t0 = Instant::now();

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "ae-proxy", "version": env!("CARGO_PKG_VERSION") }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => match binding {
            CoreBinding::Standby => Ok(json!({ "tools": [] })),
            CoreBinding::Connected { endpoint, token } => match forward_to_core(
                *endpoint,
                &json!({ "op": "tools_list", "token": token, "request_id": req_id_str }),
            ) {
                Ok(reply) if reply.get("ok").and_then(Value::as_bool) == Some(true) => {
                    Ok(json!({ "tools": reply["tools"] }))
                }
                Ok(reply) => {
                    let err = reply.get("error").cloned().unwrap_or_else(|| core_err("CORE_UNAVAILABLE", "core rejected tools/list", Some(&req_id_str), true));
                    write_audit(audit_log, "tools/list", Some(&req_id_str), None, None, "error", err["code"].as_str(), false, t0);
                    Err(err)
                }
                Err(msg) => {
                    write_audit(audit_log, "tools/list", Some(&req_id_str), None, None, "error", Some("CORE_UNAVAILABLE"), false, t0);
                    Err(core_err("CORE_UNAVAILABLE", &msg, Some(&req_id_str), true))
                }
            },
        },
        "tools/call" => match binding {
            CoreBinding::Standby => Ok(json!({
                "content": [{
                    "type": "text",
                    "text": "TrailTerm semantic graph is only active when launched from a TrailTerm terminal."
                }],
                "isError": true,
            })),
            CoreBinding::Connected { endpoint, token } => {
                let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
                let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                match forward_to_core(
                    *endpoint,
                    &json!({
                        "op": "tool_call",
                        "token": token,
                        "request_id": req_id_str,
                        "tool": tool_name,
                        "arguments": arguments,
                    }),
                ) {
                    Ok(reply) => {
                        let is_ok = reply.get("ok").and_then(Value::as_bool) == Some(true);
                        let body = if is_ok { reply["result"].clone() } else { reply["error"].clone() };
                        let ws = body.get("workspace_id").and_then(Value::as_str);
                        let snap = body.get("snapshot_id").and_then(Value::as_str);
                        let trunc = body.get("truncated").and_then(Value::as_bool).unwrap_or(false);
                        let ecode = if is_ok { None } else { body.get("code").and_then(Value::as_str) };
                        write_audit(audit_log, tool_name, Some(&req_id_str), ws, snap, if is_ok { "ok" } else { "error" }, ecode, trunc, t0);
                        let text = serde_json::to_string(&body).unwrap_or_else(|_| "{}".to_string());
                        Ok(json!({
                            "content": [{ "type": "text", "text": text }],
                            "isError": !is_ok,
                        }))
                    }
                    Err(msg) => {
                        write_audit(audit_log, tool_name, Some(&req_id_str), None, None, "error", Some("CORE_UNAVAILABLE"), false, t0);
                        let body = core_err("CORE_UNAVAILABLE", &msg, Some(&req_id_str), true);
                        let text = serde_json::to_string(&body).unwrap_or_else(|_| "{}".to_string());
                        Ok(json!({
                            "content": [{ "type": "text", "text": text }],
                            "isError": true,
                        }))
                    }
                }
            }
        },
        _ => Err(json!({ "code": -32601, "message": format!("unsupported method '{method}'") })),
    };

    Some(match result {
        Ok(res) => json!({ "jsonrpc": "2.0", "id": id_val, "result": res }),
        Err(err) => json!({ "jsonrpc": "2.0", "id": id_val, "error": err }),
    })
}

fn forward_to_core(endpoint: SocketAddr, payload: &Value) -> Result<Value, String> {
    let mut stream = TcpStream::connect_timeout(&endpoint, Duration::from_secs(3))
        .map_err(|_| "core IPC endpoint unreachable".to_string())?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut bytes = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    stream.write_all(&bytes).and_then(|_| stream.flush()).map_err(|_| "core IPC write failed".to_string())?;
    let mut reader = BufReader::new(stream);
    let mut resp_line = Vec::new();
    let n = reader
        .by_ref()
        .take(MAX_LINE_BYTES + 1)
        .read_until(b'\n', &mut resp_line)
        .map_err(|_| "core IPC disconnected".to_string())?;
    if n == 0 || resp_line.len() as u64 > MAX_LINE_BYTES {
        return Err("core IPC returned empty or oversized reply".to_string());
    }
    serde_json::from_slice(&resp_line).map_err(|_| "invalid core IPC JSON reply".to_string())
}

fn core_err(code: &str, message: &str, request_id: Option<&str>, retryable: bool) -> Value {
    json!({ "code": code, "message": message, "request_id": request_id, "retryable": retryable })
}

#[allow(clippy::too_many_arguments)]
fn write_audit(
    audit_log: Option<&PathBuf>,
    tool: &str,
    request_id: Option<&str>,
    workspace_id: Option<&str>,
    snapshot_id: Option<&str>,
    status: &str,
    error_code: Option<&str>,
    truncated: bool,
    t0: Instant,
) {
    let Some(path) = audit_log else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    let entry = json!({
        "ts": ts,
        "tool": tool,
        "request_id": request_id,
        "workspace_id": workspace_id,
        "snapshot_id": snapshot_id,
        "status": status,
        "error_code": error_code,
        "truncated": truncated,
        "elapsed_ms": u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX),
    });
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{entry}");
        let _ = f.flush();
    }
}

fn write_json_line(out: &mut impl Write, value: &Value) -> Result<(), DomainError> {
    let line = serde_json::to_string(value)
        .map_err(|e| DomainError::new(ErrorCode::InternalError, e.to_string()))?;
    writeln!(out, "{line}").and_then(|_| out.flush()).map_err(|e| {
        DomainError::new(ErrorCode::InternalError, format!("stdout write failed: {e}"))
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{}", err.to_envelope_json());
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CoreBinding, handle_jsonrpc};
    use ae_domain::identity::SCHEME_VERSION;
    use serde_json::json;

    #[test]
    fn proxy_uses_domain_without_core() {
        assert_eq!(SCHEME_VERSION, 2);
    }

    #[test]
    fn standby_mode_answers_handshake_and_empty_tools() {
        let init = handle_jsonrpc(
            &CoreBinding::Standby,
            None,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }),
        )
        .expect("initialize reply");
        assert_eq!(init["result"]["serverInfo"]["name"], "ae-proxy");

        let list = handle_jsonrpc(
            &CoreBinding::Standby,
            None,
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        )
        .expect("tools/list reply");
        assert_eq!(list["result"]["tools"], json!([]));

        let call = handle_jsonrpc(
            &CoreBinding::Standby,
            None,
            &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "ae_graph_overview" } }),
        )
        .expect("tools/call reply");
        assert_eq!(call["result"]["isError"], true);
    }
}

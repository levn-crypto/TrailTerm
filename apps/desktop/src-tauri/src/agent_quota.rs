//! Per-terminal official coding-agent quota resolver (`codex`, `agy`, `claude`).
//! Uses strictly official local data sources (`~/.codex/sessions/*.jsonl`, `agy usage --json`,
//! and optional Claude Code `statusLine` JSON cache) — never scrapes private APIs or touches keys.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const AGY_CACHE_TTL_SECS: u64 = 90;
const AGY_RETRY_BACKOFF_SECS: u64 = 15;
const CODEX_TAIL_BYTES: u64 = 512 * 1024;
const AGY_TIMEOUT_SECS: u64 = 45;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindowDto {
    pub label: String,
    pub remaining_percent: u8,
    pub resets_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentQuotaDto {
    pub agent: String,
    pub primary: Option<QuotaWindowDto>,
    pub secondary: Option<QuotaWindowDto>,
    pub fetched_at: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionAgentQuotaDto {
    pub session_id: String,
    pub agent: Option<String>,
    pub agent_label: Option<String>,
    pub quota: Option<AgentQuotaDto>,
}

struct CachedQuota {
    fetched: Instant,
    value: Option<AgentQuotaDto>,
    last_ok: bool,
}

static AGY_CACHE: OnceLock<Mutex<Option<CachedQuota>>> = OnceLock::new();
static AGY_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn resolve_home_dir() -> Option<PathBuf> {
    crate::agent_registry::user_home()
}

fn classify_process_with_specs(
    name: &str,
    cmdline: &str,
    specs: &[crate::agent_registry::AgentSpec],
) -> Option<String> {
    let n = name.trim().to_ascii_lowercase();
    let is_node = n == "node.exe" || n == "node" || n == "bun.exe" || n == "bun";
    let c = if is_node { cmdline.to_ascii_lowercase() } else { String::new() };
    for spec in specs {
        if spec.binaries.iter().any(|b| {
            let bl = b.to_ascii_lowercase();
            n == bl || n == format!("{bl}.exe")
        }) {
            return Some(spec.id.clone());
        }
        if is_node && spec.node_markers.iter().any(|m| c.contains(&m.to_ascii_lowercase())) {
            return Some(spec.id.clone());
        }
    }
    None
}

fn find_agent_in_tree(
    root_pid: u32,
    children: &HashMap<u32, Vec<(u32, String, String)>>,
    specs: &[crate::agent_registry::AgentSpec],
) -> Option<String> {
    let mut queue = VecDeque::new();
    let mut visited = std::collections::HashSet::new();
    queue.push_back(root_pid);
    visited.insert(root_pid);
    while let Some(pid) = queue.pop_front() {
        let Some(kids) = children.get(&pid) else {
            continue;
        };
        for (cid, name, cmdline) in kids {
            if let Some(agent) = classify_process_with_specs(name, cmdline, specs) {
                return Some(agent);
            }
            if visited.insert(*cid) {
                queue.push_back(*cid);
            }
        }
    }
    None
}

#[cfg(windows)]
fn query_process_children(specs: &[crate::agent_registry::AgentSpec]) -> HashMap<u32, Vec<(u32, String, String)>> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut names: std::collections::BTreeSet<String> = [
        "pwsh.exe",
        "powershell.exe",
        "cmd.exe",
        "node.exe",
        "bun.exe",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    for spec in specs {
        for b in &spec.binaries {
            let clean: String = b
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
                .collect();
            if !clean.is_empty() {
                if clean.to_ascii_lowercase().ends_with(".exe") {
                    names.insert(clean);
                } else {
                    names.insert(format!("{clean}.exe"));
                }
            }
        }
    }
    let filter = names
        .iter()
        .map(|n| format!("Name='{n}'"))
        .collect::<Vec<_>>()
        .join(" OR ");
    let script = format!(
        "Get-CimInstance Win32_Process -Filter \"{filter}\" -Property ProcessId,ParentProcessId,Name,CommandLine | ForEach-Object {{ \"$($_.ProcessId)`t$($_.ParentProcessId)`t$($_.Name)`t$($_.CommandLine)\" }}"
    );
    let shell = if crate::pty_manager::detect_default_shell().1 == "pwsh" {
        "pwsh.exe"
    } else {
        "powershell.exe"
    };
    let Ok(out) = Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return HashMap::new();
    };
    if !out.status.success() {
        return HashMap::new();
    }
    let mut map: HashMap<u32, Vec<(u32, String, String)>> = HashMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut parts = line.splitn(4, '\t');
        let Some(pid) = parts.next().and_then(|s| s.trim().parse::<u32>().ok()) else {
            continue;
        };
        let Some(ppid) = parts.next().and_then(|s| s.trim().parse::<u32>().ok()) else {
            continue;
        };
        let name = parts.next().unwrap_or("").trim().to_string();
        let cmdline = parts.next().unwrap_or("").trim().to_string();
        map.entry(ppid).or_default().push((pid, name, cmdline));
    }
    map
}

#[cfg(not(windows))]
fn query_process_children(_specs: &[crate::agent_registry::AgentSpec]) -> HashMap<u32, Vec<(u32, String, String)>> {
    let Ok(out) = Command::new("ps")
        .args(["-eo", "pid=,ppid=,comm=,args="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return HashMap::new();
    };
    let mut map: HashMap<u32, Vec<(u32, String, String)>> = HashMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let Ok(pid) = parts[0].parse::<u32>() else { continue; };
        let Ok(ppid) = parts[1].parse::<u32>() else { continue; };
        let name = parts[2].to_string();
        let cmdline = parts[3..].join(" ");
        map.entry(ppid).or_default().push((pid, name, cmdline));
    }
    map
}

pub fn detect_agents_for_pids(
    root_pids: &[u32],
    specs: &[crate::agent_registry::AgentSpec],
) -> HashMap<u32, String> {
    if root_pids.is_empty() {
        return HashMap::new();
    }
    let children = query_process_children(specs);
    let mut result = HashMap::new();
    for &pid in root_pids {
        if let Some(agent) = find_agent_in_tree(pid, &children, specs) {
            result.insert(pid, agent);
        }
    }
    result
}

fn parse_iso8601_utc_secs(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u64 = s.get(11..13)?.parse().ok()?;
    let min: u64 = s.get(14..16)?.parse().ok()?;
    let sec: u64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    // Howard Hinnant's days-from-civil algorithm (UTC epoch 1970-01-01)
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    if days < 0 {
        return None;
    }
    Some((days as u64) * 86_400 + hour * 3600 + min * 60 + sec)
}

fn make_window(label: &str, remaining_pct: f64, resets_at: Option<u64>, now_secs: u64) -> QuotaWindowDto {
    if let Some(ts) = resets_at
        && ts <= now_secs
    {
        return QuotaWindowDto {
            label: label.to_string(),
            remaining_percent: 100,
            resets_at: None,
        };
    }
    QuotaWindowDto {
        label: label.to_string(),
        remaining_percent: remaining_pct.clamp(0.0, 100.0).round() as u8,
        resets_at,
    }
}

fn codex_window_label(window_minutes: Option<u64>, fallback: &str) -> String {
    match window_minutes {
        Some(m) if m <= 360 => format!("{}h", (m / 60).max(1)),
        Some(m) if m >= 1440 => format!("{}d", (m / 1440).max(1)),
        Some(m) => format!("{}h", (m / 60).max(1)),
        None => fallback.to_string(),
    }
}

fn parse_codex_rate_limits_value(rl: &Value, now_secs: u64) -> Option<AgentQuotaDto> {
    let parse_bucket = |obj: &Value, fallback: &str| -> Option<QuotaWindowDto> {
        let used = obj.get("used_percent").and_then(Value::as_f64)?;
        let mins = obj.get("window_minutes").and_then(Value::as_u64);
        let resets_at = obj.get("resets_at").and_then(Value::as_u64);
        let label = codex_window_label(mins, fallback);
        Some(make_window(&label, 100.0 - used, resets_at, now_secs))
    };
    let primary = rl.get("primary").and_then(|v| parse_bucket(v, "5h"));
    let secondary = rl.get("secondary").and_then(|v| parse_bucket(v, "7d"));
    if primary.is_none() && secondary.is_none() {
        return None;
    }
    Some(AgentQuotaDto {
        agent: "codex".to_string(),
        primary,
        secondary,
        fetched_at: now_secs,
    })
}

fn collect_jsonl_with_mtime(dir: &Path, depth: u8, out: &mut Vec<(SystemTime, PathBuf)>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return; };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue; };
        if meta.is_dir() {
            collect_jsonl_with_mtime(&path, depth - 1, out);
        } else if meta.is_file() && path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
            out.push((mtime, path));
        }
    }
}

fn read_codex_quota_from_file(path: &Path, now_secs: u64) -> Option<AgentQuotaDto> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(CODEX_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut raw = String::new();
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    raw.push_str(&String::from_utf8_lossy(&buf));
    for line in raw.lines().rev() {
        if !line.contains("\"rate_limits\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue; };
        let rl = v
            .get("payload")
            .and_then(|p| p.get("rate_limits"))
            .or_else(|| v.get("rate_limits"));
        if let Some(rl_obj) = rl
            && let Some(parsed) = parse_codex_rate_limits_value(rl_obj, now_secs)
        {
            return Some(parsed);
        }
    }
    None
}

pub fn read_codex_quota(home: &Path, now_secs: u64) -> Option<AgentQuotaDto> {
    let sessions_dir = home.join(".codex").join("sessions");
    if !sessions_dir.is_dir() {
        return None;
    }
    let mut files = Vec::new();
    collect_jsonl_with_mtime(&sessions_dir, 5, &mut files);
    files.sort_by_key(|b| std::cmp::Reverse(b.0));
    for (_, path) in files.into_iter().take(8) {
        if let Some(quota) = read_codex_quota_from_file(&path, now_secs) {
            return Some(quota);
        }
    }
    None
}

fn parse_agy_usage_json(raw: &str, now_secs: u64) -> Option<AgentQuotaDto> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let groups = v
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .and_then(Value::as_array)?;
    let mut best_pair: Option<(Option<QuotaWindowDto>, Option<QuotaWindowDto>, u8)> = None;
    for group in groups {
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        let mut primary: Option<QuotaWindowDto> = None;
        let mut secondary: Option<QuotaWindowDto> = None;
        for b in buckets {
            let win = b.get("window").and_then(Value::as_str).unwrap_or("");
            let Some(frac) = b.get("remaining_fraction").and_then(Value::as_f64) else {
                continue;
            };
            let resets_at = b
                .get("reset_time")
                .and_then(Value::as_str)
                .and_then(parse_iso8601_utc_secs);
            if win == "5h" {
                primary = Some(make_window("5h", frac * 100.0, resets_at, now_secs));
            } else if win == "weekly" {
                secondary = Some(make_window("7d", frac * 100.0, resets_at, now_secs));
            }
        }
        if primary.is_none() && secondary.is_none() {
            continue;
        }
        let score = primary
            .as_ref()
            .map(|w| w.remaining_percent)
            .or_else(|| secondary.as_ref().map(|w| w.remaining_percent))
            .unwrap_or(100);
        let is_better = match &best_pair {
            None => true,
            Some((_, _, prev_score)) => score < *prev_score,
        };
        if is_better {
            best_pair = Some((primary, secondary, score));
        }
    }
    let (primary, secondary, _) = best_pair?;
    Some(AgentQuotaDto {
        agent: "agy".to_string(),
        primary,
        secondary,
        fetched_at: now_secs,
    })
}

#[cfg(windows)]
fn resolve_agy_binary() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let direct = PathBuf::from(local).join("agy").join("bin").join("agy.exe");
        if direct.is_file() {
            return direct;
        }
    }
    PathBuf::from("agy.exe")
}

fn query_agy_quota_live(now_secs: u64) -> Option<AgentQuotaDto> {
    #[cfg(windows)]
    let exe = resolve_agy_binary();
    #[cfg(unix)]
    let exe = crate::unix_cli::find("agy")?;
    let mut cmd = crate::agent_registry::cli_command(exe);
    cmd.args(["usage", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let stdout_pipe = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = String::new();
        let mut pipe = stdout_pipe;
        let _ = pipe.read_to_string(&mut buf);
        buf
    });
    let deadline = Instant::now() + Duration::from_secs(AGY_TIMEOUT_SECS);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = reader.join().unwrap_or_default();
                if !status.success() {
                    return None;
                }
                return parse_agy_usage_json(&stdout, now_secs);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(_) => return None,
        }
    }
}

fn store_agy_cache(fresh: Option<AgentQuotaDto>) -> Option<AgentQuotaDto> {
    let cache = AGY_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cache.lock() {
        let prev_val = guard.as_ref().and_then(|e| e.value.clone());
        let ok = fresh.is_some();
        let merged = fresh.or(prev_val);
        *guard = Some(CachedQuota {
            fetched: Instant::now(),
            value: merged.clone(),
            last_ok: ok,
        });
        return merged;
    }
    fresh
}

fn read_agy_quota_cached(now_secs: u64, force: bool) -> Option<AgentQuotaDto> {
    let cache = AGY_CACHE.get_or_init(|| Mutex::new(None));
    let (cached_val, needs_refresh) = if let Ok(guard) = cache.lock() {
        match guard.as_ref() {
            Some(entry) => {
                let ttl = if entry.last_ok {
                    AGY_CACHE_TTL_SECS
                } else {
                    AGY_RETRY_BACKOFF_SECS
                };
                (
                    entry.value.clone(),
                    force || entry.fetched.elapsed() >= Duration::from_secs(ttl),
                )
            }
            None => (None, true),
        }
    } else {
        (None, true)
    };

    if !needs_refresh {
        return cached_val;
    }

    if force {
        if AGY_IN_FLIGHT
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let fresh = query_agy_quota_live(now_secs);
            AGY_IN_FLIGHT.store(false, Ordering::Release);
            return store_agy_cache(fresh);
        }
        return cached_val;
    }

    if AGY_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        std::thread::spawn(move || {
            let fresh = query_agy_quota_live(now_unix_secs());
            let _ = store_agy_cache(fresh);
            AGY_IN_FLIGHT.store(false, Ordering::Release);
        });
    }
    cached_val
}

fn parse_claude_statusline_json(raw: &str, now_secs: u64) -> Option<AgentQuotaDto> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let rl = v.get("rate_limits").unwrap_or(&v);
    let parse_win = |key: &str, label: &str| -> Option<QuotaWindowDto> {
        let obj = rl.get(key)?;
        let used = obj.get("used_percentage").and_then(Value::as_f64)?;
        let resets_at = obj.get("resets_at").and_then(Value::as_u64);
        Some(make_window(label, 100.0 - used, resets_at, now_secs))
    };
    let primary = parse_win("five_hour", "5h");
    let secondary = parse_win("seven_day", "7d");
    if primary.is_none() && secondary.is_none() {
        return None;
    }
    Some(AgentQuotaDto {
        agent: "claude".to_string(),
        primary,
        secondary,
        fetched_at: now_secs,
    })
}

fn parse_custom_quota_json(agent: &str, raw: &str, now_secs: u64) -> Option<AgentQuotaDto> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let parse_win = |obj: &Value, default_label: &str| -> Option<QuotaWindowDto> {
        let pct = obj.get("remainingPercent").and_then(Value::as_f64)?;
        let label = obj.get("label").and_then(Value::as_str).unwrap_or(default_label);
        let resets_at = obj
            .get("resetsAt")
            .and_then(|r| r.as_u64().or_else(|| r.as_str().and_then(parse_iso8601_utc_secs)));
        Some(make_window(label, pct, resets_at, now_secs))
    };
    let (primary, secondary) = if v.get("remainingPercent").is_some() {
        (parse_win(&v, "5h"), None)
    } else {
        (
            v.get("primary").and_then(|p| parse_win(p, "5h")),
            v.get("secondary").and_then(|s| parse_win(s, "7d")),
        )
    };
    if primary.is_none() && secondary.is_none() {
        return None;
    }
    Some(AgentQuotaDto {
        agent: agent.to_string(),
        primary,
        secondary,
        fetched_at: now_secs,
    })
}

fn run_custom_quota_command(agent: &str, args: &[String], now_secs: u64) -> Option<AgentQuotaDto> {
    let bin = args.first()?;
    let mut cmd = crate::agent_registry::cli_command(bin);
    cmd.args(&args[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + Duration::from_secs(AGY_TIMEOUT_SECS);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut stdout = String::new();
                if let Some(mut out) = child.stdout.take() {
                    let _ = out.read_to_string(&mut stdout);
                }
                return parse_custom_quota_json(agent, &stdout, now_secs);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(_) => return None,
        }
    }
}

pub fn fetch_quota_for_agent(
    agent: &str,
    spec: Option<&crate::agent_registry::AgentSpec>,
    force: bool,
) -> Option<AgentQuotaDto> {
    let now_secs = now_unix_secs();
    if let Some(cmd) = spec.and_then(|s| s.quota_command.as_deref())
        && !cmd.is_empty()
    {
        return run_custom_quota_command(agent, cmd, now_secs);
    }
    match agent {
        "codex" => resolve_home_dir().and_then(|h| read_codex_quota(&h, now_secs)),
        "agy" => read_agy_quota_cached(now_secs, force),
        "claude" => {
            let base = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .or_else(|| resolve_home_dir().map(|h| h.join(".local/share")))?;
            let cache_path = base.join("agent-editor").join("claude-rate-limits.json");
            let raw = fs::read_to_string(cache_path).ok()?;
            parse_claude_statusline_json(&raw, now_secs)
        }
        _ => None,
    }
}

#[tauri::command]
pub async fn get_pty_agent_quota_cmd(
    state: tauri::State<'_, crate::commands::HostState>,
    session_id: String,
    hint_agent: Option<String>,
    force: Option<bool>,
) -> Result<SessionAgentQuotaDto, String> {
    let pid = state.pty.session_pid(&session_id);
    let force_refresh = force.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        let specs = crate::agent_registry::load_agents();
        let detected = match pid {
            Some(p) => detect_agents_for_pids(&[p], &specs).remove(&p),
            None => hint_agent.filter(|a| specs.iter().any(|s| s.id == *a)),
        };
        let matched_spec = detected
            .as_deref()
            .and_then(|id| specs.iter().find(|s| s.id == id));
        let agent_label = matched_spec.map(|s| s.display_short().to_string());
        let quota = detected
            .as_deref()
            .and_then(|agent| fetch_quota_for_agent(agent, matched_spec, force_refresh));
        SessionAgentQuotaDto {
            session_id,
            agent: detected,
            agent_label,
            quota,
        }
    })
    .await
    .map_err(|e| format!("quota task failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::{
        classify_process_with_specs, parse_agy_usage_json, parse_claude_statusline_json,
        parse_codex_rate_limits_value, parse_custom_quota_json, parse_iso8601_utc_secs,
    };
    use crate::agent_registry::builtin_agents;
    use serde_json::json;

    #[test]
    fn parses_codex_official_rate_limits_and_expiry() {
        let rl = json!({
            "primary": { "used_percent": 6.0, "window_minutes": 300, "resets_at": 1_797_338_934u64 },
            "secondary": { "used_percent": 37.0, "window_minutes": 10080, "resets_at": 1_797_721_209u64 }
        });
        let q = parse_codex_rate_limits_value(&rl, 1_797_320_000).expect("codex quota");
        assert_eq!(q.agent, "codex");
        assert_eq!(q.primary.as_ref().unwrap().remaining_percent, 94);
        assert_eq!(q.primary.as_ref().unwrap().label, "5h");
        assert_eq!(q.secondary.as_ref().unwrap().remaining_percent, 63);
        assert_eq!(q.secondary.as_ref().unwrap().label, "7d");

        // After primary reset timestamp passes, primary resets to 100%
        let expired = parse_codex_rate_limits_value(&rl, 1_797_339_000).expect("expired reset");
        assert_eq!(expired.primary.as_ref().unwrap().remaining_percent, 100);
        assert_eq!(expired.primary.as_ref().unwrap().resets_at, None);
    }

    #[test]
    fn parses_agy_official_usage_json_and_iso8601() {
        assert_eq!(parse_iso8601_utc_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso8601_utc_secs("2026-12-15T11:53:30Z"), Some(1_797_335_610));

        let raw = r#"{
          "status":"SUCCESS",
          "command":{"name":"usage","data":{"groups":[
            {"name":"Gemini Models","buckets":[
              {"window":"weekly","remaining_fraction":0.6494,"reset_time":"2026-12-21T07:31:28Z"},
              {"window":"5h","remaining_fraction":0.7234,"reset_time":"2026-12-15T11:53:30Z"}
            ]},
            {"name":"Claude and GPT models","buckets":[
              {"window":"weekly","remaining_fraction":1},
              {"window":"5h","remaining_fraction":1}
            ]}
          ]}}
        }"#;
        let q = parse_agy_usage_json(raw, 1_797_320_000).expect("agy quota");
        assert_eq!(q.agent, "agy");
        assert_eq!(q.primary.as_ref().unwrap().remaining_percent, 72);
        assert_eq!(q.primary.as_ref().unwrap().resets_at, Some(1_797_335_610));
        assert_eq!(q.secondary.as_ref().unwrap().remaining_percent, 65);
    }

    #[test]
    fn parses_claude_statusline_and_classifies_processes() {
        let specs = builtin_agents();
        let raw = r#"{"rate_limits":{"five_hour":{"used_percentage":23.5,"resets_at":1800000000},"seven_day":{"used_percentage":41.2,"resets_at":1800500000}}}"#;
        let q = parse_claude_statusline_json(raw, 1_799_990_000).expect("claude quota");
        assert_eq!(q.primary.as_ref().unwrap().remaining_percent, 77);
        assert_eq!(q.secondary.as_ref().unwrap().remaining_percent, 59);
        assert_eq!(classify_process_with_specs("codex.exe", "", &specs).as_deref(), Some("codex"));
        assert_eq!(classify_process_with_specs("agy.exe", "", &specs).as_deref(), Some("agy"));
        assert_eq!(classify_process_with_specs("claude.exe", "", &specs).as_deref(), Some("claude"));
        assert_eq!(classify_process_with_specs("opencode.exe", "", &specs).as_deref(), Some("opencode"));
        assert_eq!(classify_process_with_specs("pi.exe", "", &specs).as_deref(), Some("pi"));
        assert_eq!(
            classify_process_with_specs("node.exe", r"node C:\npm\node_modules\@mariozechner\pi-coding-agent\dist\cli.js", &specs).as_deref(),
            Some("pi")
        );
        let custom = parse_custom_quota_json(
            "opencode",
            r#"{"label":"5h","remainingPercent":82,"resetsAt":1800000000}"#,
            1_799_990_000,
        )
        .expect("custom quota");
        assert_eq!(custom.primary.as_ref().unwrap().remaining_percent, 82);
    }
}

//! Security-first local plugin host for TrailTerm (`~/.trailterm/plugins/`).
//! - Plugins run as isolated loopback sidecar processes (`127.0.0.1:<ephemeral_port>`)
//! - Strict `env_clear()` allowlist: never leaks `AE_SESSION_TOKEN` or `AE_CORE_ENDPOINT`
//! - Mandatory SHA-256 verification for online registry installs & Zip-Slip defense on extract
//! - Explicit per-plugin permissions + clean process-tree teardown on pane close or app exit

use crate::commands::HostState;
use crate::session::terminate_process_tree;
use ae_domain::sha256::{hex_lower, sha256_bytes};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_REGISTRY_URL: &str =
    "https://github.com/levn-crypto/TrailTerm/releases/download/plugins-v0.1.0/plugins-registry.json";
const MAX_ZIP_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ZIP_FILES: usize = 256;
const HANDSHAKE_TIMEOUT_SECS: u64 = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEntryMap {
    #[serde(default)]
    pub windows: Option<String>,
    #[serde(default)]
    pub macos: Option<String>,
    #[serde(default)]
    pub linux: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub entry: PluginEntryMap,
    #[serde(default)]
    pub entry_args: Vec<String>,
    #[serde(default = "default_mount")]
    pub mount: String,
    #[serde(default)]
    pub menu_label: BTreeMap<String, String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default = "default_workspace_access")]
    pub workspace_access: String,
}

fn default_mount() -> String {
    "terminal_context_menu".to_string()
}

fn default_workspace_access() -> String {
    "none".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PluginRecordState {
    #[serde(default)]
    enabled: bool,
    #[serde(default = "default_source")]
    source: String,
    #[serde(default)]
    trusted: bool,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    installed_at: u64,
}

fn default_source() -> String {
    "local".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PluginsStateStore {
    #[serde(default)]
    registry_url: Option<String>,
    #[serde(default)]
    plugins: BTreeMap<String, PluginRecordState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryPackageAsset {
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub mirror_urls: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryConfigDto {
    pub url: String,
    pub default_url: String,
    pub is_custom: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryPluginEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default = "default_workspace_access")]
    pub workspace_access: String,
    // A registry cannot certify its own packages. Keep the response field for older clients.
    #[serde(skip_deserializing)]
    pub official: bool,
    pub packages: BTreeMap<String, RegistryPackageAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryDocument {
    pub version: u32,
    #[serde(default)]
    pub plugins: Vec<RegistryPluginEntry>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPluginDto {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub mount: String,
    pub menu_label: BTreeMap<String, String>,
    pub permissions: Vec<String>,
    pub workspace_access: String,
    pub enabled: bool,
    pub source: String,
    pub trusted: bool,
    pub sha256: Option<String>,
    pub install_dir: String,
    pub running_instances: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchedPluginPaneDto {
    pub instance_id: String,
    pub plugin_id: String,
    pub name: String,
    pub url: String,
    pub origin: String,
    pub bridge_token: String,
    pub permissions: Vec<String>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn current_platform_key() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

fn trailterm_home_dir() -> Result<PathBuf, String> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or_else(|| "无法定位用户主目录".to_string())?;
    Ok(home.join(".trailterm"))
}

pub fn plugins_root_dir() -> Result<PathBuf, String> {
    let dir = trailterm_home_dir()?.join("plugins");
    fs::create_dir_all(&dir).map_err(|e| format!("创建插件目录失败: {e}"))?;
    Ok(dir)
}

fn plugin_data_dir(plugin_id: &str) -> Result<PathBuf, String> {
    validate_plugin_id(plugin_id)?;
    let dir = trailterm_home_dir()?.join("plugin-data").join(plugin_id);
    fs::create_dir_all(&dir).map_err(|e| format!("创建插件数据目录失败: {e}"))?;
    Ok(dir)
}

fn plugins_state_path() -> Result<PathBuf, String> {
    let dir = trailterm_home_dir()?;
    fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败: {e}"))?;
    Ok(dir.join("plugins-state.json"))
}

fn load_plugins_state() -> PluginsStateStore {
    let Ok(path) = plugins_state_path() else {
        return PluginsStateStore::default();
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return PluginsStateStore::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_plugins_state(store: &PluginsStateStore) -> Result<(), String> {
    let path = plugins_state_path()?;
    let body = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, body).map_err(|e| format!("写入插件状态失败: {e}"))?;
    fs::rename(&tmp, &path).or_else(|_| {
        fs::write(&path, fs::read(&tmp).unwrap_or_default())
            .map_err(|e| format!("保存插件状态失败: {e}"))
    })?;
    let _ = fs::remove_file(&tmp);
    Ok(())
}

fn generate_random_token() -> Result<String, String> {
    let mut mgr = ae_core::semantic::SessionManager::new();
    let (_, tok) = mgr
        .create_session("plugin-auth")
        .map_err(|e| format!("生成插件令牌失败: {e}"))?;
    Ok(tok.replace("aetok_", "ptok_"))
}

pub fn validate_plugin_id(id: &str) -> Result<(), String> {
    if id.len() < 2 || id.len() > 48 {
        return Err(format!("插件 ID 长度无效: {id}"));
    }
    let bytes = id.as_bytes();
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return Err(format!("插件 ID 必须以小写字母或数字开头: {id}"));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    {
        return Err(format!("插件 ID 仅允许小写字母、数字和连字符: {id}"));
    }
    Ok(())
}

pub fn validate_manifest(m: &PluginManifest) -> Result<(), String> {
    validate_plugin_id(&m.id)?;
    if m.name.trim().is_empty() || m.name.len() > 80 {
        return Err("插件名称无效".to_string());
    }
    if m.version.trim().is_empty() || m.version.len() > 32 {
        return Err("插件版本号无效".to_string());
    }
    if !matches!(m.mount.as_str(), "terminal_context_menu" | "manual") {
        return Err(format!("不支持的挂载点: {}", m.mount));
    }
    if !matches!(m.workspace_access.as_str(), "none" | "readonly") {
        return Err(format!("不支持的工作区权限级别: {}", m.workspace_access));
    }
    for perm in &m.permissions {
        if !matches!(
            perm.as_str(),
            "network" | "terminal.inject" | "workspace.readonly"
        ) {
            return Err(format!("未知的插件权限声明: {perm}"));
        }
    }
    Ok(())
}

pub fn validate_zip_entry_path(raw: &str) -> Result<(), String> {
    let normalized = raw.replace('\\', "/");
    if normalized.is_empty()
        || normalized.contains('\0')
        || normalized.starts_with('/')
        || normalized.contains(':')
    {
        return Err(format!("压缩包包含非法路径: {raw}"));
    }
    for part in normalized.split('/') {
        if part == ".." {
            return Err(format!("压缩包检测到路径穿越 (Zip-Slip): {raw}"));
        }
    }
    Ok(())
}

fn resolve_confined_path(install_dir: &Path, rel: &str) -> Result<PathBuf, String> {
    validate_zip_entry_path(rel)?;
    let root = install_dir
        .canonicalize()
        .map_err(|e| format!("解析插件目录失败: {e}"))?;
    let candidate = root.join(rel);
    let meta = fs::symlink_metadata(&candidate)
        .map_err(|e| format!("找不到插件入口文件 {rel}: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err(format!("禁止通过符号链接加载插件入口: {rel}"));
    }
    let resolved = candidate
        .canonicalize()
        .map_err(|e| format!("规范化入口路径失败: {e}"))?;
    if !resolved.starts_with(&root) {
        return Err(format!("插件入口越出安装目录: {rel}"));
    }
    Ok(resolved)
}

fn resolve_launch_command(
    install_dir: &Path,
    manifest: &PluginManifest,
) -> Result<(PathBuf, Vec<String>), String> {
    let raw_entry = match current_platform_key() {
        "windows" => manifest.entry.windows.as_deref(),
        "macos" => manifest.entry.macos.as_deref(),
        _ => manifest.entry.linux.as_deref(),
    }
    .ok_or_else(|| format!("插件 {} 不支持当前操作系统", manifest.id))?
    .trim();
    let allowed_runtimes = ["node", "node.exe", "bun", "bun.exe", "python", "python.exe"];
    if allowed_runtimes.contains(&raw_entry) {
        if manifest.entry_args.is_empty() {
            return Err("脚本型插件必须在 entryArgs 中指定入口脚本".to_string());
        }
        let script = resolve_confined_path(install_dir, &manifest.entry_args[0])?;
        let mut args = vec![script.to_string_lossy().into_owned()];
        for extra in manifest.entry_args.iter().skip(1) {
            if extra.contains('\0') {
                return Err("插件参数包含非法空字节".to_string());
            }
            args.push(extra.clone());
        }
        return Ok((PathBuf::from(raw_entry), args));
    }
    let exe = resolve_confined_path(install_dir, raw_entry)?;
    Ok((exe, manifest.entry_args.clone()))
}

fn configure_hidden_command(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = cmd;
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&sha256_bytes(bytes))
}

pub fn verify_sha256_exact(bytes: &[u8], expected_hex: &str) -> Result<String, String> {
    let actual = sha256_hex(bytes);
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("无效的 SHA-256 校验值格式".to_string());
    }
    if actual != expected {
        return Err(format!(
            "SHA-256 校验不匹配：期望 {}，实际 {}",
            &expected[..12],
            &actual[..12]
        ));
    }
    Ok(actual)
}

#[cfg(target_os = "windows")]
fn system_powershell() -> Result<PathBuf, String> {
    let root = std::env::var_os("SystemRoot").ok_or_else(|| "SystemRoot missing".to_string())?;
    Ok(PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
}

fn validate_https_download_url(url: &str) -> Result<&str, String> {
    let trimmed = url.trim();
    if trimmed.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0') || b.is_ascii_whitespace()) {
        return Err("下载地址包含非法空白或控制字符".to_string());
    }
    if !trimmed.starts_with("https://") {
        return Err("安全策略仅允许从 HTTPS 源下载插件或清单".to_string());
    }
    Ok(trimmed)
}

fn fetch_https_bytes(url: &str) -> Result<Vec<u8>, String> {
    let trimmed = validate_https_download_url(url)?;
    let curl = if cfg!(target_os = "windows") { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl);
    configure_hidden_command(&mut cmd);
    cmd.args([
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-time",
        "30",
        "--max-filesize",
        &MAX_ZIP_BYTES.to_string(),
        "--",
        trimmed,
    ]);
    let out = cmd
        .output()
        .map_err(|e| format!("调用网络下载工具失败: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("下载失败: {stderr}"));
    }
    if out.stdout.len() as u64 > MAX_ZIP_BYTES {
        return Err("下载文件超过 64 MiB 安全上限".to_string());
    }
    Ok(out.stdout)
}

fn inspect_and_extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let meta = fs::metadata(zip_path).map_err(|e| format!("读取压缩包失败: {e}"))?;
    if meta.len() > MAX_ZIP_BYTES {
        return Err("插件压缩包超过 64 MiB 安全上限".to_string());
    }
    fs::create_dir_all(dest_dir).map_err(|e| format!("创建解压目录失败: {e}"))?;
    #[cfg(target_os = "windows")]
    {
        let script = r#"
Add-Type -AssemblyName System.IO.Compression.FileSystem
$z = [System.IO.Compression.ZipFile]::OpenRead($env:TT_ZIP_SRC)
try {
  $count = 0; $total = 0L
  foreach ($e in $z.Entries) {
    $count++
    if ($count -gt 256) { throw "ZIP_TOO_MANY_FILES" }
    $total += $e.Length
    if ($total -gt 67108864) { throw "ZIP_TOO_LARGE" }
    Write-Output $e.FullName
  }
} finally { $z.Dispose() }
"#;
        let mut inspect = Command::new(system_powershell()?);
        configure_hidden_command(&mut inspect);
        inspect
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("TT_ZIP_SRC", zip_path);
        let out = inspect.output().map_err(|e| format!("校验压缩包失败: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("压缩包安全检查未通过: {err}"));
        }
        let entries: Vec<&str> = std::str::from_utf8(&out.stdout)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect();
        if entries.len() > MAX_ZIP_FILES {
            return Err("压缩包文件数量超过 256 安全上限".to_string());
        }
        for name in entries {
            validate_zip_entry_path(name)?;
        }
        let extract_script = r#"
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::ExtractToDirectory($env:TT_ZIP_SRC, $env:TT_ZIP_DST)
"#;
        let mut extract = Command::new(system_powershell()?);
        configure_hidden_command(&mut extract);
        extract
            .args(["-NoProfile", "-NonInteractive", "-Command", extract_script])
            .env("TT_ZIP_SRC", zip_path)
            .env("TT_ZIP_DST", dest_dir);
        let ex_out = extract.output().map_err(|e| format!("解压插件失败: {e}"))?;
        if !ex_out.status.success() {
            let err = String::from_utf8_lossy(&ex_out.stderr).trim().to_string();
            return Err(format!("解压插件包失败: {err}"));
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let out = Command::new("unzip")
            .args(["-Z1", &zip_path.to_string_lossy()])
            .output()
            .map_err(|e| format!("检查压缩包失败: {e}"))?;
        if !out.status.success() {
            return Err("无法解析压缩包目录结构".to_string());
        }
        let entries: Vec<&str> = std::str::from_utf8(&out.stdout)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect();
        if entries.len() > MAX_ZIP_FILES {
            return Err("压缩包文件数量超过安全上限".to_string());
        }
        for name in entries {
            validate_zip_entry_path(name)?;
        }
        let ex = Command::new("unzip")
            .args(["-qq", "-o", &zip_path.to_string_lossy(), "-d", &dest_dir.to_string_lossy()])
            .output()
            .map_err(|e| format!("解压失败: {e}"))?;
        if !ex.status.success() {
            return Err("解压插件包失败".to_string());
        }
        Ok(())
    }
}

fn read_manifest(plugin_dir: &Path) -> Result<PluginManifest, String> {
    let raw = fs::read_to_string(plugin_dir.join("plugin.json"))
        .map_err(|e| format!("读取 plugin.json 失败: {e}"))?;
    let manifest: PluginManifest =
        serde_json::from_str(&raw).map_err(|e| format!("解析 plugin.json 失败: {e}"))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

fn find_extracted_manifest_root(dir: &Path) -> Result<PathBuf, String> {
    if dir.join("plugin.json").is_file() {
        return Ok(dir.to_path_buf());
    }
    let mut subdirs = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let meta = fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err("安全策略禁止插件包内包含符号链接".to_string());
        }
        if meta.is_dir() {
            subdirs.push(entry.path());
        }
    }
    if subdirs.len() == 1 && subdirs[0].join("plugin.json").is_file() {
        return Ok(subdirs.remove(0));
    }
    Err("插件压缩包根目录缺少有效的 plugin.json".to_string())
}

fn copy_dir_no_symlinks(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("创建目标目录失败: {e}"))?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err("插件包包含非法符号链接".to_string());
        }
        let target = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_dir_no_symlinks(&path, &target)?;
        } else if meta.is_file() {
            fs::copy(&path, &target).map_err(|e| format!("复制插件文件失败: {e}"))?;
        }
    }
    Ok(())
}

fn verify_manifest_id_match(manifest_id: &str, expected_id: Option<&str>) -> Result<(), String> {
    if let Some(expected) = expected_id
        && manifest_id != expected
    {
        return Err(format!(
            "插件包 manifest ID ({manifest_id}) 与预期 ID ({expected}) 不一致，已拒绝安装"
        ));
    }
    Ok(())
}

fn install_from_zip_path(
    zip_path: &Path,
    source: &str,
    trusted: bool,
    expected_sha256: Option<&str>,
    expected_plugin_id: Option<&str>,
    mgr: &PluginRuntimeManager,
) -> Result<InstalledPluginDto, String> {
    let zip_bytes = fs::read(zip_path).map_err(|e| format!("无法读取插件包: {e}"))?;
    if zip_bytes.len() as u64 > MAX_ZIP_BYTES {
        return Err("插件包超过 64 MiB 安全上限".to_string());
    }
    let actual_sha = match expected_sha256 {
        Some(expected) => verify_sha256_exact(&zip_bytes, expected)?,
        None => sha256_hex(&zip_bytes),
    };
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let stage_dir = std::env::temp_dir().join(format!("trailterm-plugin-stage-{nonce}"));
    let res = (|| -> Result<PluginManifest, String> {
        inspect_and_extract_zip(zip_path, &stage_dir)?;
        let pkg_root = find_extracted_manifest_root(&stage_dir)?;
        let manifest = read_manifest(&pkg_root)?;
        verify_manifest_id_match(&manifest.id, expected_plugin_id)?;
        let _ = resolve_launch_command(&pkg_root, &manifest)?;
        mgr.stop_plugin(&manifest.id);
        let install_dir = plugins_root_dir()?.join(&manifest.id);
        if install_dir.exists() {
            fs::remove_dir_all(&install_dir)
                .map_err(|e| format!("清理旧版本插件失败: {e}"))?;
        }
        copy_dir_no_symlinks(&pkg_root, &install_dir)?;
        Ok(manifest)
    })();
    let _ = fs::remove_dir_all(&stage_dir);
    let manifest = res?;
    let mut store = load_plugins_state();
    store.plugins.insert(
        manifest.id.clone(),
        PluginRecordState {
            enabled: true,
            source: source.to_string(),
            trusted,
            sha256: Some(actual_sha),
            installed_at: now_secs(),
        },
    );
    save_plugins_state(&store)?;
    build_installed_dto(&manifest, &store, mgr)
}

struct RunningPluginInstance {
    plugin_id: String,
    child: Child,
    pid: u32,
}

pub struct PluginRuntimeManager {
    instances: Mutex<HashMap<String, RunningPluginInstance>>,
    seq: AtomicU64,
}

impl Default for PluginRuntimeManager {
    fn default() -> Self {
        Self::new()
    }
}

pub fn build_sanitized_env(
    manifest: &PluginManifest,
    plugin_token: &str,
    bridge_token: &str,
    theme: &str,
    locale: &str,
    data_dir: &Path,
    workspace_root: Option<&Path>,
) -> Vec<(String, String)> {
    let mut env = Vec::new();
    let passthrough = [
        "PATH",
        "Path",
        "SYSTEMROOT",
        "SystemRoot",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "TEMP",
        "TMP",
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "LANG",
    ];
    for key in passthrough {
        if let Ok(val) = std::env::var(key) {
            env.push((key.to_string(), val));
        }
    }
    #[cfg(target_os = "linux")]
    if matches!(
        manifest.id.as_str(),
        "trailterm-db" | "trailterm-ssh" | "trailterm-jumpserver"
    ) {
        // Only official plugins need desktop session keyring/clipboard/dialog env vars.
        for key in [
            "DBUS_SESSION_BUS_ADDRESS",
            "XDG_RUNTIME_DIR",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XAUTHORITY",
        ] {
            if let Ok(value) = std::env::var(key) {
                env.push((key.into(), value));
            }
        }
    }
    env.push(("TRAILTERM_PLUGIN_ID".into(), manifest.id.clone()));
    env.push(("TRAILTERM_PLUGIN_TOKEN".into(), plugin_token.to_string()));
    env.push(("TRAILTERM_BRIDGE_TOKEN".into(), bridge_token.to_string()));
    env.push(("TRAILTERM_THEME".into(), theme.to_string()));
    env.push(("TRAILTERM_LOCALE".into(), locale.to_string()));
    env.push((
        "TRAILTERM_DATA_DIR".into(),
        data_dir.to_string_lossy().into_owned(),
    ));
    if manifest.workspace_access == "readonly"
        && let Some(ws) = workspace_root
    {
        env.push(("TRAILTERM_WORKSPACE".into(), ws.to_string_lossy().into_owned()));
    }
    env
}

impl PluginRuntimeManager {
    pub fn new() -> Self {
        Self {
            instances: Mutex::new(HashMap::new()),
            seq: AtomicU64::new(1),
        }
    }

    pub fn running_count_for(&self, plugin_id: &str) -> usize {
        self.instances
            .lock()
            .map(|map| map.values().filter(|i| i.plugin_id == plugin_id).count())
            .unwrap_or(0)
    }

    pub fn close_instance(&self, instance_id: &str) {
        if let Ok(mut map) = self.instances.lock()
            && let Some(mut inst) = map.remove(instance_id)
        {
            terminate_process_tree(inst.pid);
            let _ = inst.child.kill();
            let _ = inst.child.wait();
        }
    }

    pub fn stop_plugin(&self, plugin_id: &str) {
        let to_stop: Vec<String> = self
            .instances
            .lock()
            .map(|map| {
                map.iter()
                    .filter(|(_, v)| v.plugin_id == plugin_id)
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default();
        for id in to_stop {
            self.close_instance(&id);
        }
    }

    pub fn stop_all(&self) {
        let drained: Vec<RunningPluginInstance> = self
            .instances
            .lock()
            .map(|mut map| map.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        for mut inst in drained {
            terminate_process_tree(inst.pid);
            let _ = inst.child.kill();
            let _ = inst.child.wait();
        }
    }
}

impl PluginRuntimeManager {
    pub fn launch_instance(
        &self,
        plugin_id: &str,
        theme: &str,
        locale: &str,
        workspace_root: Option<&Path>,
    ) -> Result<LaunchedPluginPaneDto, String> {
        validate_plugin_id(plugin_id)?;
        let store = load_plugins_state();
        let rec = store.plugins.get(plugin_id);
        if let Some(r) = rec
            && !r.enabled
        {
            return Err("该插件当前已停用，请先在插件管理中启用".to_string());
        }
        let install_dir = plugins_root_dir()?.join(plugin_id);
        let manifest = read_manifest(&install_dir)?;
        let (program, args) = resolve_launch_command(&install_dir, &manifest)?;
        let plugin_token = generate_random_token()?;
        let bridge_token = generate_random_token()?;
        let data_dir = plugin_data_dir(plugin_id)?;
        let env_pairs = build_sanitized_env(
            &manifest,
            &plugin_token,
            &bridge_token,
            theme,
            locale,
            &data_dir,
            workspace_root,
        );
        let mut cmd = Command::new(&program);
        configure_hidden_command(&mut cmd);
        cmd.args(&args)
            .current_dir(&install_dir)
            .env_clear()
            .envs(env_pairs)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动插件进程失败 ({}): {e}", manifest.name))?;
        let pid = child.id();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "无法读取插件启动握手输出".to_string())?;
        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    let _ = tx.send(Err("插件进程在就绪前意外退出".to_string()));
                }
                Ok(_) => {
                    let _ = tx.send(Ok(line));
                    // Keep draining stdout so the plugin never blocks on a full pipe.
                    let mut sink = String::new();
                    while reader.read_line(&mut sink).unwrap_or(0) > 0 {
                        sink.clear();
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(format!("读取插件握手失败: {e}")));
                }
            }
        });
        let first_line = match rx.recv_timeout(Duration::from_secs(HANDSHAKE_TIMEOUT_SECS)) {
            Ok(Ok(line)) => line,
            Ok(Err(err)) => {
                terminate_process_tree(pid);
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
            Err(_) => {
                terminate_process_tree(pid);
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("插件 {} 启动超时 ({}s)", manifest.name, HANDSHAKE_TIMEOUT_SECS));
            }
        };
        let handshake: Value = serde_json::from_str(first_line.trim()).map_err(|e| {
            terminate_process_tree(pid);
            let _ = child.kill();
            let _ = child.wait();
            format!("插件握手协议格式无效: {e}")
        })?;
        let ready = handshake.get("ready").and_then(Value::as_bool).unwrap_or(false);
        let protocol = handshake.get("protocol").and_then(Value::as_u64).unwrap_or(0);
        let port = handshake
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|p| u16::try_from(p).ok())
            .unwrap_or(0);
        if !ready || protocol != 1 || port < 1024 {
            terminate_process_tree(pid);
            let _ = child.kill();
            let _ = child.wait();
            return Err("插件握手校验失败：仅允许 protocol=1 且本地高位端口 (>=1024)".to_string());
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let instance_id = format!("{}-{seq}", manifest.id);
        if let Ok(mut map) = self.instances.lock() {
            map.insert(
                instance_id.clone(),
                RunningPluginInstance {
                    plugin_id: manifest.id.clone(),
                    child,
                    pid,
                },
            );
        }
        let origin = format!("http://127.0.0.1:{port}");
        let url = format!(
            "{origin}/?token={plugin_token}#bridge={bridge_token}&theme={theme}&locale={locale}"
        );
        Ok(LaunchedPluginPaneDto {
            instance_id,
            plugin_id: manifest.id,
            name: manifest.name,
            url,
            origin,
            bridge_token,
            permissions: manifest.permissions,
        })
    }
}

fn build_installed_dto(
    manifest: &PluginManifest,
    store: &PluginsStateStore,
    mgr: &PluginRuntimeManager,
) -> Result<InstalledPluginDto, String> {
    let rec = store.plugins.get(&manifest.id);
    let install_dir = plugins_root_dir()?.join(&manifest.id);
    Ok(InstalledPluginDto {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        description: manifest.description.clone(),
        mount: manifest.mount.clone(),
        menu_label: manifest.menu_label.clone(),
        permissions: manifest.permissions.clone(),
        workspace_access: manifest.workspace_access.clone(),
        enabled: rec.map(|r| r.enabled).unwrap_or(true),
        // Older installations may have inherited these labels from a custom registry.
        source: match rec.map(|r| r.source.as_str()) {
            Some("official" | "registry") => "registry".into(),
            _ => default_source(),
        },
        trusted: false,
        sha256: rec.and_then(|r| r.sha256.clone()),
        install_dir: install_dir.to_string_lossy().into_owned(),
        running_instances: mgr.running_count_for(&manifest.id),
    })
}

fn list_installed_plugins_inner(
    mgr: &PluginRuntimeManager,
) -> Result<Vec<InstalledPluginDto>, String> {
    let root = plugins_root_dir()?;
    let store = load_plugins_state();
    let mut items = Vec::new();
    let Ok(entries) = fs::read_dir(&root) else {
        return Ok(items);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !path.join("plugin.json").is_file() {
            continue;
        }
        if let Ok(manifest) = read_manifest(&path)
            && let Ok(dto) = build_installed_dto(&manifest, &store, mgr)
        {
            items.push(dto);
        }
    }
    items.sort_by_key(|a| a.name.to_lowercase());
    Ok(items)
}

#[tauri::command]
pub fn list_installed_plugins_cmd(
    state: tauri::State<'_, HostState>,
) -> Result<Vec<InstalledPluginDto>, String> {
    list_installed_plugins_inner(&state.plugins)
}

#[tauri::command]
pub fn set_plugin_enabled_cmd(
    state: tauri::State<'_, HostState>,
    plugin_id: String,
    enabled: bool,
) -> Result<Vec<InstalledPluginDto>, String> {
    validate_plugin_id(&plugin_id)?;
    if !enabled {
        state.plugins.stop_plugin(&plugin_id);
    }
    let mut store = load_plugins_state();
    let entry = store.plugins.entry(plugin_id).or_default();
    entry.enabled = enabled;
    save_plugins_state(&store)?;
    list_installed_plugins_inner(&state.plugins)
}

#[tauri::command]
pub fn pick_plugin_zip_file_cmd() -> Result<Option<String>, String> {
    #[cfg(target_os = "windows")]
    {
        let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.OpenFileDialog
$dlg.Title = "选择 TrailTerm 插件包 (.zip)"
$dlg.Filter = "TrailTerm Plugin (*.zip)|*.zip"
$dlg.Multiselect = $false
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
  Write-Output $dlg.FileName
}
"#;
        let mut cmd = Command::new(system_powershell()?);
        configure_hidden_command(&mut cmd);
        cmd.args(["-NoProfile", "-STA", "-Command", script]);
        let out = cmd.output().map_err(|e| format!("打开文件选择框失败: {e}"))?;
        let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(if chosen.is_empty() { None } else { Some(chosen) })
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("/usr/bin/osascript")
            .args([
                "-e",
                r#"POSIX path of (choose file with prompt "Select TrailTerm Plugin (.zip)" of type {"zip", "public.zip-archive"})"#,
            ])
            .output()
            .map_err(|e| format!("打开文件选择框失败: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("-128") {
                return Ok(None);
            }
            return Err(format!("打开文件选择框失败: {}", stderr.trim()));
        }
        let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(if chosen.is_empty() { None } else { Some(chosen) })
    }
    #[cfg(target_os = "linux")]
    {
        let zenity = Command::new("zenity")
            .args([
                "--file-selection",
                "--title=Select TrailTerm Plugin (.zip)",
                "--file-filter=TrailTerm Plugin (*.zip) | *.zip",
            ])
            .output();
        let out = match zenity {
            Ok(res) => res,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Command::new("kdialog")
                .args(["--getopenfilename", ".", "*.zip"])
                .output()
                .map_err(|e| {
                    if e.kind() == std::io::ErrorKind::NotFound {
                        "未找到系统文件选择框（请安装 zenity 或 kdialog，或通过插件市场 URL 安装）"
                            .to_string()
                    } else {
                        format!("打开文件选择框失败: {e}")
                    }
                })?,
            Err(err) => return Err(format!("打开文件选择框失败: {err}")),
        };
        if out.status.code() == Some(1) {
            return Ok(None);
        }
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("打开文件选择框失败: {stderr}"));
        }
        let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(if chosen.is_empty() { None } else { Some(chosen) })
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Ok(None)
    }
}

#[tauri::command]
pub fn import_local_plugin_zip_cmd(
    state: tauri::State<'_, HostState>,
    zip_path: String,
) -> Result<InstalledPluginDto, String> {
    let path = PathBuf::from(zip_path.trim());
    if !path.is_file() {
        return Err("指定的插件压缩包不存在".to_string());
    }
    install_from_zip_path(&path, "local", false, None, None, &state.plugins)
}

#[tauri::command]
pub fn uninstall_plugin_cmd(
    state: tauri::State<'_, HostState>,
    plugin_id: String,
) -> Result<Vec<InstalledPluginDto>, String> {
    validate_plugin_id(&plugin_id)?;
    state.plugins.stop_plugin(&plugin_id);
    let install_dir = plugins_root_dir()?.join(&plugin_id);
    if install_dir.exists() {
        fs::remove_dir_all(&install_dir).map_err(|e| format!("卸载插件目录失败: {e}"))?;
    }
    let mut store = load_plugins_state();
    store.plugins.remove(&plugin_id);
    save_plugins_state(&store)?;
    list_installed_plugins_inner(&state.plugins)
}

fn fetch_https_with_mirrors(primary: &str, mirrors: &[String]) -> Result<Vec<u8>, String> {
    let mut last_err = String::new();
    for candidate in std::iter::once(primary).chain(mirrors.iter().map(String::as_str)) {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            continue;
        }
        match fetch_https_bytes(trimmed) {
            Ok(bytes) => return Ok(bytes),
            Err(e) => last_err = e,
        }
    }
    Err(if last_err.is_empty() {
        "没有可用的 HTTPS 插件下载地址".to_string()
    } else {
        last_err
    })
}

#[tauri::command]
pub fn get_plugin_registry_url_cmd() -> Result<RegistryConfigDto, String> {
    let store = load_plugins_state();
    let custom = store
        .registry_url
        .filter(|u| !u.trim().is_empty());
    Ok(RegistryConfigDto {
        is_custom: custom.is_some(),
        url: custom.unwrap_or_else(|| DEFAULT_REGISTRY_URL.to_string()),
        default_url: DEFAULT_REGISTRY_URL.to_string(),
    })
}

#[tauri::command]
pub fn set_plugin_registry_url_cmd(url: Option<String>) -> Result<RegistryConfigDto, String> {
    let cleaned = url.unwrap_or_default().trim().to_string();
    if !cleaned.is_empty() && !cleaned.starts_with("https://") {
        return Err("安全策略仅允许配置 https:// 插件市场索引地址".to_string());
    }
    let mut store = load_plugins_state();
    store.registry_url = if cleaned.is_empty() || cleaned == DEFAULT_REGISTRY_URL {
        None
    } else {
        Some(cleaned)
    };
    save_plugins_state(&store)?;
    get_plugin_registry_url_cmd()
}

#[tauri::command]
pub fn fetch_plugin_registry_cmd(
    registry_url: Option<String>,
) -> Result<RegistryDocument, String> {
    let store = load_plugins_state();
    let url = resolve_registry_url(registry_url, store.registry_url)?;
    let bytes = fetch_https_bytes(&url)?;
    parse_registry(&bytes)
}

fn resolve_registry_url(registry_url: Option<String>, saved: Option<String>) -> Result<String, String> {
    resolve_registry_url_with_default(registry_url, saved, DEFAULT_REGISTRY_URL)
}

fn resolve_registry_url_with_default(
    registry_url: Option<String>,
    saved: Option<String>,
    default_url: &str,
) -> Result<String, String> {
    let url = registry_url
        .filter(|u| !u.trim().is_empty())
        .or(saved)
        .unwrap_or_else(|| default_url.to_string());
    if url.trim().is_empty() {
        return Err("registry_unconfigured".into());
    }
    Ok(url)
}

fn parse_registry(bytes: &[u8]) -> Result<RegistryDocument, String> {
    let doc: RegistryDocument =
        serde_json::from_slice(bytes).map_err(|e| format!("解析插件市场索引失败: {e}"))?;
    if doc.version != 1 {
        return Err(format!("不支持的插件市场索引版本: {}", doc.version));
    }
    Ok(doc)
}

#[tauri::command]
pub fn install_registry_plugin_cmd(
    state: tauri::State<'_, HostState>,
    plugin_id: String,
    registry_url: Option<String>,
) -> Result<InstalledPluginDto, String> {
    validate_plugin_id(&plugin_id)?;
    let doc = fetch_plugin_registry_cmd(registry_url)?;
    let entry = doc
        .plugins
        .into_iter()
        .find(|p| p.id == plugin_id)
        .ok_or_else(|| format!("插件市场中未找到插件: {plugin_id}"))?;
    let plat = current_platform_key();
    let pkg = entry
        .packages
        .get(plat)
        .or_else(|| entry.packages.get("any"))
        .ok_or_else(|| format!("插件 {} 暂未提供 {plat} 平台包", entry.name))?;
    let bytes = fetch_https_with_mirrors(&pkg.url, &pkg.mirror_urls)?;
    let _ = verify_sha256_exact(&bytes, &pkg.sha256)?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp_zip = std::env::temp_dir().join(format!("trailterm-dl-{plugin_id}-{nonce}.zip"));
    fs::write(&tmp_zip, &bytes).map_err(|e| format!("暂存插件包失败: {e}"))?;
    let res = install_from_zip_path(
        &tmp_zip,
        "registry",
        false,
        Some(&pkg.sha256),
        Some(&plugin_id),
        &state.plugins,
    );
    let _ = fs::remove_file(&tmp_zip);
    res
}

#[tauri::command]
pub fn launch_plugin_pane_cmd(
    state: tauri::State<'_, HostState>,
    plugin_id: String,
    theme: Option<String>,
    locale: Option<String>,
) -> Result<LaunchedPluginPaneDto, String> {
    let (_, root_path, _) = state.active_workspace();
    let theme_val = theme.unwrap_or_else(|| "light".to_string());
    let locale_val = locale.unwrap_or_else(|| "zh".to_string());
    state
        .plugins
        .launch_instance(&plugin_id, &theme_val, &locale_val, Some(&root_path))
}

#[tauri::command]
pub fn close_plugin_pane_cmd(
    state: tauri::State<'_, HostState>,
    instance_id: String,
) -> Result<(), String> {
    state.plugins.close_instance(&instance_id);
    Ok(())
}

#[tauri::command]
pub fn open_plugins_dir_cmd() -> Result<String, String> {
    let dir = plugins_root_dir()?;
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("explorer.exe").arg(&dir).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(&dir).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("xdg-open").arg(&dir).spawn();
    }
    Ok(dir.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_requires_a_source_and_preserves_saved_urls() {
        assert_eq!(
            resolve_registry_url_with_default(None, None, "").unwrap_err(),
            "registry_unconfigured"
        );
        assert!(DEFAULT_REGISTRY_URL.starts_with("https://"));
        assert_eq!(resolve_registry_url(None, None).unwrap(), DEFAULT_REGISTRY_URL);
        let saved = "https://example.invalid/index.json";
        assert_eq!(resolve_registry_url(Some(" ".into()), Some(saved.into())).unwrap(), saved);
    }

    #[test]
    fn registry_cannot_grant_itself_official_status() {
        let doc = parse_registry(br#"{"version":1,"plugins":[
            {"id":"demo","name":"Demo","version":"1","official":true,"packages":{}}
        ]}"#).unwrap();
        assert!(!doc.plugins[0].official);
    }

    fn sample_manifest() -> PluginManifest {
        PluginManifest {
            id: "trailterm-db".to_string(),
            name: "Lite DB".to_string(),
            version: "0.1.0".to_string(),
            description: "DB viewer".to_string(),
            entry: PluginEntryMap {
                windows: Some("node".to_string()),
                macos: Some("node".to_string()),
                linux: Some("node".to_string()),
            },
            entry_args: vec!["server.mjs".to_string()],
            mount: "terminal_context_menu".to_string(),
            menu_label: BTreeMap::new(),
            permissions: vec!["network".to_string(), "terminal.inject".to_string()],
            workspace_access: "none".to_string(),
        }
    }

    #[test]
    fn plugin_id_validation_rejects_traversal_and_uppercase() {
        assert!(validate_plugin_id("trailterm-db").is_ok());
        assert!(validate_plugin_id("my-plugin-2").is_ok());
        assert!(validate_plugin_id("../evil").is_err());
        assert!(validate_plugin_id("UpperCase").is_err());
        assert!(validate_plugin_id("-bad").is_err());
        assert!(validate_plugin_id("a").is_err());
    }

    #[test]
    fn zip_slip_paths_are_rejected() {
        assert!(validate_zip_entry_path("plugin.json").is_ok());
        assert!(validate_zip_entry_path("sub/server.mjs").is_ok());
        assert!(validate_zip_entry_path("../outside.txt").is_err());
        assert!(validate_zip_entry_path("a/../../evil").is_err());
        assert!(validate_zip_entry_path("/etc/passwd").is_err());
        assert!(validate_zip_entry_path("C:\\Windows\\evil.dll").is_err());
    }

    #[test]
    fn sha256_verification_rejects_mismatch() {
        let data = b"hello trailterm plugin";
        let digest = sha256_hex(data);
        assert!(verify_sha256_exact(data, &digest).is_ok());
        assert!(verify_sha256_exact(b"tampered", &digest).is_err());
        assert!(verify_sha256_exact(data, "not-a-hash").is_err());
    }

    #[test]
    fn sanitized_env_never_leaks_core_tokens_or_workspace_when_none() {
        let m = sample_manifest();
        let env = build_sanitized_env(
            &m,
            "ptok_1",
            "ptok_2",
            "dark",
            "zh",
            Path::new("C:/tmp/data"),
            Some(Path::new("D:/secret-repo")),
        );
        let keys: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        assert!(keys.contains(&"TRAILTERM_PLUGIN_TOKEN"));
        assert!(keys.contains(&"TRAILTERM_BRIDGE_TOKEN"));
        assert!(!keys.contains(&"AE_SESSION_TOKEN"));
        assert!(!keys.contains(&"AE_CORE_ENDPOINT"));
        assert!(!keys.contains(&"TRAILTERM_WORKSPACE"));

        let mut ro = m;
        ro.workspace_access = "readonly".to_string();
        let env_ro = build_sanitized_env(
            &ro,
            "ptok_1",
            "ptok_2",
            "light",
            "en",
            Path::new("C:/tmp/data"),
            Some(Path::new("D:/public-repo")),
        );
        assert!(env_ro.iter().any(|(k, v)| k == "TRAILTERM_WORKSPACE" && v == "D:/public-repo"));
    }

    #[test]
    fn https_url_and_manifest_id_checks_block_downgrade_and_spoofing() {
        assert_eq!(
            validate_https_download_url(" https://example.invalid/plugin.zip ").unwrap(),
            "https://example.invalid/plugin.zip"
        );
        assert!(validate_https_download_url("http://example.invalid/plugin.zip").is_err());
        assert!(validate_https_download_url("https://example.invalid/a b").is_err());
        assert!(validate_https_download_url("https://example.invalid/\r\nx").is_err());
        assert!(validate_https_download_url("file:///c:/evil.zip").is_err());

        assert!(verify_manifest_id_match("trailterm-db", None).is_ok());
        assert!(verify_manifest_id_match("trailterm-db", Some("trailterm-db")).is_ok());
        assert!(verify_manifest_id_match("trailterm-db", Some("other-plugin")).is_err());
    }
}

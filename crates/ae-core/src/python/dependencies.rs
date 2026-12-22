//! Pure-static exact dependency version extractor (`DEV-27-06`).
//! Priority: lockfile exact version (`is_exact = true`) > manifest constraint (`is_exact = false`).
//! Never invokes pip, npm, cargo, or any external binary.

use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

const MAX_DEPENDENCIES_RETURNED: usize = 100;
const MAX_LOCKFILE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyEntry {
    pub ecosystem: &'static str,
    pub package_name: String,
    pub version_spec: String,
    pub is_exact: bool,
    pub source_file: String,
}

impl DependencyEntry {
    pub fn to_json(&self) -> Value {
        json!({
            "ecosystem": self.ecosystem,
            "packageName": self.package_name,
            "versionSpec": self.version_spec,
            "isExact": self.is_exact,
            "sourceFile": self.source_file,
        })
    }
}

fn norm_pkg(eco: &str, name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    if eco == "python" {
        lower.replace(['_', '.'], "-")
    } else {
        lower
    }
}

fn insert_dep(
    map: &mut BTreeMap<(&'static str, String), DependencyEntry>,
    ecosystem: &'static str,
    raw_name: &str,
    version_spec: String,
    is_exact: bool,
    source_file: &str,
) {
    let pkg = norm_pkg(ecosystem, raw_name);
    if pkg.is_empty() || version_spec.trim().is_empty() {
        return;
    }
    let key = (ecosystem, pkg.clone());
    if let Some(existing) = map.get(&key)
        && existing.is_exact
        && !is_exact
    {
        return; // Lockfile exact version always wins over manifest range
    }
    map.insert(
        key,
        DependencyEntry {
            ecosystem,
            package_name: pkg,
            version_spec: version_spec.trim().to_string(),
            is_exact,
            source_file: source_file.to_string(),
        },
    );
}

fn read_bounded(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() as usize > MAX_LOCKFILE_BYTES {
        return None;
    }
    fs::read_to_string(path).ok()
}

pub fn extract_workspace_dependencies(root: &Path) -> Vec<DependencyEntry> {
    let mut map: BTreeMap<(&'static str, String), DependencyEntry> = BTreeMap::new();

    // 1. Python lockfiles (exact) -> requirements -> pyproject.toml (manifest)
    for lock_name in ["uv.lock", "poetry.lock"] {
        if let Some(txt) = read_bounded(&root.join(lock_name)) {
            parse_toml_package_blocks(&txt, "python", lock_name, &mut map);
        }
    }
    for req_name in ["requirements.txt", "requirements-dev.txt"] {
        if let Some(txt) = read_bounded(&root.join(req_name)) {
            parse_requirements_txt(&txt, req_name, &mut map);
        }
    }
    if let Some(txt) = read_bounded(&root.join("pyproject.toml")) {
        parse_pyproject_toml(&txt, "pyproject.toml", &mut map);
    }

    // 2. Node lockfile -> package.json
    if let Some(txt) = read_bounded(&root.join("package-lock.json")) {
        parse_package_lock_json(&txt, "package-lock.json", &mut map);
    }
    if let Some(txt) = read_bounded(&root.join("package.json")) {
        parse_package_json(&txt, "package.json", &mut map);
    }

    // 3. Rust Cargo.lock -> Cargo.toml
    if let Some(txt) = read_bounded(&root.join("Cargo.lock")) {
        parse_toml_package_blocks(&txt, "rust", "Cargo.lock", &mut map);
    }
    if let Some(txt) = read_bounded(&root.join("Cargo.toml")) {
        parse_cargo_toml(&txt, "Cargo.toml", &mut map);
    }

    map.into_values().take(MAX_DEPENDENCIES_RETURNED).collect()
}

fn parse_toml_package_blocks(
    txt: &str,
    eco: &'static str,
    src: &str,
    map: &mut BTreeMap<(&'static str, String), DependencyEntry>,
) {
    let mut in_pkg = false;
    let mut name: Option<String> = None;
    let mut version: Option<String> = None;
    let flush = |n: &mut Option<String>,
                 v: &mut Option<String>,
                 m: &mut BTreeMap<(&'static str, String), DependencyEntry>| {
        if let (Some(pn), Some(pv)) = (n.take(), v.take()) {
            insert_dep(m, eco, &pn, pv, true, src);
        }
    };
    for line in txt.lines() {
        let t = line.trim();
        if t == "[[package]]" {
            flush(&mut name, &mut version, map);
            in_pkg = true;
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            flush(&mut name, &mut version, map);
            in_pkg = false;
            continue;
        }
        if !in_pkg {
            continue;
        }
        if let Some(val) = t.strip_prefix("name = ") {
            name = Some(val.trim_matches('"').to_string());
        } else if let Some(val) = t.strip_prefix("version = ") {
            version = Some(val.trim_matches('"').to_string());
        }
    }
    flush(&mut name, &mut version, map);
}

fn req_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([A-Za-z0-9_.-]+)(?:\[[^\]]+\])?\s*(==|>=|<=|~=|!=|>|<)\s*([^\s;#]+)").unwrap())
}

fn parse_requirements_txt(
    txt: &str,
    src: &str,
    map: &mut BTreeMap<(&'static str, String), DependencyEntry>,
) {
    for line in txt.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with('-') {
            continue;
        }
        if let Some(caps) = req_line_re().captures(t) {
            let exact = &caps[2] == "==";
            let spec = if exact { caps[3].to_string() } else { format!("{}{}", &caps[2], &caps[3]) };
            insert_dep(map, "python", &caps[1], spec, exact, src);
        }
    }
}

fn parse_pyproject_toml(
    txt: &str,
    src: &str,
    map: &mut BTreeMap<(&'static str, String), DependencyEntry>,
) {
    let mut in_deps = false;
    for line in txt.lines() {
        let t = line.trim();
        if t.starts_with("dependencies") && t.contains('[') {
            in_deps = true;
        }
        if in_deps {
            for part in t.split('"') {
                if let Some(caps) = req_line_re().captures(part.trim()) {
                    let exact = &caps[2] == "==";
                    let spec = if exact { caps[3].to_string() } else { format!("{}{}", &caps[2], &caps[3]) };
                    insert_dep(map, "python", &caps[1], spec, exact, src);
                }
            }
            if t.contains(']') {
                in_deps = false;
            }
        }
    }
}

fn parse_package_lock_json(
    txt: &str,
    src: &str,
    map: &mut BTreeMap<(&'static str, String), DependencyEntry>,
) {
    let Ok(val) = serde_json::from_str::<Value>(txt) else { return; };
    if let Some(pkgs) = val.get("packages").and_then(Value::as_object) {
        for (k, entry) in pkgs {
            let Some(name) = k.strip_prefix("node_modules/") else { continue; };
            if name.contains("node_modules/") {
                continue; // top-level only
            }
            if let Some(ver) = entry.get("version").and_then(Value::as_str) {
                insert_dep(map, "node", name, ver.to_string(), true, src);
            }
        }
    }
}

fn parse_package_json(
    txt: &str,
    src: &str,
    map: &mut BTreeMap<(&'static str, String), DependencyEntry>,
) {
    let Ok(val) = serde_json::from_str::<Value>(txt) else { return; };
    for field in ["dependencies", "devDependencies"] {
        if let Some(obj) = val.get(field).and_then(Value::as_object) {
            for (k, v) in obj {
                if let Some(spec) = v.as_str() {
                    let exact = !spec.starts_with(['^', '~', '>', '<', '*']);
                    insert_dep(map, "node", k, spec.to_string(), exact, src);
                }
            }
        }
    }
}

fn parse_cargo_toml(
    txt: &str,
    src: &str,
    map: &mut BTreeMap<(&'static str, String), DependencyEntry>,
) {
    let mut in_deps = false;
    for line in txt.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_deps = t == "[dependencies]" || t == "[dev-dependencies]";
            continue;
        }
        if !in_deps || t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, rest)) = t.split_once('=') {
            let k = k.trim();
            let rest = rest.trim();
            if let Some(v) = rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                let exact = v.starts_with('=');
                insert_dep(map, "rust", k, v.trim_start_matches('=').to_string(), exact, src);
            } else if let Some(idx) = rest.find("version = \"") {
                let tail = &rest[idx + 11..];
                if let Some(end) = tail.find('"') {
                    let v = &tail[..end];
                    let exact = v.starts_with('=');
                    insert_dep(map, "rust", k, v.trim_start_matches('=').to_string(), exact, src);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn lockfile_exact_version_overrides_pyproject_range() {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("ae-deps-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("pyproject.toml"),
            "[project]\ndependencies = [\n  \"fastapi>=0.110.0\",\n  \"pydantic>=2.0\",\n]\n",
        ).unwrap();
        fs::write(
            dir.join("uv.lock"),
            "[[package]]\nname = \"fastapi\"\nversion = \"0.115.6\"\n",
        ).unwrap();

        let deps = extract_workspace_dependencies(&dir);
        let fastapi = deps.iter().find(|d| d.package_name == "fastapi").unwrap();
        assert_eq!(fastapi.version_spec, "0.115.6");
        assert!(fastapi.is_exact);
        assert_eq!(fastapi.source_file, "uv.lock");

        let pydantic = deps.iter().find(|d| d.package_name == "pydantic").unwrap();
        assert_eq!(pydantic.version_spec, ">=2.0");
        assert!(!pydantic.is_exact);

        let _ = fs::remove_dir_all(&dir);
    }
}

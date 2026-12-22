//! Bounded, data-only loading of workspace TypeScript configuration.

use crate::search::{has_sensitive_segment, is_excluded_dir_name};
use ae_domain::error::{DomainError, ErrorCode};
use regex::{Captures, Regex};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

const MAX_CONFIG_BYTES: u64 = 256 * 1024;
const MAX_CONFIG_FILES: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeScriptConfig {
    /// Workspace-relative directory, with the empty string representing the workspace root.
    pub root_dir: Option<String>,
    pub base_url: Option<String>,
    pub module: Option<String>,
    pub module_resolution: Option<String>,
    pub paths: Option<PathMappings>,
    pub config_files: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathMappings {
    /// Directory containing the declaration, used when there is no effective baseUrl.
    pub directory: String,
    pub entries: BTreeMap<String, Vec<String>>,
}

impl TypeScriptConfig {
    pub fn load(root: &Path, relative_path: &str) -> Result<Self, DomainError> {
        let root = root
            .canonicalize()
            .map_err(|_| unavailable("TypeScript workspace is unavailable"))?;
        let file = workspace_path("", relative_path)?;
        let mut loader = ConfigLoader {
            root: &root,
            active: BTreeSet::new(),
            loaded: BTreeMap::new(),
        };
        loader.load(&file)
    }

    fn merge(&mut self, newer: Self) {
        self.root_dir = newer.root_dir.or(self.root_dir.take());
        self.base_url = newer.base_url.or(self.base_url.take());
        self.module = newer.module.or(self.module.take());
        self.module_resolution = newer.module_resolution.or(self.module_resolution.take());
        self.paths = newer.paths.or(self.paths.take());
        self.config_files.extend(newer.config_files);
    }
}

struct ConfigLoader<'a> {
    root: &'a Path,
    active: BTreeSet<String>,
    loaded: BTreeMap<String, TypeScriptConfig>,
}

impl ConfigLoader<'_> {
    fn load(&mut self, relative: &str) -> Result<TypeScriptConfig, DomainError> {
        if let Some(config) = self.loaded.get(relative) {
            return Ok(config.clone());
        }
        if self.active.len() + self.loaded.len() >= MAX_CONFIG_FILES {
            return Err(invalid("Too many TypeScript configuration files"));
        }
        if !self.active.insert(relative.to_string()) {
            return Err(invalid("Circular TypeScript configuration inheritance"));
        }
        let result = self.read(relative);
        self.active.remove(relative);
        let config = result?;
        self.loaded.insert(relative.to_string(), config.clone());
        Ok(config)
    }

    fn read(&mut self, relative: &str) -> Result<TypeScriptConfig, DomainError> {
        if !matches!(
            Path::new(relative).extension().and_then(|ext| ext.to_str()),
            Some("json" | "jsonc")
        ) {
            return Err(invalid("TypeScript configuration must use JSON or JSONC"));
        }
        let physical = self
            .root
            .join(relative)
            .canonicalize()
            .map_err(|_| unavailable("TypeScript configuration file is unavailable"))?;
        let physical_rel = physical
            .strip_prefix(self.root)
            .map_err(|_| denied("TypeScript configuration is outside the workspace"))?;
        let physical_rel = physical_rel
            .to_str()
            .ok_or_else(|| invalid("Invalid TypeScript configuration path"))?;
        workspace_path("", physical_rel)?;
        if !physical.is_file() {
            return Err(unavailable("TypeScript configuration is not a file"));
        }
        let mut source = String::new();
        File::open(physical)
            .and_then(|file| file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut source))
            .map_err(|_| unavailable("Cannot read TypeScript configuration as UTF-8"))?;
        if source.len() as u64 > MAX_CONFIG_BYTES {
            return Err(invalid("TypeScript configuration exceeds 256 KiB"));
        }
        let value = parse_jsonc(&source)?;
        let object = value
            .as_object()
            .ok_or_else(|| invalid("TypeScript configuration must be an object"))?;
        let directory = relative
            .rsplit_once('/')
            .map_or("", |(directory, _)| directory);
        let mut inherited = TypeScriptConfig::default();
        if let Some(bases) = object.get("extends") {
            let bases = bases
                .as_array()
                .map_or_else(|| std::slice::from_ref(bases), Vec::as_slice);
            for base in bases {
                let path = base
                    .as_str()
                    .ok_or_else(|| invalid("TypeScript extends must name a configuration file"))?;
                let base = self.resolve_base(directory, path)?;
                inherited.merge(self.load(&base)?);
            }
        }
        let mut local = TypeScriptConfig::default();
        local.config_files.insert(relative.to_string());
        if let Some(options) = object.get("compilerOptions") {
            read_options(
                &mut local,
                directory,
                options
                    .as_object()
                    .ok_or_else(|| invalid("compilerOptions must be an object"))?,
            )?;
        }
        inherited.merge(local);
        Ok(inherited)
    }

    fn resolve_base(&self, directory: &str, input: &str) -> Result<String, DomainError> {
        let input = input.replace('\\', "/");
        if !(input.starts_with("./") || input.starts_with("../")) {
            return Err(denied(
                "Only workspace-relative TypeScript configuration inheritance is supported",
            ));
        }
        let relative = workspace_path(directory, &input)?;
        if relative.ends_with(".json") || relative.ends_with(".jsonc") {
            return Ok(relative);
        }
        if [".js", ".mjs", ".cjs", ".ts", ".mts", ".cts"]
            .iter()
            .any(|extension| relative.ends_with(extension))
        {
            return Err(denied(
                "TypeScript configuration inheritance accepts data files only",
            ));
        }
        let json = format!("{relative}.json");
        if self.root.join(&json).is_file() {
            return Ok(json);
        }
        workspace_path(&relative, "tsconfig.json")
    }
}

fn read_options(
    config: &mut TypeScriptConfig,
    directory: &str,
    options: &Map<String, Value>,
) -> Result<(), DomainError> {
    let string = |key: &str| {
        options
            .get(key)
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| invalid(&format!("TypeScript {key} must be a string")))
            })
            .transpose()
    };
    config.root_dir = string("rootDir")?
        .map(|path| workspace_path(directory, &path))
        .transpose()?;
    config.base_url = string("baseUrl")?
        .map(|path| workspace_path(directory, &path))
        .transpose()?;
    config.module = string("module")?;
    config.module_resolution = string("moduleResolution")?;
    if let Some(paths) = options.get("paths") {
        let paths = paths
            .as_object()
            .ok_or_else(|| invalid("TypeScript paths must be an object"))?;
        let mut entries = BTreeMap::new();
        for (alias, targets) in paths {
            if alias.is_empty() || alias.matches('*').count() > 1 {
                return Err(invalid(
                    "TypeScript paths keys must have at most one wildcard",
                ));
            }
            let targets = targets
                .as_array()
                .ok_or_else(|| invalid("TypeScript paths values must be arrays"))?;
            let targets = targets
                .iter()
                .map(|target| {
                    target
                        .as_str()
                        .filter(|target| !target.is_empty() && target.matches('*').count() <= 1)
                        .map(str::to_string)
                        .ok_or_else(|| invalid("Invalid TypeScript paths target"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            entries.insert(alias.clone(), targets);
        }
        config.paths = Some(PathMappings {
            directory: directory.to_string(),
            entries,
        });
    }
    Ok(())
}

/// Normalize a relative reference and enforce the same sensitive paths excluded from indexing.
pub(super) fn workspace_path(directory: &str, path: &str) -> Result<String, DomainError> {
    let path = path.replace('\\', "/");
    if path.starts_with('/') || path.contains(':') || path.chars().any(char::is_control) {
        return Err(denied("TypeScript path must be relative to the workspace"));
    }
    let mut segments: Vec<_> = directory
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    return Err(denied("TypeScript path escapes the workspace"));
                }
            }
            _ => segments.push(part),
        }
    }
    let normalized = segments.join("/");
    if has_sensitive_segment(&normalized)
        || segments.iter().any(|segment| is_excluded_dir_name(segment))
    {
        return Err(denied("TypeScript path is excluded from indexing"));
    }
    Ok(normalized)
}

fn parse_jsonc(source: &str) -> Result<Value, DomainError> {
    static COMMENTS: OnceLock<Regex> = OnceLock::new();
    static TRAILING_COMMAS: OnceLock<Regex> = OnceLock::new();
    let comments = COMMENTS.get_or_init(|| {
        Regex::new(r#""(?:\\.|[^"\\])*"|//[^\r\n]*|/\*[\s\S]*?\*/"#)
            .expect("JSONC comments pattern")
    });
    let commas = TRAILING_COMMAS.get_or_init(|| {
        Regex::new(r#""(?:\\.|[^"\\])*"|,\s*([\]}])"#).expect("JSONC commas pattern")
    });
    let uncommented = comments.replace_all(
        source.trim_start_matches('\u{feff}'),
        |matched: &Captures<'_>| {
            if matched[0].starts_with('/') {
                " ".to_string()
            } else {
                matched[0].to_string()
            }
        },
    );
    let json = commas.replace_all(&uncommented, |matched: &Captures<'_>| {
        matched.get(1).map_or_else(
            || matched[0].to_string(),
            |closing| closing.as_str().to_string(),
        )
    });
    serde_json::from_str(&json).map_err(|_| invalid("Invalid TypeScript JSONC configuration"))
}

fn invalid(message: &str) -> DomainError {
    DomainError::new(ErrorCode::InvalidArgument, message)
}

fn denied(message: &str) -> DomainError {
    DomainError::new(ErrorCode::PermissionDenied, message)
}

fn unavailable(message: &str) -> DomainError {
    DomainError::new(ErrorCode::SourceUnavailable, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reads_jsonc_and_keeps_inherited_paths_relative_to_their_config() {
        let root = std::env::temp_dir().join(format!("ae-tsconfig-local-{}", std::process::id()));
        fs::create_dir_all(root.join("configs")).unwrap();
        fs::write(
            root.join("configs/base.json"),
            r#"{
            // Comments and trailing commas are standard tsconfig syntax.
            "compilerOptions": { "rootDir": "../src", "baseUrl": "..", "module": "ESNext",
                "paths": { "@src/*": ["src/*"], "literal//name": ["src/name.ts"] }, },
        }"#,
        )
        .unwrap();
        fs::write(
            root.join("configs/override.jsonc"),
            r#"{
            /* Keep module strings as configuration data. */
            "compilerOptions": { "module": "NodeNext", "moduleResolution": "NodeNext" }
        }"#,
        )
        .unwrap();
        fs::write(
            root.join("tsconfig.json"),
            r#"{"extends": ["./configs/base", "./configs/override.jsonc"]}"#,
        )
        .unwrap();

        let config = TypeScriptConfig::load(&root, "tsconfig.json").unwrap();
        assert_eq!(config.root_dir.as_deref(), Some("src"));
        assert_eq!(config.base_url.as_deref(), Some(""));
        assert_eq!(config.module.as_deref(), Some("NodeNext"));
        assert_eq!(config.module_resolution.as_deref(), Some("NodeNext"));
        assert_eq!(config.config_files.len(), 3);
        let paths = config.paths.unwrap();
        assert_eq!(paths.directory, "configs");
        assert_eq!(paths.entries["literal//name"], vec!["src/name.ts"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_remote_executable_sensitive_and_cyclic_configs() {
        let root = std::env::temp_dir().join(format!("ae-tsconfig-blocked-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let config = root.join("tsconfig.json");
        for base in [
            "https://example.invalid/tsconfig.json",
            "./config.js",
            "./.env.custom.json",
            "../escape.json",
        ] {
            fs::write(&config, format!(r#"{{"extends":"{base}"}}"#)).unwrap();
            assert_eq!(
                TypeScriptConfig::load(&root, "tsconfig.json")
                    .unwrap_err()
                    .code,
                ErrorCode::PermissionDenied
            );
        }
        fs::write(&config, r#"{"extends":"./tsconfig.json"}"#).unwrap();
        assert_eq!(
            TypeScriptConfig::load(&root, "tsconfig.json")
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgument
        );
        fs::remove_dir_all(root).unwrap();
    }
}

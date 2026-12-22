#![forbid(unsafe_code)]
//! Deterministic test doubles and contract integration tests (`DEV-01-03`).

use ae_core::ports::{Clock, FileAccess, IdGenerator};
use ae_domain::error::{DomainError, ErrorCode};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Deterministic test clock.
pub struct FakeClock {
    now_ms: AtomicU64,
}

impl FakeClock {
    pub fn new(initial_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(initial_ms),
        }
    }

    pub fn advance(&self, delta_ms: u64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_unix_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

/// Sequential ID generator for deterministic tests.
pub struct SeqIdGenerator {
    prefix: &'static str,
    counter: AtomicU64,
}

impl SeqIdGenerator {
    pub fn new(prefix: &'static str) -> Self {
        Self {
            prefix,
            counter: AtomicU64::new(1),
        }
    }
}

impl IdGenerator for SeqIdGenerator {
    fn next_id(&self) -> String {
        let n = self.counter.fetch_add(1, Ordering::SeqCst);
        format!("{}-{n}", self.prefix)
    }
}

/// In-memory workspace-scoped filesystem double.
pub struct MemoryFileAccess {
    files: Mutex<BTreeMap<(String, String), Vec<u8>>>,
}

impl MemoryFileAccess {
    pub fn new() -> Self {
        Self {
            files: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn seed(&self, workspace_id: &str, relative_path: &str, bytes: &[u8]) {
        let mut guard = self.files.lock().expect("memory fs lock");
        guard.insert(
            (workspace_id.to_string(), relative_path.to_string()),
            bytes.to_vec(),
        );
    }

    pub fn snapshot_bytes(&self, workspace_id: &str, relative_path: &str) -> Option<Vec<u8>> {
        let guard = self.files.lock().expect("memory fs lock");
        guard
            .get(&(workspace_id.to_string(), relative_path.to_string()))
            .cloned()
    }
}

impl Default for MemoryFileAccess {
    fn default() -> Self {
        Self::new()
    }
}

impl FileAccess for MemoryFileAccess {
    fn read_file(&self, workspace_id: &str, relative_path: &str) -> Result<Vec<u8>, DomainError> {
        let guard = self.files.lock().expect("memory fs lock");
        guard
            .get(&(workspace_id.to_string(), relative_path.to_string()))
            .cloned()
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::NotFound,
                    format!("file '{relative_path}' not found in '{workspace_id}'"),
                )
            })
    }

    fn write_file_atomic(
        &self,
        workspace_id: &str,
        relative_path: &str,
        bytes: &[u8],
    ) -> Result<(), DomainError> {
        let mut guard = self.files.lock().expect("memory fs lock");
        guard.insert(
            (workspace_id.to_string(), relative_path.to_string()),
            bytes.to_vec(),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ae_core::app_service::{get_app_info, health_check};
    use ae_core::fs::document_service::DocumentService;
    use ae_domain::app::SaveDocumentRequest;
    use ae_domain::identity::{IdField, encode_frame};
    use ae_domain::sha256::{hex_lower, sha256_prefixed};
    use ae_domain::text::{NewlineKind, byte_offset_to_editor_pos, utf16_offset_to_byte};
    use std::path::PathBuf;

    fn parse_json_str(s: &str, key: &str) -> String {
        let pat = format!("\"{key}\":\"");
        let start = s.find(&pat).unwrap_or_else(|| panic!("missing {key}")) + pat.len();
        let rest = &s[start..];
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(esc) = chars.next() {
                    out.push(esc);
                }
            } else if c == '"' {
                return out;
            } else {
                out.push(c);
            }
        }
        panic!("unterminated {key}");
    }

    fn parse_fields(line: &str) -> Vec<Option<String>> {
        let pat = "\"fields\":[";
        let start = line.find(pat).expect("fields") + pat.len();
        let end = line[start..].find(']').expect("fields end") + start;
        let inner = &line[start..end];
        let mut out = Vec::new();
        let mut i = 0usize;
        let bytes = inner.as_bytes();
        while i < bytes.len() {
            match bytes[i] {
                b',' | b' ' => i += 1,
                b'n' if inner[i..].starts_with("null") => {
                    out.push(None);
                    i += 4;
                }
                b'"' => {
                    i += 1;
                    let s = i;
                    while bytes[i] != b'"' {
                        i += 1;
                    }
                    out.push(Some(inner[s..i].to_string()));
                    i += 1;
                }
                other => panic!("unexpected token {other}"),
            }
        }
        out
    }

    #[test]
    fn verifies_all_9_vectors_from_golden_file_on_disk() {
        let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("../../tests/golden/python-identity-v2.json");
        let raw = std::fs::read_to_string(&path).expect("read python-identity-v2.json");
        let lines: Vec<&str> = raw
            .lines()
            .filter(|l| l.contains("\"bytes_hex\""))
            .collect();
        assert_eq!(lines.len(), 9);
        for line in lines {
            let tag = parse_json_str(line, "tag");
            let expected_hex = parse_json_str(line, "bytes_hex");
            let expected_sha = parse_json_str(line, "sha256");
            let parsed = parse_fields(line);
            let refs: Vec<IdField<'_>> = parsed
                .iter()
                .map(|o| match o.as_deref() {
                    Some(v) => IdField::Str(v),
                    None => IdField::Null,
                })
                .collect();
            let frame = encode_frame(&tag, &refs);
            assert_eq!(hex_lower(&frame), expected_hex);
            assert_eq!(sha256_prefixed(&frame), expected_sha);
        }
    }

    #[test]
    fn document_service_conflict_traversal_and_utf16_roundtrip() {
        let fs = MemoryFileAccess::new();
        let initial = "def greet():\r\n    return \"中😀\"\r\n";
        fs.seed("ws-1", "pkg/mod.py", initial.as_bytes());
        let svc = DocumentService::new(&fs);

        let snap = svc.open_document("ws-1", "pkg\\mod.py").unwrap();
        assert_eq!(snap.relative_path, "pkg/mod.py");
        assert_eq!(snap.newline, NewlineKind::Crlf);
        assert_eq!(snap.document_revision, 1);

        let pos = byte_offset_to_editor_pos(&snap.text, snap.text.find('😀').unwrap()).unwrap();
        assert_eq!(pos.line, 2);
        assert_eq!(
            utf16_offset_to_byte(&snap.text, pos.utf16_offset).unwrap(),
            snap.text.find('😀').unwrap()
        );

        assert_eq!(
            svc.open_document("ws-1", "../secret.txt").unwrap_err().code,
            ErrorCode::PermissionDenied
        );

        let saved = svc
            .save_document(&SaveDocumentRequest {
                workspace_id: "ws-1".into(),
                relative_path: "pkg/mod.py".into(),
                expected_hash: snap.base_hash.clone(),
                document_revision: snap.document_revision,
                text: "def greet():\r\n    return \"ok\"\r\n".into(),
            })
            .unwrap();
        assert_eq!(saved.document_revision, 2);

        fs.seed("ws-1", "pkg/mod.py", b"external edit");
        let conflict = svc
            .save_document(&SaveDocumentRequest {
                workspace_id: "ws-1".into(),
                relative_path: "pkg/mod.py".into(),
                expected_hash: saved.new_hash,
                document_revision: saved.document_revision,
                text: "overwrite attempt".into(),
            })
            .unwrap_err();
        assert_eq!(conflict.code, ErrorCode::Conflict);
        assert_eq!(
            fs.snapshot_bytes("ws-1", "pkg/mod.py").unwrap(),
            b"external edit"
        );
        assert!(health_check().ok && get_app_info().identity_scheme_version == 2);
    }
}

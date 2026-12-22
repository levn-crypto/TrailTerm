//! Scheme v2 deterministic identity and content-addressed version hashing.

use crate::sha256::sha256_prefixed;

/// Current identity framing scheme version.
pub const SCHEME_VERSION: u16 = 2;

const FRAME_MAGIC: &[u8; 6] = b"AEID\x00\x02";

/// Field slot inside a Scheme v2 framed preimage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdField<'a> {
    Null,
    Str(&'a str),
}

impl<'a> From<&'a str> for IdField<'a> {
    fn from(value: &'a str) -> Self {
        Self::Str(value)
    }
}

impl<'a> From<Option<&'a str>> for IdField<'a> {
    fn from(value: Option<&'a str>) -> Self {
        match value {
            Some(s) => Self::Str(s),
            None => Self::Null,
        }
    }
}

/// Encodes `tag` followed by `fields` using Scheme v2 length-prefixed framing.
pub fn encode_frame(tag: &str, fields: &[IdField<'_>]) -> Vec<u8> {
    let tag_bytes = tag.as_bytes();
    let total_fields_bytes: usize = fields
        .iter()
        .map(|f| match f {
            IdField::Null => 1,
            IdField::Str(s) => 5 + s.len(),
        })
        .sum();

    let mut buf = Vec::with_capacity(FRAME_MAGIC.len() + 5 + tag_bytes.len() + total_fields_bytes);
    buf.extend_from_slice(FRAME_MAGIC);
    push_str_slot(&mut buf, tag_bytes);
    for field in fields {
        match field {
            IdField::Null => buf.push(0x00),
            IdField::Str(s) => push_str_slot(&mut buf, s.as_bytes()),
        }
    }
    buf
}

fn push_str_slot(buf: &mut Vec<u8>, bytes: &[u8]) {
    buf.push(0x01);
    let len = u32::try_from(bytes.len()).expect("identity field exceeds u32::MAX");
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(bytes);
}

/// Computes `"sha256:<hex>"` over the Scheme v2 framed preimage.
pub fn hash_frame(tag: &str, fields: &[IdField<'_>]) -> String {
    sha256_prefixed(&encode_frame(tag, fields))
}

/// Computes a symbol `identity_id`.
pub fn node_identity(
    lineage: &str,
    language: &str,
    kind: &str,
    module_key: &str,
    decl_key: &str,
    signature_hash: &str,
) -> String {
    hash_frame(
        "node-identity",
        &[
            IdField::Str(lineage),
            IdField::Str(language),
            IdField::Str(kind),
            IdField::Str(module_key),
            IdField::Str(decl_key),
            IdField::Str(signature_hash),
        ],
    )
}

/// Computes a content-addressed `version_id` for a node in a workspace.
pub fn node_version(identity_id: &str, workspace_id: &str, content_hash: &str) -> String {
    hash_frame(
        "node-version",
        &[
            IdField::Str(identity_id),
            IdField::Str(workspace_id),
            IdField::Str(content_hash),
        ],
    )
}

/// Computes a `file_version_id` bound to workspace, normalized relative path, and content hash.
pub fn file_version(workspace_id: &str, relative_path: &str, content_hash: &str) -> String {
    hash_frame(
        "file-version",
        &[
            IdField::Str(workspace_id),
            IdField::Str(relative_path),
            IdField::Str(content_hash),
        ],
    )
}

/// Computes an aggregated `edge_key` from relation type and endpoint identities.
pub fn edge_key(relation_type: &str, source_identity: &str, target_identity: &str) -> String {
    hash_frame(
        "edge-key",
        &[
            IdField::Str(relation_type),
            IdField::Str(source_identity),
            IdField::Str(target_identity),
        ],
    )
}

/// Computes an `edge_version_id` from edge key, endpoint versions, assertion, and serialized sites.
pub fn edge_version(
    edge_key: &str,
    source_version: &str,
    target_version: &str,
    assertion: &str,
    evidence_items: &[&str],
) -> String {
    let mut fields = Vec::with_capacity(4 + evidence_items.len());
    fields.push(IdField::Str(edge_key));
    fields.push(IdField::Str(source_version));
    fields.push(IdField::Str(target_version));
    fields.push(IdField::Str(assertion));
    for item in evidence_items {
        fields.push(IdField::Str(item));
    }
    hash_frame("edge-version", &fields)
}

/// Computes a deterministic `snapshot_id` from workspace ID and sorted node versions.
pub fn snapshot_id(workspace_id: &str, sorted_node_versions: &[&str]) -> String {
    let mut fields = Vec::with_capacity(1 + sorted_node_versions.len());
    fields.push(IdField::Str(workspace_id));
    for ver in sorted_node_versions {
        fields.push(IdField::Str(ver));
    }
    hash_frame("snapshot", &fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sha256::hex_lower;

    fn assert_vector(tag: &str, fields: &[IdField<'_>], expected_hex: &str, expected_sha: &str) {
        let frame = encode_frame(tag, fields);
        assert_eq!(hex_lower(&frame), expected_hex);
        assert_eq!(sha256_prefixed(&frame), expected_sha);
    }

    #[test]
    fn golden_vectors_boundary_and_unicode() {
        assert_vector(
            "vector",
            &[IdField::Str("a"), IdField::Str("bc")],
            "4145494400020100000006766563746f7201000000016101000000026263",
            "sha256:165d733e071a560a0864cf6a911f5126e4aa54f807b0bfcf2e29c02e4beacfc6",
        );
        assert_vector(
            "vector",
            &[IdField::Str("ab"), IdField::Str("c")],
            "4145494400020100000006766563746f7201000000026162010000000163",
            "sha256:d46a6f31e37de70ceec5529ac203c6a917d2069fdc02ab8a091754304b782899",
        );
        assert_vector(
            "vector",
            &[IdField::Null, IdField::Str(""), IdField::Str("中😀")],
            "4145494400020100000006766563746f720001000000000100000007e4b8adf09f9880",
            "sha256:802bbc4393ac1f81ea5e42c049dc1404a99d0bb8a12bbff8acfce005e37d1e6b",
        );
    }

    #[test]
    fn golden_vectors_node_identity_and_version() {
        let base_sig = "sha256:9d1d2fc158e4d8e23f51254b9516f599540990902c0998144db42e5421c6aa25";
        let base_id = node_identity(
            "fixture-lineage",
            "python",
            "Function",
            "pkg.math_ops",
            "add",
            base_sig,
        );
        assert_eq!(
            base_id,
            "sha256:ed3d6a403fb4794ba20b87162a898fcab0d3970c76916e576d748d9f2f52eca0"
        );
        assert_eq!(
            node_version(
                &base_id,
                "fixture-workspace",
                "sha256:deadc39260c03caa9167e97f7f71d7baf391aaa83090a1b4802c2b0eb3995f57"
            ),
            "sha256:0bc61e9a92bc17c32041924db70d285f2326189e90f79aa4c9902cf44f034407"
        );
        let body_id = node_identity(
            "fixture-lineage",
            "python",
            "Function",
            "pkg.math_ops",
            "add",
            base_sig,
        );
        assert_eq!(body_id, base_id);
        assert_eq!(
            node_version(
                &body_id,
                "fixture-workspace",
                "sha256:715fc1c627d389cde98e05e365ffc531a1bfafac2b96e5facaad6a8bc91e5814"
            ),
            "sha256:36c28ae996c41718662b6a0f663c7f4b95e4a58b7ab119139c067998c3a56411"
        );
        let sig2 = "sha256:6c8f97d9c38f916a01d221aebbc757d54f773ffc8ab3fc3e6bd9a48caaf4eb06";
        let sig_id = node_identity(
            "fixture-lineage",
            "python",
            "Function",
            "pkg.math_ops",
            "add",
            sig2,
        );
        assert_eq!(
            sig_id,
            "sha256:1f7419d83e1da1014f167d96b7b33a9f564fc13db73c08ef739d999a1c4443f6"
        );
        assert_eq!(
            node_version(
                &sig_id,
                "fixture-workspace",
                "sha256:16359742c2518d18961356fd3df4838e9a5996e1b3e04f0c00ee0a8df55c34af"
            ),
            "sha256:ff299cae32a744f45995c634130a387cbce4968e87a4e68fbbb211572853c713"
        );
    }
}

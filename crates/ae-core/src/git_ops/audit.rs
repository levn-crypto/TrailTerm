//! 10ms pure-local Pre-Commit Security & AI-Slop Static Audit (`DEV-19-16`).

use super::get_scoped_raw_diff;
use ae_domain::error::DomainError;
use regex::Regex;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditFinding {
    pub relative_path: String,
    pub line: usize,
    pub category: &'static str,
    pub severity: &'static str, // "HIGH" | "WARN" | "INFO"
    pub snippet: String,
}

#[derive(Debug, Clone)]
pub struct PreCommitAuditReport {
    pub elapsed_ms: u64,
    pub high_count: usize,
    pub warn_count: usize,
    pub info_count: usize,
    pub findings: Vec<AuditFinding>,
}

impl PreCommitAuditReport {
    pub fn to_json(&self) -> Value {
        json!({
            "elapsedMs": self.elapsed_ms,
            "highCount": self.high_count,
            "warnCount": self.warn_count,
            "infoCount": self.info_count,
            "findings": self.findings.iter().map(|f| json!({
                "relativePath": f.relative_path,
                "line": f.line,
                "category": f.category,
                "severity": f.severity,
                "snippet": f.snippet,
            })).collect::<Vec<_>>(),
        })
    }
}

struct AuditRules {
    secret_openai: Regex,
    secret_aws: Regex,
    secret_github: Regex,
    secret_pem: Regex,
    secret_generic: Regex,
    debug_leftover: Regex,
    skip_test: Regex,
    assert_stmt: Regex,
    swallow_py_inline: Regex,
    swallow_js_inline: Regex,
    suppress_check: Regex,
}

fn rules() -> &'static AuditRules {
    static RULES: OnceLock<AuditRules> = OnceLock::new();
    RULES.get_or_init(|| AuditRules {
        secret_openai: Regex::new(r"sk-[A-Za-z0-9_-]{20,}").unwrap(),
        secret_aws: Regex::new(r"AKIA[0-9A-Z]{16}").unwrap(),
        secret_github: Regex::new(r"gh[po]_[A-Za-z0-9]{30,}").unwrap(),
        secret_pem: Regex::new(r"-----BEGIN [A-Z ]*PRIVATE KEY-----").unwrap(),
        secret_generic: Regex::new(r#"(?i)\b(?:api_key|secret|password|token)\s*[:=]\s*["']([^"']{12,})["']"#).unwrap(),
        debug_leftover: Regex::new(r#"\bbreakpoint\(\)|pdb\.set_trace\(\)|print\(["']DEBUG|\bconsole\.log\(|\bdebugger\b|\bdbg!\("#).unwrap(),
        skip_test: Regex::new(r"@pytest\.mark\.(?:skip|skipif|xfail)|@unittest\.skip|\.(?:skip|only)\(|#\[ignore\]").unwrap(),
        assert_stmt: Regex::new(r"\bassert\b|\bassertEqual\b|\bexpect\(|\bassert_eq!\(").unwrap(),
        swallow_py_inline: Regex::new(r"^\s*except(?:\s+[^:]+)?:\s*(?:pass|\.\.\.)\s*$").unwrap(),
        swallow_js_inline: Regex::new(r"catch\s*(?:\([^)]*\))?\s*\{\s*\}").unwrap(),
        suppress_check: Regex::new(r"#\s*type:\s*ignore|#\s*noqa\b|//\s*@ts-(?:ignore|nocheck|expect-error)|#\[allow\((?:dead_code|warnings)\)\]").unwrap(),
    })
}

fn is_placeholder_secret(val: &str) -> bool {
    let up = val.to_ascii_uppercase();
    up.contains("EXAMPLE") || up.contains("DUMMY") || up.contains("PLACEHOLDER") || up.contains("YOUR_")
}

fn is_test_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("test") || lower.contains("spec")
}

pub fn run_pre_commit_audit(root: &Path, staged_only: bool) -> Result<PreCommitAuditReport, DomainError> {
    let t0 = Instant::now();
    let raw = get_scoped_raw_diff(root, staged_only)?;
    let mut rep = audit_unified_diff(&raw);
    rep.elapsed_ms = t0.elapsed().as_millis() as u64;
    Ok(rep)
}

pub fn audit_unified_diff(raw_diff: &str) -> PreCommitAuditReport {
    let r = rules();
    let mut findings = Vec::new();
    let mut cur_file = String::new();
    let mut new_ln = 0usize;
    let mut prev_added_was_except = false;
    let mut hunk_removed_asserts: Vec<(usize, String)> = Vec::new();
    let mut hunk_added_assert_count = 0usize;

    let flush_asserts = |file: &str,
                         removed: &mut Vec<(usize, String)>,
                         added_cnt: &mut usize,
                         out: &mut Vec<AuditFinding>| {
        if is_test_file(file) && removed.len() > *added_cnt {
            for (ln, snip) in removed.drain(..) {
                out.push(AuditFinding {
                    relative_path: file.to_string(),
                    line: ln,
                    category: "AI_DROPPED_ASSERT",
                    severity: "WARN",
                    snippet: snip,
                });
            }
        } else {
            removed.clear();
        }
        *added_cnt = 0;
    };

    for line in raw_diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush_asserts(&cur_file, &mut hunk_removed_asserts, &mut hunk_added_assert_count, &mut findings);
            cur_file = rest
                .split(" b/")
                .nth(1)
                .unwrap_or(rest)
                .trim_matches('"')
                .replace('\\', "/");
            prev_added_was_except = false;
            continue;
        }
        if line.starts_with("@@ ") {
            flush_asserts(&cur_file, &mut hunk_removed_asserts, &mut hunk_added_assert_count, &mut findings);
            prev_added_was_except = false;
            if let Some(plus) = line.split('+').nth(1) {
                let num = plus.split([',', ' ']).next().unwrap_or("1");
                new_ln = num.parse().unwrap_or(1);
            }
            continue;
        }
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if let Some(added) = line.strip_prefix('+') {
            let snip: String = added.trim().chars().take(120).collect();
            let has_secret = r.secret_openai.is_match(added)
                || r.secret_aws.is_match(added)
                || r.secret_github.is_match(added)
                || r.secret_pem.is_match(added)
                || r.secret_generic
                    .captures(added)
                    .and_then(|c| c.get(1))
                    .is_some_and(|m| !is_placeholder_secret(m.as_str()));
            if has_secret && !is_placeholder_secret(added) {
                findings.push(AuditFinding {
                    relative_path: cur_file.clone(),
                    line: new_ln,
                    category: "SECRET",
                    severity: "HIGH",
                    snippet: snip.clone(),
                });
            }
            if r.debug_leftover.is_match(added) {
                findings.push(AuditFinding {
                    relative_path: cur_file.clone(),
                    line: new_ln,
                    category: "DEBUG_LEFTOVER",
                    severity: "WARN",
                    snippet: snip.clone(),
                });
            }
            if r.skip_test.is_match(added) {
                findings.push(AuditFinding {
                    relative_path: cur_file.clone(),
                    line: new_ln,
                    category: "AI_SKIP_TEST",
                    severity: "WARN",
                    snippet: snip.clone(),
                });
            }
            if is_test_file(&cur_file) && r.assert_stmt.is_match(added) {
                hunk_added_assert_count += 1;
            }
            let trimmed = added.trim();
            if r.swallow_py_inline.is_match(added)
                || r.swallow_js_inline.is_match(added)
                || (prev_added_was_except && (trimmed == "pass" || trimmed == "..."))
            {
                findings.push(AuditFinding {
                    relative_path: cur_file.clone(),
                    line: new_ln,
                    category: "AI_SWALLOWED_EXC",
                    severity: "WARN",
                    snippet: snip.clone(),
                });
            }
            prev_added_was_except = trimmed.starts_with("except") && trimmed.ends_with(':');
            if r.suppress_check.is_match(added) {
                findings.push(AuditFinding {
                    relative_path: cur_file.clone(),
                    line: new_ln,
                    category: "AI_SUPPRESS_CHECK",
                    severity: "INFO",
                    snippet: snip,
                });
            }
            new_ln += 1;
        } else if let Some(removed) = line.strip_prefix('-') {
            prev_added_was_except = false;
            if is_test_file(&cur_file) && r.assert_stmt.is_match(removed) {
                hunk_removed_asserts.push((new_ln.max(1), removed.trim().chars().take(120).collect()));
            }
        } else if line.starts_with(' ') {
            prev_added_was_except = false;
            new_ln += 1;
        }
    }
    flush_asserts(&cur_file, &mut hunk_removed_asserts, &mut hunk_added_assert_count, &mut findings);

    let high_count = findings.iter().filter(|f| f.severity == "HIGH").count();
    let warn_count = findings.iter().filter(|f| f.severity == "WARN").count();
    let info_count = findings.iter().filter(|f| f.severity == "INFO").count();
    PreCommitAuditReport {
        elapsed_ms: 0,
        high_count,
        warn_count,
        info_count,
        findings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_catches_all_six_categories_and_skips_placeholders() {
        let diff = "\
diff --git a/app.py b/app.py
@@ -1,2 +1,10 @@
+api_key = \"sk-proj-1234567890abcdef1234567890\"
+dummy_key = \"EXAMPLE_DUMMY_KEY_1234567890\"
+breakpoint()
+try:
+    work()
+except Exception:
+    pass
+x = 1  # type: ignore
diff --git a/tests/test_app.py b/tests/test_app.py
@@ -1,3 +1,3 @@
+@pytest.mark.skip(reason=\"later\")
 def test_one():
-    assert 1 == 1
+    return True
";
        let rep = audit_unified_diff(diff);
        let cats: Vec<&str> = rep.findings.iter().map(|f| f.category).collect();
        assert_eq!(rep.high_count, 1);
        assert!(cats.contains(&"SECRET"));
        assert!(cats.contains(&"DEBUG_LEFTOVER"));
        assert!(cats.contains(&"AI_SWALLOWED_EXC"));
        assert!(cats.contains(&"AI_SUPPRESS_CHECK"));
        assert!(cats.contains(&"AI_SKIP_TEST"));
        assert!(cats.contains(&"AI_DROPPED_ASSERT"));
    }
}

//! Bounded JUnit report parsing for controlled test runs.

use crate::runner::{TestCaseItem, TestReportSummary};
use ae_domain::error::{DomainError, ErrorCode};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const MAX_REPORT_BYTES: usize = 1024 * 1024;
const MAX_CASES: usize = 2000;
const MAX_NESTING_DEPTH: usize = 64;
const COUNTERS: [&str; 4] = ["tests", "failures", "errors", "skipped"];

pub fn parse_junit_file(path: &Path) -> Result<TestReportSummary, DomainError> {
    let file = File::open(path).map_err(|error| {
        let code = if error.kind() == std::io::ErrorKind::NotFound {
            ErrorCode::NotFound
        } else {
            ErrorCode::StorageError
        };
        DomainError::new(code, format!("test report unavailable: {error}"))
    })?;
    let mut bytes = Vec::new();
    file.take((MAX_REPORT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| DomainError::new(ErrorCode::StorageError, format!("test report read failed: {error}")))?;
    if bytes.len() > MAX_REPORT_BYTES {
        return Err(invalid("test report exceeds 1 MiB safety limit"));
    }
    let xml = std::str::from_utf8(&bytes).map_err(|_| invalid("test report is not valid UTF-8"))?;
    parse_junit_xml(xml)
}

struct Suite {
    is_wrapper: bool,
    declared: [Option<u64>; 4],
    actual: [u64; 4],
}

impl Suite {
    fn new(tag: &BytesStart<'_>, is_wrapper: bool) -> Result<Self, DomainError> {
        let mut declared = [(!is_wrapper).then_some(0); 4];
        declared[0] = None;
        for attr in tag.attributes() {
            let attr = attr.map_err(|error| invalid(format!("invalid JUnit attribute: {error}")))?;
            if let Some(index) = COUNTERS.iter().position(|name| *name == attr.key.as_ref()) {
                let value = attr.normalized_value(XmlVersion::Implicit1_0)
                    .map_err(|_| invalid("invalid JUnit counter"))?;
                declared[index] = Some(value.parse().map_err(|_| invalid("invalid JUnit counter"))?);
            }
        }
        if !is_wrapper && declared[0].is_none() {
            return Err(invalid("missing tests counter in JUnit suite"));
        }
        Ok(Self { is_wrapper, declared, actual: [0; 4] })
    }

    fn finish(self) -> Result<[u64; 4], DomainError> {
        for ((name, declared), counted) in COUNTERS.into_iter().zip(self.declared).zip(self.actual) {
            if let Some(expected) = declared && expected != counted {
                return Err(invalid(format!(
                    "JUnit {name} counter disagrees with testcase details (declared {expected}, counted {counted})"
                )));
            }
        }
        Ok(self.actual)
    }
}

enum Element {
    Suite(Suite),
    Case(TestCaseItem),
    Other,
}

pub fn parse_junit_xml(xml: &str) -> Result<TestReportSummary, DomainError> {
    if xml.len() > MAX_REPORT_BYTES {
        return Err(invalid("test report exceeds 1 MiB safety limit"));
    }
    let mut reader = Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut elements = Vec::new();
    let mut cases = Vec::new();
    let mut found_suite = false;
    let mut document_counts = None;
    loop {
        match reader.read_event().map_err(|error| invalid(format!("malformed JUnit XML: {error}")))? {
            Event::Start(tag) => {
                if elements.len() >= MAX_NESTING_DEPTH {
                    return Err(invalid("JUnit XML exceeds maximum nesting depth"));
                }
                let name = tag.name();
                let element = match (name.as_ref(), elements.last_mut()) {
                    ("testsuites", None) if document_counts.is_none() => Element::Suite(Suite::new(&tag, true)?),
                    ("testsuite", Some(Element::Suite(_)) | None) if document_counts.is_none() => {
                        found_suite = true;
                        Element::Suite(Suite::new(&tag, false)?)
                    }
                    ("testcase", Some(Element::Suite(suite))) if !suite.is_wrapper => Element::Case(testcase(&tag)?),
                    ("failure" | "error" | "skipped", Some(Element::Case(case))) => {
                        if case.status != "passed" {
                            return Err(invalid("multiple outcomes for one JUnit testcase"));
                        }
                        case.status = match name.as_ref() {
                            "failure" => "failed",
                            "error" => "error",
                            _ => "skipped",
                        }.to_owned();
                        Element::Other
                    }
                    ("testsuites" | "testsuite" | "testcase" | "failure" | "error" | "skipped", _) | (_, None) => {
                        return Err(invalid("unexpected element in JUnit report"));
                    }
                    _ => Element::Other,
                };
                elements.push(element);
            }
            Event::End(_) => match elements.pop().ok_or_else(|| invalid("unexpected JUnit closing tag"))? {
                Element::Suite(suite) => {
                    let actual = suite.finish()?;
                    if let Some(Element::Suite(parent)) = elements.last_mut() {
                        for (parent_count, child_count) in parent.actual.iter_mut().zip(actual) {
                            *parent_count += child_count;
                        }
                    } else {
                        document_counts = Some(actual);
                    }
                }
                Element::Case(case) => {
                    let Some(Element::Suite(suite)) = elements.last_mut() else {
                        return Err(invalid("JUnit testcase is outside a testsuite"));
                    };
                    suite.actual[0] += 1;
                    suite.actual[1] += u64::from(case.status == "failed");
                    suite.actual[2] += u64::from(case.status == "error");
                    suite.actual[3] += u64::from(case.status == "skipped");
                    if cases.len() < MAX_CASES {
                        cases.push(case);
                    }
                }
                Element::Other => {}
            },
            Event::DocType(_) => {
                return Err(DomainError::new(ErrorCode::PermissionDenied, "DTD declarations are forbidden in test reports"));
            }
            Event::Text(text) if elements.is_empty() && !text.as_ref().bytes().all(|byte| byte.is_ascii_whitespace()) => {
                return Err(invalid("unexpected text outside the JUnit document"));
            }
            Event::CData(_) | Event::GeneralRef(_) if elements.is_empty() => {
                return Err(invalid("unexpected data outside the JUnit document"));
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !found_suite || !elements.is_empty() {
        return Err(invalid("JUnit report requires a complete testsuite"));
    }
    let [total, failed, errors, skipped] = document_counts.ok_or_else(|| invalid("missing JUnit suite counters"))?;
    Ok(TestReportSummary { total, passed: total - failed - errors - skipped, failed, errors, skipped, cases })
}

fn testcase(tag: &BytesStart<'_>) -> Result<TestCaseItem, DomainError> {
    let mut case = TestCaseItem { classname: String::new(), name: String::new(), status: "passed".into() };
    for attr in tag.attributes() {
        let attr = attr.map_err(|error| invalid(format!("invalid JUnit attribute: {error}")))?;
        let field = match attr.key.as_ref() {
            "classname" => &mut case.classname,
            "name" => &mut case.name,
            _ => continue,
        };
        *field = attr.normalized_value(XmlVersion::Implicit1_0)
            .map_err(|error| invalid(format!("invalid JUnit testcase attribute: {error}")))?.into_owned();
    }
    Ok(case)
}

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::new(ErrorCode::InvalidArgument, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{RunStatus, TestStatus, evaluate_verdict};

    #[test]
    fn inconsistent_reports_cannot_prove_a_pass() {
        for xml in [
            r#"<testsuite tests="1"/>"#,
            r#"<testsuite tests="1" failures="0"><testcase name="a"><failure/></testcase></testsuite>"#,
            r#"<testsuite tests="1" errors="0"><testcase name="a"><error/></testcase></testsuite>"#,
            r#"<testsuite tests="1" skipped="0"><testcase name="a"><skipped/></testcase></testsuite>"#,
            r#"<testsuites tests="2"><testsuite tests="1"><testcase name="a"/></testsuite></testsuites>"#,
            r#"<testsuites><testsuite tests="0"><testcase name="a"/></testsuite><testsuite tests="1"/></testsuites>"#,
        ] {
            let error = parse_junit_xml(xml).unwrap_err();
            assert!(error.message.contains("disagrees with testcase details"), "{error:?}");
            for (exit, expected_run) in [(0, RunStatus::Succeeded), (1, RunStatus::Failed)] {
                let (run, tests, reason, _) = evaluate_verdict(Some(exit), false, false, None, Some(&error));
                assert_eq!(run, expected_run);
                assert_eq!(tests, TestStatus::Unknown);
                assert!(reason.contains("disagrees with testcase details"));
            }
        }
    }

    #[test]
    fn structure_distinguishes_case_outcomes_from_log_text() {
        let report = parse_junit_xml(
            r#"<testsuites tests="2" failures="1"><testsuite tests="2" failures="1">
              <testcase name="first &gt; last"><system-out><![CDATA[<failure/>]]></system-out></testcase>
              <testcase name="second"><failure message="assertion failed"/></testcase>
            </testsuite></testsuites>"#,
        ).unwrap();
        assert_eq!((report.total, report.passed, report.failed), (2, 1, 1));
        assert_eq!(report.cases[0].name, "first > last");
        assert_eq!(report.cases[0].status, "passed");
        assert_eq!(report.cases[1].status, "failed");
        assert!(parse_junit_xml(r#"<testsuite tests="1"><testcase name="a"/></testsuites>"#).is_err());
        assert!(parse_junit_xml(r#"<testsuite tests="1"><testcase name="a"/>"#).is_err());
    }

    #[test]
    fn counters_include_cases_beyond_display_limit() {
        let xml = format!(r#"<testsuite tests="{}">{}</testsuite>"#, MAX_CASES + 1,
            r#"<testcase name="ok"/>"#.repeat(MAX_CASES + 1));
        let report = parse_junit_xml(&xml).unwrap();
        assert_eq!(report.passed, (MAX_CASES + 1) as u64);
        assert_eq!(report.cases.len(), MAX_CASES);
    }

    #[test]
    fn excessive_nesting_and_oversized_multibyte_file_are_rejected_cleanly() {
        let deep = format!(
            r#"<testsuite tests="0">{}{}</testsuite>"#,
            "<a>".repeat(MAX_NESTING_DEPTH),
            "</a>".repeat(MAX_NESTING_DEPTH),
        );
        let err = parse_junit_xml(&deep).unwrap_err();
        assert!(err.message.contains("maximum nesting depth"), "{err:?}");

        let path = std::env::temp_dir().join(format!("ae-junit-oversize-{}.xml", std::process::id()));
        let mut payload = Vec::with_capacity(MAX_REPORT_BYTES + 64);
        payload.extend_from_slice(br#"<testsuite tests="0"><!--"#);
        while payload.len() < MAX_REPORT_BYTES - 1 {
            payload.push(b'a');
        }
        payload.extend_from_slice("中".as_bytes()); // straddles MAX_REPORT_BYTES+1 boundary
        payload.extend_from_slice(br#"--></testsuite>"#);
        std::fs::write(&path, &payload).unwrap();
        let file_err = parse_junit_file(&path).unwrap_err();
        let _ = std::fs::remove_file(&path);
        assert!(file_err.message.contains("exceeds 1 MiB"), "{file_err:?}");
    }
}

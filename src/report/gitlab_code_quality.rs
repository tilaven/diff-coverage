use std::io::Write;

use serde::{Serialize, Serializer};

use super::{write_json, CoverageReport, ReportGenerator};

pub struct GitlabReportGenerator;

#[derive(Serialize)]
struct CodeQualityIssue<'a> {
    description: String,
    check_name: &'static str,
    fingerprint: String,
    severity: &'static str,
    location: IssueLocation<'a>,
}

#[derive(Serialize)]
struct IssueLocation<'a> {
    path: &'a str,
    lines: IssueLines,
}

#[derive(Serialize)]
struct IssueLines {
    begin: u32,
    end: u32,
}

/// The issues of a report as a JSON list. They are made one by one while they are written,
/// because a large diff can have hundreds of thousands of them.
struct Issues<'a>(&'a CoverageReport);

impl Serialize for Issues<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.uncovered_files.iter().flat_map(|file| {
            file.uncovered_lines
                .iter()
                .map(|&line| issue_for(&file.path, line))
        }))
    }
}

fn issue_for(path: &str, line: u32) -> CodeQualityIssue<'_> {
    CodeQualityIssue {
        description: format!("Uncovered changed line {line}."),
        check_name: "uncovered-changed-line",
        fingerprint: fingerprint_for(path, line),
        severity: "minor",
        location: IssueLocation {
            path,
            lines: IssueLines {
                begin: line,
                end: line,
            },
        },
    }
}

impl ReportGenerator for GitlabReportGenerator {
    fn write_report(&self, report: &CoverageReport, out: &mut dyn Write) -> Result<(), String> {
        write_json(&Issues(report), out)
    }
}

/// FNV-1a 64 of the path, a NUL and the line. Written out here because GitLab
/// compares fingerprints between runs, so they must not change with the toolchain.
fn fingerprint_for(path: &str, line: u32) -> String {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;

    let hash = path
        .bytes()
        .chain([0])
        .chain(line.to_string().bytes())
        .fold(OFFSET_BASIS, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(PRIME)
        });
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::GitlabReportGenerator;
    use crate::report::ReportGenerator;
    use crate::report::{CoverageReport, UncoveredFile};
    use serde_json::Value;

    #[test]
    fn writes_gitlab_code_quality_json() {
        let report = CoverageReport {
            total_changed: 2,
            total_covered: 0,
            uncovered_files: vec![UncoveredFile {
                path: "src/foo.rs".to_string(),
                uncovered_lines: vec![3, 7],
                covered_lines: 0,
                changed_lines: 2,
            }],
            skipped_files: Vec::new(),
        };

        let mut out = Vec::new();
        GitlabReportGenerator
            .write_report(&report, &mut out)
            .expect("write report");

        let content = String::from_utf8(out).expect("utf8");
        assert!(content.ends_with('\n'));
        let payload: Vec<Value> = serde_json::from_str(&content).expect("parse json");
        assert_eq!(payload.len(), 2);

        let first = payload[0].as_object().expect("issue object");
        let description = first
            .get("description")
            .and_then(Value::as_str)
            .expect("description");
        assert!(description.contains("Uncovered changed line"));
        assert_eq!(first["check_name"], "uncovered-changed-line");
        let severity = first
            .get("severity")
            .and_then(Value::as_str)
            .expect("severity");
        assert_eq!(severity, "minor");

        let fingerprint = first
            .get("fingerprint")
            .and_then(Value::as_str)
            .expect("fingerprint");
        // FNV-1a 64 of "src/foo.rs\x003".
        assert_eq!(fingerprint, "5e5d1ede681b6b0e");

        let location = first
            .get("location")
            .and_then(Value::as_object)
            .expect("location");
        let path_value = location
            .get("path")
            .and_then(Value::as_str)
            .expect("location path");
        assert_eq!(path_value, "src/foo.rs");
        let lines = location
            .get("lines")
            .and_then(Value::as_object)
            .expect("lines");
        assert_eq!(lines.get("begin").and_then(Value::as_u64), Some(3));
        assert_eq!(lines.get("end").and_then(Value::as_u64), Some(3));
    }

    #[test]
    fn keeps_the_layout_of_the_file() {
        let file = |path: &str, uncovered_lines| UncoveredFile {
            path: path.to_string(),
            uncovered_lines,
            covered_lines: 0,
            changed_lines: 2,
        };
        let mut report = CoverageReport {
            total_changed: 0,
            total_covered: 0,
            uncovered_files: Vec::new(),
            skipped_files: Vec::new(),
        };
        let render = |report: &CoverageReport| {
            let mut out = Vec::new();
            GitlabReportGenerator
                .write_report(report, &mut out)
                .expect("write report");
            String::from_utf8(out).expect("utf8")
        };
        assert_eq!(render(&report), "[]\n");

        report.uncovered_files = vec![file("a\"b.rs", vec![3]), file("c.rs", vec![7])];
        let text = render(&report);
        assert!(text.starts_with(
            r#"[
  {
    "description": "Uncovered changed line 3.",
    "check_name": "uncovered-changed-line",
    "fingerprint": ""#
        ));
        assert!(text.ends_with(
            r#"",
    "severity": "minor",
    "location": {
      "path": "c.rs",
      "lines": {
        "begin": 7,
        "end": 7
      }
    }
  }
]
"#
        ));
        assert!(text.contains(r#""path": "a\"b.rs","#));
    }
}

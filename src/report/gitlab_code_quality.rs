use std::io::Write;

use super::{CoverageReport, ReportGenerator, UncoveredFile};
use crate::util::io::PieceWriter;

pub struct GitlabReportGenerator;

impl ReportGenerator for GitlabReportGenerator {
    fn write_report(&self, report: &CoverageReport, out: &mut dyn Write) -> Result<(), String> {
        let mut out = PieceWriter::new(out);
        write_issues(&report.uncovered_files, &mut out)
            .and_then(|()| out.flush())
            .map_err(|err| err.to_string())
    }
}

/// Writes one issue per uncovered line as a JSON list.
///
/// A large diff can have hundreds of thousands of issues that differ in a few places only.
/// So the text around those is written here instead of by `serde_json`, which would take
/// every name and value on its own.
fn write_issues(files: &[UncoveredFile], out: &mut impl Write) -> std::io::Result<()> {
    write!(out, "[")?;
    let mut separator = "";
    for file in files {
        // With its quotes, and escaped where needed.
        let path = serde_json::to_string(&file.path)?;
        let path_hash = fnv1a(FNV_OFFSET_BASIS, file.path.bytes().chain([0]));
        for line in &file.uncovered_lines {
            // GitLab compares fingerprints between runs, so they must never change.
            let fingerprint = fnv1a(path_hash, line.to_string().bytes());
            write!(
                out,
                r#"{separator}
  {{
    "description": "Uncovered changed line {line}.",
    "check_name": "uncovered-changed-line",
    "fingerprint": "{fingerprint:016x}",
    "severity": "minor",
    "location": {{
      "path": {path},
      "lines": {{
        "begin": {line},
        "end": {line}
      }}
    }}
  }}"#
            )?;
            separator = ",";
        }
    }
    // An empty list is written as `[]`.
    let end = if separator.is_empty() { "]" } else { "\n]" };
    writeln!(out, "{end}")
}

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

/// Continues an FNV-1a 64 hash with more bytes. Written out here because the hashes of the
/// standard library may change with the toolchain.
fn fnv1a(hash: u64, bytes: impl Iterator<Item = u8>) -> u64 {
    const PRIME: u64 = 0x0100_0000_01b3;
    bytes.fold(hash, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(PRIME)
    })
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
                covered_line_numbers: Vec::new(),
            }],
            covered_files: Vec::new(),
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
            covered_line_numbers: Vec::new(),
        };
        let mut report = CoverageReport {
            total_changed: 0,
            total_covered: 0,
            uncovered_files: Vec::new(),
            covered_files: Vec::new(),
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

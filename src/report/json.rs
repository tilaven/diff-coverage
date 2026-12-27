use std::io::Write;

use serde::Serialize;

use super::{write_json, CoverageReport, ReportGenerator};

#[derive(Serialize)]
struct JsonReport<'a> {
    total_changed: usize,
    total_covered: usize,
    coverage_percent: f64,
    uncovered_files: Vec<UncoveredLines<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<FileCoverage<'a>>>,
}

#[derive(Serialize)]
struct UncoveredLines<'a> {
    path: &'a str,
    uncovered_lines: &'a [u32],
}

/// A file with measured changed lines, whether they are covered or not.
#[derive(Serialize)]
struct FileCoverage<'a> {
    path: &'a str,
    coverage_percent: f64,
    covered_lines: &'a [u32],
    uncovered_lines: &'a [u32],
}

pub struct JsonReportGenerator {
    /// Whether to list the covered files and lines too. Needs a report that lists them.
    pub all_files: bool,
}

impl ReportGenerator for JsonReportGenerator {
    fn write_report(&self, report: &CoverageReport, out: &mut dyn Write) -> Result<(), String> {
        write_json(&payload_for(report, self.all_files), out)
    }
}

fn payload_for(report: &CoverageReport, all_files: bool) -> JsonReport<'_> {
    let uncovered_files = report
        .uncovered_files
        .iter()
        .map(|file| UncoveredLines {
            path: &file.path,
            uncovered_lines: &file.uncovered_lines,
        })
        .collect();
    let not_covered = report.uncovered_files.iter().map(|file| FileCoverage {
        path: &file.path,
        coverage_percent: file.coverage_percent(),
        covered_lines: &file.covered_line_numbers,
        uncovered_lines: &file.uncovered_lines,
    });
    let covered = report.covered_files.iter().map(|file| FileCoverage {
        path: &file.path,
        coverage_percent: 100.0,
        covered_lines: &file.covered_line_numbers,
        uncovered_lines: &[],
    });
    JsonReport {
        total_changed: report.total_changed,
        total_covered: report.total_covered,
        coverage_percent: report.coverage_percent(),
        uncovered_files,
        files: all_files.then(|| not_covered.chain(covered).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::JsonReportGenerator;
    use crate::report::ReportGenerator;
    use crate::report::{CoverageReport, CoveredFile, UncoveredFile};
    use serde_json::{json, Value};

    #[test]
    fn writes_simple_json_report() {
        let report = CoverageReport {
            total_changed: 5,
            total_covered: 3,
            uncovered_files: vec![UncoveredFile {
                path: "src/foo.rs".to_string(),
                uncovered_lines: vec![2, 3],
                covered_lines: 2,
                changed_lines: 4,
                covered_line_numbers: vec![1, 4],
            }],
            covered_files: vec![CoveredFile {
                path: "src/ok.rs".to_string(),
                covered_line_numbers: vec![7],
            }],
            skipped_files: Vec::new(),
        };

        let write = |all_files| {
            let mut out = Vec::new();
            JsonReportGenerator { all_files }
                .write_report(&report, &mut out)
                .expect("write report");
            let content = String::from_utf8(out).expect("utf8");
            assert!(content.ends_with('\n'));
            serde_json::from_str::<Value>(&content).expect("parse json")
        };
        let mut expected = json!({
            "total_changed": 5,
            "total_covered": 3,
            "coverage_percent": 60.0,
            "uncovered_files": [{"path": "src/foo.rs", "uncovered_lines": [2, 3]}],
        });
        assert_eq!(write(false), expected);

        expected["files"] = json!([
            {
                "path": "src/foo.rs",
                "coverage_percent": 50.0,
                "covered_lines": [1, 4],
                "uncovered_lines": [2, 3],
            },
            {
                "path": "src/ok.rs",
                "coverage_percent": 100.0,
                "covered_lines": [7],
                "uncovered_lines": [],
            },
        ]);
        assert_eq!(write(true), expected);
    }
}

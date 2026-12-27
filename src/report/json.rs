use std::io::Write;

use serde::Serialize;

use super::{write_json, CoverageReport, ReportGenerator};

#[derive(Serialize)]
struct JsonReport<'a> {
    total_changed: usize,
    total_covered: usize,
    coverage_percent: f64,
    uncovered_files: Vec<JsonFile<'a>>,
}

#[derive(Serialize)]
struct JsonFile<'a> {
    path: &'a str,
    uncovered_lines: &'a [u32],
}

pub struct JsonReportGenerator;

impl ReportGenerator for JsonReportGenerator {
    fn write_report(&self, report: &CoverageReport, out: &mut dyn Write) -> Result<(), String> {
        write_json(&payload_for(report), out)
    }
}

fn payload_for(report: &CoverageReport) -> JsonReport<'_> {
    let uncovered_files = report
        .uncovered_files
        .iter()
        .map(|file| JsonFile {
            path: &file.path,
            uncovered_lines: &file.uncovered_lines,
        })
        .collect();
    JsonReport {
        total_changed: report.total_changed,
        total_covered: report.total_covered,
        coverage_percent: report.coverage_percent(),
        uncovered_files,
    }
}

#[cfg(test)]
mod tests {
    use super::JsonReportGenerator;
    use crate::report::ReportGenerator;
    use crate::report::{CoverageReport, UncoveredFile};
    use serde_json::Value;

    #[test]
    fn writes_simple_json_report() {
        let report = CoverageReport {
            total_changed: 4,
            total_covered: 2,
            uncovered_files: vec![UncoveredFile {
                path: "src/foo.rs".to_string(),
                uncovered_lines: vec![2, 3],
                covered_lines: 2,
                changed_lines: 4,
            }],
            covered_files: Vec::new(),
            skipped_files: Vec::new(),
        };

        let mut out = Vec::new();
        JsonReportGenerator
            .write_report(&report, &mut out)
            .expect("write report");

        let content = String::from_utf8(out).expect("utf8");
        assert!(content.ends_with('\n'));
        let payload: Value = serde_json::from_str(&content).expect("parse json");
        assert_eq!(payload["total_changed"], 4);
        assert_eq!(payload["total_covered"], 2);
        assert!(payload["coverage_percent"].as_f64().is_some());
        assert_eq!(payload["uncovered_files"][0]["path"], "src/foo.rs");
        assert_eq!(payload["uncovered_files"][0]["uncovered_lines"][0], 2);
    }
}

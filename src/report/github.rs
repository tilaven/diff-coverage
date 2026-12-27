use std::io::Write;

use super::{format_line_range, line_ranges, CoverageReport, ReportGenerator};
use crate::cli::AnnotationLevel;
use crate::util::io::PieceWriter;

/// Writes workflow commands. GitHub Actions reads them from the output of a step and shows
/// each one as an annotation next to the code. The format is described in
/// <https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-commands>.
pub struct GithubReportGenerator {
    pub level: AnnotationLevel,
}

impl ReportGenerator for GithubReportGenerator {
    fn write_report(&self, report: &CoverageReport, out: &mut dyn Write) -> Result<(), String> {
        write_annotations(report, self.level, out).map_err(|err| err.to_string())
    }
}

fn write_annotations(
    report: &CoverageReport,
    level: AnnotationLevel,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    let command = match level {
        AnnotationLevel::Notice => "notice",
        AnnotationLevel::Warning => "warning",
        AnnotationLevel::Error => "error",
    };
    let mut out = PieceWriter::new(out);
    for file in &report.uncovered_files {
        let path = escape_property(&file.path);
        // GitHub shows only a few annotations of each step, so neighbors share one.
        for (first, last) in line_ranges(&file.uncovered_lines) {
            let noun = if first == last { "Line" } else { "Lines" };
            let lines = format_line_range((first, last));
            writeln!(
                out,
                "::{command} file={path},line={first},endLine={last},title=Missing coverage::{noun} {lines} not covered by tests"
            )?;
        }
    }
    out.flush()
}

/// Escapes what would end a property. Without this a file name with a line end could
/// start a workflow command of its own.
fn escape_property(value: &str) -> String {
    value
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
        .replace(':', "%3A")
        .replace(',', "%2C")
}

#[cfg(test)]
mod tests {
    use super::GithubReportGenerator;
    use crate::cli::AnnotationLevel;
    use crate::report::{CoverageReport, ReportGenerator, UncoveredFile};

    fn annotations(path: &str, uncovered_lines: &[u32], level: AnnotationLevel) -> String {
        let report = CoverageReport {
            total_changed: uncovered_lines.len(),
            total_covered: 0,
            uncovered_files: vec![UncoveredFile {
                path: path.to_string(),
                uncovered_lines: uncovered_lines.to_vec(),
                covered_lines: 0,
                changed_lines: uncovered_lines.len(),
                covered_line_numbers: Vec::new(),
            }],
            covered_files: Vec::new(),
            skipped_files: Vec::new(),
        };
        let mut out = Vec::new();
        GithubReportGenerator { level }
            .write_report(&report, &mut out)
            .expect("write report");
        String::from_utf8(out).expect("utf8")
    }

    #[test]
    fn writes_one_annotation_for_neighboring_lines() {
        assert_eq!(
            annotations("src/a.rs", &[2, 5, 6, 7], AnnotationLevel::Warning),
            "::warning file=src/a.rs,line=2,endLine=2,title=Missing coverage::Line 2 not covered by tests\n\
             ::warning file=src/a.rs,line=5,endLine=7,title=Missing coverage::Lines 5-7 not covered by tests\n"
        );
    }

    #[test]
    fn writes_the_requested_level() {
        assert!(annotations("a", &[1], AnnotationLevel::Notice).starts_with("::notice "));
        assert!(annotations("a", &[1], AnnotationLevel::Error).starts_with("::error "));
    }

    #[test]
    fn keeps_special_characters_of_a_path_in_the_path() {
        let output = annotations("a,b:c%\r\n::error::x", &[1], AnnotationLevel::Warning);
        assert_eq!(output.lines().count(), 1);
        assert!(
            output.starts_with("::warning file=a%2Cb%3Ac%25%0D%0A%3A%3Aerror%3A%3Ax,line=1,"),
            "{output}"
        );
    }
}

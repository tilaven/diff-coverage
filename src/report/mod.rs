pub mod console;
pub mod github;
pub mod gitlab_code_quality;
#[allow(dead_code)]
pub mod highlight;
pub mod html;
pub mod json;
pub mod markdown;
pub mod snippets;
pub mod summary;

use std::io::Write;

use serde::Serialize;

use crate::util::io::PieceWriter;

pub use console::CliReportGenerator;
pub use github::GithubReportGenerator;
pub use gitlab_code_quality::GitlabReportGenerator;
pub use html::HtmlReportGenerator;
pub use json::JsonReportGenerator;
pub use markdown::MarkdownReportGenerator;
pub use snippets::SourceDirs;
pub use summary::SummaryReportGenerator;

#[derive(Debug)]
pub struct CoverageReport {
    pub total_changed: usize,
    pub total_covered: usize,
    pub uncovered_files: Vec<UncoveredFile>,
    /// The files whose measured changed lines are all covered.
    pub covered_files: Vec<CoveredFile>,
    pub skipped_files: Vec<SkippedFile>,
}

#[derive(Debug)]
pub struct UncoveredFile {
    pub path: String,
    pub uncovered_lines: Vec<u32>,
    pub covered_lines: usize,
    pub changed_lines: usize,
    /// Empty unless the report was asked to list them.
    pub covered_line_numbers: Vec<u32>,
}

#[derive(Debug)]
pub struct CoveredFile {
    pub path: String,
    /// Empty unless the report was asked to list them.
    pub covered_line_numbers: Vec<u32>,
}

#[derive(Debug)]
pub struct SkippedFile {
    pub path: String,
    pub pattern: String,
}

impl CoverageReport {
    pub fn coverage_percent(&self) -> f64 {
        percent_of(self.total_covered, self.total_changed)
    }
}

impl UncoveredFile {
    pub fn coverage_percent(&self) -> f64 {
        percent_of(self.covered_lines, self.changed_lines)
    }
}

fn percent_of(covered: usize, changed: usize) -> f64 {
    if changed == 0 {
        100.0
    } else {
        (covered as f64 / changed as f64) * 100.0
    }
}

/// Writes a value as indented JSON with a final line end, without holding all of it in memory.
fn write_json<T: Serialize>(value: &T, out: &mut dyn Write) -> Result<(), String> {
    let mut out = PieceWriter::new(out);
    serde_json::to_writer_pretty(&mut out, value).map_err(|err| err.to_string())?;
    writeln!(out)
        .and_then(|()| out.flush())
        .map_err(|err| err.to_string())
}

/// Formats a coverage percentage truncated to two decimals, so that it never
/// reads higher than it is.
pub fn format_percent(percent: f64) -> String {
    // 57 / 100 * 100 is 56.99999999999999: the margin keeps it at 57.00.
    let hundredths = (percent * 100.0 + 1e-9).floor();
    format!("{:.2}%", hundredths / 100.0)
}

/// Formats a `--fail-under` value with two decimals, or in full if it has more.
pub fn format_threshold(threshold: f64) -> String {
    let short = format!("{threshold:.2}");
    if short.parse() == Ok(threshold) {
        format!("{short}%")
    } else {
        format!("{threshold}%")
    }
}

/// Joins sorted line numbers that follow each other into ranges of a first and a last line.
fn line_ranges(lines: &[u32]) -> Vec<(u32, u32)> {
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for &line in lines {
        match ranges.last_mut() {
            Some((_, last)) if last.checked_add(1) == Some(line) => *last = line,
            _ => ranges.push((line, line)),
        }
    }
    ranges
}

/// Writes a range of `line_ranges` the way people do: `3` or `3-5`.
fn format_line_range((first, last): (u32, u32)) -> String {
    if first == last {
        first.to_string()
    } else {
        format!("{first}-{last}")
    }
}

fn format_line_ranges(lines: &[u32]) -> String {
    let ranges: Vec<String> = line_ranges(lines)
        .into_iter()
        .map(format_line_range)
        .collect();
    ranges.join(", ")
}

pub trait ReportGenerator {
    fn write_report(&self, report: &CoverageReport, out: &mut dyn Write) -> Result<(), String>;
}

#[cfg(test)]
mod tests {
    use super::{format_line_ranges, format_percent, format_threshold};

    #[test]
    fn formats_line_ranges() {
        assert_eq!(format_line_ranges(&[]), "");
        assert_eq!(format_line_ranges(&[u32::MAX]), "4294967295");
        assert_eq!(format_line_ranges(&[1, 3, 5]), "1, 3, 5");
        assert_eq!(format_line_ranges(&[1, 2, 5]), "1-2, 5");
        assert_eq!(format_line_ranges(&[1, 2, 3, 5]), "1-3, 5");
        assert_eq!(format_line_ranges(&[1, 3, 5, 6, 7, 8, 9]), "1, 3, 5-9");
    }

    #[test]
    fn truncates_percentages() {
        assert_eq!(format_percent(79.997), "79.99%");
        assert_eq!(format_percent(99.999), "99.99%");
        assert_eq!(format_percent(200.0 / 3.0), "66.66%");
        assert_eq!(format_percent(0.0), "0.00%");
        assert_eq!(format_percent(100.0), "100.00%");
    }

    #[test]
    fn keeps_exact_percentages_despite_floating_point_error() {
        // 57 / 100 * 100 is 56.99999999999999.
        for total in [100u32, 200, 10_000] {
            for covered in 0..=total {
                let percent = f64::from(covered) / f64::from(total) * 100.0;
                let hundredths = u64::from(covered) * 10_000 / u64::from(total);
                assert_eq!(
                    format_percent(percent),
                    format!("{}.{:02}%", hundredths / 100, hundredths % 100),
                    "{covered}/{total}"
                );
            }
        }
    }

    #[test]
    fn does_not_round_thresholds() {
        assert_eq!(format_threshold(80.0), "80.00%");
        assert_eq!(format_threshold(82.5), "82.50%");
        assert_eq!(format_threshold(66.667), "66.667%");
    }
}

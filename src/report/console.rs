use std::io::{BufWriter, Write};

use owo_colors::OwoColorize;

use super::snippets::{Snippet, SourceDirs};
use super::{
    format_line_ranges, format_percent, write_parts, CoverageReport, ReportGenerator, UncoveredFile,
};

pub fn render_to<W: Write + ?Sized>(
    report: &CoverageReport,
    out: &mut W,
    use_color: bool,
) -> std::io::Result<()> {
    let percent = report.coverage_percent();
    let percent_text = format_percent(percent);
    let percent_display = if use_color {
        colorize_percent(&percent_text, percent)
    } else {
        percent_text
    };

    let mut out = BufWriter::new(out);
    writeln!(
        out,
        "Changed lines covered: {}/{}",
        report.total_covered, report.total_changed
    )?;

    if report.uncovered_files.is_empty() {
        let message = "All changed lines are covered.";
        if use_color {
            writeln!(out, "{}", message.green().bold())?;
        } else {
            writeln!(out, "{message}")?;
        }
    } else {
        writeln!(out)?;
        writeln!(out, "Uncovered files:")?;
        for file in &report.uncovered_files {
            let percent = file.coverage_percent();
            let percent_text = format_percent(percent);
            let percent_display = if use_color {
                colorize_percent(&percent_text, percent)
            } else {
                percent_text
            };
            let lines = format_line_ranges(&file.uncovered_lines);
            writeln!(out, "{} ({}): {}", file.path, percent_display, lines)?;
        }
    }

    if !report.skipped_files.is_empty() {
        writeln!(out)?;
        let header =
            "Skipped paths from uncovered line calculation (matched --skip-coverage-path):";
        if use_color {
            writeln!(out, "{}", header.yellow().bold())?;
        } else {
            writeln!(out, "{header}")?;
        }
        for skipped in &report.skipped_files {
            writeln!(out, "- {} (matched {})", skipped.path, skipped.pattern)?;
        }
    }

    writeln!(out)?;
    writeln!(out, "-------------")?;
    writeln!(out, "Coverage for changed lines: {percent_display}")?;
    out.flush()
}

/// Writes the code of the uncovered lines, marked with `!`.
fn render_snippets_to<W: Write + ?Sized>(
    report: &CoverageReport,
    sources: &SourceDirs,
    out: &mut W,
    use_color: bool,
) -> std::io::Result<()> {
    let mut out = BufWriter::new(out);
    let write_file = |file: &UncoveredFile, out: &mut dyn Write| {
        writeln!(out)?;
        writeln!(out, "--- {} ---", file.path)?;
        match sources.snippets(file) {
            Some(snippets) => {
                for (index, snippet) in snippets.iter().enumerate() {
                    if index > 0 {
                        writeln!(out, "...")?;
                    }
                    write_snippet(snippet, out, use_color)?;
                }
            }
            None => writeln!(out, "(source file not found)")?,
        }
        Ok(())
    };
    write_parts(&report.uncovered_files, write_file, &mut out)?;
    out.flush()
}

fn write_snippet(snippet: &Snippet, out: &mut dyn Write, use_color: bool) -> std::io::Result<()> {
    for line in &snippet.lines {
        let marker = if line.is_uncovered { '!' } else { ' ' };
        let text = format!("{marker} {:>5} | {}", line.number, line.text);
        if line.is_uncovered && use_color {
            writeln!(out, "{}", text.red())?;
        } else {
            writeln!(out, "{text}")?;
        }
    }
    Ok(())
}

pub struct CliReportGenerator<'a> {
    pub use_color: bool,
    /// Where to find the code of uncovered lines, if it is wanted.
    pub sources: Option<&'a SourceDirs>,
}

impl ReportGenerator for CliReportGenerator<'_> {
    fn write_report(&self, report: &CoverageReport, out: &mut dyn Write) -> Result<(), String> {
        render_to(report, out, self.use_color).map_err(|err| err.to_string())?;
        if let Some(sources) = self.sources {
            render_snippets_to(report, sources, out, self.use_color)
                .map_err(|err| err.to_string())?;
        }
        Ok(())
    }
}

pub(crate) fn colorize_percent(text: &str, percent: f64) -> String {
    if percent >= 90.0 {
        text.green().bold().to_string()
    } else if percent >= 70.0 {
        text.yellow().bold().to_string()
    } else {
        text.red().bold().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::render_to;
    use crate::report::{CoverageReport, SkippedFile};

    #[test]
    fn includes_skipped_paths() {
        let report = CoverageReport {
            total_changed: 1,
            total_covered: 1,
            uncovered_files: Vec::new(),
            covered_files: Vec::new(),
            skipped_files: vec![SkippedFile {
                path: "pkg/mongodb/client.go".to_string(),
                pattern: "^pkg/mongodb".to_string(),
            }],
        };

        let mut out = Vec::new();
        render_to(&report, &mut out, false).expect("render");
        let text = String::from_utf8(out).expect("utf8");

        assert!(text.contains("Skipped paths"));
        assert!(text.contains("pkg/mongodb/client.go"));
        assert!(text.contains("^pkg/mongodb"));
    }
}

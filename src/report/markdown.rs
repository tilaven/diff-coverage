use std::io::Write;

use memchr::memchr;

use super::snippets::Snippet;
use super::{
    format_line_ranges, format_percent, write_parts, CoverageReport, ReportGenerator, SourceDirs,
    UncoveredFile,
};
use crate::util::io::PieceWriter;

/// Writes a report for a pull request comment or the summary of a GitHub Actions job.
pub struct MarkdownReportGenerator<'a> {
    pub sources: &'a SourceDirs,
}

impl ReportGenerator for MarkdownReportGenerator<'_> {
    fn write_report(&self, report: &CoverageReport, out: &mut dyn Write) -> Result<(), String> {
        write_markdown(report, self.sources, out).map_err(|err| err.to_string())
    }
}

fn write_markdown(
    report: &CoverageReport,
    sources: &SourceDirs,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    let mut out = PieceWriter::new(out);
    writeln!(out, "# Diff coverage\n")?;
    if report.total_changed == 0 {
        writeln!(out, "No changed line has coverage information.")?;
    } else {
        writeln!(
            out,
            "**{}** of changed lines are covered ({}/{}).",
            format_percent(report.coverage_percent()),
            report.total_covered,
            report.total_changed
        )?;
        write_file_table(report, &mut out)?;
    }

    if !report.skipped_files.is_empty() {
        writeln!(out, "\nSkipped files (matched `--skip-coverage-path`):\n")?;
        for skipped in &report.skipped_files {
            let path = code_span(&skipped.path);
            writeln!(out, "- {path} (matched {})", code_span(&skipped.pattern))?;
        }
    }

    let write_file = |file: &UncoveredFile, out: &mut dyn Write| {
        writeln!(out, "\n## {}", code_span(&file.path))?;
        match sources.snippets(file) {
            Some(snippets) => snippets
                .iter()
                .try_for_each(|snippet| write_snippet(snippet, out)),
            None => writeln!(out, "\nSource file not found."),
        }
    };
    write_parts(&report.uncovered_files, write_file, &mut out)?;
    out.flush()
}

fn write_file_table(report: &CoverageReport, out: &mut dyn Write) -> std::io::Result<()> {
    writeln!(out, "\n| File | Coverage | Uncovered lines |")?;
    writeln!(out, "|---|---:|---|")?;
    for file in &report.uncovered_files {
        writeln!(
            out,
            "| {} | {} | {} |",
            table_cell(&file.path),
            format_percent(file.coverage_percent()),
            format_line_ranges(&file.uncovered_lines)
        )?;
    }
    for file in &report.covered_files {
        writeln!(out, "| {} | 100.00% | |", table_cell(&file.path))?;
    }
    Ok(())
}

/// Writes the code with the uncovered lines marked with `!`.
fn write_snippet(snippet: &Snippet, out: &mut dyn Write) -> std::io::Result<()> {
    // Backticks in the code must not end the block.
    let longest = snippet
        .lines
        .iter()
        .map(|line| longest_backticks(&line.text));
    let fence = "`".repeat(longest.max().unwrap_or(0).max(2) + 1);

    writeln!(out, "\n{fence}")?;
    for line in &snippet.lines {
        let marker = if line.is_uncovered { '!' } else { ' ' };
        writeln!(out, "{marker} {:>5} | {}", line.number, line.text)?;
    }
    writeln!(out, "{fence}")
}

/// Text that is shown as it is, whatever characters it has.
fn code_span(text: &str) -> String {
    // A line end would end the table row or the heading.
    let text = text.replace(char::is_control, "\u{fffd}");
    let quotes = "`".repeat(longest_backticks(&text) + 1);
    // Markdown removes these spaces. They keep the quotes apart from backticks in the text.
    let space = if text.contains('`') { " " } else { "" };
    format!("{quotes}{space}{text}{space}{quotes}")
}

/// Tables are split at `|` before anything else, even inside of code.
fn table_cell(text: &str) -> String {
    code_span(text).replace('|', "\\|")
}

fn longest_backticks(text: &str) -> usize {
    // Most lines have none, which is quicker to find out.
    if memchr(b'`', text.as_bytes()).is_none() {
        return 0;
    }
    text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{code_span, table_cell, write_snippet, MarkdownReportGenerator};
    use crate::report::snippets::{Snippet, SnippetLine};
    use crate::report::{
        CoverageReport, CoveredFile, ReportGenerator, SkippedFile, SourceDirs, UncoveredFile,
    };

    fn render(report: &CoverageReport) -> String {
        let sources = SourceDirs::find();
        let mut out = Vec::new();
        MarkdownReportGenerator { sources: &sources }
            .write_report(report, &mut out)
            .expect("write report");
        String::from_utf8(out).expect("utf8")
    }

    #[test]
    fn lists_all_files() {
        let report = CoverageReport {
            total_changed: 5,
            total_covered: 3,
            uncovered_files: vec![UncoveredFile {
                path: "no/such/file.rs".to_string(),
                uncovered_lines: vec![2, 3],
                covered_lines: 1,
                changed_lines: 3,
                covered_line_numbers: Vec::new(),
            }],
            covered_files: vec![CoveredFile {
                path: "src/ok.rs".to_string(),
                covered_line_numbers: Vec::new(),
            }],
            skipped_files: vec![SkippedFile {
                path: "vendor/x.rs".to_string(),
                pattern: "^vendor".to_string(),
            }],
        };
        assert_eq!(
            render(&report),
            "# Diff coverage

**60.00%** of changed lines are covered (3/5).

| File | Coverage | Uncovered lines |
|---|---:|---|
| `no/such/file.rs` | 33.33% | 2-3 |
| `src/ok.rs` | 100.00% | |

Skipped files (matched `--skip-coverage-path`):

- `vendor/x.rs` (matched `^vendor`)

## `no/such/file.rs`

Source file not found.
"
        );
    }

    #[test]
    fn says_when_nothing_was_measured() {
        let report = CoverageReport {
            total_changed: 0,
            total_covered: 0,
            uncovered_files: Vec::new(),
            covered_files: Vec::new(),
            skipped_files: Vec::new(),
        };
        assert_eq!(
            render(&report),
            "# Diff coverage\n\nNo changed line has coverage information.\n"
        );
    }

    #[test]
    fn code_cannot_end_its_block() {
        let line = |number, text: &str, is_uncovered| SnippetLine {
            number,
            text: text.to_string(),
            is_uncovered,
            is_covered: false,
            tokens: Vec::new(),
        };
        let snippet = Snippet {
            lines: vec![line(9, "````", false), line(10, "# x", true)],
        };
        let mut out = Vec::new();
        write_snippet(&snippet, &mut out).expect("write");
        assert_eq!(
            String::from_utf8(out).expect("utf8"),
            "\n`````\n      9 | ````\n!    10 | # x\n`````\n"
        );
    }

    #[test]
    fn shows_any_path_as_it_is() {
        assert_eq!(code_span("a_b*.rs"), "`a_b*.rs`");
        assert_eq!(code_span("a`b``"), "``` a`b`` ```");
        assert_eq!(code_span("a\n# b"), "`a\u{fffd}# b`");
        assert_eq!(table_cell("a|b"), "`a\\|b`");
    }
}

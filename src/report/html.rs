use std::io::Write;

use super::snippets::Snippet;
use super::{format_line_ranges, format_percent, CoverageReport, ReportGenerator, SourceDirs};
use crate::util::io::PieceWriter;

/// The start of the page. It needs no other files, and the policy makes the browser refuse
/// scripts and requests, in case anything from the source code were not escaped.
const HEAD: &str = concat!(
    r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Diff coverage</title>
<style>
"#,
    include_str!("html.css"),
    "</style>\n</head>\n<body>\n<h1>Diff coverage</h1>\n"
);

/// Writes a page that can be opened in a browser or kept as a CI artifact.
pub struct HtmlReportGenerator<'a> {
    pub sources: &'a SourceDirs,
}

impl ReportGenerator for HtmlReportGenerator<'_> {
    fn write_report(&self, report: &CoverageReport, out: &mut dyn Write) -> Result<(), String> {
        write_html(report, self.sources, out).map_err(|err| err.to_string())
    }
}

fn write_html(
    report: &CoverageReport,
    sources: &SourceDirs,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    let mut out = PieceWriter::new(out);
    out.write_all(HEAD.as_bytes())?;
    if report.total_changed == 0 {
        writeln!(out, "<p>No changed line has coverage information.</p>")?;
    } else {
        writeln!(
            out,
            "<p><strong>{}</strong> of changed lines are covered ({}/{}).</p>",
            format_percent(report.coverage_percent()),
            report.total_covered,
            report.total_changed
        )?;
        write_file_table(report, &mut out)?;
    }

    if !report.skipped_files.is_empty() {
        writeln!(out, "<p>Skipped files (matched --skip-coverage-path):</p>")?;
        writeln!(out, "<ul>")?;
        for skipped in &report.skipped_files {
            let (path, pattern) = (escape(&skipped.path), escape(&skipped.pattern));
            writeln!(out, "<li>{path} (matched {pattern})</li>")?;
        }
        writeln!(out, "</ul>")?;
    }

    for (index, file) in report.uncovered_files.iter().enumerate() {
        writeln!(out, "<h2 id=\"file-{index}\">{}</h2>", escape(&file.path))?;
        match sources.snippets(file) {
            Some(snippets) => {
                for snippet in &snippets {
                    write_snippet(snippet, &mut out)?;
                }
            }
            None => writeln!(out, "<p class=\"muted\">Source file not found.</p>")?,
        }
    }
    writeln!(out, "</body>\n</html>")?;
    out.flush()
}

fn write_file_table(report: &CoverageReport, out: &mut dyn Write) -> std::io::Result<()> {
    writeln!(
        out,
        "<table>\n<tr><th>File</th><th>Coverage</th><th>Uncovered lines</th></tr>"
    )?;
    for (index, file) in report.uncovered_files.iter().enumerate() {
        writeln!(
            out,
            "<tr><td><a href=\"#file-{index}\">{}</a></td><td>{}</td><td>{}</td></tr>",
            escape(&file.path),
            format_percent(file.coverage_percent()),
            format_line_ranges(&file.uncovered_lines)
        )?;
    }
    for file in &report.covered_files {
        let path = escape(&file.path);
        writeln!(out, "<tr><td>{path}</td><td>100.00%</td><td></td></tr>")?;
    }
    writeln!(out, "</table>")
}

fn write_snippet(snippet: &Snippet, out: &mut dyn Write) -> std::io::Result<()> {
    write!(out, "<pre><code>")?;
    for line in &snippet.lines {
        let class = if line.is_uncovered {
            "line uncovered"
        } else {
            "line"
        };
        write!(
            out,
            "<span class=\"{class}\"><span class=\"number\">{}</span>{}\n</span>",
            line.number,
            escape(&line.text)
        )?;
    }
    writeln!(out, "</code></pre>")
}

/// Text for between tags. Paths and code come from the diff and must not become HTML.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::{write_snippet, HtmlReportGenerator, HEAD};
    use crate::report::snippets::{Snippet, SnippetLine};
    use crate::report::{
        CoverageReport, CoveredFile, ReportGenerator, SkippedFile, SourceDirs, UncoveredFile,
    };

    fn render_body(report: &CoverageReport) -> String {
        let sources = SourceDirs::find();
        let mut out = Vec::new();
        HtmlReportGenerator { sources: &sources }
            .write_report(report, &mut out)
            .expect("write report");
        let page = String::from_utf8(out).expect("utf8");
        page.strip_prefix(HEAD).expect("head").to_string()
    }

    #[test]
    fn lists_all_files_and_escapes_them() {
        let report = CoverageReport {
            total_changed: 5,
            total_covered: 3,
            uncovered_files: vec![UncoveredFile {
                path: "no/<script>.rs".to_string(),
                uncovered_lines: vec![2, 3],
                covered_lines: 1,
                changed_lines: 3,
                covered_line_numbers: Vec::new(),
            }],
            covered_files: vec![CoveredFile {
                path: "src/a&b.rs".to_string(),
                covered_line_numbers: Vec::new(),
            }],
            skipped_files: vec![SkippedFile {
                path: "vendor/x.rs".to_string(),
                pattern: "(?<name>\"')".to_string(),
            }],
        };
        assert_eq!(
            render_body(&report),
            r##"<p><strong>60.00%</strong> of changed lines are covered (3/5).</p>
<table>
<tr><th>File</th><th>Coverage</th><th>Uncovered lines</th></tr>
<tr><td><a href="#file-0">no/&lt;script&gt;.rs</a></td><td>33.33%</td><td>2-3</td></tr>
<tr><td>src/a&amp;b.rs</td><td>100.00%</td><td></td></tr>
</table>
<p>Skipped files (matched --skip-coverage-path):</p>
<ul>
<li>vendor/x.rs (matched (?&lt;name&gt;&quot;&#39;))</li>
</ul>
<h2 id="file-0">no/&lt;script&gt;.rs</h2>
<p class="muted">Source file not found.</p>
</body>
</html>
"##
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
            render_body(&report),
            "<p>No changed line has coverage information.</p>\n</body>\n</html>\n"
        );
    }

    #[test]
    fn marks_uncovered_lines_and_escapes_code() {
        let line = |number, text: &str, is_uncovered| SnippetLine {
            number,
            text: text.to_string(),
            is_uncovered,
        };
        let snippet = Snippet {
            lines: vec![line(1, "", false), line(2, "</code><b>&amp;", true)],
        };
        let mut out = Vec::new();
        write_snippet(&snippet, &mut out).expect("write");
        assert_eq!(
            String::from_utf8(out).expect("utf8"),
            "<pre><code><span class=\"line\"><span class=\"number\">1</span>\n</span>\
             <span class=\"line uncovered\"><span class=\"number\">2</span>\
             &lt;/code&gt;&lt;b&gt;&amp;amp;\n</span></code></pre>\n"
        );
    }
}

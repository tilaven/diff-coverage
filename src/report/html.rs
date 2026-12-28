use std::fmt;
use std::io::Write;

use super::highlight::TokenKind;
use super::snippets::{Snippet, SnippetLine};
use super::{
    format_line_ranges, format_percent, write_parts, CoverageReport, ReportGenerator, SourceDirs,
};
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
    /// Whether to show the code of covered lines too. Needs a report that lists them.
    pub show_covered: bool,
}

impl ReportGenerator for HtmlReportGenerator<'_> {
    fn write_report(&self, report: &CoverageReport, out: &mut dyn Write) -> Result<(), String> {
        self.write_page(report, out).map_err(|err| err.to_string())
    }
}

impl HtmlReportGenerator<'_> {
    fn write_page(&self, report: &CoverageReport, out: &mut dyn Write) -> std::io::Result<()> {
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
            self.write_file_table(report, &mut out)?;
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

        // The path, the uncovered and the covered lines of every file to show.
        let mut files: Vec<(&str, &[u32], &[u32])> = Vec::new();
        for file in &report.uncovered_files {
            let covered_lines = if self.show_covered {
                &file.covered_line_numbers[..]
            } else {
                &[]
            };
            files.push((&file.path, &file.uncovered_lines, covered_lines));
        }
        if self.show_covered {
            for file in &report.covered_files {
                files.push((&file.path, &[], &file.covered_line_numbers));
            }
        }
        let files: Vec<_> = files.into_iter().enumerate().collect();
        write_parts(
            &files,
            |&(index, (path, uncovered_lines, covered_lines)), out| {
                self.write_file(index, path, uncovered_lines, covered_lines, out)
            },
            &mut out,
        )?;
        writeln!(out, "</body>\n</html>")?;
        out.flush()
    }

    fn write_file_table(
        &self,
        report: &CoverageReport,
        out: &mut dyn Write,
    ) -> std::io::Result<()> {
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
        for (index, file) in (report.uncovered_files.len()..).zip(&report.covered_files) {
            let path = escape(&file.path);
            let path = if self.show_covered {
                format!("<a href=\"#file-{index}\">{path}</a>")
            } else {
                path.to_string()
            };
            writeln!(out, "<tr><td>{path}</td><td>100.00%</td><td></td></tr>")?;
        }
        writeln!(out, "</table>")
    }

    fn write_file(
        &self,
        index: usize,
        path: &str,
        uncovered_lines: &[u32],
        covered_lines: &[u32],
        out: &mut dyn Write,
    ) -> std::io::Result<()> {
        writeln!(out, "<h2 id=\"file-{index}\">{}</h2>", escape(path))?;
        let snippets = self
            .sources
            .highlighted_snippets(path, uncovered_lines, covered_lines);
        match snippets {
            Some(snippets) => {
                for snippet in &snippets {
                    write_snippet(snippet, out)?;
                }
            }
            None => writeln!(out, "<p class=\"muted\">Source file not found.</p>")?,
        }
        Ok(())
    }
}

fn write_snippet(snippet: &Snippet, out: &mut dyn Write) -> std::io::Result<()> {
    write!(out, "<pre><code>")?;
    for line in &snippet.lines {
        let class = if line.is_uncovered {
            "line uncovered"
        } else if line.is_covered {
            "line covered"
        } else {
            "line"
        };
        write!(
            out,
            "<span class=\"{class}\"><span class=\"number\">{}</span>",
            line.number
        )?;
        write_colored(line, out)?;
        out.write_all(b"\n</span>")?;
    }
    writeln!(out, "</code></pre>")
}

/// Writes the escaped code of a line with its tokens in tags that the style sheet colors.
fn write_colored(line: &SnippetLine, out: &mut dyn Write) -> std::io::Result<()> {
    let mut position = 0;
    for token in &line.tokens {
        let class = match token.kind {
            TokenKind::Keyword => "keyword",
            TokenKind::String => "string",
            TokenKind::Comment => "comment",
            TokenKind::Number => "constant",
        };
        let plain = escape(&line.text[position..token.range.start]);
        let text = escape(&line.text[token.range.clone()]);
        write!(out, "{plain}<span class=\"{class}\">{text}</span>")?;
        position = token.range.end;
    }
    write!(out, "{}", escape(&line.text[position..]))
}

/// Text for between tags. Paths and code come from the diff and must not become HTML.
fn escape(text: &str) -> Escaped<'_> {
    Escaped(text)
}

/// Escapes while it is written, so that the many short pieces of code need no `String`.
struct Escaped<'a>(&'a str);

impl fmt::Display for Escaped<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self.0;
        let mut written = 0;
        for (index, byte) in text.bytes().enumerate() {
            let entity = match byte {
                b'&' => "&amp;",
                b'<' => "&lt;",
                b'>' => "&gt;",
                b'"' => "&quot;",
                b'\'' => "&#39;",
                _ => continue,
            };
            f.write_str(&text[written..index])?;
            f.write_str(entity)?;
            written = index + 1;
        }
        f.write_str(&text[written..])
    }
}

#[cfg(test)]
mod tests {
    use super::{write_colored, write_snippet, HtmlReportGenerator, HEAD};
    use crate::report::highlight::{Token, TokenKind};
    use crate::report::snippets::{Snippet, SnippetLine};
    use crate::report::{
        CoverageReport, CoveredFile, ReportGenerator, SkippedFile, SourceDirs, UncoveredFile,
    };

    fn render_body(report: &CoverageReport, show_covered: bool) -> String {
        let sources = SourceDirs::find();
        let generator = HtmlReportGenerator {
            sources: &sources,
            show_covered,
        };
        let mut out = Vec::new();
        generator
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
            render_body(&report, false),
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
    fn links_covered_files_when_their_code_is_shown() {
        let report = CoverageReport {
            total_changed: 1,
            total_covered: 1,
            uncovered_files: Vec::new(),
            covered_files: vec![CoveredFile {
                path: "no/a&b.rs".to_string(),
                covered_line_numbers: vec![1],
            }],
            skipped_files: Vec::new(),
        };
        let body = render_body(&report, true);
        assert!(body.contains(r##"<td><a href="#file-0">no/a&amp;b.rs</a></td>"##));
        assert!(body.contains(r#"<h2 id="file-0">no/a&amp;b.rs</h2>"#));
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
            render_body(&report, false),
            "<p>No changed line has coverage information.</p>\n</body>\n</html>\n"
        );
    }

    #[test]
    fn marks_uncovered_lines_and_escapes_code() {
        let line = |number, text: &str, is_uncovered| SnippetLine {
            number,
            text: text.to_string(),
            is_uncovered,
            is_covered: false,
            tokens: Vec::new(),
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

    #[test]
    fn colors_tokens_and_escapes_code() {
        let token = |kind, range| Token { kind, range };
        let line = SnippetLine {
            number: 1,
            text: "if a < \"<b>\" && 1 //&".to_string(),
            is_uncovered: false,
            is_covered: false,
            tokens: vec![
                token(TokenKind::Keyword, 0..2),
                token(TokenKind::String, 7..12),
                token(TokenKind::Number, 16..17),
                token(TokenKind::Comment, 18..21),
            ],
        };
        let mut html = Vec::new();
        write_colored(&line, &mut html).expect("write");
        assert_eq!(
            String::from_utf8(html).expect("UTF-8"),
            "<span class=\"keyword\">if</span> a &lt; \
             <span class=\"string\">&quot;&lt;b&gt;&quot;</span> &amp;&amp; \
             <span class=\"constant\">1</span> <span class=\"comment\">//&amp;</span>"
        );
    }
}

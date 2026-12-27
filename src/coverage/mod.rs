pub mod clover;
pub mod cobertura;
pub mod store;

use std::io::{BufRead, BufReader, Read};

use crate::diff::types::ChangedFile;
use crate::report::{CoverageReport, SkippedFile, UncoveredFile};
use crate::util::path::normalize_path;
use owo_colors::OwoColorize;
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use store::CoverageStore;

pub trait CoverageParser {
    fn can_parse<R: Read>(&self, reader: R) -> std::io::Result<bool>;
    fn parse<R: Read>(&self, reader: R, sink: &mut dyn CoverageSink) -> std::io::Result<()>;
}

pub trait CoverageSink {
    fn on_file(&mut self, file_path: &str);
    fn on_line(&mut self, file_path: &str, line: u32, hits: u32);
}

#[derive(PartialEq)]
pub(crate) enum Format {
    Cobertura,
    Clover,
}

/// Identifies the report format from the XML structure: a `<coverage>` root and
/// the first of its children that only one of the formats has.
pub(crate) fn detect_format<R: Read>(reader: R) -> std::io::Result<Option<Format>> {
    let mut reader = BufReader::new(reader);
    if !starts_like_xml(&mut reader)? {
        return Ok(None);
    }
    let mut xml = Reader::from_reader(reader);
    let mut buf = Vec::new();
    let mut depth = 0usize;

    loop {
        buf.clear();
        let event = match xml.read_event_into(&mut buf) {
            Ok(event) => event,
            Err(quick_xml::Error::Io(err)) => {
                return Err(std::io::Error::new(err.kind(), err.to_string()))
            }
            // Not well-formed XML, so not a report.
            Err(_) => return Ok(None),
        };
        let element = match &event {
            Event::Start(element) | Event::Empty(element) => element,
            Event::End(_) => {
                depth -= 1;
                continue;
            }
            Event::Eof => return Ok(None),
            _ => continue,
        };
        match (depth, element.name().as_ref()) {
            (0, b"coverage") => {}
            (0, _) => return Ok(None),
            (1, b"sources" | b"packages" | b"class") => return Ok(Some(Format::Cobertura)),
            (1, b"project" | b"testproject") => return Ok(Some(Format::Clover)),
            // Clover without <project>. Other formats' <file> has no `name`.
            (1, b"file") if matches!(element.try_get_attribute("name"), Ok(Some(_))) => {
                return Ok(Some(Format::Clover))
            }
            _ => {}
        }
        if matches!(event, Event::Start(_)) {
            depth += 1;
        }
    }
}

/// Skips a BOM and whitespace and checks for `<`. Without this a large file that is
/// not XML would be read into memory as a single text node before being rejected.
fn starts_like_xml<R: BufRead>(reader: &mut R) -> std::io::Result<bool> {
    while let Some(&byte) = reader.fill_buf()?.first() {
        if !byte.is_ascii_whitespace() && !b"\xef\xbb\xbf".contains(&byte) {
            return Ok(byte == b'<');
        }
        reader.consume(1);
    }
    Ok(false)
}

/// Parses a hit count, saturating values that overflow `u32` instead of rejecting them.
pub(crate) fn parse_u32_lossy(value: &str) -> Option<u32> {
    value.parse().ok().or_else(|| {
        value
            .parse::<f64>()
            .ok()
            .map(|parsed| parsed.max(0.0) as u32)
    })
}

/// Visits the attributes of a tag written the usual way: ` name="value"` with one space.
/// Returns `None` for anything else, for repeated names and when `visit` does. Then the
/// caller has to start again with quick-xml, which also reports the errors.
pub(crate) fn visit_plain_attributes<'a>(
    mut rest: &'a [u8],
    mut visit: impl FnMut(&'a [u8], &'a [u8]) -> Option<()>,
) -> Option<()> {
    let mut names: [&[u8]; 8] = [b""; 8];
    let mut count = 0;

    while !matches!(rest, b"" | b" ") {
        let attribute = rest.strip_prefix(b" ")?;
        let name_end = attribute
            .iter()
            .position(|byte| matches!(byte, b'=' | b' ' | b'\t' | b'\r' | b'\n'))?;
        let (name, value) = attribute.split_at(name_end);
        let value = value.strip_prefix(b"=\"")?;
        let value_end = value.iter().position(|&byte| byte == b'"')?;
        if name.is_empty() || count == names.len() || names[..count].contains(&name) {
            return None;
        }
        names[count] = name;
        count += 1;
        visit(name, &value[..value_end])?;
        rest = &value[value_end + 1..];
    }
    Some(())
}

/// A number of up to 9 ASCII digits, which always fits. `None` means "not that simple",
/// not "invalid".
pub(crate) fn parse_plain_number(value: &[u8]) -> Option<u32> {
    if value.is_empty() || value.len() > 9 || !value.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let digits = value.iter().map(|&digit| u32::from(digit - b'0'));
    Some(digits.fold(0, |number, digit| number * 10 + digit))
}

pub fn analyze_changed_coverage(
    changed_files: &[ChangedFile],
    coverage: &CoverageStore,
    treat_missing_as_uncovered: bool,
    skip_paths: &[Regex],
) -> Result<CoverageReport, store::CoverageLookupError> {
    let mut uncovered_files = Vec::new();
    let mut skipped_files = Vec::new();
    let mut total_changed = 0usize;
    let mut total_covered = 0usize;
    let mut any_matched = false;
    let mut unmatched_example = None;

    for changed_file in changed_files {
        let normalized_path = normalize_path(&changed_file.path);
        if changed_file.changed_lines.is_empty() {
            continue;
        }
        if let Some(matched) = skip_paths
            .iter()
            .find(|pattern| pattern.is_match(&normalized_path))
        {
            skipped_files.push(SkippedFile {
                path: normalized_path,
                pattern: matched.as_str().to_string(),
            });
            continue;
        }

        let file_coverage = coverage.file_coverage(&normalized_path)?;
        if file_coverage.is_some() {
            any_matched = true;
        } else {
            unmatched_example.get_or_insert_with(|| normalized_path.clone());
        }
        let mut unique_lines = changed_file.changed_lines.clone();
        unique_lines.sort_unstable();
        unique_lines.dedup();
        let mut uncovered_lines = Vec::new();
        let mut covered_count = 0usize;
        let mut changed_count = 0usize;

        if let Some(file_coverage) = file_coverage.as_deref() {
            for line in unique_lines {
                if !file_coverage.is_measured(line) {
                    continue;
                }
                if file_coverage.is_covered(line) {
                    covered_count += 1;
                } else {
                    uncovered_lines.push(line);
                }
            }

            changed_count = covered_count + uncovered_lines.len();
            total_changed += changed_count;
            total_covered += covered_count;
        } else if treat_missing_as_uncovered {
            uncovered_lines = unique_lines;
            changed_count = uncovered_lines.len();
            total_changed += changed_count;
        }

        if !uncovered_lines.is_empty() {
            uncovered_files.push(UncoveredFile {
                path: normalized_path,
                uncovered_lines,
                covered_lines: covered_count,
                changed_lines: changed_count,
            });
        }
    }

    if let Some(path) = unmatched_example.filter(|_| !any_matched) {
        eprintln!(
            "{} no changed file has an entry in the coverage reports (e.g. '{path}'), check that diff and report paths match",
            "Warning:".yellow().bold()
        );
    }

    Ok(CoverageReport {
        total_changed,
        total_covered,
        uncovered_files,
        skipped_files,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        analyze_changed_coverage, detect_format, parse_plain_number, visit_plain_attributes, Format,
    };
    use crate::coverage::store::CoverageStore;
    use crate::coverage::CoverageSink;
    use crate::diff::types::ChangedFile;
    use regex::Regex;
    use std::io::Read;

    #[test]
    fn rejects_content_that_is_not_xml_without_reading_it_all() {
        // Longer than any read buffer, and without a single "<".
        for start in [
            "TN:\nSF:src/foo.rs\n",
            "  {\"files\": [",
            "\u{feff}\n\nmode: set\n",
        ] {
            let mut input = start.as_bytes().chain(std::io::repeat(b'a').take(1 << 20));

            assert!(detect_format(&mut input).expect("detect").is_none());
            assert!(input.get_ref().1.limit() > 0, "{start:?}");
        }
    }

    #[test]
    fn detects_report_after_bom_and_whitespace() {
        let padding = " \t\r\n".repeat(5000);
        for prefix in ["", "\u{feff}", "\n", "\u{feff}\r\n  ", padding.as_str()] {
            let xml = format!("{prefix}<?xml version=\"1.0\"?><coverage><packages/></coverage>");
            let format = detect_format(xml.as_bytes()).expect("detect");
            assert!(format == Some(Format::Cobertura), "{prefix:?}");
        }
    }

    #[test]
    fn visits_only_plain_attributes() {
        fn visit(attributes: &str) -> Option<Vec<(&[u8], &[u8])>> {
            let mut visited = Vec::new();
            visit_plain_attributes(attributes.as_bytes(), |name, value| {
                visited.push((name, value));
                Some(())
            })?;
            Some(visited)
        }

        assert_eq!(visit(""), Some(vec![]));
        for plain in [r#" a="1" b="x = 'y'""#, r#" a="1" b="x = 'y'" "#] {
            let expected: [(&[u8], &[u8]); 2] = [(b"a", b"1"), (b"b", b"x = 'y'")];
            assert_eq!(visit(plain).as_deref(), Some(&expected[..]), "{plain}");
        }
        for other in [
            r#"a="1""#,
            r#"  a="1""#,
            "\na=\"1\"",
            r#" a ="1""#,
            r#" a= "1""#,
            r#" a='1'"#,
            r#" a="1"b="2""#,
            r#" a="1" a="1""#,
            r#" ="1""#,
            r#" a="1"#,
            " a",
        ] {
            assert_eq!(visit(other), None, "{other}");
        }
    }

    #[test]
    fn parses_only_plain_numbers() {
        assert_eq!(parse_plain_number(b"0"), Some(0));
        assert_eq!(parse_plain_number(b"012"), Some(12));
        assert_eq!(parse_plain_number(b"999999999"), Some(999_999_999));
        for other in ["", "1000000000", "+5", "-1", " 1", "1e3", "&#49;", "٣"] {
            assert_eq!(parse_plain_number(other.as_bytes()), None, "{other}");
        }
    }

    #[test]
    fn counts_unique_changed_lines_and_tracks_uncovered() {
        let changed_files = vec![ChangedFile {
            path: "src\\foo.rs".to_string(),
            changed_lines: vec![1, 1, 2, 3],
        }];

        let mut store = CoverageStore::default();
        store.on_line("src/foo.rs", 1, 2);
        store.on_line("src/foo.rs", 2, 0);

        let report = analyze_changed_coverage(&changed_files, &store, true, &[]).expect("report");

        assert_eq!(report.total_changed, 2);
        assert_eq!(report.total_covered, 1);
        assert_eq!(report.uncovered_files.len(), 1);
        assert!(report.skipped_files.is_empty());
        let uncovered = &report.uncovered_files[0];
        assert_eq!(uncovered.path, "src/foo.rs");
        assert_eq!(uncovered.uncovered_lines, vec![2]);
    }

    #[test]
    fn reports_unordered_changed_lines_once_and_in_order() {
        let changed_files = vec![ChangedFile {
            path: "src/foo.rs".to_string(),
            changed_lines: vec![90, 2, 90, 1, 70, 2],
        }];
        let mut store = CoverageStore::default();
        for (line, hits) in [(1, 0), (2, 1), (70, 0), (90, 0)] {
            store.on_line("src/foo.rs", line, hits);
        }

        for (store, expected) in [
            (store, vec![1, 70, 90]),
            (CoverageStore::default(), vec![1, 2, 70, 90]),
        ] {
            let report =
                analyze_changed_coverage(&changed_files, &store, true, &[]).expect("report");
            assert_eq!(report.total_changed, 4);
            assert_eq!(report.uncovered_files[0].uncovered_lines, expected);
        }
    }

    #[test]
    fn treats_missing_files_as_uncovered() {
        let changed_files = vec![ChangedFile {
            path: "src/foo.rs".to_string(),
            changed_lines: vec![1, 2, 2],
        }];

        let store = CoverageStore::default();
        let report = analyze_changed_coverage(&changed_files, &store, true, &[]).expect("report");

        assert_eq!(report.total_changed, 2);
        assert_eq!(report.total_covered, 0);
        assert_eq!(report.uncovered_files.len(), 1);
        assert!(report.skipped_files.is_empty());
        let uncovered = &report.uncovered_files[0];
        assert_eq!(uncovered.path, "src/foo.rs");
        assert_eq!(uncovered.uncovered_lines, vec![1, 2]);
    }

    #[test]
    fn ignores_missing_files_when_disabled() {
        let changed_files = vec![ChangedFile {
            path: "src/foo.rs".to_string(),
            changed_lines: vec![1, 2, 2],
        }];

        let store = CoverageStore::default();
        let report = analyze_changed_coverage(&changed_files, &store, false, &[]).expect("report");

        assert_eq!(report.total_changed, 0);
        assert_eq!(report.total_covered, 0);
        assert!(report.uncovered_files.is_empty());
        assert!(report.skipped_files.is_empty());
    }

    #[test]
    fn skips_files_matching_patterns() {
        let changed_files = vec![
            ChangedFile {
                path: "pkg/mongodb/client.go".to_string(),
                changed_lines: vec![1, 2],
            },
            ChangedFile {
                path: "src/main.go".to_string(),
                changed_lines: vec![10],
            },
        ];

        let mut store = CoverageStore::default();
        store.on_line("src/main.go", 10, 1);

        let patterns = [Regex::new(r"^pkg/mongodb").expect("regex")];
        let report =
            analyze_changed_coverage(&changed_files, &store, true, &patterns).expect("report");

        assert_eq!(report.total_changed, 1);
        assert_eq!(report.total_covered, 1);
        assert!(report.uncovered_files.is_empty());
        assert_eq!(report.skipped_files.len(), 1);
        let skipped = &report.skipped_files[0];
        assert_eq!(skipped.path, "pkg/mongodb/client.go");
        assert_eq!(skipped.pattern, r"^pkg/mongodb");
    }
}

pub mod clover;
pub mod cobertura;
pub mod jacoco;
pub mod lcov;
pub mod store;

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;

use crate::diff::types::ChangedFile;
use crate::report::{CoverageReport, CoveredFile, SkippedFile, UncoveredFile};
use crate::util::messages;
use crate::util::path::normalize_path;
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use store::CoverageStore;

pub trait CoverageParser {
    fn can_parse<R: Read>(&self, reader: R) -> std::io::Result<bool>;
    fn parse<R: Read>(&self, reader: R, sink: &mut dyn CoverageSink) -> std::io::Result<()>;
}

/// A parser for each format.
pub struct Parsers {
    pub(crate) cobertura: cobertura::CoberturaParser,
    pub(crate) jacoco: jacoco::JacocoParser,
    pub(crate) clover: clover::CloverParser,
    pub(crate) lcov: lcov::LcovParser,
}

impl Parsers {
    /// With `branch_coverage` a line of which only some branches ran counts as uncovered.
    pub fn new(src_roots: &[PathBuf], branch_coverage: bool) -> Self {
        Self {
            cobertura: cobertura::CoberturaParser { branch_coverage },
            jacoco: jacoco::JacocoParser::new(src_roots, branch_coverage),
            clover: clover::CloverParser { branch_coverage },
            lcov: lcov::LcovParser { branch_coverage },
        }
    }
}

pub trait CoverageSink {
    /// Adds a file, if it is new, and returns the number that `on_line` takes for it.
    fn on_file(&mut self, file_path: &str) -> usize;
    fn on_line(&mut self, file: usize, line: u32, hits: u32);
}

#[derive(PartialEq)]
pub(crate) enum Format {
    Cobertura,
    Clover,
    Jacoco,
}

/// Identifies the report format from the XML structure: a `<coverage>` root and
/// the first of its children that only one of the formats has, or a `<report>` root
/// with a child that JaCoCo writes.
pub(crate) fn detect_format<R: Read>(reader: R) -> std::io::Result<Option<Format>> {
    let mut reader = BufReader::new(reader);
    if !starts_like_xml(&mut reader)? {
        return Ok(None);
    }
    let mut xml = Reader::from_reader(reader);
    let mut buf = Vec::new();
    let mut depth = 0usize;
    let mut is_jacoco_root = false;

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
            (0, b"report") => is_jacoco_root = true,
            (0, _) => return Ok(None),
            (1, b"sessioninfo" | b"group" | b"package" | b"counter") if is_jacoco_root => {
                return Ok(Some(Format::Jacoco))
            }
            // Nothing else is looked for below `<report>`.
            (1, _) if is_jacoco_root => {}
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

/// The number and hits of a `<line>`, `None` if it does not measure anything.
pub(crate) type Line = Option<(u32, u32)>;

/// Reads the `<line .../>` elements that come next, as long as they are written the usual
/// way and are complete in the buffer. This is only a shortcut: it stops before anything
/// else, and quick-xml continues from there.
///
/// Returns true if it stopped before a `<line ...>` that has an end tag. That line was passed
/// to `on_line` too, but its tag is left to quick-xml, which has to match the end tag. The
/// caller must not record it again.
///
/// Call it only after a start, end or empty tag. Then quick-xml has read up to the `>`;
/// after a text it has already taken the next `<`. `xml` has to trim text, because the
/// white space after a tag is skipped whatever follows it.
pub(crate) fn read_plain_lines<R: Read>(
    xml: &mut Reader<BufReader<R>>,
    read_attributes: impl Fn(&[u8]) -> Option<(Line, &[u8])>,
    mut on_line: impl FnMut(u32, u32),
) -> bool {
    let mut stream = xml.stream();
    let buffer = stream.get_ref().buffer();
    let mut rest = skip_white_space(buffer);
    let mut at_start_tag = false;
    while !at_start_tag {
        let Some((line, end)) = rest.strip_prefix(b"<line").and_then(&read_attributes) else {
            break;
        };
        match end.strip_prefix(b" ").unwrap_or(end) {
            [b'/', b'>', after @ ..] => rest = skip_white_space(after),
            [b'>', ..] => at_start_tag = true,
            _ => break,
        }
        if let Some((number, hits)) = line {
            on_line(number, hits);
        }
    }
    let used = buffer.len() - rest.len();
    stream.consume(used);
    at_start_tag
}

/// Skips what XML calls white space. The standard library would also skip a form feed.
fn skip_white_space(mut bytes: &[u8]) -> &[u8] {
    // Several bytes at once, because the lines of most reports are indented far.
    while let Some(rest) = bytes
        .strip_prefix(b"\n        ")
        .or_else(|| bytes.strip_prefix(b"    "))
    {
        bytes = rest;
    }
    while let [b' ' | b'\t' | b'\r' | b'\n', rest @ ..] = bytes {
        bytes = rest;
    }
    bytes
}

/// Visits the attributes at the start of `rest`, as long as they are written the usual way:
/// ` name="value"` with one space. Returns the bytes after them, which the caller has to
/// check, because they may not be the end of the tag.
/// Returns `None` for repeated names, some other ways of writing and when `visit` does. Then
/// the caller has to start again with quick-xml, which also reports the errors.
pub(crate) fn visit_plain_attributes<'a>(
    mut rest: &'a [u8],
    mut visit: impl FnMut(&'a [u8], &'a [u8]) -> Option<()>,
) -> Option<&'a [u8]> {
    let mut names: [&[u8]; 8] = [b""; 8];
    let mut count = 0;

    while let [b' ', attribute @ ..] = rest {
        // Quotes in a name are not plain: quick-xml would search the end of the tag after them.
        let is_name = |byte: &u8| {
            !matches!(
                byte,
                b'=' | b'/' | b'>' | b'"' | b'\'' | b' ' | b'\t' | b'\r' | b'\n'
            )
        };
        let name_end = attribute.iter().position(|byte| !is_name(byte));
        let (name, value) = attribute.split_at(name_end.unwrap_or(attribute.len()));
        // The space was not followed by an attribute, as in ` />`.
        if name.is_empty() {
            break;
        }
        let value = value.strip_prefix(b"=\"")?;
        let value_end = value.iter().position(|&byte| byte == b'"')?;
        if count == names.len() || names[..count].contains(&name) {
            return None;
        }
        names[count] = name;
        count += 1;
        visit(name, &value[..value_end])?;
        rest = &value[value_end + 1..];
    }
    Some(rest)
}

/// A number of up to 9 ASCII digits, which always fits. `None` means "not that simple",
/// not "invalid".
pub(crate) fn parse_plain_number(value: &[u8]) -> Option<u32> {
    if value.is_empty() || value.len() > 9 {
        return None;
    }
    let mut number = 0;
    for byte in value {
        if !byte.is_ascii_digit() {
            return None;
        }
        number = number * 10 + u32::from(byte - b'0');
    }
    Some(number)
}

/// The number of up to 9 digits at the start of `bytes`, and the bytes after the `end` that has
/// to follow it. Like `parse_plain_number`, without a search for `end` first.
#[inline]
pub(crate) fn read_number(bytes: &[u8], end: u8) -> Option<(u32, &[u8])> {
    let mut number = 0;
    for (index, &byte) in bytes.iter().take(10).enumerate() {
        match byte {
            b'0'..=b'9' if index < 9 => number = number * 10 + u32::from(byte - b'0'),
            _ if byte == end && index > 0 => return Some((number, &bytes[index + 1..])),
            _ => break,
        }
    }
    None
}

/// With `list_covered_lines` the report also has the numbers of the covered lines. Few outputs
/// show them, and for a large diff they take a lot of memory.
pub fn analyze_changed_coverage(
    changed_files: &[ChangedFile],
    coverage: &CoverageStore,
    treat_missing_as_uncovered: bool,
    skip_paths: &[Regex],
    list_covered_lines: bool,
) -> Result<CoverageReport, store::CoverageLookupError> {
    let mut uncovered_files = Vec::new();
    let mut covered_files = Vec::new();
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
            messages::detail(format_args!(
                "Not in any coverage report: {normalized_path} ({}).",
                if treat_missing_as_uncovered {
                    "its changed lines count as uncovered"
                } else {
                    "ignored, see --missing-coverage"
                }
            ));
            unmatched_example.get_or_insert_with(|| normalized_path.clone());
        }
        let mut unique_lines = changed_file.changed_lines.clone();
        unique_lines.sort_unstable();
        unique_lines.dedup();
        let mut uncovered_lines = Vec::new();
        let mut covered_line_numbers = Vec::new();
        let mut covered_count = 0usize;
        let mut changed_count = 0usize;

        if let Some(file_coverage) = file_coverage.as_deref() {
            for line in unique_lines {
                if !file_coverage.is_measured(line) {
                    continue;
                }
                if file_coverage.is_covered(line) {
                    covered_count += 1;
                    if list_covered_lines {
                        covered_line_numbers.push(line);
                    }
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
                covered_line_numbers,
            });
        } else if covered_count > 0 {
            covered_files.push(CoveredFile {
                path: normalized_path,
                covered_line_numbers,
            });
        }
    }

    if let Some(path) = unmatched_example.filter(|_| !any_matched) {
        messages::warning(format_args!(
            "no changed file has an entry in the coverage reports (e.g. '{path}'), check that diff and report paths match"
        ));
    }

    Ok(CoverageReport {
        total_changed,
        total_covered,
        uncovered_files,
        covered_files,
        skipped_files,
    })
}

#[cfg(test)]
mod tests {
    use super::clover::CloverParser;
    use super::cobertura::CoberturaParser;
    use super::{
        analyze_changed_coverage, detect_format, parse_plain_number, read_plain_lines,
        visit_plain_attributes, CoverageParser, Format,
    };
    use crate::coverage::store::CoverageStore;
    use crate::coverage::CoverageSink;
    use crate::diff::types::ChangedFile;
    use quick_xml::events::Event;
    use quick_xml::Reader;
    use regex::Regex;
    use std::io::{BufReader, Read};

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

    /// Everything a parser reported, in order.
    #[derive(Default)]
    struct Recorder {
        files: Vec<String>,
        calls: Vec<String>,
    }

    impl CoverageSink for Recorder {
        fn on_file(&mut self, file_path: &str) -> usize {
            self.calls.push(file_path.to_string());
            self.files.push(file_path.to_string());
            self.files.len() - 1
        }

        fn on_line(&mut self, file: usize, line: u32, hits: u32) {
            let file_path = &self.files[file];
            self.calls.push(format!("{file_path}:{line}={hits}"));
        }
    }

    /// Returns at most `size` bytes per read, so that the buffer never holds more.
    struct Chunks<'a> {
        bytes: &'a [u8],
        size: usize,
    }

    impl Read for Chunks<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let len = self.size.min(buf.len());
            self.bytes.read(&mut buf[..len])
        }
    }

    /// Parses `xml` in both formats and checks that the result is the same for all chunk
    /// sizes. With one byte in the buffer quick-xml has to read every line itself.
    fn check_chunks(xml: &str, sizes: &[usize]) {
        fn parse(parser: impl CoverageParser, xml: &str, size: usize) -> (Vec<String>, String) {
            let bytes = xml.as_bytes();
            let mut recorder = Recorder::default();
            let result = parser.parse(Chunks { bytes, size }, &mut recorder);
            (recorder.calls, format!("{result:?}"))
        }

        let cobertura = parse(CoberturaParser::default(), xml, 1);
        let clover = parse(CloverParser::default(), xml, 1);
        for &size in sizes {
            assert!(
                parse(CoberturaParser::default(), xml, size) == cobertura,
                "{size} {xml}"
            );
            assert!(
                parse(CloverParser::default(), xml, size) == clover,
                "{size} {xml}"
            );
        }
    }

    #[test]
    fn reads_lines_the_same_with_any_buffer_content() {
        let line = r#"<line number="1" hits="2"/>"#;
        for lines in [
            "",
            "<line/><line />",
            "\n\t<line number=\"3\" hits=\"0\"/>\r\n <line number=\"4\" hits=\"1\" /> ",
            r#"<line number="3" type="method" hits="1"/><line number="4" type="x" hits="1"/>"#,
            // Where the tag ends.
            r#"<line number="3" a="/>" hits="1"/>"#,
            r#"<line number="3" a="'" hits="1"/><line b="'"/>"#,
            r#"<line number="3" a'="1"/><line b'="1" hits="1"/>"#,
            r#"<line number="3" a>="1" hits="1"/>"#,
            r#"<line number="3" hits="1"/ >"#,
            r#"<line number="3" hits="1" /="2"/>"#,
            r#"<line number="3" hits="1"//>"#,
            // Lines that are left to quick-xml.
            r#"<line number="3" hits="1"></line>"#,
            r#"<line number="3" hits="1"><conditions><condition/></conditions></line>"#,
            r#"<line number="3" hits="1" >text<line number="4" hits="1"/></line>"#,
            r#"<line number="3" hits="1"><line number="4" hits="1"></line> <line/></line>"#,
            r#"<line number="3" type="method" hits="1"><a><line number="4" hits="1"/></a></line>"#,
            r#"<line number="3" hits="1"><class filename="c"/><file name="c"/></line>"#,
            r#"<line number="3" hits="1"><class filename="c"><line number="4" hits="1"/></class></line>"#,
            r#"<line number="3" hits="1"><file name="c"><line number="4" hits="1"/></file></line>"#,
            r#"<line number="3" a/b="1" hits="1"/><line number="3" a-b_c="1" hits="1"/>"#,
            r#"<line number='3' hits="1"/><line number="&#52;" hits="1e3"/>"#,
            r#"<lines number="3" hits="1"/><lineage/><line:a/>"#,
            // White space for `char`, but not in XML.
            "\x0c<line number=\"3\" hits=\"1\"/>",
            // After text, comments and the like.
            r#"text<line number="3" hits="1"/>"#,
            r#"text<<line number="3" hits="1"/>"#,
            r#"<!--<line number="3" hits="1"/>--><line number="4" hits="1"/>"#,
            r#"<![CDATA[<line number="3" hits="1"/>]]><line number="4" hits="1"/>"#,
            r#"<?a <line number="3" hits="1"/>?><line number="4" hits="1"/>"#,
            r#"<source>src<line number="3" hits="1"/> x </source></sources>"#,
            "<line/> \n text \n <line/> \n ",
            // Outside of a file.
            r#"</class><line number="3" hits="1"/><line a/><class filename="b">"#,
            r#"</file><line number="3" hits="1"/><line a/><file name="b">"#,
            // Errors.
            r#"<line number="3" hits="1" hits="1"/>"#,
            r#"<line number="3" hits="1" a/>"#,
            r#"<line number="3" hits="1"/></b>"#,
            r#"<line number="3" hits="1"></b>"#,
            r#"<line number="3" hits="1"><line number="4" hits="1">"#,
            r#"<line number="3" hits="1"/"#,
            r#"<line number="3" hits="1"/><"#,
        ] {
            let sizes: Vec<usize> = (2..120).chain([usize::MAX]).collect();
            for (start, end) in [
                (r#"<class filename="a">"#, "</class>"),
                (r#"<file name="a">"#, "</file>"),
            ] {
                let xml = format!("<coverage>{start}{line}{lines}{line}{end}</coverage>");
                check_chunks(&xml, &sizes);
                check_chunks(&format!("\u{feff}{xml}\n"), &sizes);
                // Cut off inside or right after a line.
                for cut in 0..=line.len() + end.len() + 11 {
                    if let Some(xml) = xml.get(..xml.len() - cut) {
                        check_chunks(xml, &[usize::MAX]);
                    }
                }
            }
        }
    }

    #[test]
    fn reads_lines_across_the_border_of_the_buffer() {
        let lines = "\n  <line number=\"12\" hits=\"3\"/>".repeat(5000);
        for padding in 0..32 {
            let padding = " ".repeat(padding);
            let xml =
                format!("<coverage>{padding}<class filename=\"a\">{lines}</class></coverage>");
            assert!(xml.len() > 2 * crate::util::io::BUFFER_SIZE);
            check_chunks(&xml, &[usize::MAX]);
        }
    }

    /// The covered ones of the measured lines, with and without `branch_coverage`. Every
    /// report is read with and without the shortcut for plain lines.
    fn covered_lines<P: CoverageParser>(
        xml: &str,
        parser: impl Fn(&super::Parsers) -> &P,
    ) -> [Vec<u32>; 2] {
        [false, true].map(|branch_coverage| {
            let parsers = super::Parsers::new(&[], branch_coverage);
            let [covered, slowly_covered] = [usize::MAX, 1].map(|size| {
                let bytes = xml.as_bytes();
                let mut store = CoverageStore::default();
                parser(&parsers)
                    .parse(Chunks { bytes, size }, &mut store)
                    .expect("parse");
                let coverage = store.get("a").expect("a");
                let count = xml.matches("<line ").count() as u32;
                assert_eq!(coverage.measured_lines(), Vec::from_iter(1..=count));
                coverage.covered_lines()
            });
            assert_eq!(covered, slowly_covered, "{xml}");
            covered
        })
    }

    #[test]
    fn finds_missed_branches_in_cobertura() {
        let xml = r#"<coverage><packages/><class filename="a"><lines>
            <line number="1" hits="4" branch="true" condition-coverage="50% (1/2)"/>
            <line number="2" hits="4" branch="true" condition-coverage="100% (2/2)"/>
            <line number="3" hits="0" branch="true" condition-coverage="0% (0/2)"/>
            <line number="4" hits="4" branch="false"/>
            <line condition-coverage='75% (3/4)' branch='True' hits='4' number='5'></line>
            <line number="6" hits="4" branch="true" condition-coverage="0% (0/0)"/>
            <line number="7" hits="4" branch="true" condition-coverage="unknown"/>
            <line number="8" hits="4" branch="true" condition-coverage="50% &#40;1/2)"/>
            </lines></class></coverage>"#;
        let expected = [vec![1, 2, 4, 5, 6, 7, 8], vec![2, 4, 6, 7]];
        assert_eq!(covered_lines(xml, |parsers| &parsers.cobertura), expected);
    }

    #[test]
    fn finds_missed_branches_in_clover() {
        // Lines 1 to 4 as OpenClover writes them, and lines 5 to 7 as Istanbul does.
        let xml = r#"<coverage><project><file name="a">
            <line num="1" type="cond" truecount="3" falsecount="0"/>
            <line num="2" type="cond" truecount="0" falsecount="3"/>
            <line num="3" type="cond" truecount="1" falsecount="1"/>
            <line num="4" type="cond" truecount="0" falsecount="0"/>
            <line num="5" count="4" type="cond" truecount="1" falsecount="1"/>
            <line num="6" count="4" type="cond" truecount="2" falsecount="0"/>
            <line num="7" count="4" type="cond" truecount="0" falsecount="1"></line>
            <line num="8" count="4" type="stmt"/>
            </file></project></coverage>"#;
        let expected = [vec![1, 2, 3, 5, 6, 7, 8], vec![3, 6, 8]];
        assert_eq!(covered_lines(xml, |parsers| &parsers.clover), expected);
    }

    #[test]
    fn finds_missed_branches_in_jacoco() {
        let xml = r#"<report name="r"><package name=""><sourcefile name="a">
            <line nr="1" mi="0" ci="4" mb="1" cb="1"/>
            <line nr="2" mi="0" ci="4" mb="0" cb="2"/>
            <line nr="3" mi="4" ci="0" mb="2" cb="0"/>
            <line mb='1' cb='1' ci='4' mi='0' nr='4'></line>
            <line nr="5" mi="1" ci="4"/>
            </sourcefile></package></report>"#;
        let expected = [vec![1, 2, 4, 5], vec![2, 5]];
        assert_eq!(covered_lines(xml, |parsers| &parsers.jacoco), expected);
    }

    #[test]
    fn takes_plain_lines_out_of_the_buffer_only() {
        let xml =
            r#"<a> <line n="1"/><line n="2" /> <line n='3'/><line n="4"/><line n="5"></line>"#;
        let mut reader = Reader::from_reader(BufReader::new(xml.as_bytes()));
        reader.config_mut().trim_text(true);
        let mut lines = Vec::new();
        let mut read_lines = |reader: &mut Reader<_>| {
            read_plain_lines(
                reader,
                |attributes| {
                    let mut line = None;
                    let rest = visit_plain_attributes(attributes, |_, value| {
                        line = Some((parse_plain_number(value)?, 0));
                        Some(())
                    })?;
                    Some((line, rest))
                },
                |number, _| lines.push(number),
            )
        };

        // Nothing is in the buffer before the first event.
        assert!(!read_lines(&mut reader));
        assert_eq!(reader.buffer_position(), 0);

        let mut buf = Vec::new();
        reader.read_event_into(&mut buf).expect("<a>");
        assert!(!read_lines(&mut reader));
        let rest = r#"<line n='3'/><line n="4"/><line n="5"></line>"#;
        assert_eq!(reader.get_ref().buffer(), rest.as_bytes());
        // quick-xml knows about the bytes that it did not read itself.
        assert_eq!(reader.buffer_position(), (xml.len() - rest.len()) as u64);

        let event = reader.read_event_into(&mut buf).expect("line 3");
        assert!(matches!(event, Event::Empty(_)));
        // Line 5 is read, but quick-xml has to see its start tag.
        assert!(read_lines(&mut reader));
        assert_eq!(reader.get_ref().buffer(), br#"<line n="5"></line>"#);
        assert_eq!(lines, [1, 2, 4, 5]);
    }

    #[test]
    fn visits_only_plain_attributes() {
        /// The attributes and the bytes after them.
        type Visited<'a> = (Vec<(&'a [u8], &'a [u8])>, &'a [u8]);

        fn visit(attributes: &str) -> Option<Visited<'_>> {
            let mut visited = Vec::new();
            let rest = visit_plain_attributes(attributes.as_bytes(), |name, value| {
                visited.push((name, value));
                Some(())
            })?;
            Some((visited, rest))
        }

        let expected: [(&[u8], &[u8]); 2] = [(b"a", b"1"), (b"b", b"x > 'y'")];
        for rest in [
            "",
            " ",
            "/>",
            " />",
            ">",
            "><a b=\"1\"/>",
            "  c=\"1\"",
            "\nc=\"1\"",
            " =\"1\"",
            " /=\"1\"",
            " 'c=\"1\"",
            "c=\"1\"",
        ] {
            assert_eq!(visit(rest), Some((vec![], rest.as_bytes())), "{rest}");
            let attributes = format!(r#" a="1" b="x > 'y'"{rest}"#);
            let visited = Some((expected.to_vec(), rest.as_bytes()));
            assert_eq!(visit(&attributes), visited, "{rest}");
        }
        for other in [
            r#" a ="1""#,
            r#" a= "1""#,
            r#" a='1'"#,
            r#" a'="1""#,
            r#" a/="1""#,
            r#" a>="1""#,
            r#" a="1" a="1""#,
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
        store.add_line("src/foo.rs", 1, 2);
        store.add_line("src/foo.rs", 2, 0);

        let report =
            analyze_changed_coverage(&changed_files, &store, true, &[], false).expect("report");

        assert_eq!(report.total_changed, 2);
        assert_eq!(report.total_covered, 1);
        assert_eq!(report.uncovered_files.len(), 1);
        assert!(report.skipped_files.is_empty());
        let uncovered = &report.uncovered_files[0];
        assert_eq!(uncovered.path, "src/foo.rs");
        assert_eq!(uncovered.uncovered_lines, vec![2]);
        assert!(uncovered.covered_line_numbers.is_empty());

        let report =
            analyze_changed_coverage(&changed_files, &store, true, &[], true).expect("report");
        assert_eq!(report.uncovered_files[0].covered_line_numbers, vec![1]);
    }

    #[test]
    fn reports_unordered_changed_lines_once_and_in_order() {
        let changed_files = vec![ChangedFile {
            path: "src/foo.rs".to_string(),
            changed_lines: vec![90, 2, 90, 1, 70, 2],
        }];
        let mut store = CoverageStore::default();
        for (line, hits) in [(1, 0), (2, 1), (70, 0), (90, 0)] {
            store.add_line("src/foo.rs", line, hits);
        }

        for (store, expected) in [
            (store, vec![1, 70, 90]),
            (CoverageStore::default(), vec![1, 2, 70, 90]),
        ] {
            let report =
                analyze_changed_coverage(&changed_files, &store, true, &[], false).expect("report");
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
        let report =
            analyze_changed_coverage(&changed_files, &store, true, &[], false).expect("report");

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
        let report =
            analyze_changed_coverage(&changed_files, &store, false, &[], false).expect("report");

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
        store.add_line("src/main.go", 10, 1);

        let patterns = [Regex::new(r"^pkg/mongodb").expect("regex")];
        let report = analyze_changed_coverage(&changed_files, &store, true, &patterns, false)
            .expect("report");

        assert_eq!(report.total_changed, 1);
        assert_eq!(report.total_covered, 1);
        assert!(report.uncovered_files.is_empty());
        assert_eq!(report.skipped_files.len(), 1);
        let skipped = &report.skipped_files[0];
        assert_eq!(skipped.path, "pkg/mongodb/client.go");
        assert_eq!(skipped.pattern, r"^pkg/mongodb");
    }
}

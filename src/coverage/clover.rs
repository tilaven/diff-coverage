use std::io::{BufReader, Error, ErrorKind, Read, Result};
use std::path::Path;

use quick_xml::events::Event;
use quick_xml::Reader;

use super::{
    detect_format, parse_plain_number, parse_u32_lossy, read_number, read_plain_lines,
    visit_plain_attributes, CoverageParser, CoverageSink, Format, Line,
};
use crate::util::path::{current_dir, normalize_path};

#[derive(Default)]
pub struct CloverParser {
    /// Whether a line that ran counts as uncovered when some of its branches did not.
    pub branch_coverage: bool,
}

impl CoverageParser for CloverParser {
    fn can_parse<R: Read>(&self, reader: R) -> Result<bool> {
        Ok(detect_format(reader)? == Some(Format::Clover))
    }

    fn parse<R: Read>(&self, reader: R, sink: &mut dyn CoverageSink) -> Result<()> {
        let mut xml = Reader::from_reader(BufReader::with_capacity(
            crate::util::io::BUFFER_SIZE,
            reader,
        ));
        xml.config_mut().trim_text(true);
        let mut buf = Vec::new();
        let mut current_file: Option<usize> = None;
        // quick-xml reports a plain Eof for a document cut off between tags.
        let mut depth = 0usize;
        let mut has_element = false;
        // Whether `read_plain_lines` has recorded the `<line>` that comes next.
        let mut line_is_read = false;

        loop {
            let event = xml.read_event_into(&mut buf);
            match &event {
                Ok(Event::Start(_)) => {
                    depth += 1;
                    has_element = true;
                }
                Ok(Event::Empty(_)) => has_element = true,
                // An End without a matching Start is already an error.
                Ok(Event::End(_)) => depth -= 1,
                _ => {}
            }
            let after_tag = matches!(event, Ok(Event::Start(_) | Event::Empty(_) | Event::End(_)));
            match event {
                Ok(Event::Start(event)) => match event.name().as_ref() {
                    b"file" => {
                        if let Some(path) =
                            read_attribute_any(&event, &[b"path", b"filename", b"name"])?
                        {
                            let normalized = normalize_coverage_path(&path);
                            current_file = Some(sink.on_file(&normalized));
                        }
                    }
                    b"line" => {
                        if let Some(file) = current_file.filter(|_| !line_is_read) {
                            if let Some((number, hits)) =
                                read_line_attributes(&event, self.branch_coverage)?
                            {
                                sink.on_line(file, number, hits);
                            }
                        }
                    }
                    _ => {}
                },
                Ok(Event::Empty(event)) => match event.name().as_ref() {
                    b"file" => {
                        if let Some(path) =
                            read_attribute_any(&event, &[b"path", b"filename", b"name"])?
                        {
                            let normalized = normalize_coverage_path(&path);
                            sink.on_file(&normalized);
                        }
                    }
                    b"line" => {
                        if let Some(file) = current_file {
                            if let Some((number, hits)) =
                                read_line_attributes(&event, self.branch_coverage)?
                            {
                                sink.on_line(file, number, hits);
                            }
                        }
                    }
                    _ => {}
                },
                Ok(Event::End(event)) => {
                    if event.name().as_ref() == b"file" {
                        current_file = None;
                    }
                }
                Ok(Event::Eof) if depth == 0 && has_element => break,
                Ok(Event::Eof) => {
                    return Err(Error::new(
                        ErrorKind::InvalidData,
                        "Failed to parse Clover XML: truncated or incomplete XML",
                    ))
                }
                Err(err) => {
                    return Err(Error::new(
                        ErrorKind::InvalidData,
                        format!("Failed to parse Clover XML: {err}"),
                    ))
                }
                _ => {}
            }
            buf.clear();
            line_is_read = match current_file {
                Some(file) if after_tag => read_plain_lines(
                    &mut xml,
                    |attributes| read_plain_attributes(attributes, self.branch_coverage),
                    |number, hits| {
                        sink.on_line(file, number, hits);
                    },
                ),
                _ => false,
            };
        }

        Ok(())
    }
}

fn read_attribute_any(
    event: &quick_xml::events::BytesStart<'_>,
    keys: &[&[u8]],
) -> Result<Option<String>> {
    // `keys` are in priority order; attribute order in the XML does not matter.
    for key in keys {
        for attr in event.attributes() {
            let attr = attr.map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
            if attr.key.as_ref() == *key {
                let value = attr
                    .unescape_value()
                    .map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
                return Ok(Some(value.into_owned()));
            }
        }
    }
    Ok(None)
}

/// Fast path of `read_line_attributes`, `None` if the line needs the full one. Also returns
/// the bytes after the attributes.
fn read_plain_attributes(attributes: &[u8], branch_coverage: bool) -> Option<(Line, &[u8])> {
    if let Some((line, rest)) = read_statement(attributes) {
        return Some((Some(line), rest));
    }

    let mut number = None;
    let mut hits = None;
    let mut true_hits = None;
    let mut false_hits = None;
    let mut is_method = false;
    let rest = visit_plain_attributes(attributes, |name, value| {
        match name {
            b"num" | b"number" => number = Some(parse_plain_number(value)?),
            b"count" | b"hits" => hits = Some(parse_plain_number(value)?),
            b"truecount" => true_hits = Some(parse_plain_number(value)?),
            b"falsecount" => false_hits = Some(parse_plain_number(value)?),
            b"type" => match value {
                b"method" => is_method = true,
                b"stmt" | b"cond" => {}
                _ => return None,
            },
            _ => {}
        }
        Some(())
    })?;
    let hits = line_hits(hits, true_hits, false_hits, branch_coverage);
    let line = number.zip(hits).filter(|_| !is_method);
    Some((line, rest))
}

/// Shortcut for the lines that most reports are full of: ` num="1" type="stmt" count="2"`
/// and nothing else. `read_plain_attributes` looks at all others.
fn read_statement(attributes: &[u8]) -> Option<((u32, u32), &[u8])> {
    let (number, rest) = read_number(attributes.strip_prefix(b" num=\"")?, b'"')?;
    let (hits, rest) = read_number(rest.strip_prefix(b" type=\"stmt\" count=\"")?, b'"')?;
    let has_more_attributes = rest.starts_with(b" ");
    (!has_more_attributes).then_some(((number, hits), rest))
}

/// The hits of a line from its `count`, `truecount` and `falsecount`.
fn line_hits(
    count: Option<u32>,
    true_hits: Option<u32>,
    false_hits: Option<u32>,
    branch_coverage: bool,
) -> Option<u32> {
    if branch_coverage {
        let misses_branch = match count {
            // OpenClover: how often the condition was true, and how often false.
            None => true_hits == Some(0) || false_hits == Some(0),
            // Istanbul (Jest, Vitest): how many branches ran, and how many did not.
            Some(_) => false_hits > Some(0),
        };
        if misses_branch {
            return Some(0);
        }
    }
    // OpenClover conditionals have no `count`, only how often each branch ran.
    count.or(true_hits.max(false_hits))
}

fn read_line_attributes(
    event: &quick_xml::events::BytesStart<'_>,
    branch_coverage: bool,
) -> Result<Line> {
    let plain = read_plain_attributes(event.attributes_raw(), branch_coverage);
    if let Some((line, b"" | b" ")) = plain {
        return Ok(line);
    }

    let mut number: Option<u32> = None;
    let mut hits: Option<u32> = None;
    let mut true_hits: Option<u32> = None;
    let mut false_hits: Option<u32> = None;
    let mut line_type: Option<String> = None;

    for attr in event.attributes() {
        let attr = attr.map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
        match attr.key.as_ref() {
            b"num" | b"number" => {
                let value = attr
                    .unescape_value()
                    .map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
                number = parse_u32_lossy(&value);
            }
            b"count" | b"hits" => {
                let value = attr
                    .unescape_value()
                    .map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
                hits = parse_u32_lossy(&value);
            }
            b"truecount" => {
                let value = attr
                    .unescape_value()
                    .map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
                true_hits = parse_u32_lossy(&value);
            }
            b"falsecount" => {
                let value = attr
                    .unescape_value()
                    .map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
                false_hits = parse_u32_lossy(&value);
            }
            b"type" => {
                let value = attr
                    .unescape_value()
                    .map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
                line_type = Some(value.into_owned());
            }
            _ => {}
        }
    }

    if let Some(line_type) = line_type.as_deref() {
        if line_type == "method" {
            return Ok(None);
        }
    }

    let hits = line_hits(hits, true_hits, false_hits, branch_coverage);
    match (number, hits) {
        (Some(number), Some(hits)) => Ok(Some((number, hits))),
        _ => Ok(None),
    }
}

pub(super) fn normalize_coverage_path(path: &str) -> String {
    let path_obj = Path::new(path);
    if path_obj.is_absolute() {
        if let Some(cwd) = current_dir() {
            if let Ok(stripped) = path_obj.strip_prefix(cwd) {
                return normalize_path(&stripped.to_string_lossy());
            }
        }
    }
    normalize_path(path)
}

#[cfg(test)]
mod tests {
    use super::CloverParser;
    use crate::coverage::store::CoverageStore;
    use crate::coverage::CoverageParser;
    use std::io::Cursor;

    #[test]
    fn parses_statement_counts() {
        let file = Cursor::new(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/coverage_clover.xml"
        )));
        let mut store = CoverageStore::default();
        CloverParser::default()
            .parse(file, &mut store)
            .expect("parse clover");

        let coverage = store
            .file_coverage("src/Calculator.php")
            .expect("lookup")
            .expect("file coverage");
        assert!(coverage.is_covered(11));
        assert!(!coverage.is_covered(16));
    }

    #[test]
    fn matches_changed_lines_from_diff() {
        let diff_reader = std::io::BufReader::new(Cursor::new(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/git_diff.diff"
        ))));
        let changed = crate::diff::git::parse_unified_diff(diff_reader).expect("parse diff");

        let cov_file = Cursor::new(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/coverage_clover.xml"
        )));
        let mut store = CoverageStore::default();
        CloverParser::default()
            .parse(cov_file, &mut store)
            .expect("parse clover");

        let report = crate::coverage::analyze_changed_coverage(&changed, &store, true, &[], false);
        let report = report.expect("report");
        let calc = report
            .uncovered_files
            .iter()
            .find(|file| file.path.ends_with("src/Calculator.php"))
            .expect("calculator coverage");
        assert!(!calc.uncovered_lines.contains(&11));
    }

    #[test]
    fn ignores_method_lines() {
        let file = Cursor::new(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/coverage_clover.xml"
        )));
        let mut store = CoverageStore::default();
        CloverParser::default()
            .parse(file, &mut store)
            .expect("parse clover");

        let coverage = store
            .file_coverage("src/Calculator.php")
            .expect("lookup")
            .expect("file coverage");
        assert!(!coverage.is_covered(9));
        assert!(coverage.is_covered(11));
    }

    fn parse_str(xml: &str) -> CoverageStore {
        let mut store = CoverageStore::default();
        CloverParser::default()
            .parse(Cursor::new(xml), &mut store)
            .expect("parse clover");
        store
    }

    #[test]
    fn measures_conditional_lines_without_count() {
        let store = parse_str(
            r#"<coverage><file name="a.java">
                <line num="1" type="cond" truecount="1" falsecount="0"/>
                <line num="2" type="cond" truecount="0" falsecount="3"></line>
                <line num="3" type="cond" truecount="0" falsecount="0"/>
                <line num="4" type="cond" truecount="0" falsecount="0" count="2"/>
                <line num="5" type="cond" count="0" truecount="1" falsecount="1"/>
                <line num="6" type="method" truecount="1" falsecount="1"/>
                <line num="7" type="stmt"/>
            </file></coverage>"#,
        );

        let coverage = store
            .file_coverage("a.java")
            .expect("lookup")
            .expect("file coverage");
        assert_eq!(coverage.measured_lines(), vec![1, 2, 3, 4, 5]);
        assert_eq!(coverage.covered_lines(), vec![1, 2, 4]);
    }

    #[test]
    fn prefers_path_over_name_in_any_order() {
        let store = parse_str(
            r#"<coverage>
                <file name="index.js" path="src/a/index.js"><line num="1" count="1"/></file>
                <file path="src/b/index.js" name="index.js"><line num="1" count="0"/></file>
                <file name="empty.js" path="src/c/empty.js"/>
            </coverage>"#,
        );

        assert_eq!(store.files.len(), 3);
        assert!(store.get("src/a/index.js").expect("coverage").is_covered(1));
        assert!(!store.get("src/b/index.js").expect("coverage").is_covered(1));
        assert!(store.files.contains_key("src/c/empty.js"));
    }

    #[test]
    fn makes_absolute_paths_below_the_working_directory_relative() {
        let cwd = std::env::current_dir().expect("cwd");
        let inside = cwd.join("src/a.js").display().to_string();
        let store = parse_str(&format!(
            r#"<coverage><file name="{inside}"/><file name="/elsewhere/b.js"/></coverage>"#
        ));

        assert!(store.files.contains_key("src/a.js"));
        assert!(store.files.contains_key("/elsewhere/b.js"));
    }

    #[test]
    fn prefers_filename_over_name() {
        let store =
            parse_str(r#"<coverage><file name="index.js" filename="src/a/index.js"/></coverage>"#);

        assert!(store.files.contains_key("src/a/index.js"));
    }

    #[test]
    fn can_parse_clover_fixture() {
        let file = Cursor::new(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/coverage_clover.xml"
        )));
        assert!(CloverParser::default()
            .can_parse(file)
            .expect("detect clover"));
    }

    #[test]
    fn does_not_parse_cobertura_fixture() {
        let file = Cursor::new(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/coverage_cobertura.xml"
        )));
        assert!(!CloverParser::default()
            .can_parse(file)
            .expect("detect cobertura"));
    }

    /// The measured line of a report with one `<line>`, and whether it is covered.
    fn read_line(attributes: &[u8]) -> Result<Option<(u32, bool)>, String> {
        let xml = [
            b"<coverage><file name=\"a\"><line".as_slice(),
            attributes,
            b"/></file></coverage>",
        ]
        .concat();
        let mut store = CoverageStore::default();
        CloverParser::default()
            .parse(Cursor::new(xml), &mut store)
            .map_err(|err| err.to_string())?;
        let coverage = store.file_coverage("a").expect("lookup").expect("file");
        let line = coverage.measured_lines().first().copied();
        Ok(line.map(|line| (line, coverage.is_covered(line))))
    }

    #[test]
    fn reads_line_attributes_however_they_are_written() {
        for (attributes, expected) in [
            (r#" num="12" type="stmt" count="3""#, Some((12, true))),
            (r#" num='12' type='stmt' count='0'"#, Some((12, false))),
            (
                r#" num="1" number="2" count="1" hits="0""#,
                Some((2, false)),
            ),
            (r#" number="1" num="x" count="1""#, None),
            (r#" num="&#49;2" count="1e3""#, Some((12, true))),
            (r#" num="+5" count="+0""#, Some((5, false))),
            (r#" num="5.9" count="-1""#, Some((5, false))),
            (r#" num="4294967296" count="1""#, Some((u32::MAX, true))),
            (r#" num=" 5" count="1""#, None),
            (r#" num="5" count="x" truecount="1""#, Some((5, true))),
            (r#" num="5" truecount="x" falsecount="0""#, Some((5, false))),
            (r#" num="5" truecount="1" falsecount="x""#, Some((5, true))),
            (r#" num="5" type="method" count="1""#, None),
            (r#" num="5" type="&#109;ethod" count="1""#, None),
            (r#" num="5" type="Method" count="1""#, Some((5, true))),
            (r#" num="5" type="" count="1""#, Some((5, true))),
        ] {
            assert_eq!(
                read_line(attributes.as_bytes()),
                Ok(expected),
                "{attributes}"
            );
        }
    }

    #[test]
    fn reports_the_first_error_in_line_attributes() {
        for (attributes, expected) in [
            (
                &br#" type="method" type="method" num"#[..],
                "duplicated attribute",
            ),
            (br#" num="1" count="1" type="&x;" a"#, "unrecognized entity"),
            (
                br#" type="method" num="1" count"#,
                "must be directly followed by `=`",
            ),
            (b" num=\"1\" count=\"1\" type=\"\xff\"", "utf-8"),
        ] {
            let err = read_line(attributes).expect_err(expected);
            assert!(err.contains(expected), "{err}");
        }
    }

    #[test]
    fn rejects_truncated_or_empty_xml() {
        for xml in [
            "",
            r#"<?xml version="1.0"?>"#,
            r#"<coverage><file name="a.js"><line num="1" count="1"/>"#,
            r#"<coverage><file name="a.js"></file>
"#,
        ] {
            let err = CloverParser::default()
                .parse(Cursor::new(xml), &mut CoverageStore::default())
                .expect_err(xml);
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
            assert!(err.to_string().contains("truncated or incomplete XML"));
        }
    }

    #[test]
    fn accepts_complete_xml_with_prolog_comments_and_trailing_whitespace() {
        parse_str("<coverage/>");
        parse_str(
            r#"<?xml version="1.0"?>
<!DOCTYPE coverage SYSTEM "clover.dtd">
<!-- head -->
<coverage><file name="a.js"/></coverage>
<!-- tail -->

"#,
        );
    }

    fn detects(xml: &str) -> bool {
        CloverParser::default()
            .can_parse(Cursor::new(xml))
            .expect("detect clover")
    }

    #[test]
    fn detects_reports_by_structure() {
        for xml in [
            // Istanbul
            r#"<coverage generated="1" clover="3.2.0"><project name="All files"><metrics/></project></coverage>"#,
            // OpenClover
            r#"<coverage clover="4.4.1"><testproject timestamp="1"/></coverage>"#,
            "\u{feff}<?xml version=\"1.0\"?>\n<!DOCTYPE coverage SYSTEM \"clover.dtd\">\n<!-- head -->\n<coverage><project/></coverage>",
            r#"<coverage><file name="cobertura/a.py"><line num="1" count="1"/></file></coverage>"#,
        ] {
            assert!(detects(xml), "{xml}");
        }
    }

    #[test]
    fn detects_report_with_multibyte_character_at_any_offset() {
        for pad in ["", "a"] {
            let xml = format!(
                "<coverage><!--{pad}{}--><project/></coverage>",
                "é".repeat(8192)
            );
            assert!(detects(&xml));
        }
    }
}

use std::io::{BufReader, Error, ErrorKind, Read, Result};
use std::path::{Component, Path, PathBuf};

use super::store::source_key;
use super::{
    detect_format, parse_plain_number, parse_u32_lossy, read_plain_lines, visit_plain_attributes,
    CoverageParser, CoverageSink, Format, Line,
};
use crate::util::path::{current_dir, normalize_path};
use quick_xml::events::Event;
use quick_xml::Reader;

#[derive(Default)]
pub struct CoberturaParser {
    /// Whether a line that ran counts as uncovered when some of its branches did not.
    pub branch_coverage: bool,
}

impl CoverageParser for CoberturaParser {
    fn can_parse<R: Read>(&self, reader: R) -> Result<bool> {
        Ok(detect_format(reader)? == Some(Format::Cobertura))
    }

    fn parse<R: Read>(&self, reader: R, sink: &mut dyn CoverageSink) -> Result<()> {
        let mut xml = Reader::from_reader(BufReader::with_capacity(
            crate::util::io::BUFFER_SIZE,
            reader,
        ));
        xml.config_mut().trim_text(true);
        let mut buf = Vec::new();
        let mut current_file: Option<usize> = None;
        let mut sources: Vec<String> = Vec::new();
        let mut in_source = false;
        let mut root: Option<PathBuf> = None;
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
                    b"source" => {
                        sources.push(String::new());
                        in_source = true;
                    }
                    b"class" => {
                        if let Some(path) = read_attribute(&event, b"filename")? {
                            current_file = Some(record_file(sink, &path, root.as_deref()));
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
                    b"class" => {
                        if let Some(path) = read_attribute(&event, b"filename")? {
                            record_file(sink, &path, root.as_deref());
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
                    // Counts as a source, so that it is not mistaken for "exactly one".
                    b"source" => sources.push(String::new()),
                    _ => {}
                },
                Ok(Event::Text(text)) if in_source => {
                    if let (Some(source), Ok(text)) = (sources.last_mut(), text.unescape()) {
                        source.push_str(&text);
                    }
                }
                Ok(Event::CData(text)) if in_source => {
                    if let Some(source) = sources.last_mut() {
                        source.push_str(&String::from_utf8_lossy(&text));
                    }
                }
                Ok(Event::End(event)) => match event.name().as_ref() {
                    b"class" => current_file = None,
                    b"source" => in_source = false,
                    b"sources" => root = source_root(&sources),
                    _ => {}
                },
                Ok(Event::Eof) if depth == 0 && has_element => break,
                Ok(Event::Eof) => {
                    return Err(Error::new(
                        ErrorKind::InvalidData,
                        "Failed to parse Cobertura XML: truncated or incomplete XML",
                    ))
                }
                Err(err) => {
                    return Err(Error::new(
                        ErrorKind::InvalidData,
                        format!("Failed to parse Cobertura XML: {err}"),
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

pub(super) fn read_attribute(
    event: &quick_xml::events::BytesStart<'_>,
    key: &[u8],
) -> Result<Option<String>> {
    for attr in event.attributes() {
        let attr = attr.map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
        if attr.key.as_ref() == key {
            let value = attr
                .unescape_value()
                .map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
            return Ok(Some(value.into_owned()));
        }
    }
    Ok(None)
}

/// Fast path of `read_line_attributes`, `None` if the line needs the full one. Also returns
/// the bytes after the attributes.
fn read_plain_attributes(attributes: &[u8], branch_coverage: bool) -> Option<(Line, &[u8])> {
    if let Some((line, rest)) = read_number_and_hits(attributes) {
        return Some((Some(line), rest));
    }

    let mut number = None;
    let mut hits = None;
    let mut misses_branch = false;
    let rest = visit_plain_attributes(attributes, |name, value| {
        match name {
            b"number" => number = Some(parse_plain_number(value)?),
            b"hits" => hits = Some(parse_plain_number(value)?),
            b"condition-coverage" if branch_coverage => {
                if value.contains(&b'&') {
                    return None;
                }
                misses_branch = has_missed_condition(std::str::from_utf8(value).ok()?);
            }
            _ => {}
        }
        Some(())
    })?;
    let line = number.zip(hits.map(|hits| if misses_branch { 0 } else { hits }));
    Some((line, rest))
}

/// Shortcut for the lines that large reports are full of: ` number="1" hits="2"` and nothing
/// else. Other lines may be fine too, `read_plain_attributes` looks at them in full.
fn read_number_and_hits(attributes: &[u8]) -> Option<((u32, u32), &[u8])> {
    let (number, rest) = read_quoted_number(attributes.strip_prefix(b" number=\"")?)?;
    let (hits, rest) = read_quoted_number(rest.strip_prefix(b" hits=\"")?)?;
    let has_more_attributes = rest.starts_with(b" ");
    (!has_more_attributes).then_some(((number, hits), rest))
}

/// The number of up to 9 digits before the next quote, and the bytes after the quote.
fn read_quoted_number(bytes: &[u8]) -> Option<(u32, &[u8])> {
    let mut number = 0;
    for (index, &byte) in bytes.iter().take(10).enumerate() {
        match byte {
            b'0'..=b'9' if index < 9 => number = number * 10 + u32::from(byte - b'0'),
            b'"' if index > 0 => return Some((number, &bytes[index + 1..])),
            _ => break,
        }
    }
    None
}

/// Whether not all conditions of a line ran, from a text such as `50% (1/2)`.
fn has_missed_condition(condition_coverage: &str) -> bool {
    let counts = || {
        let (_, counts) = condition_coverage.split_once('(')?;
        let (covered, total) = counts.split_once(')')?.0.split_once('/')?;
        Some((covered.parse::<u32>().ok()?, total.parse::<u32>().ok()?))
    };
    counts().is_some_and(|(covered, total)| covered < total)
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
    let mut misses_branch = false;

    for attr in event.attributes() {
        let attr = attr.map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
        match attr.key.as_ref() {
            b"number" => {
                let value = attr
                    .unescape_value()
                    .map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
                number = value.parse().ok();
            }
            b"hits" => {
                let value = attr
                    .unescape_value()
                    .map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
                hits = parse_u32_lossy(&value);
            }
            b"condition-coverage" if branch_coverage => {
                let value = attr
                    .unescape_value()
                    .map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
                misses_branch = has_missed_condition(&value);
            }
            _ => {}
        }
    }

    match (number, hits) {
        (Some(number), Some(_)) if misses_branch => Ok(Some((number, 0))),
        (Some(number), Some(hits)) => Ok(Some((number, hits))),
        _ => Ok(None),
    }
}

/// The only `<source>`, relative to the current directory, if it is a directory below it.
/// Installed packages are skipped: they are copies, and the diff names the originals.
fn source_root(sources: &[String]) -> Option<PathBuf> {
    let [source] = sources else {
        return None;
    };
    let cwd = std::env::current_dir().ok()?.canonicalize().ok()?;
    let source = Path::new(source).canonicalize().ok()?;
    let root = source.strip_prefix(&cwd).ok()?;
    let installed = root
        .components()
        .any(|part| part.as_os_str() == "site-packages" || part.as_os_str() == "dist-packages");
    (!installed && !root.as_os_str().is_empty()).then(|| root.to_path_buf())
}

/// Registers the file of a `<class>` and returns its number for `on_line`.
fn record_file(sink: &mut dyn CoverageSink, filename: &str, root: Option<&Path>) -> usize {
    let mut key = normalize_coverage_path(filename);
    if let Some(full) = root.and_then(|root| prefixed_path(filename, root)) {
        key = source_key(&key, &full);
    }
    sink.on_file(&key)
}

/// `filename` below the source root, when that names an existing file.
fn prefixed_path(filename: &str, root: &Path) -> Option<String> {
    let file = normalize_path(filename);
    let file = Path::new(&file);
    let file = file.strip_prefix(".").unwrap_or(file);
    let joined = root.join(file);
    let below_root = file
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    (below_root && joined.is_file()).then(|| normalize_path(&joined.to_string_lossy()))
}

fn normalize_coverage_path(path: &str) -> String {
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
    use super::CoberturaParser;
    use crate::coverage::store::CoverageStore;
    use crate::coverage::CoverageParser;
    use std::io::Cursor;

    #[test]
    fn can_parse_cobertura_fixture() {
        let file = Cursor::new(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/coverage_cobertura.xml"
        )));
        assert!(CoberturaParser::default()
            .can_parse(file)
            .expect("detect cobertura"));
    }

    #[test]
    fn does_not_parse_clover_fixture() {
        let file = Cursor::new(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/coverage_clover.xml"
        )));
        assert!(!CoberturaParser::default()
            .can_parse(file)
            .expect("detect clover"));
    }

    #[test]
    fn parses_line_hits_from_fixture() {
        let file = Cursor::new(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/coverage_cobertura.xml"
        )));
        let mut store = CoverageStore::default();
        CoberturaParser::default()
            .parse(file, &mut store)
            .expect("parse cobertura");

        let coverage = store
            .file_coverage("Calculator.php")
            .expect("lookup")
            .expect("file coverage");
        assert_eq!(coverage.measured_lines(), vec![11, 16]);
        assert!(coverage.covered_lines().is_empty());
    }

    #[test]
    fn measures_hits_above_u32_max_as_covered() {
        let xml = r#"<?xml version="1.0"?>
<coverage>
  <packages>
    <package>
      <classes>
        <class filename="Big.php">
          <lines>
            <line number="3" hits="5000000000"/>
          </lines>
        </class>
      </classes>
    </package>
  </packages>
</coverage>"#;
        let mut store = CoverageStore::default();
        CoberturaParser::default()
            .parse(Cursor::new(xml), &mut store)
            .expect("parse cobertura");

        let coverage = store
            .file_coverage("Big.php")
            .expect("lookup")
            .expect("file coverage");
        assert_eq!(coverage.measured_lines(), vec![3]);
        assert_eq!(coverage.covered_lines(), vec![3]);
    }

    /// The measured line of a report with one `<line>`, and whether it is covered.
    fn read_line(attributes: &[u8]) -> Result<Option<(u32, bool)>, String> {
        let xml = [
            b"<coverage><class filename=\"a\"><line".as_slice(),
            attributes,
            b"/></class></coverage>",
        ]
        .concat();
        let mut store = CoverageStore::default();
        CoberturaParser::default()
            .parse(Cursor::new(xml), &mut store)
            .map_err(|err| err.to_string())?;
        let coverage = store.file_coverage("a").expect("lookup").expect("file");
        let line = coverage.measured_lines().first().copied();
        Ok(line.map(|line| (line, coverage.is_covered(line))))
    }

    #[test]
    fn reads_line_attributes_however_they_are_written() {
        for (attributes, expected) in [
            (r#" number="12" hits="3""#, Some((12, true))),
            (
                r#" number="12" hits="0" branch="false" "#,
                Some((12, false)),
            ),
            (r#" hits="1" number="007""#, Some((7, true))),
            (r#" branch="a&b" hits="1" number="7""#, Some((7, true))),
            (r#" number='12' hits='3'"#, Some((12, true))),
            ("\n\tnumber = \"12\"\r\n hits=\"3\"\n", Some((12, true))),
            (r#" number="12"hits="3""#, Some((12, true))),
            (r#" number="&#49;2" hits="&#x30;""#, Some((12, false))),
            (r#" number="+5" hits="+0""#, Some((5, false))),
            (r#" number="5" hits="1e3""#, Some((5, true))),
            (r#" number="5" hits="0.4""#, Some((5, false))),
            (r#" number="5" hits="-1""#, Some((5, false))),
            (r#" number="4294967295" hits="1""#, Some((u32::MAX, true))),
            (r#" number="4294967296" hits="1""#, None),
            (r#" number="5" hits="4294967296""#, Some((5, true))),
            (r#" number="1e3" hits="1""#, None),
            (r#" number=" 5" hits="1""#, None),
            (r#" number="5" hits="1 ""#, None),
            (r#" number="" hits="1""#, None),
            (r#" number="5" hits="""#, None),
            (r#" number="٣" hits="1""#, None),
            (r#" number="5""#, None),
            (r#" x:number="5" hits="1""#, None),
            (
                r#" a="" b="" c="" d="" e="" f="" g="" h="" i="" number="5" hits="1""#,
                Some((5, true)),
            ),
        ] {
            assert_eq!(
                read_line(attributes.as_bytes()),
                Ok(expected),
                "{attributes}"
            );
        }
    }

    #[test]
    fn takes_the_shortcut_only_for_number_and_hits() {
        for (attributes, expected) in [
            (r#" number="12" hits="3"/>"#, Some(((12, 3), "/>"))),
            (
                r#" number="1" hits="999999999">"#,
                Some(((1, 999_999_999), ">")),
            ),
            (r#" number="1" hits="0""#, Some(((1, 0), ""))),
            (r#" number="1" hits="1000000000"/>"#, None),
            (r#" number="1" hits=""/>"#, None),
            (r#" number="1" hits="-1"/>"#, None),
            (r#" number="1" hits="1"#, None),
            (r#" number="1" hits="1" branch="false"/>"#, None),
            (r#" hits="1" number="1"/>"#, None),
        ] {
            let line = super::read_number_and_hits(attributes.as_bytes());
            let expected = expected.map(|(line, rest): (_, &str)| (line, rest.as_bytes()));
            assert_eq!(line, expected, "{attributes}");
        }
    }

    #[test]
    fn reports_the_first_error_in_line_attributes() {
        for (attributes, expected) in [
            (
                &br#" number="1" number="1" hits"#[..],
                "duplicated attribute",
            ),
            (br#" number="1" hits="1" a="" a="""#, "duplicated attribute"),
            (br#" number="1" hits="&x;" hits="1""#, "unrecognized entity"),
            (
                br#" number="1" hits="1" a"#,
                "must be directly followed by `=`",
            ),
            (
                br#" number="1" hits="1" a="#,
                "`=` must be followed by an attribute value",
            ),
            (br#" number="1" hits=1"#, "must be enclosed"),
            (b" number=\"1\" hits=\"\xff\" a", "utf-8"),
        ] {
            let err = read_line(attributes).expect_err(expected);
            assert!(err.contains(expected), "{err}");
        }
        // The value of an attribute that is not used is not decoded.
        assert_eq!(
            read_line(b" number=\"1\" hits=\"1\" a=\"\xff&\""),
            Ok(Some((1, true)))
        );
    }

    #[test]
    fn rejects_truncated_or_empty_xml() {
        for xml in [
            "",
            r#"<?xml version="1.0"?>"#,
            r#"<coverage><class filename="a.py"><lines><line number="1" hits="1"/>"#,
            r#"<coverage><class filename="a.py"></class>
"#,
        ] {
            let err = CoberturaParser::default()
                .parse(Cursor::new(xml), &mut CoverageStore::default())
                .expect_err(xml);
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
            assert!(err.to_string().contains("truncated or incomplete XML"));
        }
    }

    #[test]
    fn accepts_complete_xml_with_prolog_comments_and_trailing_whitespace() {
        for xml in [
            "<coverage/>",
            r#"<?xml version="1.0"?>
<!DOCTYPE coverage SYSTEM "coverage-04.dtd">
<!-- head -->
<coverage><class filename="a.py"/></coverage>
<!-- tail -->

"#,
        ] {
            CoberturaParser::default()
                .parse(Cursor::new(xml), &mut CoverageStore::default())
                .expect(xml);
        }
    }

    /// Parses a report with the given `<sources>` and one class, returns the file keys.
    fn keys(sources: &[&str], filename: &str) -> Vec<String> {
        let sources: String = sources
            .iter()
            .map(|source| format!("<source>{source}</source>"))
            .collect();
        let xml = format!(
            r#"<coverage><sources>{sources}</sources><packages><class filename="{filename}"/></packages></coverage>"#
        );
        let mut store = CoverageStore::default();
        CoberturaParser::default()
            .parse(Cursor::new(xml), &mut store)
            .expect("parse cobertura");
        store.files.into_keys().map(|key| key.to_string()).collect()
    }

    #[test]
    fn prefixes_single_source_inside_the_working_directory() {
        let absolute = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        for source in [absolute, "src", "./src/", "<![CDATA[src]]>"] {
            for filename in ["coverage/mod.rs", "./coverage/mod.rs", "coverage\\mod.rs"] {
                // The name of the report is kept, the path below the source follows it.
                let name = filename.replace('\\', "/");
                assert_eq!(
                    keys(&[source], filename),
                    [format!("{name}\0src/coverage/mod.rs")],
                    "{source} {filename}"
                );
            }
        }
    }

    #[test]
    fn keeps_filename_when_the_source_cannot_be_applied() {
        let outside = std::env::temp_dir().display().to_string();
        let root = env!("CARGO_MANIFEST_DIR");
        for sources in [
            &[][..],
            &[""],
            &["."],
            &[root],
            &["src", "tests"],
            &["/srv/app/src"],
            &[&outside],
            &["Cargo.toml"],
        ] {
            assert_eq!(
                keys(sources, "coverage/mod.rs"),
                ["coverage/mod.rs"],
                "{sources:?}"
            );
        }
        // Not a file below the source.
        for filename in [
            "missing.rs",
            "src/coverage/mod.rs",
            "../src/main.rs",
            "coverage",
        ] {
            assert_eq!(keys(&["src"], filename), [filename]);
        }
    }

    fn detects(xml: &str) -> bool {
        CoberturaParser::default()
            .can_parse(Cursor::new(xml))
            .expect("detect cobertura")
    }

    #[test]
    fn detects_reports_by_structure() {
        // coverage.py: comments before a <sources> list longer than any fixed window.
        let long_sources = format!(
            r#"<?xml version="1.0" ?>
<coverage version="7.4" line-rate="1">
	<!-- Generated by coverage.py -->
	<sources>{}</sources>
	<packages/>
</coverage>"#,
            "<source>/srv/app</source>".repeat(1000)
        );
        for xml in [
            long_sources.as_str(),
            "\u{feff}<?xml version=\"1.0\"?>\n<!DOCTYPE coverage SYSTEM \"coverage-04.dtd\">\n<coverage><packages/></coverage>",
            r#"<coverage><class filename="a.py"/></coverage>"#,
        ] {
            assert!(detects(xml), "{xml}");
        }
    }

    #[test]
    fn ignores_text_that_only_mentions_cobertura() {
        for xml in [
            r#"<coverage generated="1"><project><file name="cobertura/a.py"><line num="1" count="0"/></file></project></coverage>"#,
            // JaCoCo and SonarQube generic coverage are not supported.
            r#"<report name="cobertura"><package><class sourcefilename="A.java"/></package></report>"#,
            r#"<coverage version="1"><file path="cobertura/a.py"><lineToCover lineNumber="1" covered="false"/></file></coverage>"#,
            "cobertura <class filename= line number= hits=",
            "",
        ] {
            assert!(!detects(xml), "{xml}");
        }
    }

    #[test]
    fn detects_report_with_multibyte_character_at_any_offset() {
        for pad in ["", "a"] {
            let xml = format!(
                "<coverage><!--{pad}{}--><packages/></coverage>",
                "é".repeat(8192)
            );
            assert!(detects(&xml));
        }
    }
}

use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Result};
use std::path::{Component, Path, PathBuf};

use memchr::memchr;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use super::cobertura::read_attribute;
use super::{
    detect_format, parse_plain_number, parse_u32_lossy, read_number, read_plain_lines,
    skip_white_space, visit_plain_attributes, CoverageParser, CoverageSink, Format, Line,
};
use crate::util::path::{current_dir, normalize_path};

pub struct JacocoParser {
    /// What to put in front of the package of a file: nothing, or each source root.
    prefixes: Vec<String>,
    /// Whether a line that ran counts as uncovered when some of its branches did not.
    branch_coverage: bool,
}

impl JacocoParser {
    /// JaCoCo names a file by its package only. Without `src_roots` it matches a changed
    /// file whose path ends the same way. With them it can only be below one of those.
    pub fn new(src_roots: &[PathBuf], branch_coverage: bool) -> Self {
        let mut prefixes: Vec<String> = src_roots.iter().map(|root| root_prefix(root)).collect();
        if prefixes.is_empty() {
            prefixes.push(String::new());
        }
        Self {
            prefixes,
            branch_coverage,
        }
    }

    fn keys(&self, package: &str, file: &str) -> Vec<String> {
        // The default package has no name and no directory.
        let separator = if package.is_empty() { "" } else { "/" };
        self.prefixes
            .iter()
            .map(|prefix| normalize_path(&format!("{prefix}{package}{separator}{file}")))
            .collect()
    }
}

/// The full path of a source root, with a final `/`. A relative one would also match a
/// directory of the same name in another module.
fn root_prefix(root: &Path) -> String {
    let root = normalize_path(&root.to_string_lossy());
    let cwd = current_dir().unwrap_or(Path::new(""));
    let mut full = PathBuf::new();
    for part in cwd.join(root).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                full.pop();
            }
            part => full.push(part),
        }
    }
    let mut prefix = normalize_path(&full.to_string_lossy());
    if !prefix.ends_with('/') {
        prefix.push('/');
    }
    prefix
}

/// The numbers that a sink gave the file being read: one for each source root.
type FileNumbers = Vec<usize>;

fn record_line(sink: &mut dyn CoverageSink, files: &[usize], line: Line) {
    if let Some((number, hits)) = line {
        for &file in files {
            sink.on_line(file, number, hits);
        }
    }
}

impl CoverageParser for JacocoParser {
    fn can_parse<R: Read>(&self, reader: R) -> Result<bool> {
        Ok(detect_format(reader)? == Some(Format::Jacoco))
    }

    fn parse<R: Read>(&self, reader: R, sink: &mut dyn CoverageSink) -> Result<()> {
        let mut xml = Reader::from_reader(BufReader::with_capacity(
            crate::util::io::BUFFER_SIZE,
            reader,
        ));
        xml.config_mut().trim_text(true);
        let mut buf = Vec::new();
        let mut package = String::new();
        let mut current_files: Option<FileNumbers> = None;
        // quick-xml reports a plain Eof for a document cut off between tags.
        let mut depth = 0usize;
        let mut has_element = false;
        // Whether `read_plain_lines` has recorded the `<line>` that comes next.
        let mut line_is_read = false;

        loop {
            let event = xml
                .read_event_into(&mut buf)
                .map_err(|err| invalid_data(format!("Failed to parse JaCoCo XML: {err}")))?;
            let after_tag = matches!(event, Event::Start(_) | Event::Empty(_) | Event::End(_));
            match &event {
                Event::Start(tag) | Event::Empty(tag) => {
                    let is_empty = matches!(event, Event::Empty(_));
                    has_element = true;
                    depth += usize::from(!is_empty);
                    match tag.name().as_ref() {
                        b"package" => package = read_attribute(tag, b"name")?.unwrap_or_default(),
                        b"sourcefile" => {
                            let files = read_attribute(tag, b"name")?.map(|name| {
                                let keys = self.keys(&package, &name);
                                keys.iter().map(|key| sink.on_file(key)).collect()
                            });
                            current_files = files.filter(|_| !is_empty);
                        }
                        b"line" => {
                            if let Some(files) = current_files.as_ref().filter(|_| !line_is_read) {
                                record_line(
                                    sink,
                                    files,
                                    read_line_attributes(tag, self.branch_coverage)?,
                                );
                            }
                        }
                        _ => {}
                    }
                }
                Event::End(tag) => {
                    // An End without a matching Start is already an error.
                    depth -= 1;
                    if tag.name().as_ref() == b"sourcefile" {
                        current_files = None;
                    }
                }
                Event::Eof if depth == 0 && has_element => return Ok(()),
                Event::Eof => {
                    return Err(invalid_data(
                        "Failed to parse JaCoCo XML: truncated or incomplete XML",
                    ))
                }
                _ => {}
            }
            buf.clear();
            line_is_read = match &current_files {
                Some(files) if after_tag => read_plain_lines(
                    &mut xml,
                    |attributes| read_plain_attributes(attributes, self.branch_coverage),
                    |number, hits| {
                        record_line(sink, files, Some((number, hits)));
                    },
                ),
                _ => false,
            };
            if after_tag && !line_is_read {
                skip_counters(&mut xml);
            }
        }
    }
}

/// Skips the `<counter .../>` elements that come next, as long as they are written the way
/// JaCoCo does and are complete in the buffer. They are only totals, but there are more of
/// them than of anything else. Call it only where `read_plain_lines` may be called.
fn skip_counters<R: Read>(xml: &mut Reader<BufReader<R>>) {
    let mut stream = xml.stream();
    let buffer = stream.get_ref().buffer();
    let mut rest = skip_white_space(buffer);
    while let Some(after) = skip_counter(rest) {
        rest = skip_white_space(after);
    }
    let used = buffer.len() - rest.len();
    stream.consume(used);
}

/// The bytes after the counter at the start of `bytes`.
fn skip_counter(bytes: &[u8]) -> Option<&[u8]> {
    let kind = bytes.strip_prefix(b"<counter type=\"")?;
    let rest = &kind[memchr(b'"', kind)?..];
    let (_, rest) = read_number(rest.strip_prefix(b"\" missed=\"")?, b'"')?;
    let (_, rest) = read_number(rest.strip_prefix(b" covered=\"")?, b'"')?;
    rest.strip_prefix(b"/>")
}

fn invalid_data(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, message.into())
}

/// Fast path of `read_line_attributes`, `None` if the line needs the full one. Also returns
/// the bytes after the attributes.
fn read_plain_attributes(attributes: &[u8], branch_coverage: bool) -> Option<(Line, &[u8])> {
    if let Some((line, rest)) = read_usual_attributes(attributes, branch_coverage) {
        return Some((Some(line), rest));
    }

    let mut number = None;
    let mut covered_instructions = 0;
    let mut missed_branches = 0;
    let rest = visit_plain_attributes(attributes, |name, value| {
        match name {
            b"nr" => number = Some(parse_plain_number(value)?),
            b"ci" => covered_instructions = parse_plain_number(value)?,
            b"mb" if branch_coverage => missed_branches = parse_plain_number(value)?,
            _ => {}
        }
        Some(())
    })?;
    if missed_branches > 0 {
        covered_instructions = 0;
    }
    let line = number.map(|number| (number, covered_instructions));
    Some((line, rest))
}

/// Shortcut for the attributes the way JaCoCo writes them. `read_plain_attributes` looks at
/// all others.
fn read_usual_attributes(attributes: &[u8], branch_coverage: bool) -> Option<((u32, u32), &[u8])> {
    let (number, rest) = read_number(attributes.strip_prefix(b" nr=\"")?, b'"')?;
    let (_, rest) = read_number(rest.strip_prefix(b" mi=\"")?, b'"')?;
    let (covered_instructions, rest) = read_number(rest.strip_prefix(b" ci=\"")?, b'"')?;
    let (missed_branches, rest) = read_number(rest.strip_prefix(b" mb=\"")?, b'"')?;
    let (_, rest) = read_number(rest.strip_prefix(b" cb=\"")?, b'"')?;
    if rest.starts_with(b" ") {
        return None;
    }
    let misses_branch = branch_coverage && missed_branches > 0;
    let hits = if misses_branch {
        0
    } else {
        covered_instructions
    };
    Some(((number, hits), rest))
}

/// The number of a line and how many of its instructions ran. JaCoCo does not know how
/// often they did. A line without `ci` counts as not covered.
fn read_line_attributes(tag: &BytesStart<'_>, branch_coverage: bool) -> Result<Line> {
    if let Some((line, b"" | b" ")) = read_plain_attributes(tag.attributes_raw(), branch_coverage) {
        return Ok(line);
    }
    let number = read_attribute(tag, b"nr")?.and_then(|value| value.parse().ok());
    let mut covered_instructions =
        read_attribute(tag, b"ci")?.and_then(|value| parse_u32_lossy(&value));
    if branch_coverage {
        let missed_branches = read_attribute(tag, b"mb")?.and_then(|value| parse_u32_lossy(&value));
        if missed_branches > Some(0) {
            covered_instructions = None;
        }
    }
    Ok(number.map(|number| (number, covered_instructions.unwrap_or(0))))
}

#[cfg(test)]
mod tests {
    use super::{root_prefix, JacocoParser};
    use crate::coverage::store::CoverageStore;
    use crate::coverage::{CoverageParser, CoverageSink};
    use crate::util::path::{current_dir, normalize_path};
    use std::io::Read;
    use std::path::{Path, PathBuf};

    fn parse(xml: &str, src_roots: &[&str]) -> CoverageStore {
        let roots: Vec<PathBuf> = src_roots.iter().map(PathBuf::from).collect();
        let mut store = CoverageStore::default();
        JacocoParser::new(&roots, false)
            .parse(xml.as_bytes(), &mut store)
            .expect("parse jacoco");
        store
    }

    fn sorted_keys(store: &CoverageStore) -> Vec<&str> {
        let mut keys: Vec<&str> = store.files.keys().map(|key| &**key).collect();
        keys.sort_unstable();
        keys
    }

    #[test]
    fn recognizes_only_jacoco_reports() {
        let can_parse = |xml: &str| {
            JacocoParser::new(&[], false)
                .can_parse(xml.as_bytes())
                .expect("detect")
        };
        for child in ["sessioninfo", "group", "package", "counter"] {
            assert!(can_parse(&format!(
                "<report name=\"a\"><{child}/></report>"
            )));
            assert!(!can_parse(&format!("<coverage><{child}/></coverage>")));
        }
        assert!(can_parse(
            r#"<?xml version="1.0"?><!DOCTYPE report PUBLIC "-//JACOCO//DTD Report 1.1//EN" "report.dtd"><report name="a"><package name=""/></report>"#
        ));
        assert!(!can_parse("<report><packages/><file name=\"a\"/></report>"));
        assert!(!can_parse("<testsuite><package/></testsuite>"));
    }

    #[test]
    fn a_line_is_covered_when_any_instruction_ran() {
        let store = parse(
            r#"<report name="a"><package name="com/x">
            <class name="com/x/A" sourcefilename="A.java"><method name="m" desc="()V" line="9"/></class>
            <sourcefile name="A.java">
                <line nr="1" mi="0" ci="3" mb="0" cb="0"/>
                <line nr="2" mi="3" ci="0" mb="0" cb="0"/>
                <line nr="3" mi="2" ci="1" mb="1" cb="1"/>
                <line nr='4' mi='0' ci='99999999999'></line>
                <line nr="5"/>
                <line ci="1"/>
                <counter type="LINE" missed="1" covered="3"/>
            </sourcefile><sourcefile name="Empty.java"/></package></report>"#,
            &[],
        );

        assert_eq!(sorted_keys(&store), ["com/x/A.java", "com/x/Empty.java"]);
        let file = store.get("com/x/A.java").expect("file");
        assert_eq!(file.measured_lines(), [1, 2, 3, 4, 5]);
        assert_eq!(file.covered_lines(), [1, 3, 4]);
    }

    #[test]
    fn skips_only_counters_written_the_usual_way() {
        let usual = br#"<counter type="A>B" missed="1" covered="20"/>"#;
        assert_eq!(super::skip_counter(usual), Some(&b""[..]));
        for other in [
            r#"<counter type="LINE" missed="1" covered="2">"#,
            r#"<counter type="LINE" missed="1" covered="2" />"#,
            r#"<counter type="LINE" missed="1" covered="2""#,
            r#"<counter type="LINE" missed="" covered="2"/>"#,
            r#"<counter missed="1" covered="2" type="LINE"/>"#,
            "<counters/>",
        ] {
            assert_eq!(super::skip_counter(other.as_bytes()), None, "{other}");
        }

        let counter = r#"<counter type="LINE" missed="1" covered="2"/>"#;
        let store = parse(
            &format!(
                r#"<report name="a"><package name="x">{counter}
                <sourcefile name="A.java">{counter}{counter}<line nr="1" ci="1"/>
                <counter></counter>{counter}<line nr="2" ci="1"/></sourcefile></package></report>"#
            ),
            &[],
        );
        let file = store.get("x/A.java").expect("file");
        assert_eq!(file.covered_lines(), [1, 2]);
    }

    #[test]
    fn puts_every_source_root_in_front_of_the_package() {
        let xml = r#"<report name="a"><package name="com/x"><sourcefile name="A.java">
            <line nr="1" ci="1"/></sourcefile></package>
            <package name=""><sourcefile name="B.java"/></package></report>"#;
        let store = parse(xml, &["one/src/", "two"]);

        assert_eq!(store.files.len(), 4);
        for root in ["one/src", "two"] {
            let find = |file: &str| {
                let file = store.file_coverage(&format!("{root}/{file}"));
                file.expect("lookup").expect("file")
            };
            assert_eq!(find("com/x/A.java").covered_lines(), [1]);
            assert!(find("B.java").measured_lines().is_empty());
        }
        for other in ["three/com/x/A.java", "three/two/com/x/A.java"] {
            assert!(store.file_coverage(other).expect("lookup").is_none());
        }
    }

    #[test]
    fn normalizes_source_roots() {
        let cwd = normalize_path(&current_dir().expect("cwd").to_string_lossy());
        for root in [
            "src/main/java",
            "./src//main/./java/",
            r"src\main\java",
            "a/../src/main/java",
            &format!("{cwd}/src/main/java"),
        ] {
            assert_eq!(
                root_prefix(Path::new(root)),
                format!("{cwd}/src/main/java/"),
                "{root}"
            );
        }
        for root in [".", "./", &cwd] {
            assert_eq!(root_prefix(Path::new(root)), format!("{cwd}/"), "{root}");
        }
        let sibling = root_prefix(Path::new("../common"));
        assert!(sibling.ends_with("/common/") && !sibling.contains(".."));
        assert!(!sibling.starts_with(&cwd));
    }

    #[test]
    fn rejects_broken_reports() {
        for xml in [
            "",
            "<report><package name=\"a\"><sourcefile name=\"A.java\">",
            "<report><package name=\"a\"></report>",
            "<report><package name=\"a\"><sourcefile name=\"A.java\"><line nr=\"1\" ci",
        ] {
            let mut store = CoverageStore::default();
            let result = JacocoParser::new(&[], false).parse(xml.as_bytes(), &mut store);
            assert!(result.is_err(), "{xml}");
        }
    }

    /// Everything the parser reported, in order.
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

    #[test]
    fn reads_the_same_whatever_is_in_the_buffer() {
        fn parse(bytes: &[u8], size: usize) -> (Vec<String>, String) {
            let mut recorder = Recorder::default();
            let result = JacocoParser::new(&[], false).parse(Chunks { bytes, size }, &mut recorder);
            (recorder.calls, format!("{result:?}"))
        }

        let plain = r#"<line nr="7" mi="0" ci="2" mb="0" cb="0"/>"#;
        for line in [
            plain,
            r#"<line nr="1" mi="4" ci="0" mb="2" cb="0"/>"#,
            r#"<line ci="1" nr="2"/>"#,
            r#"<line nr="3" ci="1" />"#,
            r#"<line  nr="3" ci="1"/>"#,
            r#"<line nr='3' ci="&#49;"/>"#,
            r#"<line nr="3" ci="1"></line>"#,
            r#"<line nr="3" ci="1"><line nr="4" ci="1"></line> <line/></line>"#,
            r#"<line nr="3" ci="1"><sourcefile name="c"><line nr="4" ci="1"/></sourcefile></line>"#,
            r#"<line nr="3" ci="1"></b>"#,
            r#"<line nr="3" ci="5000000000"/>"#,
            r#"<line nr="-3" ci="1"/><line nr="x" ci="1"/>"#,
            r#"<line nr="3" ci="x"/><line nr="3" ci=""/>"#,
            r#"<line nr="3"/><line ci="1"/><line/>"#,
            r#"<line nr="3" a="/>" ci="1"/>"#,
            r#"<counter type="LINE" missed="0" covered="1"/>"#,
            r#"<!--<line nr="3" ci="1"/>-->"#,
            r#"</sourcefile><line nr="3" ci="1"/><sourcefile name="B.java">"#,
            r#"<line nr="3" ci="1" ci="1"/>"#,
            r#"<line nr="3" ci="1" a/>"#,
            r#"<line nr="3" ci="1"/></b>"#,
        ] {
            for space in ["", "\n    "] {
                let xml = format!(
                    r#"<report name="a"><package name="x"><sourcefile name="A.java">{plain}{space}{line}{space}{plain}{space}</sourcefile></package></report>"#
                );
                // With one byte in the buffer quick-xml has to read every line itself.
                let expected = parse(xml.as_bytes(), 1);
                for size in (2..150).chain([usize::MAX]) {
                    assert_eq!(parse(xml.as_bytes(), size), expected, "{size}: {xml}");
                }
                for end in 0..xml.len() {
                    let cut = &xml.as_bytes()[..end];
                    assert_eq!(parse(cut, usize::MAX), parse(cut, 1), "{end}: {xml}");
                }
            }
        }
    }
}

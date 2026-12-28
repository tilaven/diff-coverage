use std::collections::HashMap;
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Result};

use memchr::memchr;

use super::clover::normalize_coverage_path;
use super::{parse_u32_lossy, read_number, CoverageParser, CoverageSink};
use crate::util::io::BUFFER_SIZE;

const BOM: &[u8] = b"\xef\xbb\xbf";

/// Reads the tracefiles of `lcov`, which many other tools write too. The format is
/// described in <https://github.com/linux-test-project/lcov/blob/master/man/geninfo.1>.
#[derive(Default)]
pub struct LcovParser {
    /// Whether a line that ran counts as uncovered when some of its branches did not.
    pub branch_coverage: bool,
}

impl CoverageParser for LcovParser {
    /// Looks only at the first line that has any content.
    fn can_parse<R: Read>(&self, reader: R) -> Result<bool> {
        let mut reader = BufReader::new(reader);
        while let Some(&byte) = reader.fill_buf()?.first() {
            if byte == b'#' {
                reader.skip_until(b'\n')?;
            } else if byte.is_ascii_whitespace() || BOM.contains(&byte) {
                reader.consume(1);
            } else {
                break;
            }
        }
        let mut start = Vec::new();
        reader.take(3).read_to_end(&mut start)?;
        Ok(matches!(&start[..], b"TN:" | b"SF:"))
    }

    fn parse<R: Read>(&self, reader: R, sink: &mut dyn CoverageSink) -> Result<()> {
        let mut reader = BufReader::with_capacity(BUFFER_SIZE, reader);
        let mut record: Option<Record> = None;
        let mut line = Vec::new();
        let mut line_number = 0usize;

        loop {
            if let Some(record) = &mut record {
                line_number += read_plain_lines(&mut reader, record, sink)?;
            }
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            line_number += 1;
            read_line(&line, &mut record, self.branch_coverage, sink)
                .map_err(|problem| invalid(&format!("line {line_number}: {problem}")))?;
        }

        // Nothing else tells that the end of the file is missing.
        if record.is_some() {
            return Err(invalid(
                "truncated report, the last end_of_record is missing",
            ));
        }
        Ok(())
    }
}

fn invalid(problem: &str) -> Error {
    Error::new(
        ErrorKind::InvalidData,
        format!("Failed to parse LCOV: {problem}"),
    )
}

/// What a report says about one source file, from `SF:` to `end_of_record`.
struct Record {
    /// The number that the sink gave the file.
    file: usize,
    /// The line and the hits of every `DA:`.
    lines: Vec<(u32, u32)>,
    /// Whether a line that ran counts as uncovered when some of its branches did not.
    branch_coverage: bool,
    /// The branches of each line. Until the end of the record a line can be there again.
    branches: Vec<(u32, Branches)>,
    /// The line and the hits of each function, by its name.
    functions: HashMap<Vec<u8>, (u32, u32)>,
}

/// The branches that start on one line.
struct Branches {
    any_taken: bool,
    any_missed: bool,
}

impl Branches {
    fn add(&mut self, other: &Self) {
        self.any_taken |= other.any_taken;
        self.any_missed |= other.any_missed;
    }
}

impl Record {
    fn new(file: usize, branch_coverage: bool) -> Self {
        Self {
            file,
            lines: Vec::new(),
            branch_coverage,
            branches: Vec::new(),
            functions: HashMap::new(),
        }
    }

    /// With `branch_coverage` the sink gets the lines at the end of the record, because the
    /// branches of a line may be listed after it.
    fn add_line(&mut self, line: u32, hits: u32, sink: &mut dyn CoverageSink) {
        self.lines.push((line, hits));
        if !self.branch_coverage {
            sink.on_line(self.file, line, hits);
        }
    }

    fn add_branch(&mut self, line: u32, taken: bool) {
        let branch = Branches {
            any_taken: taken,
            any_missed: !taken,
        };
        // All branches of a line usually follow each other.
        match self.branches.last_mut() {
            Some((last_line, branches)) if *last_line == line => branches.add(&branch),
            _ => self.branches.push((line, branch)),
        }
    }

    /// Some tools do not write a `DA:` for every line. What is known about the branches on
    /// a line then says whether it ran. Functions are used only for a file without any `DA:`,
    /// because coverage.py lets a function start at its docstring, which is not code.
    fn finish(mut self, sink: &mut dyn CoverageSink) {
        self.lines.sort_unstable();
        self.branches.sort_unstable_by_key(|(line, _)| *line);
        self.branches
            .dedup_by(|(line, branches), (kept_line, kept)| {
                let is_same = line == kept_line;
                if is_same {
                    kept.add(branches);
                }
                is_same
            });

        if self.branch_coverage {
            // Both lists are sorted, so one pass over them is enough.
            let missed = self.branches.iter().filter(|(_, it)| it.any_missed);
            let mut missed = missed.map(|(line, _)| *line).peekable();
            for &(line, hits) in &self.lines {
                while missed.next_if(|&missed| missed < line).is_some() {}
                let misses_branch = missed.peek() == Some(&line);
                sink.on_line(self.file, line, if misses_branch { 0 } else { hits });
            }
        }

        for (line, branches) in &self.branches {
            // Without a `DA:` a line counts as covered only if all its branches ran.
            let may_miss = !self.branch_coverage
                && self
                    .lines
                    .binary_search_by_key(line, |(line, _)| *line)
                    .is_ok();
            let is_covered = branches.any_taken && (may_miss || !branches.any_missed);
            sink.on_line(self.file, *line, u32::from(is_covered));
        }
        if self.lines.is_empty() {
            for (line, hits) in self.functions.values() {
                let has_branches = self.branches.binary_search_by_key(line, |(line, _)| *line);
                if has_branches.is_err() {
                    sink.on_line(self.file, *line, *hits);
                }
            }
        }
    }
}

/// Reads the `DA:<line>,<hits>` and `BRDA:<line>,<block>,<branch>,<taken>` lines that come
/// next, as long as they are complete in the buffer, and returns how many there were. This is
/// only a shortcut for the most common lines: it stops before anything else, and `read_line`
/// continues from there.
fn read_plain_lines<R: Read>(
    reader: &mut BufReader<R>,
    record: &mut Record,
    sink: &mut dyn CoverageSink,
) -> Result<usize> {
    let buffer = reader.fill_buf()?;
    let mut rest = buffer;
    let mut count = 0;
    loop {
        if let Some((line, hits, after)) = read_plain_line(rest) {
            record.add_line(line, hits, sink);
            rest = after;
        } else if let Some((line, taken, after)) = read_plain_branch(rest) {
            record.add_branch(line, taken);
            rest = after;
        } else {
            break;
        }
        count += 1;
    }
    let used = buffer.len() - rest.len();
    reader.consume(used);
    Ok(count)
}

/// One line of `read_plain_lines` and the bytes after it.
fn read_plain_line(bytes: &[u8]) -> Option<(u32, u32, &[u8])> {
    let (line, rest) = read_number(bytes.strip_prefix(b"DA:")?, b',')?;
    let (hits, rest) = read_number(rest, b'\n')?;
    Some((line, hits, rest))
}

/// A branch of `read_plain_lines`, its line and whether it was taken, and the bytes after it.
fn read_plain_branch(bytes: &[u8]) -> Option<(u32, bool, &[u8])> {
    let (line, rest) = read_number(bytes.strip_prefix(b"BRDA:")?, b',')?;
    let (_block, rest) = read_number(rest, b',')?;
    let (_branch, rest) = read_number(rest, b',')?;
    if let Some(rest) = rest.strip_prefix(b"-\n") {
        return Some((line, false, rest));
    }
    let (hits, rest) = read_number(rest, b'\n')?;
    Some((line, hits > 0, rest))
}

/// Reads any line. The error says what is wrong with it.
fn read_line(
    line: &[u8],
    record: &mut Option<Record>,
    branch_coverage: bool,
    sink: &mut dyn CoverageSink,
) -> std::result::Result<(), &'static str> {
    let line = line.strip_prefix(BOM).unwrap_or(line).trim_ascii();
    if line.is_empty() || line.starts_with(b"#") {
        return Ok(());
    }
    if line == b"end_of_record" {
        if let Some(record) = record.take() {
            record.finish(sink);
        }
        return Ok(());
    }

    let name_end = memchr(b':', line).unwrap_or(line.len());
    let (name, content) = line.split_at(name_end);
    let content = content.strip_prefix(b":").unwrap_or(content);
    match name {
        b"SF" => {
            if record.is_some() {
                return Err("SF without an end_of_record for the file before");
            }
            if content.is_empty() {
                return Err("SF without a path");
            }
            let path = normalize_coverage_path(&String::from_utf8_lossy(content));
            // One file must not get two entries because only some reports write the "./".
            let path = path.trim_start_matches("./");
            *record = Some(Record::new(sink.on_file(path), branch_coverage));
        }
        b"DA" | b"BRDA" | b"FN" | b"FNDA" => {
            let record = record.as_mut().ok_or("no SF names the file of this line")?;
            match name {
                b"DA" => {
                    let (line, hits) = parse_line_hits(content).ok_or("malformed DA")?;
                    record.add_line(line, hits, sink);
                }
                b"BRDA" => {
                    let (line, taken) = parse_branch(content).ok_or("malformed BRDA")?;
                    record.add_branch(line, taken);
                }
                b"FN" => {
                    let (line, function) = parse_function(content).ok_or("malformed FN")?;
                    record.functions.insert(function.to_vec(), (line, 0));
                }
                _ => {
                    let (hits, function) = split_at_comma(content).ok_or("malformed FNDA")?;
                    let hits = parse_hits(hits).ok_or("malformed FNDA")?;
                    if let Some(function) = record.functions.get_mut(function) {
                        function.1 = hits;
                    }
                }
            }
        }
        // Totals, names of tests and whatever newer versions add.
        _ if name
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b'_') => {}
        _ => return Err("not a line of an LCOV report"),
    }
    Ok(())
}

/// `<line>,<hits>` and maybe `,<checksum>`.
fn parse_line_hits(content: &[u8]) -> Option<(u32, u32)> {
    let (line, rest) = split_at_comma(content)?;
    let (hits, checksum) = split_at_comma(rest).unwrap_or((rest, b""));
    if checksum.contains(&b',') {
        return None;
    }
    Some((parse_line_number(line)?, parse_hits(hits)?))
}

/// `<line>,<block>,<branch>,<taken>`: the line and whether the branch was taken. The
/// branch can be an expression with commas.
fn parse_branch(content: &[u8]) -> Option<(u32, bool)> {
    let (line, rest) = split_at_comma(content)?;
    let (_block, rest) = split_at_comma(rest)?;
    let last_comma = rest.iter().rposition(|&byte| byte == b',')?;
    let taken = match &rest[last_comma + 1..] {
        // The line never ran.
        b"-" => 0,
        hits => parse_hits(hits)?,
    };
    Some((parse_line_number(line)?, taken > 0))
}

/// `<first line>,<name>` or `<first line>,<last line>,<name>`: the first line and the name.
fn parse_function(content: &[u8]) -> Option<(u32, &[u8])> {
    let (line, name) = split_at_comma(content)?;
    let name = match split_at_comma(name) {
        Some((last_line, name)) if parse_line_number(last_line).is_some() => name,
        _ => name,
    };
    Some((parse_line_number(line)?, name))
}

fn split_at_comma(content: &[u8]) -> Option<(&[u8], &[u8])> {
    let comma = content.iter().position(|&byte| byte == b',')?;
    Some((&content[..comma], &content[comma + 1..]))
}

fn parse_line_number(value: &[u8]) -> Option<u32> {
    std::str::from_utf8(value).ok()?.trim().parse().ok()
}

/// Counts below zero, which gcov writes when its counters are damaged, are read as 0,
/// the way lcov does.
fn parse_hits(value: &[u8]) -> Option<u32> {
    parse_u32_lossy(std::str::from_utf8(value).ok()?.trim())
}

#[cfg(test)]
mod tests {
    use super::LcovParser;
    use crate::coverage::store::CoverageStore;
    use crate::coverage::CoverageParser;
    use std::io::{BufReader, Read};

    fn can_parse(text: &str) -> bool {
        LcovParser::default()
            .can_parse(text.as_bytes())
            .expect("detect")
    }

    /// Returns one byte per read, so that no line is ever complete in the buffer.
    struct Bytes<'a>(&'a [u8]);

    impl Read for Bytes<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let len = buf.len().min(1);
            self.0.read(&mut buf[..len])
        }
    }

    /// The measured and the covered lines of `a.rs`, read with and without the shortcut.
    fn parse(report: &str) -> Result<(Vec<u32>, Vec<u32>), String> {
        fn read(reader: impl Read) -> Result<(Vec<u32>, Vec<u32>), String> {
            let mut store = CoverageStore::default();
            LcovParser::default()
                .parse(reader, &mut store)
                .map_err(|err| err.to_string())?;
            let coverage = store.get("a.rs").expect("a.rs");
            Ok((coverage.measured_lines(), coverage.covered_lines()))
        }
        let result = read(report.as_bytes());
        assert_eq!(result, read(Bytes(report.as_bytes())), "{report}");
        result
    }

    /// `parse` for the lines between `SF:` and `end_of_record`.
    fn parse_record(lines: &str) -> Result<(Vec<u32>, Vec<u32>), String> {
        parse(&format!("TN:\nSF:a.rs\n{lines}\nend_of_record\n"))
    }

    #[test]
    fn recognizes_reports_by_their_first_line() {
        for text in [
            "TN:\nSF:a.rs\n",
            "TN:unit\r\n",
            "SF:/src/a.rs\n",
            "\u{feff}\r\n\n# made by hand\n  # twice\nTN:\n",
        ] {
            assert!(can_parse(text), "{text:?}");
        }
        for text in ["", "\n", "#", "TN", "SFX:a", "DA:1,1", "mode: set", "<a/>"] {
            assert!(!can_parse(text), "{text:?}");
        }
    }

    #[test]
    fn rejects_other_content_without_reading_it_all() {
        for start in ["", "TN\n", "# comment\n", "SF"] {
            let mut input = start.as_bytes().chain(std::io::repeat(b'a').take(1 << 20));
            assert!(!LcovParser::default().can_parse(&mut input).expect("detect"));
            assert!(input.get_ref().1.limit() > 0, "{start:?}");
        }
    }

    #[test]
    fn reads_hits_of_lines() {
        let lines = "DA:1,1\nDA:2,0\nDA:3,7,c2hh\r\nDA:4,99999999999999999999\n DA:5,1.5e3 \n\
                     DA:6,-4\n# comment\n\nDA:7,0\nDA:7,2\nDA:7,0";
        assert_eq!(
            parse_record(lines),
            Ok((vec![1, 2, 3, 4, 5, 6, 7], vec![1, 3, 4, 5, 7]))
        );
    }

    #[test]
    fn adds_up_records_of_one_file() {
        let report = "TN:a\nSF:a.rs\nDA:1,1\nDA:2,0\nend_of_record\n\
                      TN:b\nSF:./a.rs\nDA:2,1\nDA:3,0\nend_of_record";
        assert_eq!(parse(report), Ok((vec![1, 2, 3], vec![1, 2])));
    }

    #[test]
    fn uses_branches_of_lines() {
        // Lines 1 to 3 have no DA. The branch of line 6 is an expression.
        let lines = "BRDA:1,0,0,1\nBRDA:1,0,1,0\nBRDA:2,0,0,1\nBRDA:2,0,1,3\nBRDA:3,0,0,-\n\
                     BRDA:4,0,0,2\nBRDA:4,0,1,-\nBRDA:5,e0,0,0\nBRDA:6,0,f(a, b),1\n\
                     DA:4,0\nDA:5,1";
        assert_eq!(
            parse_record(lines),
            Ok((vec![1, 2, 3, 4, 5, 6], vec![2, 4, 5, 6]))
        );
    }

    #[test]
    fn finds_missed_branches() {
        // Branches come before or after their line. Line 5 has no DA, line 6 no branches.
        let report = "TN:\nSF:a.rs\nBRDA:1,0,0,1\nBRDA:1,0,1,0\nDA:1,3\nDA:2,3\nDA:3,3\nDA:4,0\n\
                      DA:6,1\nDA:7,0\nBRDA:2,0,0,1\nBRDA:2,0,1,-\nBRDA:3,0,0,1\nBRDA:3,0,1,2\n\
                      BRDA:4,0,0,-\nBRDA:5,0,0,1\nend_of_record\n";
        for (branch_coverage, expected) in [(false, vec![1, 2, 3, 5, 6]), (true, vec![3, 5, 6])] {
            let mut store = CoverageStore::default();
            LcovParser { branch_coverage }
                .parse(report.as_bytes(), &mut store)
                .expect("parse");
            let coverage = store.get("a.rs").expect("a.rs");
            assert_eq!(coverage.measured_lines(), vec![1, 2, 3, 4, 5, 6, 7]);
            assert_eq!(coverage.covered_lines(), expected);
        }
    }

    #[test]
    fn uses_functions_of_a_file_without_lines() {
        let lines = "FN:1,main\nFN:2,9,f(int, int)\nFN:3,g\nFN:4,h\nFN:5,i\nFN:5,j\n\
                     FNDA:1,main\nFNDA:2,f(int, int)\nFNDA:3,g\nFNDA:4,h\nFNDA:1,i\nFNDA:0,j\n\
                     FNDA:1,unknown\nBRDA:4,0,0,0";
        assert_eq!(
            parse_record(lines),
            Ok((vec![1, 2, 3, 4, 5], vec![1, 2, 3, 5]))
        );
    }

    #[test]
    fn ignores_functions_of_a_file_with_lines() {
        // coverage.py writes this for a function with a docstring on line 2.
        let lines = "DA:1,1\nDA:3,0\nFN:2,3,f\nFNDA:0,f";
        assert_eq!(parse_record(lines), Ok((vec![1, 3], vec![1])));
    }

    #[test]
    fn ignores_totals_and_unknown_directives() {
        let lines = "VER:1\nFNL:0,1,2\nFNA:0,1,main\nDA:1,1\nLF:1\nLH:1\nBRF:0\nMCDC:1,2,t,1,0,a";
        assert_eq!(parse_record(lines), Ok((vec![1], vec![1])));
    }

    #[test]
    fn rejects_malformed_lines() {
        for line in [
            "DA:1",
            "DA:",
            "DA",
            "DA:x,1",
            "DA:1,",
            "DA:1,x",
            "DA:-1,1",
            "DA:1,1,a,b",
            "BRDA:1,0,1",
            "BRDA:1,0,0,x",
            "FN:main",
            "FN:x,main",
            "FNDA:1",
            "FNDA:x,main",
            "SF:b.rs",
            "end_of_rec",
            "text",
        ] {
            let error = parse_record(&format!("DA:1,1\n{line}\nDA:2,1")).expect_err(line);
            assert!(error.contains("line 4: "), "{line}: {error}");
        }
    }

    #[test]
    fn rejects_lines_outside_of_a_record() {
        for report in [
            "TN:\nDA:1,1\n",
            "TN:\nSF:\n",
            "TN:\nSF:a\nend_of_record\nFN:1,a\n",
        ] {
            let mut store = CoverageStore::default();
            assert!(LcovParser::default()
                .parse(report.as_bytes(), &mut store)
                .is_err());
        }
    }

    #[test]
    fn rejects_a_cut_off_report_wherever_a_record_is_open() {
        let report = "SF:a.rs\nFN:1,f\nFNDA:1,f\nBRDA:1,0,0,1\nDA:1,1\nDA:2,10\nend_of_record";
        for end in "SF:a".len()..report.len() {
            assert!(parse(&report[..end]).is_err(), "{:?}", &report[..end]);
        }
        assert_eq!(parse(report), Ok((vec![1, 2], vec![1, 2])));
    }

    #[test]
    fn accepts_a_report_without_files() {
        let mut store = CoverageStore::default();
        let reader = BufReader::new("TN:\n".as_bytes());
        LcovParser::default()
            .parse(reader, &mut store)
            .expect("parse");
        assert!(store.files.is_empty());
    }
}

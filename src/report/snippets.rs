//! Finds the source code of uncovered lines, so that reports can show it.

use std::borrow::Cow;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Component, Path, PathBuf};

use super::highlight::{Highlighter, Token};
use super::UncoveredFile;
use crate::util::io::{Lines, BUFFER_SIZE};

/// How many lines to show before and after a marked one.
const CONTEXT_LINES: u32 = 4;

/// Lines of a source file that follow each other, at least one of them marked as covered or
/// uncovered.
#[derive(Debug, Default, PartialEq)]
pub struct Snippet {
    pub lines: Vec<SnippetLine>,
}

#[derive(Debug, PartialEq)]
pub struct SnippetLine {
    pub number: u32,
    pub text: String,
    pub is_uncovered: bool,
    /// Set only by `highlighted_snippets`.
    pub is_covered: bool,
    /// The parts of `text` to color. Set only by `highlighted_snippets`.
    pub tokens: Vec<Token>,
}

/// The directories that the paths of a diff can be relative to.
pub struct SourceDirs(Vec<PathBuf>);

impl SourceDirs {
    /// The root of the git repository, which `git diff` uses, and the current directory.
    pub fn find() -> Self {
        let current = std::env::current_dir().and_then(|dir| dir.canonicalize());
        Self(current.map_or(Vec::new(), |dir| source_dirs(&dir)))
    }

    /// The code around the uncovered lines, or `None` if the source file cannot be read.
    pub fn snippets(&self, file: &UncoveredFile) -> Option<Vec<Snippet>> {
        read_snippets(self.open(&file.path)?, &file.uncovered_lines, &[], None).ok()
    }

    /// The code around the uncovered and the covered lines with its tokens, or `None` if the
    /// source file cannot be read.
    pub fn highlighted_snippets(
        &self,
        path: &str,
        uncovered_lines: &[u32],
        covered_lines: &[u32],
    ) -> Option<Vec<Snippet>> {
        let highlighter = Highlighter::for_path(path);
        read_snippets(
            self.open(path)?,
            uncovered_lines,
            covered_lines,
            highlighter,
        )
        .ok()
    }

    fn open(&self, path: &str) -> Option<BufReader<File>> {
        self.0
            .iter()
            .find_map(|dir| {
                let path = dir.join(path).canonicalize().ok()?;
                let is_allowed = is_source_path(path.strip_prefix(dir).ok()?);
                (is_allowed && path.is_file()).then(|| File::open(path).ok())?
            })
            .map(|file| BufReader::with_capacity(BUFFER_SIZE, file))
    }
}

fn source_dirs(current: &Path) -> Vec<PathBuf> {
    let repository = current.ancestors().find(|dir| dir.join(".git").exists());
    let mut dirs: Vec<PathBuf> = repository
        .into_iter()
        .chain([current])
        .map(PathBuf::from)
        .collect();
    dirs.dedup();
    dirs
}

/// Whether a path below a source directory, with all symlinks followed, may be shown. A diff
/// can come from someone else and must not copy the settings of git, which can hold a
/// password, into a report. `canonicalize` has taken care of paths that lead outside.
fn is_source_path(path: &Path) -> bool {
    path.components()
        .all(|part| matches!(part, Component::Normal(name) if name != ".git"))
}

fn read_snippets(
    source: impl BufRead,
    uncovered_lines: &[u32],
    covered_lines: &[u32],
    mut highlighter: Option<Highlighter>,
) -> io::Result<Vec<Snippet>> {
    let mut marked_lines = [uncovered_lines, covered_lines].concat();
    marked_lines.sort_unstable();

    let mut snippets = Vec::new();
    let mut lines = Lines::new(source);
    let mut number = 0;
    for (first, last) in snippet_ranges(&marked_lines) {
        let mut snippet = Snippet::default();
        while number < last {
            let Some(line) = lines.next()? else {
                break;
            };
            number += 1;
            let is_shown = number >= first;
            // A comment or a string can start in a line that is not shown.
            if !is_shown && highlighter.is_none() {
                continue;
            }
            let text = printable(line);
            if !is_shown {
                if let Some(highlighter) = &mut highlighter {
                    highlighter.skip_line(&text);
                }
                continue;
            }
            let tokens = highlighter
                .as_mut()
                .map(|highlighter| highlighter.line(&text));
            snippet.lines.push(SnippetLine {
                number,
                text: text.into_owned(),
                tokens: tokens.unwrap_or_default().to_vec(),
                is_uncovered: uncovered_lines.binary_search(&number).is_ok(),
                is_covered: covered_lines.binary_search(&number).is_ok(),
            });
        }
        // The file can be shorter than it was when the diff was made.
        let mut shown = snippet.lines.iter();
        if shown.any(|line| line.is_uncovered || line.is_covered) {
            snippets.push(snippet);
        }
    }
    Ok(snippets)
}

/// The first and last line of each snippet. Snippets that would touch become one.
fn snippet_ranges(marked_lines: &[u32]) -> Vec<(u32, u32)> {
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for &line in marked_lines {
        let first = line.saturating_sub(CONTEXT_LINES).max(1);
        let end = line.saturating_add(CONTEXT_LINES);
        match ranges.last_mut() {
            Some((_, last)) if first <= last.saturating_add(1) => *last = end,
            _ => ranges.push((first, end)),
        }
    }
    ranges
}

/// A line without its line end. Other control characters are replaced, because they could
/// change what a terminal shows.
fn printable(line: &[u8]) -> Cow<'_, str> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    // Nearly all lines are plain ASCII. A loop that looks at every byte, without an early end,
    // lets the compiler check many of them at once.
    let is_plain = line.iter().fold(true, |is_plain, byte| {
        is_plain & matches!(byte, b' '..=b'~' | b'\t')
    });
    if let (true, Ok(text)) = (is_plain, std::str::from_utf8(line)) {
        return Cow::Borrowed(text);
    }
    let is_unwanted = |ch: char| ch.is_control() && ch != '\t';
    let replacement = char::REPLACEMENT_CHARACTER.to_string();
    Cow::Owned(String::from_utf8_lossy(line).replace(is_unwanted, &replacement))
}

#[cfg(test)]
mod tests {
    use super::{printable, read_snippets, snippet_ranges, source_dirs, SourceDirs};
    use crate::report::highlight::{Highlighter, TokenKind};
    use crate::report::UncoveredFile;
    use std::path::PathBuf;

    /// A scratch directory, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("diff_coverage_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path.canonicalize().expect("canonicalize"))
        }

        fn write(&self, name: &str, content: &str) {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("create dir");
            std::fs::write(path, content).expect("write file");
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The first line of code that is shown for line 1 of `path`.
    fn first_line(dirs: &SourceDirs, path: &str) -> Option<String> {
        let snippets = dirs.snippets(&UncoveredFile {
            path: path.to_string(),
            uncovered_lines: vec![1],
            covered_lines: 0,
            changed_lines: 1,
            covered_line_numbers: Vec::new(),
        })?;
        Some(snippets[0].lines[0].text.clone())
    }

    #[test]
    fn joins_snippets_that_touch() {
        assert_eq!(snippet_ranges(&[]), []);
        assert_eq!(snippet_ranges(&[1]), [(1, 5)]);
        assert_eq!(snippet_ranges(&[2, 3, 10]), [(1, 14)]);
        assert_eq!(snippet_ranges(&[10, 19]), [(6, 23)]);
        assert_eq!(snippet_ranges(&[10, 20]), [(6, 14), (16, 24)]);
        assert_eq!(snippet_ranges(&[u32::MAX]), [(u32::MAX - 4, u32::MAX)]);
    }

    #[test]
    fn reads_lines_around_uncovered_ones() {
        let source: String = (1..=30).map(|line| format!("line {line}\n")).collect();
        let snippets = read_snippets(source.as_bytes(), &[2, 3, 28, 40], &[], None).expect("read");

        let numbers: Vec<Vec<u32>> = snippets
            .iter()
            .map(|snippet| snippet.lines.iter().map(|line| line.number).collect())
            .collect();
        assert_eq!(
            numbers,
            [(1..=7).collect::<Vec<_>>(), (24..=30).collect::<Vec<_>>()]
        );
        for line in snippets.iter().flat_map(|snippet| &snippet.lines) {
            assert_eq!(line.text, format!("line {}", line.number));
            assert_eq!(line.is_uncovered, [2, 3, 28].contains(&line.number));
            assert!(!line.is_covered);
        }
    }

    #[test]
    fn reads_lines_around_covered_ones() {
        let source = "line\n".repeat(30);
        let snippets = read_snippets(source.as_bytes(), &[8], &[3, 7, 25], None).expect("read");

        let marks: Vec<String> =
            snippets
                .iter()
                .map(|snippet| {
                    let marks = snippet.lines.iter().map(|line| {
                        match (line.is_uncovered, line.is_covered) {
                            (true, false) => '!',
                            (false, true) => '+',
                            _ => ' ',
                        }
                    });
                    marks.collect()
                })
                .collect();
        assert_eq!(marks, ["  +   +!    ", "    +    "]);
        assert_eq!(snippets[1].lines[0].number, 21);
    }

    #[test]
    fn highlights_a_comment_that_starts_before_the_snippet() {
        let source = format!("/*\n{}*/ let a;\n", "text\n".repeat(20));
        let highlighter = Highlighter::for_path("a.rs");
        let snippets = read_snippets(source.as_bytes(), &[22], &[], highlighter).expect("read");

        let tokens: Vec<_> = snippets[0]
            .lines
            .iter()
            .flat_map(|line| &line.tokens)
            .map(|token| (token.kind, token.range.clone()))
            .collect();
        let comment = (TokenKind::Comment, 0..4);
        let expected = [
            comment.clone(),
            comment.clone(),
            comment.clone(),
            comment,
            (TokenKind::Comment, 0..2),
            (TokenKind::Keyword, 3..6),
        ];
        assert_eq!(tokens, expected);
    }

    #[test]
    fn skips_lines_that_the_file_no_longer_has() {
        assert_eq!(
            read_snippets(&b"a\nb"[..], &[4], &[], None).expect("read"),
            []
        );
        assert_eq!(read_snippets(&b""[..], &[1], &[], None).expect("read"), []);
    }

    #[test]
    fn replaces_control_characters() {
        assert_eq!(printable(b"\ta\r\n"), "\ta");
        assert_eq!(
            printable(b"a\x1b[2Jb\rc\xff"),
            "a\u{fffd}[2Jb\u{fffd}c\u{fffd}"
        );
    }

    #[test]
    fn looks_in_the_repository_before_the_current_directory() {
        let dir = TempDir::new("source_dirs");
        dir.write(".git/HEAD", "");
        dir.write("a.rs", "root");
        dir.write("sub/a.rs", "sub");
        dir.write("sub/b.rs", "only in sub");
        let dirs = SourceDirs(source_dirs(&dir.0.join("sub")));

        assert_eq!(first_line(&dirs, "a.rs").as_deref(), Some("root"));
        assert_eq!(first_line(&dirs, "sub/a.rs").as_deref(), Some("sub"));
        assert_eq!(first_line(&dirs, "b.rs").as_deref(), Some("only in sub"));
        assert_eq!(first_line(&dirs, "c.rs"), None);
        assert_eq!(first_line(&dirs, "sub"), None);
    }

    #[test]
    fn does_not_show_files_that_are_not_sources() {
        let dir = TempDir::new("source_paths");
        dir.write("secret", "secret");
        dir.write("repo/.git/config", "secret");
        dir.write("repo/a.rs", "code");
        let repo = dir.0.join("repo");
        let dirs = SourceDirs(source_dirs(&repo));

        let absolute = dir.0.join("secret").to_string_lossy().into_owned();
        for path in ["../secret", "x/../../secret", ".git/config", &absolute] {
            assert_eq!(first_line(&dirs, path), None, "{path}");
        }
        #[cfg(unix)]
        for (link, target, expected) in [
            ("outside", "../secret", None),
            ("settings", ".git/config", None),
            ("inside", "a.rs", Some("code")),
        ] {
            std::os::unix::fs::symlink(target, repo.join(link)).expect("symlink");
            assert_eq!(first_line(&dirs, link).as_deref(), expected, "{link}");
        }
    }
}

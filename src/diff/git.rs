use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::io::{self, BufRead};

use memchr::memchr;
use owo_colors::OwoColorize;

use super::types::ChangedFile;

#[derive(Debug)]
pub enum DiffParseError {
    Io(io::Error),
    InvalidHunkHeader(String),
    NotADiff,
}

impl fmt::Display for DiffParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DiffParseError::Io(err) => write!(f, "io error while reading diff: {err}"),
            DiffParseError::InvalidHunkHeader(line) => {
                write!(f, "invalid hunk header: {line}")
            }
            DiffParseError::NotADiff => write!(
                f,
                "not a unified diff: no file header or hunk found (colored and UTF-16 output are not supported, use `git diff --no-color --output=<file>`)"
            ),
        }
    }
}

impl std::error::Error for DiffParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            DiffParseError::Io(err) => Some(err),
            DiffParseError::InvalidHunkHeader(_) | DiffParseError::NotADiff => None,
        }
    }
}

impl From<io::Error> for DiffParseError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

pub type DiffParseResult<T> = Result<T, DiffParseError>;

/// Reads lines without copying them out of the buffer of the reader.
struct Lines<R> {
    reader: R,
    /// Length of the last line, if it is still in the buffer of the reader.
    used: usize,
    /// The last line, if it did not fit in that buffer.
    long: Vec<u8>,
}

impl<R: BufRead> Lines<R> {
    fn new(reader: R) -> Self {
        Lines {
            reader,
            used: 0,
            long: Vec::new(),
        }
    }

    /// The next line with its line end, or `None` at the end of the input.
    fn next(&mut self) -> io::Result<Option<&[u8]>> {
        self.reader.consume(self.used);
        self.used = 0;

        let newline = match self.reader.fill_buf() {
            Ok([]) => return Ok(None),
            Ok(buffer) => memchr(b'\n', buffer),
            // `read_until` tries again.
            Err(err) if err.kind() == io::ErrorKind::Interrupted => None,
            Err(err) => return Err(err),
        };
        if let Some(newline) = newline {
            self.used = newline + 1;
            // Not a new read: the buffer still has the line.
            return Ok(Some(&self.reader.fill_buf()?[..=newline]));
        }

        self.long.clear();
        let length = self.reader.read_until(b'\n', &mut self.long)?;
        Ok((length > 0).then_some(&self.long[..]))
    }
}

pub fn parse_unified_diff<R: BufRead>(reader: R) -> DiffParseResult<Vec<ChangedFile>> {
    let mut files: Vec<ChangedFile> = Vec::new();
    // Where each path is in `files`, and where the file being read is.
    let mut places: HashMap<String, usize> = HashMap::new();
    let mut current: Option<usize> = None;
    // The changed lines of the file being read. They go to `files` in one piece when it
    // ends, so that not every list has to grow step by step.
    let mut changed_lines: Vec<u32> = Vec::new();
    // What the header of the file being read says about its old side (from
    // `--- `, else the start of `diff --git`), and its new name where a header
    // line gives it without a prefix.
    let mut old_name: Option<String> = None;
    let mut exact_name: Option<String> = None;
    let mut has_combined = false;
    let mut new_line: u32 = 0;
    // Lines of the current hunk still to be read, as announced by its header:
    // one old side, or one for each parent in the combined diff of a merge.
    let mut old_left: Vec<u32> = Vec::new();
    let mut new_left: u32 = 0;
    let mut blank = true;
    let mut is_diff = false;
    let mut lines = Lines::new(reader);

    while let Some(bytes) = lines.next()? {
        // Nearly all lines are in hunks with one old side, where the first byte
        // says it all. This does the same as the code for any hunk below, faster.
        if let [old_left] = &mut old_left[..] {
            if new_left > 0 || *old_left > 0 {
                match bytes {
                    // An empty line had its trailing space stripped.
                    [b' ', ..] | b"\n" | b"\r\n" => {
                        *old_left = old_left.saturating_sub(1);
                        new_line = new_line.saturating_add(1);
                        new_left = new_left.saturating_sub(1);
                        continue;
                    }
                    [b'+', ..] => {
                        if current.is_some() {
                            changed_lines.push(new_line);
                        }
                        new_line = new_line.saturating_add(1);
                        new_left = new_left.saturating_sub(1);
                        continue;
                    }
                    [b'-', ..] => {
                        *old_left = old_left.saturating_sub(1);
                        continue;
                    }
                    [b'\\', ..] => continue,
                    // The hunk is shorter than its header says, see below.
                    _ => {}
                }
            }
        }

        let end = bytes
            .strip_suffix(b"\n")
            .map_or(bytes, |line| line.strip_suffix(b"\r").unwrap_or(line));

        // Lines in hunks are read as bytes, because only the columns at their
        // start matter.
        if new_left > 0 || old_left.iter().any(|&left| left > 0) {
            // "\ No newline at end of file"
            if end.starts_with(b"\\") {
                continue;
            }
            // Each line starts with one column per old side. Trailing spaces,
            // and so whole columns, may have been stripped.
            let columns = &end[..end.len().min(old_left.len())];
            if columns.iter().all(|c| matches!(c, b' ' | b'+' | b'-')) {
                let removed = columns.contains(&b'-');
                for (parent, left) in old_left.iter_mut().enumerate() {
                    let column = columns.get(parent).copied().unwrap_or(b' ');
                    // A removed line is in the sides marked `-`, a kept one in
                    // the sides not marked `+`.
                    if column == if removed { b'-' } else { b' ' } {
                        *left = left.saturating_sub(1);
                    }
                }
                if !removed {
                    // In a merge, a line counts only if no parent has it (`++`):
                    // the others were changed by the commits of one side, and
                    // the combined diff shows just some of those.
                    let is_new = columns.iter().all(|&column| column == b'+');
                    if is_new && columns.len() == old_left.len() && current.is_some() {
                        changed_lines.push(new_line);
                    }
                    new_line = new_line.saturating_add(1);
                    new_left = new_left.saturating_sub(1);
                }
                continue;
            }
            // The hunk is shorter than its header says.
            old_left.clear();
            new_left = 0;
        }

        if end.starts_with(b"@@") {
            is_diff = true;
            if current.is_some() {
                // After the ranges comes a source line, in whatever encoding it uses.
                let line = match std::str::from_utf8(end) {
                    Ok(line) => Cow::Borrowed(line),
                    Err(_) => String::from_utf8_lossy(end),
                };
                (new_line, new_left) = parse_hunk_header(&line, &mut old_left)
                    .ok_or_else(|| DiffParseError::InvalidHunkHeader(line.to_string()))?;
            }
            continue;
        }

        // A diff quotes source files byte for byte, in whatever encoding they use.
        let line = String::from_utf8_lossy(end);
        // Some Windows tools put a byte order mark in front of the output.
        let text = line.strip_prefix('\u{feff}').unwrap_or(&line);
        // Lines in hunks need no check: the `@@` before them has set `is_diff`.
        if !is_diff {
            blank = blank && text.trim().is_empty();
            is_diff = is_diff_line(text);
        }

        if let Some(names) = text.strip_prefix("diff --git ") {
            // Only the first directory is needed, so where the old name ends
            // does not matter.
            old_name = Some(names.trim_start_matches('"').to_string());
            exact_name = None;
            continue;
        }

        // The combined diff of a merge.
        if let Some(name) = text
            .strip_prefix("diff --cc ")
            .or_else(|| text.strip_prefix("diff --combined "))
        {
            has_combined = true;
            old_name = None;
            exact_name = Some(header_path(name));
            continue;
        }

        if let Some(header) = text.strip_prefix("--- ") {
            let path = header_path(header);
            // A new file: keep what `diff --git` said.
            if path != "/dev/null" {
                old_name = Some(path);
            }
            continue;
        }

        // The new name of a rename or copy, without a prefix.
        if let Some(name) = line
            .strip_prefix("rename to ")
            .or_else(|| line.strip_prefix("copy to "))
        {
            exact_name = Some(header_path(name));
            continue;
        }

        if let Some(header) = line.strip_prefix("+++ ") {
            if let Some(place) = current.take() {
                files[place].changed_lines.extend_from_slice(&changed_lines);
                changed_lines.clear();
            }
            let path = header_path(header);
            let old_name = old_name.take();
            let exact_name = exact_name.take();
            if path == "/dev/null" {
                continue;
            }

            // Those header lines also leave out the directory a submodule diff
            // or a custom `--dst-prefix` adds, so take their name only if `+++`
            // agrees.
            let normalized = match exact_name {
                Some(name) if name == path => name,
                _ => strip_side_prefix(&path, old_name.as_deref()).to_string(),
            };

            let place = *places.entry(normalized).or_insert_with_key(|path| {
                files.push(ChangedFile {
                    path: path.clone(),
                    changed_lines: Vec::new(),
                });
                files.len() - 1
            });
            current = Some(place);
        }
    }

    if let Some(place) = current {
        files[place].changed_lines.extend_from_slice(&changed_lines);
    }

    if !blank && !is_diff {
        return Err(DiffParseError::NotADiff);
    }
    // A merge without conflicts can print one, and `--fail-under` then passes.
    if has_combined && files.iter().all(|file| file.changed_lines.is_empty()) {
        eprintln!(
            "{} the combined diff of a merge has no line that is new against every parent, so nothing was measured (to measure what the merge brings in, use `git diff <base> <merge>`)",
            "Warning:".yellow().bold()
        );
    }

    Ok(files)
}

/// True for a line that only diff output is expected to contain. `--- ` is left
/// out: it never comes without `+++ `, and test logs use it (`--- FAIL:`).
fn is_diff_line(line: &str) -> bool {
    let between = |start, end| line.starts_with(start) && line.ends_with(end);

    [
        "diff --git ",
        "diff --cc ",
        "diff --combined ",
        "+++ ",
        "@@",
        // Lines that can be all there is: svn, `git diff` during a conflict, GNU `diff -r`.
        "Index: ",
        "* Unmerged path ",
        "Only in ",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
        // The same for binary files (git and GNU diff, hg) and `git diff --submodule`.
        || between("Binary files ", " differ")
        || between("Binary file ", " has changed")
        || between("Submodule ", " contains modified content")
        || between("Submodule ", " contains untracked content")
        || (line.starts_with("Submodule ") && line.contains(".."))
}

/// The letter of the directory git puts in front of a name: `a/` and `b/`, or
/// with `diff.mnemonicPrefix` one of `c/ i/ o/ w/` (`1/ 2/` with `--no-index`).
fn side_prefix(name: &str) -> Option<u8> {
    match name.as_bytes() {
        [letter @ (b'a' | b'b' | b'c' | b'i' | b'o' | b'w' | b'1' | b'2'), b'/', ..] => {
            Some(*letter)
        }
        _ => None,
    }
}

/// Removes the prefix from a new-side name, but only if the old side shows that
/// there is one: without prefixes (`--no-prefix`) both sides start the same.
fn strip_side_prefix<'a>(new: &'a str, old: Option<&str>) -> &'a str {
    let is_prefix = match (old.map(side_prefix), side_prefix(new)) {
        (Some(Some(old)), Some(new)) => old != new,
        // No old side to compare with.
        (None, Some(new)) => new == b'b',
        _ => false,
    };
    if is_prefix {
        &new[2..]
    } else {
        new
    }
}

/// File name from the rest of a `+++ ` line. git C-quotes unusual names; an
/// unquoted name ends at a tab, which git and GNU diff may put after it.
fn header_path(header: &str) -> String {
    header
        .strip_prefix('"')
        .and_then(unquote)
        .unwrap_or_else(|| {
            let end = header.find('\t').unwrap_or(header.len());
            header[..end].to_string()
        })
}

/// Decodes a C-quoted string (opening quote already removed) up to its closing
/// quote. Returns `None` if it is malformed.
fn unquote(quoted: &str) -> Option<String> {
    let mut bytes = quoted.bytes();
    let mut decoded = Vec::new();
    let octal = |byte: u8| char::from(byte).to_digit(8).map(|digit| digit as u8);

    loop {
        let byte = match bytes.next()? {
            b'"' => return Some(String::from_utf8_lossy(&decoded).into_owned()),
            b'\\' => match bytes.next()? {
                b'a' => 0x07,
                b'b' => 0x08,
                b't' => b'\t',
                b'n' => b'\n',
                b'v' => 0x0b,
                b'f' => 0x0c,
                b'r' => b'\r',
                byte @ (b'"' | b'\\') => byte,
                high @ b'0'..=b'3' => {
                    let middle = octal(bytes.next()?)?;
                    let low = octal(bytes.next()?)?;
                    ((high - b'0') << 6) | (middle << 3) | low
                }
                _ => return None,
            },
            byte => byte,
        };
        decoded.push(byte);
    }
}

/// Reads `@@ -a,b +c,d @@`, or the header of a combined diff, which has one more
/// `@` and `-` range for each extra parent. Stores the line count of each old
/// side in `old_counts` and returns the start and line count of the new side.
fn parse_hunk_header(line: &str, old_counts: &mut Vec<u32>) -> Option<(u32, u32)> {
    let mut rest = line.trim_start_matches('@');
    let ats = line.len() - rest.len();
    if !rest.starts_with(' ') {
        return None;
    }
    // The closing `@@` needs no check: it does not parse as a range.
    old_counts.clear();
    for _ in 1..ats {
        let (_, count, after) = parse_range(rest, '-')?;
        old_counts.push(count);
        rest = after;
    }
    let (start, count, _) = parse_range(rest, '+')?;
    Some((start, count))
}

/// Reads the range at the start of `text`, after any white space. Returns its
/// start, its line count and the text after it.
fn parse_range(text: &str, prefix: char) -> Option<(u32, u32, &str)> {
    let text = text.trim_start().strip_prefix(prefix)?;
    let (start, rest) = parse_number(text)?;
    let (count, rest) = match rest.strip_prefix(',') {
        Some(text) => parse_number(text)?,
        None => (1, rest),
    };
    if start == 0 && count != 0 {
        return None;
    }
    // The range ends at white space. Only more numbers may come before that.
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    if end > 0 && !rest.starts_with(',') {
        return None;
    }
    Some((start, count, &rest[end..]))
}

/// Reads the number at the start of `text`. Returns it and the text after it.
fn parse_number(text: &str) -> Option<(u32, &str)> {
    let end = text
        .bytes()
        // `parse` accepts a plus sign too.
        .position(|byte| !byte.is_ascii_digit() && byte != b'+')
        .unwrap_or(text.len());
    Some((text[..end].parse().ok()?, &text[end..]))
}

#[cfg(test)]
mod tests {
    use super::{parse_unified_diff, DiffParseError};
    use std::io::{self, BufReader, Cursor, Read};

    #[test]
    fn parses_added_lines_from_diff() {
        let diff = "\
diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,0 +1,1 @@
+pub fn c() {}
@@ -10,0 +12,2 @@
+pub fn d() {}
+pub fn e() {}
";
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].path, "src/lib.rs");
        assert_eq!(results[0].changed_lines, vec![1, 12, 13]);
    }

    #[test]
    fn skips_deleted_files() {
        let diff = "\
diff --git a/src/old.rs b/src/old.rs
deleted file mode 100644
--- a/src/old.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-fn gone() {}
-fn gone2() {}
";
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        assert!(results.is_empty());
    }

    #[test]
    fn changed_line() {
        let diff = r#"
diff --git a/hello.py b/hello.py
index 6f38b4d..1b9ca9c 100644
--- a/hello.py
+++ b/hello.py
@@ -1,2 +1,2 @@
  print "hello"
- print unknown_var
+ print unknown_var + test
        "#;
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].path, "hello.py");
        assert_eq!(results[0].changed_lines, vec![2]);
    }

    #[test]
    fn removed_and_changed_line() {
        let diff = r#"
diff --git a/hello.py b/hello.py
index 6f38b4d..bac0d52 100644
--- a/hello.py
+++ b/hello.py
@@ -1,2 +1 @@
- print "hello"
- print unknown_var
+ print unknown_var + test
        "#;
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].path, "hello.py");
        assert_eq!(results[0].changed_lines, vec![1]);
    }

    #[test]
    fn multiple_files() {
        let diff = r#"
diff --git a/hello.py b/hello.py
index b732142..b2ba069 100644
--- a/hello.py
+++ b/hello.py
@@ -1 +1,2 @@
 print "hello"
+print unknown_var
diff --git a/test.php b/test.php
index b3d9bbc..a766f11 100644
--- a/test.php
+++ b/test.php
@@ -1 +1,2 @@
 <?php
+declare(strict_types=1);
"#;
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].path, "hello.py");
        assert_eq!(results[0].changed_lines, vec![2]);
        assert_eq!(results[1].path, "test.php");
        assert_eq!(results[1].changed_lines, vec![2]);
    }

    #[test]
    fn hunk_lines_that_look_like_headers_are_content() {
        let diff = "\
diff --git a/a.c b/a.c
--- a/a.c
+++ b/a.c
@@ -1,2 +1,4 @@
--- i;
---j;
+++i;
+++ x
+@@ y
+z
";
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].path, "a.c");
        assert_eq!(results[0].changed_lines, vec![1, 2, 3, 4]);
    }

    #[test]
    fn empty_line_in_hunk_is_context() {
        let diff = "\
diff --git a/a.c b/a.c
--- a/a.c
+++ b/a.c
@@ -1,2 +1,3 @@
 a

+b
";
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        assert_eq!(results[0].changed_lines, vec![3]);
    }

    #[test]
    fn no_newline_marker_does_not_consume_hunk_counts() {
        let diff = "\
diff --git a/a.c b/a.c
--- a/a.c
+++ b/a.c
@@ -1 +1,2 @@
-a
\\ No newline at end of file
+a
+b
\\ No newline at end of file
";
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        assert_eq!(results[0].changed_lines, vec![1, 2]);
    }

    #[test]
    fn short_hunk_ends_at_next_header() {
        let diff = "\
diff --git a/a.c b/a.c
--- a/a.c
+++ b/a.c
@@ -1,9 +1,9 @@
+a
@@ -20,9 +20,9 @@
+b
diff --git a/b.c b/b.c
--- a/b.c
+++ b/b.c
@@ -1,0 +5 @@
+c
";
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].changed_lines, vec![1, 20]);
        assert_eq!(results[1].path, "b.c");
        assert_eq!(results[1].changed_lines, vec![5]);
    }

    #[test]
    fn ignores_lines_after_hunk_is_complete() {
        let diff = "\
diff --git a/a.c b/a.c
--- a/a.c
+++ b/a.c
@@ -1,0 +1 @@
+a

+ a bullet in the next commit message
";
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        assert_eq!(results[0].changed_lines, vec![1]);
    }

    fn parse(diff: &str) -> Vec<(String, Vec<u32>)> {
        parse_unified_diff(Cursor::new(diff))
            .expect("parse diff")
            .into_iter()
            .map(|file| (file.path, file.changed_lines))
            .collect()
    }

    #[test]
    fn counts_lines_a_merge_wrote_itself() {
        // `git show` of a resolved conflict: `b-main` and `b-side` were replaced,
        // `i-side` was taken from one side.
        let diff = "\
diff --cc f.py
index 5c70c4b,652576c..5c0e303
--- a/f.py
+++ b/f.py
@@@ -1,5 -1,5 +1,6 @@@ def f():
  a
- b-main
 -b-side
++b-both
++new
  c
  d
  e
@@@ -9,2 -9,2 +10,2 @@@
- i
+ i-side
  j
diff --git a/g.py b/g.py
--- a/g.py
+++ b/g.py
@@ -1 +1,2 @@
 a
+b
";
        assert_eq!(
            parse(diff),
            [("f.py".into(), vec![2, 3]), ("g.py".into(), vec![2])]
        );
    }

    #[test]
    fn parses_unresolved_conflict() {
        // `git diff` during a conflict: only the markers are in neither side.
        let diff = "\
diff --cc f.py
index 5c70c4b,652576c..0000000
--- a/f.py
+++ b/f.py
@@@ -1,3 -1,3 +1,7 @@@
  a
++<<<<<<< HEAD
 +b-main
++=======
+ b-side
++>>>>>>> side
  c
";
        assert_eq!(parse(diff), [("f.py".into(), vec![2, 4, 6])]);
    }

    #[test]
    fn parses_octopus_merge() {
        // Empty lines with their trailing spaces stripped, and a missing newline.
        let diff = "\
diff --combined x
--- a/x
+++ b/x
@@@@ -1,3 -1,3 -1,3 +1,5 @@@@
  -o3
 ++o1
+ +o2

+
+++evil
  end
\\ No newline at end of file
";
        assert_eq!(parse(diff), [("x".into(), vec![5])]);
    }

    #[test]
    fn combined_diff_names_have_no_prefix() {
        for (header, expected) in [
            ("diff --cc b/x\n--- b/x\n+++ b/x", "b/x"),
            ("diff --cc b/x\n--- /dev/null\n+++ b/x", "b/x"),
            ("diff --combined b/x\n--- a/b/x\n+++ b/b/x", "b/x"),
            ("diff --cc x\n--- i/x\n+++ w/x", "x"),
            // --src-prefix and --dst-prefix that add a directory.
            ("diff --cc d/x\n--- a/lib/d/x\n+++ b/lib/d/x", "lib/d/x"),
            ("diff --cc x\n--- /dev/null\n+++ b/lib/x", "lib/x"),
            (
                "diff --cc \"\\305\\274\"\n--- \"a/\\305\\274\"\n+++ \"b/\\305\\274\"",
                "ż",
            ),
        ] {
            let diff = format!("{header}\n@@@ -1,0 -1,0 +1 @@@\n++x\n");
            assert_eq!(parse(&diff), [(expected.into(), vec![1])], "{header:?}");
        }
    }

    #[test]
    fn rejects_invalid_hunk_headers() {
        for header in [
            "@@",
            "@@ -1 @@",
            "@@@ -1 +1 @@@",
            "@@@@ -1 -1 +1 @@@@",
            "@@ -x +1 @@",
        ] {
            let diff = format!("--- a/x\n+++ b/x\n{header}\n");
            let result = parse_unified_diff(Cursor::new(diff));
            assert!(
                matches!(result, Err(DiffParseError::InvalidHunkHeader(_))),
                "{header:?}: {result:?}"
            );
        }
    }

    #[test]
    fn strips_a_prefix_only_when_both_sides_show_one() {
        // Each case is the header lines git or diff print for one file.
        for (header, expected) in [
            ("diff --git a/b/f.py b/b/f.py\n--- a/b/f.py\n+++ b/b/f.py", "b/f.py"),
            // --no-prefix
            ("diff --git b/f.py b/f.py\n--- b/f.py\n+++ b/f.py", "b/f.py"),
            ("diff --git b/f.py b/f.py\nnew file mode 100644\n--- /dev/null\n+++ b/f.py", "b/f.py"),
            ("diff --git i/f.py i/f.py\n--- i/f.py\n+++ i/f.py", "i/f.py"),
            ("diff --git my file.py my file.py\n--- my file.py\t\n+++ my file.py\t", "my file.py"),
            // Default prefixes on a new file, a spaced and a quoted name.
            ("diff --git a/b/f.py b/b/f.py\n--- /dev/null\n+++ b/b/f.py", "b/f.py"),
            ("diff --git a/my file.py b/my file.py\n--- a/my file.py\t\n+++ b/my file.py\t", "my file.py"),
            ("diff --git \"a/\\305\\274.py\" \"b/\\305\\274.py\"\n--- /dev/null\n+++ \"b/\\305\\274.py\"", "ż.py"),
            // diff.mnemonicPrefix: worktree, --cached, HEAD, blob, --no-index, -R
            ("diff --git i/f.py w/f.py\n--- i/f.py\n+++ w/f.py", "f.py"),
            ("diff --git c/f.py i/f.py\n--- /dev/null\n+++ i/f.py", "f.py"),
            ("diff --git c/f.py w/f.py\n--- c/f.py\n+++ w/f.py", "f.py"),
            ("diff --git o/f.py w/f.py\n--- o/f.py\n+++ w/f.py", "f.py"),
            ("diff --git 1/f.py 2/f.py\n--- /dev/null\n+++ 2/f.py", "f.py"),
            ("diff --git w/f.py i/f.py\n--- w/f.py\n+++ i/f.py", "f.py"),
            // Renames and copies name the new path without a prefix.
            ("diff --git a/a/x b/b/x\nrename from a/x\nrename to b/x\n--- a/a/x\n+++ b/b/x", "b/x"),
            ("diff --git a/x b/x\nrename from a/x\nrename to b/x\n--- a/x\n+++ b/x", "b/x"),
            ("diff --git a/x b/y\ncopy from x\ncopy to y\n--- a/x\n+++ b/y", "y"),
            // Inside a submodule they also leave out its directory.
            ("diff --git a/lib/d/old.py b/lib/d/new.py\nrename from d/old.py\nrename to d/new.py\n--- a/lib/d/old.py\n+++ b/lib/d/new.py", "lib/d/new.py"),
            ("diff --git x y\nrename from x\nrename to \"b/\\305\\274\"\n--- x\n+++ \"b/\\305\\274\"", "b/ż"),
            // diff -ru
            ("diff -ru a/f.py b/f.py\n--- a/f.py\t2026-01-02\n+++ b/f.py\t2026-01-02", "f.py"),
            ("diff -ru old/f.py new/f.py\n--- old/f.py\n+++ new/f.py", "new/f.py"),
            ("--- f.py.orig\n+++ b/f.py", "b/f.py"),
            // No old side at all.
            ("+++ b/f.py", "f.py"),
            ("\u{feff}diff --git b/f.py b/f.py\n--- /dev/null\n+++ b/f.py", "b/f.py"),
        ] {
            let diff = format!("{header}\n@@ -0,0 +1 @@\n+x\n");
            let results = parse_unified_diff(Cursor::new(&diff)).expect("parse diff");
            assert_eq!(results[0].path, expected, "{header:?}");
        }
    }

    #[test]
    fn header_of_one_file_does_not_affect_the_next() {
        let diff = "\
diff --git a/x b/y
similarity index 100%
rename from x
rename to y
diff --git a/e b/e
new file mode 100644
--- a/f.py
+++ b/f.py
@@ -0,0 +1 @@
+x
+++ b/g.py
@@ -0,0 +1 @@
+x
";
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        let paths: Vec<&str> = results.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["f.py", "g.py"]);
    }

    /// Paths reported for a single added line under the given `+++ ` line.
    fn paths_for(header: &str) -> Vec<String> {
        let diff = format!("--- a/x\n{header}\n@@ -0,0 +1 @@\n+x\n");
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        results.into_iter().map(|file| file.path).collect()
    }

    #[test]
    fn drops_tab_git_appends_after_names_with_spaces() {
        assert_eq!(paths_for("+++ b/my file.py\t"), ["my file.py"]);
    }

    #[test]
    fn drops_timestamp_after_path() {
        assert_eq!(
            paths_for("+++ src/a.py\t2026-01-02 03:04:05.000000000 +0000"),
            ["src/a.py"]
        );
    }

    #[test]
    fn unquotes_c_quoted_paths() {
        assert_eq!(
            paths_for(r#"+++ "b/\305\274\303\263\305\202\304\207.py""#),
            ["żółć.py"]
        );
        assert_eq!(paths_for(r#"+++ "b/back\\slash.py""#), [r"back\slash.py"]);
        assert_eq!(paths_for(r#"+++ "b/tab\there\n.py""#), ["tab\there\n.py"]);
        // git still appends the tab when a quoted name has a space in it.
        assert_eq!(
            paths_for("+++ \"b/say \\\"hi\\\".py\"\t"),
            [r#"say "hi".py"#]
        );
        assert_eq!(
            paths_for("+++ \"my file.py\"\t2026-01-02 03:04:05 +0000"),
            ["my file.py"]
        );
    }

    #[test]
    fn keeps_malformed_quoted_path_as_is() {
        assert_eq!(paths_for(r#"+++ "b/a.py"#), [r#""b/a.py"#]);
        assert_eq!(paths_for(r#"+++ "b/\777""#), [r#""b/\777""#]);
    }

    #[test]
    fn dev_null_with_timestamp_is_a_deletion() {
        assert!(paths_for("+++ /dev/null\t1970-01-01 00:00:00 +0000").is_empty());
    }

    #[test]
    fn decodes_non_utf8_lines_lossily() {
        // Latin-1 content in context, removed and added lines, CRLF endings and
        // no newline at the end.
        let diff = b"--- a/a.py\r\n+++ b/a.py\r\n@@ -1,2 +1,3 @@ d\xe9f\r\n \xe9\r\n-\xe8\r\n+\xea\r\n+\xeb";
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        assert_eq!(results[0].path, "a.py");
        assert_eq!(results[0].changed_lines, vec![2, 3]);
    }

    #[test]
    fn hunk_ends_at_a_line_without_valid_columns() {
        // The line after `+a` is not part of the hunk, so neither is `+b`.
        for line in [
            &b"\xef\xbb\xbf+x\n"[..], // a byte order mark
            b"\xff+x\n",
            b"\t+x\n",
            b"\r\r\n", // only the last `\r` belongs to the line end
        ] {
            let diff = [b"+++ b/a.c\n@@ -1,9 +1,9 @@\n+a\n", line, b"+b\n"].concat();
            let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
            assert_eq!(results[0].changed_lines, vec![1], "{line:?}");
        }
    }

    #[test]
    fn stripped_lines_in_hunk_are_context() {
        // They count for both sides, so the hunk ends before `+b`.
        for line in ["\n", "\r\n", " \r\n", " "] {
            let diff = format!("+++ b/a.c\n@@ -1 +1,2 @@\n+a\n{line}");
            assert_eq!(parse(&diff), [("a.c".into(), vec![1])], "{line:?}");
            let diff = format!("{diff}\n+b\n");
            assert_eq!(parse(&diff), [("a.c".into(), vec![1])], "{line:?}");
        }
        // At the end of the input, a lone `\r` is not a line end.
        assert_eq!(
            parse("+++ b/a.c\n@@ -1 +1,2 @@\n+a\n\r"),
            [("a.c".into(), vec![1])]
        );
    }

    #[test]
    fn combined_hunk_checks_every_column() {
        // In the second column an invalid byte ends the hunk, after it not.
        let diff = b"+++ b/x\n@@@ -1,9 -1,9 +1,9 @@@\n++\xff\n+\n\\ \xff\n++b\n+\xff\n++c\n";
        let results = parse_unified_diff(Cursor::new(diff)).expect("parse diff");
        assert_eq!(results[0].changed_lines, vec![1, 3]);
    }

    #[test]
    fn short_hunk_ends_at_header_after_byte_order_mark() {
        let diff = "\
+++ b/a.c
@@ -1,9 +1,9 @@
+a
\u{feff}diff --git b/b.c b/b.c
--- /dev/null
+++ b/b.c
@@ -0,0 +1 @@
+b
";
        assert_eq!(
            parse(diff),
            [("a.c".into(), vec![1]), ("b/b.c".into(), vec![1])]
        );
    }

    #[test]
    fn repeated_file_keeps_its_first_place() {
        // As in `git log -p`. Files without added lines are listed too, and the
        // hunk of a deleted file does not count for the file before it.
        let diff = "\
+++ b/a.c
@@ -0,0 +5 @@
+a
+++ b/empty.c
+++ b/b.c
@@ -0,0 +1 @@
+b
+++ b/a.c
@@ -0,0 +2 @@
+a
+++ /dev/null
@@ -0,0 +9 @@
+x
";
        assert_eq!(
            parse(diff),
            [
                ("a.c".into(), vec![5, 2]),
                ("empty.c".into(), vec![]),
                ("b.c".into(), vec![1]),
            ]
        );
    }

    #[test]
    fn invalid_hunk_header_is_shown_lossily() {
        let diff = b"+++ b/x\n@@ -1 +\xff @@ \xe9\r\n";
        let err = parse_unified_diff(Cursor::new(diff)).expect_err("invalid header");
        assert_eq!(
            err.to_string(),
            "invalid hunk header: @@ -1 +\u{fffd} @@ \u{fffd}"
        );
    }

    #[test]
    fn only_unicode_white_space_counts_as_blank() {
        let input = "\u{feff}\u{a0}\r\n\u{3000}\n\u{feff}\n";
        assert!(parse(input).is_empty());
        for input in [&b"\xef\xbb\xbf\xef\xbb\xbf\n"[..], b"\n\xa0\n"] {
            let result = parse_unified_diff(Cursor::new(input));
            assert!(
                matches!(result, Err(DiffParseError::NotADiff)),
                "{input:?}: {result:?}"
            );
        }
    }

    #[test]
    fn rejects_utf16_input() {
        let diff: Vec<u8> = "\u{feff}diff --git a/a b/a\n+++ b/a\n@@ -0,0 +1 @@\n+a\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let result = parse_unified_diff(Cursor::new(diff));
        assert!(
            matches!(result, Err(DiffParseError::NotADiff)),
            "{result:?}"
        );
    }

    #[test]
    fn rejects_input_without_diff_structure() {
        for input in [
            "<!DOCTYPE html>\n<html><body>502 Bad Gateway</body></html>\n",
            "--- FAIL: TestFoo (0.00s)\nFAIL\n",
            "\u{1b}[1mdiff --git a/a.c b/a.c\u{1b}[m\n\u{1b}[1m+++ b/a.c\u{1b}[m\n\u{1b}[36m@@ -0,0 +1 @@\u{1b}[m\n\u{1b}[32m+\u{1b}[m\u{1b}[32ma\u{1b}[m\n",
            " src/a.c | 2 +-\n 1 file changed, 1 insertion(+), 1 deletion(-)\n",
            "Submodule 'lib' (https://example.com/lib.git) registered for path 'lib'\n",
        ] {
            let result = parse_unified_diff(Cursor::new(input));
            assert!(
                matches!(result, Err(DiffParseError::NotADiff)),
                "{input:?}: {result:?}"
            );
        }
    }

    #[test]
    fn accepts_diffs_without_added_lines() {
        for input in [
            "",
            "\n  \n",
            "diff --git a/a.c b/b.c\nsimilarity index 100%\nrename from a.c\nrename to b.c\n",
            "diff --git a/a.sh b/a.sh\nold mode 100644\nnew mode 100755\n",
            "diff --git a/a.png b/a.png\nindex 1111111..2222222 100644\nBinary files a/a.png and b/a.png differ\n",
            "diff --git a/a.c b/a.c\ndeleted file mode 100644\n--- a/a.c\n+++ /dev/null\n@@ -1 +0,0 @@\n-a\n",
            "diff --cc a.png\nindex 1111111,2222222..3333333\nBinary files differ\n",
            "diff --combined a.png\nindex 1111111,2222222..3333333\n",
            "Binary files old/a.png and new/a.png differ\n",
            "Only in old: a.c\n",
            "Submodule lib 1111111..2222222:\n  > bump\n",
            "Submodule lib contains modified content\n",
            "Submodule lib contains untracked content\n",
            "Binary file a.png has changed\n",
            "Index: a.png\n===\nCannot display: file marked as a binary type.\n",
            "* Unmerged path a.c\n",
            "\u{feff}",
            "\u{feff}\n",
            "\u{feff}diff --git a/a.c b/b.c\nsimilarity index 100%\nrename from a.c\nrename to b.c\n",
        ] {
            let files = parse_unified_diff(Cursor::new(input))
                .unwrap_or_else(|err| panic!("{input:?}: {err}"));
            assert!(
                files.iter().all(|file| file.changed_lines.is_empty()),
                "{input:?}"
            );
        }
    }

    /// Gives the input in small pieces, with an interrupted read before each,
    /// and fails at the end if `fails` is set.
    struct SlowReader<'a> {
        input: &'a [u8],
        piece: usize,
        interrupted: bool,
        fails: bool,
    }

    impl Read for SlowReader<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.interrupted = !self.interrupted;
            if self.interrupted {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if self.input.is_empty() && self.fails {
                return Err(io::Error::other("disk gone"));
            }
            let piece = self.piece.min(buffer.len());
            self.input.read(&mut buffer[..piece])
        }
    }

    #[test]
    fn lines_may_span_reads() {
        let diff = b"+++ b/a.c\r\n@@ -1 +1,4 @@ f\n a\r\n+b\n\n+a longer line\r\n+++ b/b.c\n@@ -0,0 +7 @@\n+x";
        for piece in 1..=diff.len() {
            for fails in [false, true] {
                let reader = SlowReader {
                    input: diff,
                    piece,
                    interrupted: false,
                    fails,
                };
                let result = parse_unified_diff(BufReader::with_capacity(16, reader));
                if fails {
                    let message = result.expect_err("read error").to_string();
                    assert_eq!(message, "io error while reading diff: disk gone");
                    continue;
                }
                let files = result.expect("parse diff");
                assert_eq!(files.len(), 2, "{piece}");
                assert_eq!(files[0].changed_lines, vec![2, 4], "{piece}");
                assert_eq!(files[1].changed_lines, vec![7], "{piece}");
            }
        }
    }

    #[test]
    fn hunk_header_ranges_must_come_before_the_closing_ats() {
        for (header, valid) in [
            ("@@ -1 @@ +1 @@", false),
            ("@@ @@ -1 +1 @@", false),
            ("@@@ -1 -1 @@@ +1", false),
            ("@@ -1 +1@@", false),
            ("@@ -1 +1", true),
            ("@@  -1\t+1\u{a0}@@", true),
            ("@@ -1 +1x @@", false),
            ("@@ -1+1 @@", false),
            ("@@ -1,2 +1,2x @@", false),
            ("@@ -1, +1 @@", false),
            ("@@ -1 +,1 @@", false),
            ("@@ -1 +4294967296 @@", false),
            ("@@ -1 +0,1 @@", false),
            ("@@ -1 +0,0 @@", true),
            ("@@ -1 ++1,+2 @@", true),
            ("@@ -1 +1+1 @@", false),
            ("@@ -1,2,x +1,2,, @@", true),
            ("@@-1 +1 @@", false),
        ] {
            let diff = format!("+++ b/x\n{header}\n");
            let result = parse_unified_diff(Cursor::new(diff));
            assert_eq!(result.is_ok(), valid, "{header:?}: {result:?}");
        }
    }
}

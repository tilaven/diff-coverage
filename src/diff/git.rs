use std::collections::HashMap;
use std::fmt;
use std::io::{self, BufRead};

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

pub fn parse_unified_diff<R: BufRead>(mut reader: R) -> DiffParseResult<Vec<ChangedFile>> {
    let mut files: HashMap<String, Vec<u32>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut current_path: Option<String> = None;
    let mut new_line: u32 = 0;
    // Lines of the current hunk still to be read, as announced by its header.
    let mut old_left: u32 = 0;
    let mut new_left: u32 = 0;
    let mut blank = true;
    let mut is_diff = false;
    let mut bytes = Vec::new();

    loop {
        bytes.clear();
        if reader.read_until(b'\n', &mut bytes)? == 0 {
            break;
        }
        let end = bytes
            .strip_suffix(b"\n")
            .map_or(&bytes[..], |line| line.strip_suffix(b"\r").unwrap_or(line));
        // A diff quotes source files byte for byte, in whatever encoding they use.
        let line = String::from_utf8_lossy(end);
        // Some Windows tools put a byte order mark in front of the output.
        let text = line.strip_prefix('\u{feff}').unwrap_or(&line);
        blank = blank && text.trim().is_empty();
        is_diff = is_diff || is_diff_line(text);

        if old_left > 0 || new_left > 0 {
            match line.bytes().next() {
                Some(b'+') => {
                    if let Some(lines) = current_path.as_ref().and_then(|p| files.get_mut(p)) {
                        lines.push(new_line);
                    }
                    new_line = new_line.saturating_add(1);
                    new_left = new_left.saturating_sub(1);
                    continue;
                }
                Some(b'-') => {
                    old_left = old_left.saturating_sub(1);
                    continue;
                }
                // Context. The leading space of an empty line may have been stripped.
                Some(b' ') | None => {
                    new_line = new_line.saturating_add(1);
                    old_left = old_left.saturating_sub(1);
                    new_left = new_left.saturating_sub(1);
                    continue;
                }
                // "\ No newline at end of file"
                Some(b'\\') => continue,
                // The hunk is shorter than its header says.
                _ => (old_left, new_left) = (0, 0),
            }
        }

        if let Some(header) = line.strip_prefix("+++ ") {
            let path = header_path(header);
            if path == "/dev/null" {
                current_path = None;
                continue;
            }

            let normalized = path.strip_prefix("b/").unwrap_or(&path).to_string();

            if !files.contains_key(&normalized) {
                order.push(normalized.clone());
                files.insert(normalized.clone(), Vec::new());
            }
            current_path = Some(normalized);
            continue;
        }

        if line.starts_with("@@") {
            let Some(path) = current_path.as_ref() else {
                continue;
            };

            let (_old_start, old_count, new_start, new_count) = parse_hunk_header(&line)
                .ok_or_else(|| DiffParseError::InvalidHunkHeader(line.to_string()))?;

            new_line = new_start;
            old_left = old_count;
            new_left = new_count;
            if let Some(lines) = files.get_mut(path) {
                lines.reserve(4);
            }
            continue;
        }
    }

    if !blank && !is_diff {
        return Err(DiffParseError::NotADiff);
    }

    let mut changed_files = Vec::with_capacity(order.len());
    for path in order {
        if let Some(lines) = files.remove(&path) {
            changed_files.push(ChangedFile {
                path,
                changed_lines: lines,
            });
        }
    }

    Ok(changed_files)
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

fn parse_hunk_header(line: &str) -> Option<(u32, u32, u32, u32)> {
    let body = line.strip_prefix("@@ ")?;
    let body = body.split(" @@").next()?;
    let mut parts = body.split_whitespace();
    let old_part = parts.next()?;
    let new_part = parts.next()?;
    let (old_start, old_count) = parse_range(old_part, '-')?;
    let (new_start, new_count) = parse_range(new_part, '+')?;
    Some((old_start, old_count, new_start, new_count))
}

fn parse_range(part: &str, prefix: char) -> Option<(u32, u32)> {
    let part = part.strip_prefix(prefix)?;
    let mut iter = part.split(',');
    let start = iter.next()?;
    let start: u32 = start.parse().ok()?;
    let count = match iter.next() {
        Some(value) => value.parse().ok()?,
        None => 1,
    };
    if start == 0 && count == 0 {
        return Some((start, count));
    }
    if start == 0 {
        return None;
    }
    Some((start, count))
}

#[cfg(test)]
mod tests {
    use super::{parse_unified_diff, DiffParseError};
    use std::io::Cursor;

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
}

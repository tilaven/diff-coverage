//! Finds the changed lines of a git working tree by running the `git` program.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use super::git::parse_unified_diff;
use super::types::ChangedFile;
use crate::cli::{DiffRange, GitOptions};
use crate::util::io::BUFFER_SIZE;

/// Options for `git diff` that make its output independent of the user's git settings.
const DIFF_OPTIONS: [&str; 10] = [
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--no-relative",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--find-renames",
    // A submodule is another repository, not a source file of this one.
    "--ignore-submodules=all",
    "--patch",
    "--unified=0",
];

/// git also takes a file for binary if one of its first 8000 bytes is NUL.
const BINARY_CHECK_BYTES: u64 = 8000;

/// What the working tree is compared with.
pub struct Comparison<'a> {
    options: &'a GitOptions,
    root: PathBuf,
    base: String,
}

impl<'a> Comparison<'a> {
    pub fn find(options: &'a GitOptions) -> Result<Self, String> {
        let (branch, range) = (&options.compare_branch, options.diff_range_notation);
        let (root, base) = match root_and_base(branch, range) {
            Some(found) => found,
            None => (working_tree_root()?, base_commit(branch, range)?),
        };
        Ok(Self {
            options,
            root,
            base,
        })
    }

    /// Lists the lines that changed since the compare branch.
    ///
    /// Every diff here ends at the working tree. Its files are the ones that tests ran on, so
    /// line numbers from any other version of a file could point at the wrong lines.
    ///
    /// One diff from the branch to the working tree has all changes: committed, staged and
    /// unstaged. To ignore some of them, their lines are found with another diff and removed:
    ///
    /// - HEAD to the working tree has the staged and the unstaged lines,
    /// - the index to the working tree has only the unstaged lines,
    /// - so the lines in the first but not in the second are the staged ones.
    pub fn changed_files(&self) -> Result<Vec<ChangedFile>, String> {
        let diff = |from: Option<&str>| diff_to_working_tree(from, self.options.ignore_whitespace);

        let mut files = diff(Some(&self.base))?;
        match (self.options.ignore_staged, self.options.ignore_unstaged) {
            (false, false) => {}
            (false, true) => remove_lines(&mut files, &diff(None)?),
            (true, true) => remove_lines(&mut files, &diff(Some("HEAD"))?),
            (true, false) => {
                let mut staged = diff(Some("HEAD"))?;
                remove_lines(&mut staged, &diff(None)?);
                remove_lines(&mut files, &staged);
            }
        }
        if self.options.include_untracked {
            files.extend(untracked_files(&self.root)?);
        }
        Ok(files)
    }
}

/// Finds what `working_tree_root` and `base_commit` do, but runs git only once. Starting git
/// up to three times takes longer than a small diff. Returns `None` if anything is unusual:
/// those functions then find out what is wrong.
fn root_and_base(branch: &str, range: DiffRange) -> Option<(PathBuf, String)> {
    if branch.starts_with('-') {
        return None;
    }
    let revision = match range {
        DiffRange::TwoDots => format!("{branch}^{{commit}}"),
        DiffRange::ThreeDots => format!("{branch}^{{commit}}...HEAD"),
    };
    let output = run_git(["rev-parse", "--show-toplevel", &revision], Stdio::piped()).ok()?;
    if !output.status.success() || !output.stderr.is_empty() {
        return None;
    }

    let mut lines = output
        .stdout
        .strip_suffix(b"\n")?
        .rsplit(|&byte| byte == b'\n');
    let base = match range {
        DiffRange::TwoDots => commit_hash(lines.next()?)?,
        DiffRange::ThreeDots => {
            // The two commits come before their common one, which is marked with `^`.
            let base = commit_hash(lines.next()?.strip_prefix(b"^")?)?;
            commit_hash(lines.next()?)?;
            commit_hash(lines.next()?)?;
            base
        }
    };
    let root = lines.next()?;
    // Such as several common commits, or a root with a line end in its name.
    let is_all = lines.next().is_none();
    (is_all && !root.is_empty()).then(|| (path_from_git(root), base))
}

fn working_tree_root() -> Result<PathBuf, String> {
    let output = run_git(["rev-parse", "--show-toplevel"], Stdio::inherit())?;
    let root = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    if !output.status.success() || root.is_empty() {
        return Err(
            "the current directory is not in a git working tree, run in one or use --diff-file"
                .to_string(),
        );
    }
    Ok(path_from_git(root))
}

/// The commit that the changes are counted from.
fn base_commit(branch: &str, range: DiffRange) -> Result<String, String> {
    // git would read such a name as one of its options.
    if branch.starts_with('-') {
        return Err(format!(
            "--compare-branch '{branch}' is not a valid branch name"
        ));
    }
    let name = format!("{branch}^{{commit}}");
    // Quiet, because git's own message would not say what to do.
    let output = run_git(["rev-parse", "--verify", "--quiet", &name], Stdio::null())?;
    let commit = printed_commit(&output).ok_or_else(|| {
        format!(
            "git does not know the branch '{branch}', fetch it or name another one with --compare-branch (in GitHub Actions, actions/checkout needs `fetch-depth: 0`)"
        )
    })?;

    match range {
        DiffRange::TwoDots => Ok(commit),
        DiffRange::ThreeDots => {
            let output = run_git(["merge-base", &commit, "HEAD"], Stdio::inherit())?;
            printed_commit(&output).ok_or_else(|| {
                format!(
                    "'{branch}' and HEAD have no common commit, which also happens in a shallow clone: fetch the full history (in GitHub Actions, actions/checkout needs `fetch-depth: 0`) or use --diff-range-notation=.."
                )
            })
        }
    }
}

/// The hash printed by a successful git command.
fn printed_commit(output: &Output) -> Option<String> {
    let hash = commit_hash(output.stdout.trim_ascii_end())?;
    output.status.success().then_some(hash)
}

/// Anything else than a hash, such as the `^hash` that git makes of `^main`, is not a single
/// commit.
fn commit_hash(text: &[u8]) -> Option<String> {
    let is_hash = !text.is_empty() && text.iter().all(u8::is_ascii_hexdigit);
    is_hash.then(|| String::from_utf8_lossy(text).into_owned())
}

/// The lines that differ between `from` (the index if `None`) and the working tree.
fn diff_to_working_tree(
    from: Option<&str>,
    ignore_whitespace: bool,
) -> Result<Vec<ChangedFile>, String> {
    let mut command = Command::new("git");
    command.arg("diff").args(DIFF_OPTIONS);
    if ignore_whitespace {
        command.args(["--ignore-all-space", "--ignore-blank-lines"]);
    }
    // With `--` git cannot take `from` for a file name.
    command.args(from).arg("--");

    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(start_error)?;
    let stdout = child.stdout.take().expect("stdout is piped");
    // The diff is read while git writes it, so it is never in memory as a whole.
    let parsed = parse_unified_diff(BufReader::with_capacity(BUFFER_SIZE, stdout));
    let status = child
        .wait()
        .map_err(|err| format!("failed to wait for git diff: {err}"))?;

    let files = parsed.map_err(|err| format!("failed to read the output of git diff: {err}"))?;
    if !status.success() {
        return Err(format!("git diff failed ({status})"));
    }
    Ok(files)
}

/// Removes from `files` the lines that `ignored` has for the same file.
fn remove_lines(files: &mut [ChangedFile], ignored: &[ChangedFile]) {
    let ignored: HashMap<&str, HashSet<u32>> = ignored
        .iter()
        .map(|file| {
            let lines = file.changed_lines.iter().copied().collect();
            (file.path.as_str(), lines)
        })
        .collect();
    for file in files {
        if let Some(lines) = ignored.get(file.path.as_str()) {
            file.changed_lines.retain(|line| !lines.contains(line));
        }
    }
}

/// The files that git neither tracks nor ignores, with all their lines.
fn untracked_files(root: &Path) -> Result<Vec<ChangedFile>, String> {
    // `:/` and `--full-name` list the whole repository, also from a subdirectory.
    let output = run_git(
        [
            "ls-files",
            "--others",
            "--exclude-standard",
            "--full-name",
            "-z",
            "--",
            ":/",
        ],
        Stdio::inherit(),
    )?;
    if !output.status.success() {
        return Err(format!("git ls-files failed ({})", output.status));
    }

    let mut files = Vec::new();
    for name in output.stdout.split(|&byte| byte == 0) {
        if name.is_empty() {
            continue;
        }
        let path = root.join(path_from_git(name));
        let lines = count_lines(&path)
            .map_err(|err| format!("failed to read untracked file {}: {err}", path.display()))?;
        if lines > 0 {
            files.push(ChangedFile {
                path: String::from_utf8_lossy(name).into_owned(),
                changed_lines: (1..=lines).collect(),
            });
        }
    }
    Ok(files)
}

/// The number of lines in a file, 0 if it is binary or not a regular file.
fn count_lines(path: &Path) -> io::Result<u32> {
    // Does not follow symlinks: they can lead out of the repository or to a pipe,
    // which could block forever.
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Ok(0);
    }
    let mut start = Vec::new();
    let mut file = File::open(path)?;
    file.by_ref()
        .take(BINARY_CHECK_BYTES)
        .read_to_end(&mut start)?;
    if start.contains(&0) {
        return Ok(0);
    }

    let mut reader = BufReader::with_capacity(BUFFER_SIZE, start.as_slice().chain(file));
    let mut lines = 0u32;
    let mut in_line = false;
    loop {
        let buffer = reader.fill_buf()?;
        let Some(last) = buffer.last() else {
            // The last line does not need a line end.
            return Ok(lines.saturating_add(u32::from(in_line)));
        };
        in_line = *last != b'\n';
        let line_ends = memchr::memchr_iter(b'\n', buffer).count();
        lines = lines.saturating_add(u32::try_from(line_ends).unwrap_or(u32::MAX));
        let length = buffer.len();
        reader.consume(length);
    }
}

/// Runs git to its end and returns what it printed.
fn run_git<const N: usize>(args: [&str; N], stderr: Stdio) -> Result<Output, String> {
    Command::new("git")
        .args(args)
        .stdin(Stdio::null())
        .stderr(stderr)
        .output()
        .map_err(start_error)
}

fn start_error(err: io::Error) -> String {
    if err.kind() == ErrorKind::NotFound {
        "git is not installed or not in PATH, install it or use --diff-file".to_string()
    } else {
        format!("failed to run git: {err}")
    }
}

/// File names are bytes on Unix. Everywhere else git prints them as UTF-8.
fn path_from_git(name: &[u8]) -> PathBuf {
    #[cfg(unix)]
    let name = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(name);
    #[cfg(not(unix))]
    let name = String::from_utf8_lossy(name).into_owned();
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::{count_lines, remove_lines};
    use crate::diff::types::ChangedFile;

    fn file(path: &str, lines: &[u32]) -> ChangedFile {
        ChangedFile {
            path: path.to_string(),
            changed_lines: lines.to_vec(),
        }
    }

    #[test]
    fn removes_lines_only_from_the_same_file() {
        let mut files = [file("a.rs", &[1, 2, 5]), file("b.rs", &[1, 2])];
        remove_lines(&mut files, &[file("a.rs", &[2, 3]), file("c.rs", &[1])]);

        assert_eq!(files[0].changed_lines, [1, 5]);
        assert_eq!(files[1].changed_lines, [1, 2]);
    }

    #[test]
    fn counts_lines_of_text_files() {
        let path = std::env::temp_dir().join(format!("diff_coverage_lines_{}", std::process::id()));
        let long = "line\n".repeat(50_000);
        let binary_later = format!("{}\0\n", "a".repeat(8000));
        let cases: [(&[u8], u32); 8] = [
            (b"", 0),
            (b"\n", 1),
            (b"a", 1),
            (b"a\r\nb\r\n", 2),
            (b"a\n\nb", 3),
            (b"a\n\0\n", 0),
            (long.as_bytes(), 50_000),
            (binary_later.as_bytes(), 1),
        ];
        for (content, expected) in cases {
            std::fs::write(&path, content).expect("write file");
            assert_eq!(count_lines(&path).expect("count"), expected);
        }
        let _ = std::fs::remove_file(&path);
        assert_eq!(count_lines(&std::env::temp_dir()).expect("count"), 0);
    }
}

//! Runs the binary without `--diff-file` in real git repositories.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A scratch directory with a git repository in `repo`, removed on drop.
struct Repo {
    dir: PathBuf,
    root: PathBuf,
}

impl Repo {
    /// A repository with ten numbered lines in `src/a.py` committed on `main`, and the
    /// branch `work` checked out.
    fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "diff_coverage_git_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("repo");
        std::fs::create_dir_all(&root).expect("create repo dir");
        let repo = Self { dir, root };
        repo.git(&["init", "--quiet", "--initial-branch=main"]);
        repo.write("src/a.py", numbered(1..=10));
        repo.commit();
        repo.git(&["checkout", "--quiet", "-b", "work"]);
        repo
    }

    /// A command that does not read the git settings of the user or the machine.
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.dir.join("no_config"))
            .env("GIT_CEILING_DIRECTORIES", &self.dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE");
        for role in ["AUTHOR", "COMMITTER"] {
            command
                .env(format!("GIT_{role}_NAME"), "Test")
                .env(format!("GIT_{role}_EMAIL"), "test@example.com");
        }
        command
    }

    fn git(&self, args: &[&str]) {
        let output = self.command("git").args(args).output().expect("run git");
        assert!(output.status.success(), "git {args:?}: {}", stderr(&output));
    }

    fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        let path = self.root.join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create dir");
        std::fs::write(path, content).expect("write file");
    }

    fn commit(&self) {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--message", "test"]);
    }

    /// Runs the binary in `dir` with a report that has no line covered in `files`.
    fn run_in(&self, dir: &Path, files: &[&str], args: &[&str]) -> Output {
        let lines: String = (1..=50)
            .map(|line| format!(r#"<line number="{line}" hits="0"/>"#))
            .collect();
        let classes: String = files
            .iter()
            .map(|file| format!(r#"<class filename="{file}"><lines>{lines}</lines></class>"#))
            .collect();
        let report = self.dir.join("coverage.xml");
        std::fs::write(
            &report,
            format!("<coverage><packages><package><classes>{classes}</classes></package></packages></coverage>"),
        )
        .expect("write report");
        self.command(env!("CARGO_BIN_EXE_diff-coverage"))
            .current_dir(dir)
            .arg(&report)
            .args(args)
            .output()
            .expect("run diff-coverage")
    }

    /// The part of the CLI report that lists uncovered lines, which here are all changed ones.
    fn changed_in(&self, dir: &Path, files: &[&str], args: &[&str]) -> Vec<String> {
        let output = self.run_in(dir, files, args);
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| line.contains(" (0.00%): "))
            .map(|line| line.replace(" (0.00%)", ""))
            .collect()
    }

    /// The changed lines against the local branch `main`.
    fn changed(&self, files: &[&str], args: &[&str]) -> Vec<String> {
        let args = [&["--compare-branch", "main"], args].concat();
        self.changed_in(&self.root, files, &args)
    }

    /// Checks that the binary fails with a usage error which has all of `expected`.
    fn assert_error(&self, dir: &Path, args: &[&str], expected: &[&str]) {
        let output = self.run_in(dir, &["src/a.py"], args);
        let stderr = stderr(&output);
        assert_eq!(output.status.code(), Some(2), "{stderr}");
        for text in expected {
            assert!(stderr.contains(text), "{text:?} not in {stderr}");
        }
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn numbered(lines: std::ops::RangeInclusive<u32>) -> String {
    lines.map(|line| format!("line {line}\n")).collect()
}

const A: &[&str] = &["src/a.py"];

#[test]
fn counts_committed_staged_and_unstaged_changes() {
    let repo = Repo::new();
    assert!(repo.changed(A, &[]).is_empty());

    repo.write("src/a.py", numbered(1..=11));
    repo.commit();
    assert_eq!(repo.changed(A, &[]), ["src/a.py: 11"]);
    repo.write("src/a.py", numbered(1..=12));
    repo.git(&["add", "--all"]);
    assert_eq!(repo.changed(A, &[]), ["src/a.py: 11-12"]);
    repo.write("src/a.py", numbered(1..=13));
    assert_eq!(repo.changed(A, &[]), ["src/a.py: 11-13"]);
}

#[test]
fn ignored_changes_still_move_the_other_lines() {
    let repo = Repo::new();
    // Every later change is above the earlier ones, so it moves them down.
    let committed = format!("{}committed\n", numbered(1..=10));
    repo.write("src/a.py", &committed);
    repo.commit();
    let staged = committed.replace("line 5\n", "line 5\nstaged\nstaged too\n");
    repo.write("src/a.py", &staged);
    repo.git(&["add", "--all"]);
    // Changes one of the staged lines, which makes it an unstaged one.
    let unstaged = staged.replace("staged too\n", "unstaged\n");
    repo.write("src/a.py", format!("unstaged\n{unstaged}"));

    let cases: [(&[&str], &str); 4] = [
        (&[], "src/a.py: 1, 7-8, 14"),
        (&["--ignore-staged"], "src/a.py: 1, 8, 14"),
        (&["--ignore-unstaged"], "src/a.py: 7, 14"),
        (&["--ignore-staged", "--ignore-unstaged"], "src/a.py: 14"),
    ];
    for (args, expected) in cases {
        assert_eq!(repo.changed(A, args), [expected], "{args:?}");
    }
}

#[test]
fn counts_untracked_files_only_when_asked() {
    let repo = Repo::new();
    repo.write(".gitignore", "ignored.py\n");
    repo.commit();
    repo.write("new dir/ą.py", "a\nb");
    repo.write("src/empty.py", "");
    repo.write("src/ignored.py", "a\n");
    repo.write("src/binary.py", b"a\n\0\n");
    repo.git(&["init", "--quiet", "nested"]);
    repo.write("nested/n.py", "a\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink("/dev/zero", repo.root.join("src/link.py")).expect("symlink");
    let files = [
        "new dir/ą.py",
        "src/empty.py",
        "src/ignored.py",
        "src/binary.py",
        "src/link.py",
        "nested/n.py",
    ];

    assert!(repo.changed(&files, &[]).is_empty());
    let expected = ["new dir/ą.py: 1-2"];
    assert_eq!(repo.changed(&files, &["--include-untracked"]), expected);
    // The whole repository counts, also from a subdirectory.
    let args = ["--compare-branch=main", "--include-untracked"];
    let subdirectory = repo.root.join("src");
    assert_eq!(repo.changed_in(&subdirectory, &files, &args), expected);
}

#[test]
fn compares_with_the_shared_commit_or_the_branch_tip() {
    let repo = Repo::new();
    repo.git(&["checkout", "--quiet", "main"]);
    repo.write("src/a.py", format!("main\n{}", numbered(2..=10)));
    repo.commit();
    repo.git(&["checkout", "--quiet", "work"]);
    repo.write("src/a.py", numbered(1..=11));
    repo.commit();

    assert_eq!(repo.changed(A, &[]), ["src/a.py: 11"]);
    let two_dots = ["--diff-range-notation", ".."];
    assert_eq!(repo.changed(A, &two_dots), ["src/a.py: 1, 11"]);
}

#[test]
fn compares_with_origin_main_by_default() {
    let repo = Repo::new();
    repo.assert_error(&repo.root, &[], &["origin/main", "--compare-branch"]);

    repo.git(&["update-ref", "refs/remotes/origin/main", "main"]);
    repo.write("src/a.py", numbered(1..=11));
    assert_eq!(repo.changed_in(&repo.root, A, &[]), ["src/a.py: 11"]);
}

#[test]
fn ignores_whitespace_when_asked() {
    let repo = Repo::new();
    let text = numbered(1..=10).replace("line 3\n", "  line   3\n\n");
    repo.write("src/a.py", format!("{text}new\n"));

    assert_eq!(repo.changed(A, &[]), ["src/a.py: 3-4, 12"]);
    let ignoring = repo.changed(A, &["--ignore-whitespace"]);
    assert_eq!(ignoring, ["src/a.py: 12"]);
}

#[test]
fn counts_only_the_changed_lines_of_a_renamed_file() {
    let repo = Repo::new();
    repo.git(&["config", "diff.renames", "false"]);
    repo.git(&["mv", "src/a.py", "src/b.py"]);
    repo.write("src/b.py", numbered(1..=11));

    let files = ["src/a.py", "src/b.py"];
    assert_eq!(repo.changed(&files, &[]), ["src/b.py: 11"]);
    assert_eq!(repo.changed(&files, &["--ignore-staged"]), ["src/b.py: 11"]);
    assert!(repo.changed(&files, &["--ignore-unstaged"]).is_empty());
}

#[test]
fn reads_unusual_file_names() {
    let repo = Repo::new();
    let names = ["b/zażółć gęślą.py", "with space.py", "-dash.py", "HEAD"];
    for name in names {
        repo.write(name, "a\n");
    }
    // Line 2 alone is left only if both diffs name the file the same way.
    repo.git(&["add", "--all"]);
    for name in names {
        repo.write(name, "a\nb\n");
    }

    let mut changed = repo.changed(&names, &["--ignore-staged"]);
    changed.sort();
    let mut expected = names.map(|name| format!("{name}: 2"));
    expected.sort();
    assert_eq!(changed, expected);
}

#[test]
fn works_in_a_subdirectory() {
    let repo = Repo::new();
    repo.git(&["config", "diff.relative", "true"]);
    repo.write("src/a.py", numbered(1..=11));
    repo.write("lib/b.py", "a\n");
    repo.commit();

    let files = ["src/a.py", "lib/b.py"];
    let changed = repo.changed_in(
        &repo.root.join("src"),
        &files,
        &["--compare-branch", "main"],
    );
    assert_eq!(changed, ["lib/b.py: 1", "src/a.py: 11"]);
}

#[test]
fn does_not_depend_on_git_settings() {
    let repo = Repo::new();
    repo.write("b/a.py", numbered(1..=10));
    repo.commit();
    repo.write("src/a.py", numbered(1..=11));
    repo.write("b/a.py", numbered(1..=11));
    let files = ["src/a.py", "b/a.py"];
    let expected = repo.changed(&files, &[]);
    assert_eq!(expected, ["b/a.py: 1-11", "src/a.py: 11"]);

    repo.write(".git/info/attributes", "*.py diff=custom\n");
    for (name, value) in [
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
        ("diff.srcPrefix", "old/"),
        ("diff.dstPrefix", "new/"),
        ("diff.context", "9"),
        ("diff.interHunkContext", "9"),
        ("diff.external", "false"),
        ("diff.custom.command", "false"),
        ("diff.custom.textconv", "false"),
        ("color.ui", "always"),
        ("color.diff", "always"),
    ] {
        repo.git(&["config", name, value]);
        assert_eq!(repo.changed(&files, &[]), expected, "{name}");
    }
}

#[test]
fn reports_branches_it_cannot_compare_with() {
    let repo = Repo::new();
    let error = |branch: &str, expected: &[&str]| {
        repo.assert_error(
            &repo.root,
            &[&format!("--compare-branch={branch}")],
            expected,
        );
    };
    error("missing", &["'missing'", "--compare-branch", "fetch"]);
    error("", &["--compare-branch"]);
    // git would read these as an option, all commits except one, and a range.
    let target = repo.dir.join("injected");
    let option = format!("--output={}", target.display());
    error(&option, &["not a valid branch name"]);
    assert!(!target.exists());
    error("^main", &["'^main'"]);
    error("main..work", &["'main..work'"]);
    // A file, not a commit.
    error("main:src/a.py", &["'main:src/a.py'"]);
}

#[test]
fn reports_missing_history() {
    let repo = Repo::new();
    repo.git(&["checkout", "--quiet", "--orphan", "other"]);
    repo.write("src/a.py", numbered(1..=11));
    repo.commit();

    let args = ["--compare-branch", "main"];
    repo.assert_error(
        &repo.root,
        &args,
        &["no common commit", "shallow", "fetch-depth: 0"],
    );
    let two_dots = ["--diff-range-notation", ".."];
    assert_eq!(repo.changed(A, &two_dots), ["src/a.py: 11"]);
}

#[test]
fn reports_a_missing_repository_or_git() {
    let repo = Repo::new();
    repo.assert_error(&repo.dir, &[], &["not in a git working tree"]);

    let report = repo.dir.join("coverage.xml");
    let output = repo
        .command(env!("CARGO_BIN_EXE_diff-coverage"))
        .env("PATH", &repo.dir)
        .arg(report)
        .output()
        .expect("run diff-coverage");
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("git is not installed"));
}

#[test]
fn applies_fail_under_and_writes_reports() {
    let repo = Repo::new();
    repo.write("src/a.py", numbered(1..=11));
    let json = repo.dir.join("report.json");
    let output = repo.run_in(
        &repo.root,
        A,
        &[
            "--compare-branch=main",
            "--fail-under=80",
            &format!("--output=json={}", json.display()),
        ],
    );

    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let report = std::fs::read_to_string(json).expect("read report");
    assert!(report.contains("\"total_changed\": 1"), "{report}");
}

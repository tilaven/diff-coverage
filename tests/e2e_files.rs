use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Covers line 1 of `src/foo.py` but not line 2, so `DIFF` is 50% covered.
const REPORT: &str = r#"<coverage><packages><package><classes>
<class filename="src/foo.py"><lines><line number="1" hits="1"/><line number="2" hits="0"/></lines></class>
</classes></package></packages></coverage>"#;

const DIFF: &str = "+++ b/src/foo.py\n@@ -0,0 +1,2 @@\n+x = 1\n+y = 2\n";

/// A scratch directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "diff_coverage_files_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn write(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
        std::fs::write(&path, content).expect("write file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(coverage_paths: &[&Path], extra_args: &[&str]) -> Output {
    let dir = TempDir::new();
    let diff_path = dir.write("changes.diff", DIFF);
    Command::new(env!("CARGO_BIN_EXE_diff-coverage"))
        .arg("--diff-file")
        .arg(&diff_path)
        .args(coverage_paths)
        .args(extra_args)
        .output()
        .expect("run diff-coverage")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The report was read: `DIFF` is 50% covered by it.
fn assert_half_covered(output: &Output) {
    let stderr = stderr(output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains("Coverage 50.00%"), "stderr: {stderr}");
}

fn assert_usage_error(output: &Output, expected: &[&str]) {
    let stderr = stderr(output);
    assert_eq!(output.status.code(), Some(2), "stderr: {stderr}");
    for part in expected {
        assert!(
            stderr.contains(part),
            "missing {part:?} in stderr: {stderr}"
        );
    }
}

#[test]
fn skips_hidden_and_system_files_in_a_directory() {
    let dir = TempDir::new();
    dir.write("coverage.xml", REPORT);
    dir.write(
        ".DS_Store",
        b"\x00\x00\x00\x01Bud1\x00\x00\x10\x00<\xff\xfe",
    );
    dir.write(".coverage", b"SQLite format 3\x00\x10\x00\x01\x01<</>\x00");
    dir.write(".coverage.host.1234", "");
    dir.write("logs/.gitkeep", "");
    dir.write("Thumbs.db", b"\xd0\xcf\x11\xe0");
    dir.write("logs/desktop.ini", "[.ShellClassInfo]\n");

    let output = run(&[&dir.0], &["--fail-under", "100"]);

    assert_half_covered(&output);
    let stderr = stderr(&output);
    assert!(!stderr.contains("Warning:"), "stderr: {stderr}");
}

#[test]
fn reads_hidden_files_with_a_report_extension() {
    for name in [".coverage.XML", ".coverage.clover", ".coverage.cobertura"] {
        let dir = TempDir::new();
        dir.write(name, REPORT);

        let output = run(&[&dir.0], &["--fail-under", "100"]);

        assert_half_covered(&output);
    }
}

#[test]
fn rejects_any_other_file_in_a_directory_that_is_not_a_report() {
    let files: [(&str, &[u8]); 10] = [
        ("junit.xml", b"<testsuites></testsuites>"),
        ("lcov.info", b"SF:src/foo.py\nDA:1,1\nend_of_record\n"),
        ("clover.out", b""),
        (
            "coverage.xml",
            b"<!DOCTYPE html><html><body>404</body></html>",
        ),
        ("lfs.xml", b"version https://git-lfs.github.com/spec/v1\n"),
        ("report.xml.gz", b"\x1f\x8b\x08\x00\x00\x00\x00\x00"),
        ("utf16", b"<\x00c\x00o\x00v\x00e\x00r\x00a\x00g\x00e\x00"),
        ("noise.out", b"Writing report\n<coverage><packa"),
        (".coverage.xml", b""),
        ("._coverage.xml", b"\x00\x05\x16\x07"),
    ];

    for (name, content) in files {
        let dir = TempDir::new();
        dir.write("good.xml", REPORT);
        let path = dir.write(name, content);

        let output = run(&[&dir.0], &[]);

        assert_usage_error(
            &output,
            &[
                "No supported coverage parser matched",
                &path.display().to_string(),
            ],
        );
    }
}

#[test]
fn rejects_a_hidden_file_named_on_the_command_line() {
    let dir = TempDir::new();
    let report = dir.write("coverage.xml", REPORT);
    let database = dir.write(".coverage", b"SQLite format 3\x00");

    let output = run(&[&report, &database], &[]);

    assert_usage_error(
        &output,
        &[
            "No supported coverage parser matched",
            &database.display().to_string(),
        ],
    );
}

#[test]
fn rejects_a_directory_left_without_any_report() {
    let good = TempDir::new();
    let report = good.write("coverage.xml", REPORT);
    let dir = TempDir::new();
    dir.write(".DS_Store", "");

    let output = run(&[&report, &dir.0], &[]);

    assert_usage_error(
        &output,
        &[
            "No supported coverage report found in directory",
            &dir.0.display().to_string(),
        ],
    );
}

#[test]
fn rejects_a_broken_report_and_names_it() {
    let dir = TempDir::new();
    dir.write("good.xml", REPORT);
    let truncated = dir.write("truncated.xml", "<coverage><packages><package>");
    let name = truncated.display().to_string();

    for coverage_path in [&dir.0, &truncated] {
        let output = run(&[coverage_path], &[]);

        assert_usage_error(&output, &[&name, "truncated or incomplete XML"]);
    }
}

#[cfg(unix)]
#[test]
fn follows_symlinks_to_files_and_directories_in_a_directory() {
    use std::os::unix::fs::symlink;

    let outputs = TempDir::new();
    let report = outputs.write("report.xml", REPORT);
    let nested = outputs.write("nested/report.xml", REPORT);

    let linked_file = TempDir::new();
    symlink(&report, linked_file.0.join("coverage.xml")).expect("link file");
    let linked_dir = TempDir::new();
    symlink(nested.parent().expect("parent"), linked_dir.0.join("out")).expect("link dir");

    for dir in [&linked_file, &linked_dir] {
        let output = run(&[&dir.0], &["--fail-under", "100"]);

        assert_half_covered(&output);
    }
}

#[cfg(unix)]
#[test]
fn reads_each_file_once_despite_symlinks_and_cycles() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new();
    let report = dir.write("sub/coverage.xml", REPORT);
    symlink(&report, dir.0.join("alias.xml")).expect("link report");
    symlink(&dir.0, dir.0.join("sub/root")).expect("link to root");
    symlink("..", dir.0.join("sub/parent")).expect("link to parent");
    symlink(".", dir.0.join("sub/self")).expect("link to itself");

    let output = run(&[&dir.0, &dir.0, &report], &["--fail-under", "100"]);

    assert_half_covered(&output);
}

#[cfg(unix)]
#[test]
fn applies_the_hidden_file_rule_to_link_names() {
    use std::os::unix::fs::symlink;

    let outputs = TempDir::new();
    let log = outputs.write("test.log", "2 passed\n");
    let dir = TempDir::new();
    dir.write("coverage.xml", REPORT);
    symlink(&log, dir.0.join(".notes")).expect("link to a log");
    symlink("missing", dir.0.join(".stale")).expect("link to nothing");

    let output = run(&[&dir.0], &["--fail-under", "100"]);

    assert_half_covered(&output);
    let stderr = stderr(&output);
    assert!(!stderr.contains("Warning:"), "stderr: {stderr}");

    let visible = dir.0.join("latest.log");
    symlink(&log, &visible).expect("link to a log");

    let output = run(&[&dir.0], &[]);

    assert_usage_error(&output, &[&visible.display().to_string()]);
}

#[cfg(unix)]
#[test]
fn skips_broken_symlinks_in_a_directory_with_a_warning() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new();
    dir.write("coverage.xml", REPORT);
    let dangling = dir.0.join("dangling.xml");
    symlink("missing.xml", &dangling).expect("link to nothing");
    let looping = dir.0.join("looping.xml");
    symlink("looping.xml", &looping).expect("link to itself");

    let output = run(&[&dir.0], &["--fail-under", "100"]);

    assert_half_covered(&output);
    let stderr = stderr(&output);
    assert_eq!(stderr.matches("Warning:").count(), 2, "stderr: {stderr}");
    for link in [&dangling, &looping] {
        let path = link.display().to_string();
        assert!(stderr.contains(&path), "{path} in stderr: {stderr}");
    }
}

#[cfg(unix)]
#[test]
fn rejects_a_symlink_chain_that_is_too_long_to_follow() {
    use std::os::unix::fs::symlink;

    let chain = TempDir::new();
    let mut target = chain.write("report.xml", REPORT);
    // Past the limit of both Linux and macOS.
    for index in 0..100 {
        let link = chain.0.join(format!("link{index}"));
        symlink(&target, &link).expect("extend chain");
        target = link;
    }
    let dir = TempDir::new();
    dir.write("coverage.xml", REPORT);
    for name in ["chained.xml", ".chained"] {
        let link = dir.0.join(name);
        symlink(&target, &link).expect("link to chain");

        let output = run(&[&dir.0], &[]);

        assert_usage_error(&output, &[&link.display().to_string()]);
        std::fs::remove_file(&link).expect("remove link");
    }
}

#[test]
fn rejects_a_coverage_directory_without_files() {
    let good = TempDir::new();
    let report = good.write("coverage.xml", REPORT);
    let dir = TempDir::new();
    std::fs::create_dir(dir.0.join("empty")).expect("create empty dir");
    let name = dir.0.display().to_string();

    let cases: [(&[&Path], &[&str]); 3] = [
        (&[&dir.0], &[]),
        (&[&dir.0], &["--fail-under", "80"]),
        (&[&report, &dir.0], &[]),
    ];
    for (coverage_paths, extra_args) in cases {
        let output = run(coverage_paths, extra_args);

        assert_usage_error(
            &output,
            &["No supported coverage report found in directory", &name],
        );
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn lists_changed_lines_without_coverage_arguments() {
    let output = run(&[], &[]);

    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "src/foo.py: [1, 2]\n"
    );
}

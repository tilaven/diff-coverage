use std::path::PathBuf;
use std::process::Command;

/// Two files changed, and only `a.rs` is in the reports.
const DIFF: &str = "--- a/a.rs\n+++ b/a.rs\n@@ -0,0 +1,2 @@\n+one\n+two\n\
                    --- a/skip.rs\n+++ b/skip.rs\n@@ -0,0 +1 @@\n+one\n\
                    --- a/new.rs\n+++ b/new.rs\n@@ -0,0 +1 @@\n+one\n";
const COBERTURA: &str = r#"<coverage><packages><package><classes><class filename="a.rs"><lines>
<line number="1" hits="1"/><line number="2" hits="0"/>
</lines></class></classes></package></packages></coverage>"#;
const LCOV: &str = "SF:a.rs\nDA:1,1\nend_of_record\n";

/// A directory with a diff and two reports, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let name = format!("diff_coverage_messages_{name}_{}", std::process::id());
        let dir = Self(std::env::temp_dir().join(name));
        let _ = std::fs::remove_dir_all(&dir.0);
        std::fs::create_dir_all(&dir.0).expect("create temp dir");
        dir.write("a.diff", DIFF);
        dir.write("b.xml", COBERTURA);
        dir.write("a.info", LCOV);
        dir
    }

    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.0.join(name), content).expect("write file");
    }

    /// The exit code, stdout and stderr.
    fn run(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_diff-coverage"))
            .current_dir(&self.0)
            .args(["b.xml", "a.info", "--diff-file", "a.diff"])
            .args(["--skip-coverage-path", "^skip"])
            .args(args)
            .output()
            .expect("run diff-coverage");
        let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
        (
            output.status.code(),
            text(output.stdout),
            text(output.stderr),
        )
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn e2e_messages_quiet_leaves_the_report_and_errors() {
    let dir = TempDir::new("quiet");
    let (code, report, messages) = dir.run(&[]);
    assert_eq!(code, Some(0));
    assert_eq!(messages, "Success: CLI report generated.\n");
    assert_eq!(dir.run(&["-q"]), (Some(0), report.clone(), String::new()));

    let (code, stdout, stderr) = dir.run(&["-q", "--fail-under", "80"]);
    assert_eq!((code, stdout), (Some(1), report.clone()));
    assert!(stderr.contains("below --fail-under 80.00%"), "{stderr}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");

    let small = ["-q", "--fail-under", "80", "--minimum-change", "10"];
    assert_eq!(dir.run(&small), (Some(0), report, String::new()));
}

#[test]
fn e2e_messages_quiet_hides_warnings() {
    let dir = TempDir::new("warnings");
    dir.write("a.diff", &DIFF.replace("a.rs", "other.rs"));
    assert!(dir.run(&[]).2.contains("no changed file has an entry"));
    assert_eq!(dir.run(&["--quiet"]).2, "");
}

#[test]
fn e2e_messages_verbose_shows_what_was_used() {
    let dir = TempDir::new("verbose");
    let (_, report, _) = dir.run(&[]);
    let expected = "Loaded coverage report b.xml (Cobertura).\n\
                    Loaded coverage report a.info (LCOV).\n\
                    Not in any coverage report: new.rs (ignored, see --missing-coverage).\n\
                    Success: CLI report generated.\n";
    assert_eq!(dir.run(&["-v"]), (Some(0), report, expected.to_string()));

    let (_, _, stderr) = dir.run(&["-v", "--missing-coverage", "uncovered"]);
    assert!(stderr.contains("new.rs (its changed lines count as uncovered)."));

    // The reports that come before a broken one.
    dir.write("a.info", "not a report");
    let (code, _, stderr) = dir.run(&["-v"]);
    assert_eq!(code, Some(2));
    assert!(stderr.starts_with("Loaded coverage report b.xml (Cobertura).\n"));
    assert_eq!(stderr.lines().count(), 2, "{stderr}");
}

#[test]
fn e2e_messages_can_be_chosen_in_the_settings_file() {
    let dir = TempDir::new("settings");
    dir.write("diff-coverage.toml", "quiet = true");
    assert_eq!(dir.run(&[]).2, "");
    let (_, _, stderr) = dir.run(&["-v"]);
    assert!(
        stderr.starts_with("Using settings from diff-coverage.toml.\nLoaded"),
        "{stderr}"
    );

    dir.write("diff-coverage.toml", "verbose = true");
    assert!(dir.run(&[]).2.starts_with("Using settings"));
    assert_eq!(dir.run(&["-q"]).2, "");

    dir.write("diff-coverage.toml", "verbose = true\nquiet = true");
    let (code, _, stderr) = dir.run(&[]);
    assert_eq!(code, Some(2));
    assert!(stderr.contains("cannot be used with"), "{stderr}");
}

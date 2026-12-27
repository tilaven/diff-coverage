use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A scratch directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "diff_coverage_branch_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The exit code and stdout for a diff that adds the lines 1 to 3 of `src/a.py`.
fn run(reports: &[&str], args: &[&str]) -> (Option<i32>, String) {
    let dir = TempDir::new();
    let diff = "--- /dev/null\n+++ b/src/a.py\n@@ -0,0 +1,3 @@\n+a\n+b\n+c\n";
    std::fs::write(dir.0.join("changes.diff"), diff).expect("write diff");
    let mut command = Command::new(env!("CARGO_BIN_EXE_diff-coverage"));
    command
        .current_dir(&dir.0)
        .args(["--diff-file", "changes.diff"]);
    for (index, report) in reports.iter().enumerate() {
        let name = format!("report{index}");
        std::fs::write(dir.0.join(&name), report).expect("write report");
        command.arg(name);
    }
    let output = command.args(args).output().expect("run diff-coverage");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    (output.status.code(), stdout)
}

/// Line 1 ran with all branches, line 2 with half of them, and line 3 did not run.
const COBERTURA: &str = r#"<coverage><packages><package><classes><class filename="src/a.py"><lines>
<line number="1" hits="1" branch="true" condition-coverage="100% (2/2)"/>
<line number="2" hits="1" branch="true" condition-coverage="50% (1/2)" missing-branches="exit"/>
<line number="3" hits="0"/>
</lines></class></classes></package></packages></coverage>"#;
const CLOVER: &str = r#"<coverage><project><file name="src/a.py">
<line num="1" type="cond" truecount="1" falsecount="1"/>
<line num="2" type="cond" truecount="1" falsecount="0"/>
<line num="3" type="stmt" count="0"/>
</file></project></coverage>"#;
const JACOCO: &str = r#"<report name="r"><package name="src"><sourcefile name="a.py">
<line nr="1" mi="0" ci="4" mb="0" cb="2"/>
<line nr="2" mi="0" ci="4" mb="1" cb="1"/>
<line nr="3" mi="4" ci="0" mb="0" cb="0"/>
</sourcefile></package></report>"#;
const LCOV: &str = "TN:\nSF:src/a.py\nBRDA:1,0,0,1\nBRDA:1,0,1,1\nBRDA:2,0,0,1\nBRDA:2,0,1,0\n\
                    DA:1,2\nDA:2,1\nDA:3,0\nend_of_record\n";

#[test]
fn counts_lines_with_missed_branches_only_when_asked() {
    for report in [COBERTURA, CLOVER, JACOCO, LCOV] {
        let (_, stdout) = run(&[report], &[]);
        assert!(stdout.contains("covered: 2/3"), "{report}\n{stdout}");
        let (_, stdout) = run(&[report], &["--branch-coverage"]);
        assert!(stdout.contains("covered: 1/3"), "{report}\n{stdout}");
        assert!(stdout.contains("): 2-3"), "{report}\n{stdout}");
    }
}

#[test]
fn applies_fail_under_to_lines_with_missed_branches() {
    assert_eq!(run(&[COBERTURA], &["--fail-under=60"]).0, Some(0));
    let args = ["--fail-under=60", "--branch-coverage"];
    assert_ne!(run(&[COBERTURA], &args).0, Some(0));
}

#[test]
fn accepts_a_line_whose_branches_all_ran_in_one_of_the_reports() {
    let complete = COBERTURA.replace("50% (1/2)", "100% (2/2)");
    for reports in [[COBERTURA, &complete], [&complete, COBERTURA]] {
        let (_, stdout) = run(&reports, &["--branch-coverage"]);
        assert!(stdout.contains("covered: 2/3"), "{stdout}");
    }
}

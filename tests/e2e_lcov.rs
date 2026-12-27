use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const DIFF: &str = "+++ b/src/a.ts\n@@ -0,0 +1,3 @@\n+a\n+b\n+c\n";

/// A scratch directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "diff_coverage_lcov_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir.canonicalize().expect("canonicalize"))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs the binary in `dir` on `DIFF` and reports with the given names and contents.
fn run(dir: &Path, reports: &[(&str, &str)]) -> Output {
    std::fs::write(dir.join("changes.diff"), DIFF).expect("write diff");
    let mut command = Command::new(env!("CARGO_BIN_EXE_diff-coverage"));
    command
        .current_dir(dir)
        .args(["--diff-file", "changes.diff"]);
    for (name, content) in reports {
        std::fs::write(dir.join(name), content).expect("write report");
        command.arg(name);
    }
    command.output().expect("run diff-coverage")
}

fn assert_reports(output: &Output, expected: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stdout.contains(expected), "{stdout}{stderr}");
}

#[test]
fn e2e_lcov_finds_files_by_all_kinds_of_paths() {
    let dir = TempDir::new();
    let below_dir = dir.0.join("src/a.ts").display().to_string();
    for path in [
        "src/a.ts",
        "./src/a.ts",
        below_dir.as_str(),
        "/build/project/src/a.ts",
        r"src\a.ts",
        r"C:\project\src\a.ts",
    ] {
        let report = format!("TN:\nSF:{path}\nDA:1,1\nDA:3,0\nLF:2\nLH:1\nend_of_record\n");
        let output = run(&dir.0, &[("lcov.info", &report)]);
        assert_reports(&output, "Changed lines covered: 1/2");
        assert_reports(&output, "src/a.ts (50.00%): 3");
    }
}

#[test]
fn e2e_lcov_can_be_mixed_with_xml_reports() {
    let dir = TempDir::new();
    let lcov = "SF:src/a.ts\nDA:1,1\nDA:2,0\nend_of_record\n";
    let xml = r#"<coverage><packages><package><classes><class filename="src/a.ts"><lines>
<line number="2" hits="1"/><line number="3" hits="0"/>
</lines></class></classes></package></packages></coverage>"#;

    // The content decides about the format, not the name.
    let output = run(&dir.0, &[("a.xml", lcov), ("b.info", xml)]);
    assert_reports(&output, "Changed lines covered: 2/3");
}

#[test]
fn e2e_lcov_cut_off_report_is_an_error() {
    let dir = TempDir::new();
    let output = run(&dir.0, &[("lcov.info", "TN:\nSF:src/a.ts\nDA:1,1\n")]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("Invalid coverage file lcov.info"),
        "{stderr}"
    );
    assert!(stderr.contains("end_of_record is missing"), "{stderr}");
}

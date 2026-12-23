use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

fn unique_dir() -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "diff_coverage_parsers_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

/// Runs the binary in `dir` with `--fail-under 100`.
fn run(dir: &PathBuf, diff: &str, reports: &[&str]) -> Output {
    let diff_path = dir.join("changes.diff");
    std::fs::write(&diff_path, diff).expect("write diff");
    let mut command = Command::new(env!("CARGO_BIN_EXE_diff-coverage"));
    command
        .current_dir(dir)
        .arg("--diff-file")
        .arg(&diff_path)
        .args(["--fail-under", "100"]);
    for (index, report) in reports.iter().enumerate() {
        let path = dir.join(format!("report{index}.xml"));
        std::fs::write(&path, report).expect("write report");
        command.arg(path);
    }
    command.output().expect("run diff-coverage")
}

#[test]
fn e2e_openclover_conditional_lines_are_measured() {
    let dir = unique_dir();
    let report = r#"<coverage clover="4.4.1"><project timestamp="1">
<file name="A.java" path="A.java">
<line num="1" type="stmt" count="1"/>
<line num="2" type="cond" truecount="0" falsecount="0"/>
</file></project></coverage>"#;

    let output = run(&dir, "+++ b/A.java\n@@ -0,0 +1,2 @@\n+a\n+b\n", &[report]);

    assert!(
        !output.status.success(),
        "stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(extension: &str) -> std::path::PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "diff_coverage_e2e_diff_{}_{}.{extension}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Runs the CLI on `diff` with a report in which line 1 of `covered` is hit, and
/// returns the changed and covered line totals.
fn totals(diff: &[u8], covered: &str) -> (u64, u64) {
    let diff_path = temp_path("diff");
    std::fs::write(&diff_path, diff).expect("write diff");
    let coverage_path = temp_path("xml");
    std::fs::write(
        &coverage_path,
        format!(
            r#"<coverage><packages><package><classes>
<class filename="{covered}"><lines><line number="1" hits="1"/></lines></class>
</classes></package></packages></coverage>"#
        ),
    )
    .expect("write coverage");
    let report_path = temp_path("json");

    let output = Command::new(env!("CARGO_BIN_EXE_diff-coverage"))
        .arg("--diff-file")
        .arg(&diff_path)
        .arg(&coverage_path)
        .arg("--output")
        .arg(format!("json={}", report_path.display()))
        .output()
        .expect("run diff-coverage");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = std::fs::read_to_string(&report_path).expect("read report");
    let report: serde_json::Value = serde_json::from_str(&report).expect("parse json");

    for path in [diff_path, coverage_path, report_path] {
        let _ = std::fs::remove_file(path);
    }
    (
        report["total_changed"].as_u64().expect("total_changed"),
        report["total_covered"].as_u64().expect("total_covered"),
    )
}

#[test]
fn e2e_diff_accepts_source_lines_that_are_not_utf8() {
    let diff =
        b"diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -0,0 +1 @@\n+name = \"Jos\xe9\"\n";

    assert_eq!(totals(diff, "a.py"), (1, 1));
}

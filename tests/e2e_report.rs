use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(extension: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "diff_coverage_report_{}_{}.{extension}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Runs the binary on a diff adding `total` lines to `file`, the first `covered` of them hit.
fn run(file: &str, covered: u32, total: u32, args: &[&str]) -> Output {
    let lines: String = (1..=total)
        .map(|n| format!(r#"<line number="{n}" hits="{}"/>"#, u8::from(n <= covered)))
        .collect();
    let coverage_path = temp_path("xml");
    std::fs::write(
        &coverage_path,
        format!(
            r#"<coverage><packages><package><classes><class filename="{file}"><lines>{lines}</lines></class></classes></package></packages></coverage>"#
        ),
    )
    .expect("write coverage");
    let diff_path = temp_path("diff");
    std::fs::write(
        &diff_path,
        format!(
            "+++ b/{file}\n@@ -0,0 +1,{total} @@\n{}",
            "+x\n".repeat(total as usize)
        ),
    )
    .expect("write diff");

    let output = Command::new(env!("CARGO_BIN_EXE_diff-coverage"))
        .arg("--diff-file")
        .arg(&diff_path)
        .arg(&coverage_path)
        .args(args)
        .output()
        .expect("run diff-coverage");

    let _ = std::fs::remove_file(&coverage_path);
    let _ = std::fs::remove_file(&diff_path);
    output
}

#[test]
fn skip_coverage_path_keeps_commas_inside_regex_syntax() {
    let output = run(
        "vendor/aaa.py",
        0,
        1,
        &["--skip-coverage-path", "^other/,a{1,3}"],
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("- vendor/aaa.py (matched a{1,3})"),
        "stdout: {stdout}"
    );
}

#[test]
fn percentages_are_truncated_rather_than_rounded_up() {
    // 19999 of 20000 is 99.995%, which rounding would show as 100.00%.
    let output = run("a.py", 19999, 20000, &["--fail-under", "100"]);

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.contains("a.py (99.99%): 20000"), "stdout: {stdout}");
    assert!(
        stdout.contains("Coverage for changed lines: 99.99%"),
        "stdout: {stdout}"
    );
    assert!(
        stderr.contains("Coverage 99.99% is below --fail-under 100.00%"),
        "stderr: {stderr}"
    );
}

#[test]
fn summary_truncates_and_json_stays_unrounded() {
    let report_path = temp_path("json");
    let target = format!("json={}", report_path.display());
    let output = run("a.py", 2, 3, &["--output", "summary", "--output", &target]);

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Summary: 66.66% (2/3)"), "stdout: {stdout}");
    let report = std::fs::read_to_string(&report_path).expect("read report");
    let payload: serde_json::Value = serde_json::from_str(&report).expect("parse json");
    assert_eq!(
        payload["coverage_percent"].as_f64(),
        Some(2.0 / 3.0 * 100.0)
    );

    let _ = std::fs::remove_file(&report_path);
}

fn gitlab_report(file: &str, total: u32) -> serde_json::Value {
    let report_path = temp_path("json");
    let target = format!("gitlab={}", report_path.display());
    let output = run(file, 0, total, &["--output", &target]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = std::fs::read_to_string(&report_path).expect("read report");
    let _ = std::fs::remove_file(&report_path);
    serde_json::from_str(&report).expect("parse json")
}

#[test]
fn gitlab_report_names_the_check() {
    let report = gitlab_report("a.py", 2);

    assert_eq!(report[0]["check_name"], "uncovered-changed-line");
    assert_eq!(report[1]["check_name"], "uncovered-changed-line");
}

#[test]
fn gitlab_fingerprints_are_stable() {
    let report = gitlab_report("a.py", 1);

    // FNV-1a 64 of "a.py\x001".
    assert_eq!(report[0]["fingerprint"], "68d55646390383a6");
}

#[test]
fn skip_coverage_path_ignores_empty_list_items() {
    for list in ["vendor/,", ",vendor/", "vendor/,,other/", ","] {
        let output = run(
            "src/a.py",
            0,
            1,
            &["--skip-coverage-path", list, "--fail-under", "100"],
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.code(), Some(1), "{list}: {stdout}");
        assert!(
            stdout.contains("Changed lines covered: 0/1"),
            "{list}: {stdout}"
        );
    }
}

#[test]
fn skip_coverage_path_rejects_an_empty_argument() {
    let output = run("src/a.py", 0, 1, &["--skip-coverage-path", ""]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "stderr: {stderr}");
    assert!(
        stderr.contains("--skip-coverage-path") && stderr.contains("empty"),
        "stderr: {stderr}"
    );
}

#[test]
fn fail_under_accepts_coverage_equal_to_the_threshold() {
    // 57 / 100 * 100 is 56.99999999999999.
    let output = run("a.py", 57, 100, &["--fail-under", "57"]);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn minimum_change_ignores_fail_under_for_small_changes() {
    let exit_code = |minimum: &str| {
        let args = ["--fail-under", "80", "--minimum-change", minimum];
        let output = run("a.py", 1, 10, &args);
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(stderr.contains("Coverage 10.00% is below --fail-under 80.00%"));
        assert_eq!(
            output.status.success(),
            stderr.contains("fewer than --minimum-change")
        );
        output.status.code()
    };
    assert_eq!(exit_code("11"), Some(0));
    assert_eq!(exit_code("10"), Some(1));
    assert_eq!(exit_code("0"), Some(1));
}

#[test]
fn fail_under_rejects_coverage_just_below_the_threshold() {
    let output = run("a.py", 56999, 100_000, &["--fail-under", "57"]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("Coverage 56.99% is below --fail-under 57.00%"),
        "stderr: {stderr}"
    );
}

#[test]
fn github_annotations_go_to_stdout() {
    let output = run("src/a.py", 1, 3, &["--output", "github"]);

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "::warning file=src/a.py,line=2,endLine=3,title=Missing coverage::Lines 2-3 not covered by tests\n"
    );
}

#[test]
fn github_annotations_can_be_combined_with_other_outputs() {
    let args = ["--output", "github,summary", "--annotation-level", "error"];
    let output = run("src/a.py", 1, 2, &args);

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with("::error file=src/a.py,line=2,"));
    assert!(stdout.contains("\nSummary: 50.00%"), "{stdout}");
}

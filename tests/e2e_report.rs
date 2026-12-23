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

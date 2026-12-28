use std::path::{Path, PathBuf};
use std::process::Command;

const REPORT: &str = r#"<coverage><packages><package><classes><class filename="src/a.py"><lines>
<line number="1" hits="1"/><line number="2" hits="0"/><line number="20" hits="0"/>
</lines></class></classes></package></packages></coverage>"#;

/// A repository in which lines 2 and 20 of the changed `src/a.py` are uncovered.
fn repository(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "diff_coverage_snippets_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    for child in [".git", "src"] {
        std::fs::create_dir_all(dir.join(child)).expect("create dir");
    }
    let source: String = (1..=22)
        .map(|line| format!("x{line} = \"<`{line}`>\"\n"))
        .collect();
    let diff = format!(
        "+++ b/src/a.py\n@@ -0,0 +1,22 @@\n+{}",
        source.trim_end().replace('\n', "\n+")
    );
    std::fs::write(dir.join("src/a.py"), source).expect("write source");
    std::fs::write(dir.join("changes.diff"), diff).expect("write diff");
    std::fs::write(dir.join("report.xml"), REPORT).expect("write report");
    dir
}

/// Runs the binary in `current_dir` and returns what it prints.
fn run(repository: &Path, current_dir: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_diff-coverage"))
        .current_dir(current_dir)
        .arg(repository.join("report.xml"))
        .arg("--diff-file")
        .arg(repository.join("changes.diff"))
        .args(args)
        .output()
        .expect("run diff-coverage");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf8")
}

#[test]
fn shows_code_of_uncovered_lines_only_when_asked() {
    let dir = repository("cli");
    let plain = run(&dir, &dir, &[]);
    let expected = format!(
        r#"{plain}
--- src/a.py ---
      1 | x1 = "<`1`>"
!     2 | x2 = "<`2`>"
      3 | x3 = "<`3`>"
      4 | x4 = "<`4`>"
      5 | x5 = "<`5`>"
      6 | x6 = "<`6`>"
...
     16 | x16 = "<`16`>"
     17 | x17 = "<`17`>"
     18 | x18 = "<`18`>"
     19 | x19 = "<`19`>"
!    20 | x20 = "<`20`>"
     21 | x21 = "<`21`>"
     22 | x22 = "<`22`>"
"#
    );

    assert!(!plain.contains("x2 ="), "{plain}");
    assert_eq!(run(&dir, &dir, &["--show-uncovered"]), expected);
    let from_subdirectory = run(&dir, &dir.join("src"), &["--show-uncovered"]);
    assert_eq!(from_subdirectory, expected);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn says_when_the_source_file_is_missing() {
    let dir = repository("missing");
    std::fs::remove_file(dir.join("src/a.py")).expect("remove source");

    let stdout = run(&dir, &dir, &["--show-uncovered"]);
    assert!(
        stdout.ends_with("\n--- src/a.py ---\n(source file not found)\n"),
        "{stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn markdown_report_has_the_code() {
    let dir = repository("markdown");
    let path = dir.join("report.md");
    run(
        &dir,
        &dir,
        &["--output", &format!("markdown={}", path.display())],
    );

    let report = std::fs::read_to_string(&path).expect("read report");
    assert!(
        report.starts_with(
            "# Diff coverage\n\n**33.33%** of changed lines are covered (1/3).\n\n\
             | File | Coverage | Uncovered lines |\n|---|---:|---|\n| `src/a.py` | 33.33% | 2, 20 |\n\n\
             ## `src/a.py`\n\n```\n      1 | x1 = \"<`1`>\"\n!     2 | x2 = \"<`2`>\"\n"
        ),
        "{report}"
    );
    assert_eq!(report.matches("\n```\n").count(), 4, "{report}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn html_report_has_the_escaped_code() {
    let dir = repository("html");
    let path = dir.join("report.html");
    let target = format!("html={}", path.display());
    run(&dir, &dir, &["--output", &target]);

    let report = std::fs::read_to_string(&path).expect("read report");
    assert!(report.starts_with("<!DOCTYPE html>"));
    assert!(report.ends_with("</html>\n"));
    assert_eq!(
        report.matches("<span class=\"line uncovered\">").count(),
        2,
        "{report}"
    );
    let code = "x2 = <span class=\"string\">&quot;&lt;`2`&gt;&quot;</span>";
    assert!(report.contains(code), "{report}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn html_report_marks_covered_lines_when_asked() {
    let dir = repository("covered");
    let path = dir.join("report.html");
    let target = format!("html={}", path.display());
    let covered_lines = |args: &[&str]| {
        run(&dir, &dir, args);
        let report = std::fs::read_to_string(&path).expect("read report");
        assert_eq!(report.matches("\"line uncovered\"").count(), 2, "{report}");
        report.matches("\"line covered\"").count()
    };

    assert_eq!(covered_lines(&["--output", &target]), 0);
    assert_eq!(
        covered_lines(&["--output", &target, "--html-show-covered"]),
        1
    );
    // The JSON report needs the covered lines too, but the page has to stay the same.
    let json = format!("json={}", dir.join("report.json").display());
    let args = ["--output", &target, "--output", &json, "--json-all-files"];
    assert_eq!(covered_lines(&args), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

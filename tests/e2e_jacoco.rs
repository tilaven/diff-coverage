use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A scratch directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "diff_coverage_jacoco_{}_{}",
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

const HEADER: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><!DOCTYPE report PUBLIC "-//JACOCO//DTD Report 1.1//EN" "report.dtd">"#;

/// A `<package>` with one file. Its first line is covered, the second one is not.
fn package(name: &str, file: &str) -> String {
    format!(
        r#"<package name="{name}"><class name="{name}/C" sourcefilename="{file}"><method name="m" desc="()V" line="1"><counter type="LINE" missed="1" covered="1"/></method></class><sourcefile name="{file}"><line nr="1" mi="0" ci="2" mb="0" cb="0"/><line nr="2" mi="2" ci="0" mb="0" cb="0"/><counter type="LINE" missed="1" covered="1"/></sourcefile></package>"#
    )
}

fn report(content: &str) -> String {
    format!(
        r#"{HEADER}<report name="demo"><sessioninfo id="host-1" start="1" dump="2"/>{content}<counter type="LINE" missed="1" covered="1"/></report>"#
    )
}

fn run_in(dir: &Path, report: &str, changed: &[&str], args: &[&str]) -> Output {
    let diff: String = changed
        .iter()
        .map(|file| format!("--- /dev/null\n+++ b/{file}\n@@ -0,0 +1,3 @@\n+a\n+b\n+c\n"))
        .collect();
    std::fs::write(dir.join("changes.diff"), diff).expect("write diff");
    std::fs::write(dir.join("jacoco.xml"), report).expect("write report");
    Command::new(env!("CARGO_BIN_EXE_diff-coverage"))
        .current_dir(dir)
        .args(["jacoco.xml", "--diff-file", "changes.diff"])
        .args(args)
        .output()
        .expect("run diff-coverage")
}

fn run(report: &str, changed: &[&str], args: &[&str]) -> String {
    let output = run_in(&TempDir::new().0, report, changed, args);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn e2e_jacoco_finds_files_in_any_source_directory() {
    for (package_name, file, changed) in [
        ("com/x", "A.java", "src/main/java/com/x/A.java"),
        ("com/x", "A.kt", "app/src/main/kotlin/com/x/A.kt"),
        ("com/x", "A.scala", "com/x/A.scala"),
        ("", "Main.java", "src/main/java/Main.java"),
    ] {
        let minified = report(&package(package_name, file));
        let indented = minified.replace("><", ">\n  <");
        for xml in [minified, indented] {
            let stdout = run(&xml, &[changed], &[]);
            assert!(stdout.contains("covered: 1/2"), "{stdout}");
            assert!(
                stdout.contains(&format!("{changed} (50.00%): 2")),
                "{stdout}"
            );
        }
    }
}

#[test]
fn e2e_jacoco_reads_nested_groups() {
    let xml = report(&format!(
        r#"<group name="all"><group name="one">{}</group><group name="two">{}</group></group>"#,
        package("com/x", "A.java"),
        package("com/y", "B.java"),
    ));

    let stdout = run(&xml, &["one/src/com/x/A.java", "two/src/com/y/B.java"], &[]);
    assert!(stdout.contains("covered: 2/4"), "{stdout}");
}

#[test]
fn e2e_jacoco_src_roots_tell_modules_apart() {
    let xml = report(&package("com/x", "A.java"));
    let changed = ["one/src/com/x/A.java", "two/src/com/x/A.java"];

    let stdout = run(&xml, &changed, &[]);
    assert!(stdout.contains("covered: 2/4"), "{stdout}");

    for roots in [
        vec!["--src-roots", "one/src"],
        vec!["--src-roots", "./one/src/"],
        vec!["--src-roots", "other,one/src"],
        vec!["--src-roots", "other", "--src-roots", "one/src"],
    ] {
        let stdout = run(&xml, &changed, &roots);
        assert!(stdout.contains("covered: 1/2"), "{roots:?} {stdout}");
        assert!(stdout.contains("one/src/com/x/A.java"), "{stdout}");
        assert!(!stdout.contains("two/src/com/x/A.java"), "{stdout}");
    }

    let stdout = run(&xml, &changed, &["--src-roots", "one/src,two/src"]);
    assert!(stdout.contains("covered: 2/4"), "{stdout}");
}

#[test]
fn e2e_jacoco_src_roots_work_in_a_subdirectory() {
    let dir = TempDir::new();
    let module = dir.0.join("module");
    std::fs::create_dir(&module).expect("create module");
    let xml = report(&package("com/x", "A.java"));
    // Paths in a diff start at the root of the repository.
    let changed = ["module/src/com/x/A.java", "common/src/com/x/A.java"];

    let absolute = module.join("src").display().to_string();
    for (root, found) in [
        ("src", changed[0]),
        (absolute.as_str(), changed[0]),
        ("../common/src", changed[1]),
    ] {
        let output = run_in(&module, &xml, &changed, &["--src-roots", root]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("covered: 1/2"), "{root} {stdout}");
        assert!(stdout.contains(found), "{root} {stdout}");
    }
}

#[test]
fn e2e_jacoco_rejects_a_truncated_report() {
    let xml = report(&package("com/x", "A.java"));
    let cut = &xml[..xml.find("</sourcefile>").expect("sourcefile")];

    let output = run_in(&TempDir::new().0, cut, &["src/com/x/A.java"], &[]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("jacoco.xml"), "{stderr}");
    assert!(stderr.contains("truncated"), "{stderr}");
}

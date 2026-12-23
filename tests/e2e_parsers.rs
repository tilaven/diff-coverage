use std::path::{Path, PathBuf};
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
    run_with(dir, diff, reports, &[])
}

fn run_with(dir: &PathBuf, diff: &str, reports: &[&str], args: &[&str]) -> Output {
    let diff_path = dir.join("changes.diff");
    std::fs::write(&diff_path, diff).expect("write diff");
    let mut command = Command::new(env!("CARGO_BIN_EXE_diff-coverage"));
    command
        .current_dir(dir)
        .arg("--diff-file")
        .arg(&diff_path)
        .args(["--fail-under", "100"])
        .args(args);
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

/// A Cobertura report with one `<source>` and one class with the given `(line, hits)`.
fn cobertura(source: &Path, filename: &str, lines: &[(u32, u32)]) -> String {
    let lines: String = lines
        .iter()
        .map(|(number, hits)| format!(r#"<line number="{number}" hits="{hits}"/>"#))
        .collect();
    format!(
        r#"<coverage><sources><source>{}</source></sources><packages><package><classes>
<class filename="{filename}"><lines>{lines}</lines></class>
</classes></package></packages></coverage>"#,
        source.display()
    )
}

fn touch(path: PathBuf) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create dir");
    std::fs::write(path, "x = 1\n").expect("write source file");
}

/// A diff adding the first `lines` lines of `path`.
fn added(path: &str, lines: usize) -> String {
    format!(
        "+++ b/{path}\n@@ -0,0 +1,{lines} @@\n{}",
        "+x\n".repeat(lines)
    )
}

/// True when every changed line is found and covered.
fn all_covered(dir: &PathBuf, diff: &str, reports: &[&str]) -> bool {
    run_with(dir, diff, reports, &["--missing-coverage", "uncovered"])
        .status
        .success()
}

/// True when a changed line is found and not covered; files without an entry are ignored.
fn has_uncovered(dir: &PathBuf, diff: &str, reports: &[&str]) -> bool {
    !run(dir, diff, reports).status.success()
}

#[test]
fn e2e_cobertura_sources_keep_packages_apart() {
    let dir = unique_dir();
    touch(dir.join("packages/a/src/index.ts"));
    touch(dir.join("packages/b/src/index.ts"));
    let a = cobertura(&dir.join("packages/a"), "src/index.ts", &[(1, 1)]);
    let b = cobertura(&dir.join("packages/b"), "src/index.ts", &[(1, 0)]);
    let reports = [a.as_str(), b.as_str()];

    // The diff may also be rooted above the current directory.
    for root in ["", "repo/"] {
        let diff_a = added(&format!("{root}packages/a/src/index.ts"), 1);
        let diff_b = added(&format!("{root}packages/b/src/index.ts"), 1);
        assert!(all_covered(&dir, &diff_a, &reports), "{root}");
        assert!(has_uncovered(&dir, &diff_b, &reports), "{root}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_cobertura_source_that_is_a_copy_still_matches() {
    let dir = unique_dir();
    for copy in ["build/lib", ".tox/py/lib/site-packages"] {
        let source = dir.join(copy);
        touch(source.join("pkg/mod.py"));
        let covered = cobertura(&source, "pkg/mod.py", &[(1, 1)]);
        let uncovered = cobertura(&source, "pkg/mod.py", &[(1, 0)]);
        // The diff names the original, or only shares the name.
        for path in ["src/pkg/mod.py", "other/pkg/mod.py"] {
            let diff = added(path, 1);
            assert!(all_covered(&dir, &diff, &[&covered]), "{copy} {path}");
            assert!(has_uncovered(&dir, &diff, &[&uncovered]), "{copy} {path}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_cobertura_merges_prefixed_and_bare_entries_of_a_file() {
    let dir = unique_dir();
    touch(dir.join("src/foo.py"));
    // Each report covers the line the other one misses.
    let local = cobertura(&dir.join("src"), "foo.py", &[(1, 1), (2, 0)]);
    let container = cobertura(Path::new("/srv/app/src"), "foo.py", &[(1, 0), (2, 1)]);

    for path in ["src/foo.py", "foo.py", "backend/src/foo.py"] {
        let diff = added(path, 2);
        assert!(all_covered(&dir, &diff, &[&local, &container]), "{path}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_cobertura_keeps_bare_entries_of_unknown_location() {
    let dir = unique_dir();
    touch(dir.join("src/pkg/mod.py"));
    let installed = dir.join(".tox/lib/site-packages/pkg");
    touch(installed.join("mod.py"));
    let local = cobertura(&dir.join("src"), "pkg/mod.py", &[(1, 1), (2, 0)]);
    // Neither report can be placed, and both name the file differently.
    let installed = cobertura(&installed, "mod.py", &[(2, 1)]);
    let container = cobertura(Path::new("/srv/app/src/pkg"), "mod.py", &[(3, 0)]);

    for path in ["src/pkg/mod.py", "backend/src/pkg/mod.py"] {
        let diff = added(path, 2);
        assert!(all_covered(&dir, &diff, &[&local, &installed]), "{path}");
        assert!(
            has_uncovered(&dir, &added(path, 3), &[&local, &installed, &container]),
            "{path}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_cobertura_prefix_does_not_widen_an_exact_match() {
    let dir = unique_dir();
    touch(dir.join("src/foo.py"));
    let prefixed = cobertura(&dir.join("src"), "foo.py", &[(1, 0)]);
    let other = cobertura(Path::new("/srv/app"), "other/foo.py", &[(1, 1)]);

    assert!(has_uncovered(
        &dir,
        &added("foo.py", 1),
        &[&prefixed, &other]
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_cobertura_source_does_not_merge_entries_of_different_names() {
    let dir = unique_dir();
    touch(dir.join("index.ts"));
    touch(dir.join("packages/a/index.ts"));
    // The report of the whole tree has no prefix to apply, the package's has.
    let tree = cobertura(&dir, "packages/a/index.ts", &[(1, 0)]);
    let unrelated = cobertura(&dir, "index.ts", &[(1, 1)]);
    let package = cobertura(&dir.join("packages/a"), "index.ts", &[(1, 0)]);

    assert!(has_uncovered(
        &dir,
        &added("packages/a/index.ts", 1),
        &[&tree, &unrelated, &package]
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_cobertura_source_does_not_add_entries_to_a_match() {
    let dir = unique_dir();
    touch(dir.join("src/foo.py"));
    let full = cobertura(&dir, "src/foo.py", &[(1, 1)]);
    let short = cobertura(&dir.join("src"), "foo.py", &[(1, 0)]);

    // Only the entry named `foo.py` matches by name, and it has no hit.
    assert!(has_uncovered(
        &dir,
        &added("bar/foo.py", 1),
        &[&full, &short]
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_cobertura_source_keeps_bare_entries_next_to_an_exact_one() {
    let dir = unique_dir();
    touch(dir.join("src/pkg/mod.py"));
    touch(dir.join("pkg/mod.py"));
    let own = cobertura(&dir.join("src"), "pkg/mod.py", &[(1, 1)]);
    let container = cobertura(Path::new("/app/src"), "pkg/mod.py", &[(2, 0)]);
    let elsewhere = cobertura(&dir.join("pkg"), "mod.py", &[(1, 1)]);

    assert!(has_uncovered(
        &dir,
        &added("src/pkg/mod.py", 2),
        &[&own, &container, &elsewhere]
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_cobertura_source_is_not_shown_twice_or_with_separators() {
    let dir = unique_dir();
    touch(dir.join("packages/a/src/index.ts"));
    touch(dir.join("packages/b/src/index.ts"));
    let a = cobertura(&dir.join("packages/a"), "src/index.ts", &[(1, 1)]);
    let b = cobertura(&dir.join("packages/b"), "src/index.ts", &[(1, 1)]);

    let output = run(&dir, &added("src/index.ts", 1), &[&a, &b]);
    let narrowed = run(&dir, &added("packages/a/src/index.ts", 1), &[&a, &b]);

    assert!(output.status.success() && narrowed.status.success());
    for output in [output, narrowed] {
        let text = [output.stdout, output.stderr].concat();
        assert!(!text.contains(&0), "{}", String::from_utf8_lossy(&text));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

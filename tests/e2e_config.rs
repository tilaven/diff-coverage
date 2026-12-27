use std::path::PathBuf;
use std::process::{Command, Output};

const DIFF: &str = "--- a/a.rs\n+++ b/a.rs\n@@ -0,0 +1,2 @@\n+one\n+two\n";
const COVERAGE: &str = r#"<coverage><packages><package><classes><class filename="a.rs"><lines>
<line number="1" hits="1"/><line number="2" hits="0"/>
</lines></class></classes></package></packages></coverage>"#;
const INPUTS: &str = "diff-file = \"a.diff\"\ncoverage-paths = [\"cov.xml\"]\n";

/// A directory with a diff and its coverage of 50%, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let name = format!("diff_coverage_config_{name}_{}", std::process::id());
        let dir = Self(std::env::temp_dir().join(name));
        let _ = std::fs::remove_dir_all(&dir.0);
        std::fs::create_dir_all(&dir.0).expect("create temp dir");
        dir.write("a.diff", DIFF);
        dir.write("cov.xml", COVERAGE);
        dir
    }

    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.0.join(name), content).expect("write file");
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_diff-coverage"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .expect("run diff-coverage")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn e2e_config_default_file_needs_no_arguments() {
    let dir = TempDir::new("default");
    dir.write(
        "diff-coverage.toml",
        &format!("{INPUTS}fail-under = 80\noutput = [\"summary\", \"json=out.json\"]"),
    );

    let output = dir.run(&["-v"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(stderr(&output).contains("Using settings from diff-coverage.toml."));
    assert!(stderr(&output).contains("below --fail-under 80"));
    assert!(dir.0.join("out.json").is_file());

    let output = dir.run(&[]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(!stderr(&output).contains("Using settings"));

    let output = dir.run(&["--fail-under", "50"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}

#[test]
fn e2e_config_no_config_ignores_the_file() {
    let dir = TempDir::new("no_config");
    let args = ["cov.xml", "--diff-file", "a.diff"];
    let without_file = dir.run(&args);
    dir.write("diff-coverage.toml", "not TOML");

    let output = dir.run(&args);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("Invalid settings file diff-coverage.toml"));

    let output = dir.run(&[&args[..], &["--no-config"]].concat());
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, without_file.stdout);
    assert_eq!(output.stderr, without_file.stderr);

    // Help and version never depend on the file.
    assert_eq!(dir.run(&["--help"]).status.code(), Some(0));
    assert_eq!(dir.run(&["--version"]).status.code(), Some(0));
}

#[test]
fn e2e_config_file_option_replaces_the_default_file() {
    let dir = TempDir::new("other_file");
    dir.write("diff-coverage.toml", "not TOML");
    dir.write("other.toml", INPUTS);

    let output = dir.run(&["--config-file", "other.toml", "-v"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(stderr(&output).contains("Using settings from other.toml."));

    let output = dir.run(&["--config-file", "missing.toml"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("Failed to read settings file missing.toml"));

    let output = dir.run(&["--config-file", "other.toml", "--no-config"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("cannot be used with"));
}

#[test]
fn e2e_config_shows_help_without_arguments_and_file() {
    let dir = TempDir::new("help");
    // A directory of that name holds no settings.
    std::fs::create_dir(dir.0.join("diff-coverage.toml")).expect("create dir");
    let output = dir.run(&[]);
    assert_eq!(output.status.code(), Some(0));
    assert!(stdout(&output).contains("Usage: diff-coverage"));
    assert!(output.stderr.is_empty());
}

#[test]
fn e2e_config_diff_file_option_turns_git_settings_off() {
    let dir = TempDir::new("git_settings");
    dir.write(
        "diff-coverage.toml",
        "compare-branch = \"no-such-branch\"\ncoverage-paths = \"cov.xml\"",
    );
    let output = dir.run(&["--diff-file", "a.diff"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(dir.run(&[]).status.code(), Some(2));
}

#[cfg(target_os = "linux")]
#[test]
fn e2e_config_keeps_arguments_that_are_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = TempDir::new("not_utf8");
    let name = OsStr::from_bytes(b"cov\xff.xml");
    std::fs::write(dir.0.join(name), COVERAGE).expect("write file");
    dir.write(
        "diff-coverage.toml",
        "diff-file = \"a.diff\"\ncoverage-paths = \"no.xml\"",
    );
    let output = Command::new(env!("CARGO_BIN_EXE_diff-coverage"))
        .current_dir(&dir.0)
        .arg(name)
        .output()
        .expect("run diff-coverage");
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}

#[test]
fn e2e_config_json_all_files() {
    let dir = TempDir::new("json_all_files");
    dir.write("diff-coverage.toml", "output = \"json=out.json\"");
    let run = |args: &[&str]| {
        let inputs = ["cov.xml", "--diff-file", "a.diff"];
        let output = dir.run(&[&inputs[..], args].concat());
        assert!(output.status.success(), "{}", stderr(&output));
        assert!(!stderr(&output).contains("Warning"), "{}", stderr(&output));
        std::fs::read_to_string(dir.0.join("out.json")).expect("read report")
    };
    assert!(!run(&[]).contains("\"files\""));
    let with_option = run(&["--json-all-files"]);
    assert!(with_option.contains("\"covered_lines\""), "{with_option}");

    dir.write(
        "diff-coverage.toml",
        "output = \"json=out.json\"\njson-all-files = true",
    );
    assert_eq!(run(&[]), with_option);

    // An option for an output that is not written is a mistake, but a setting is not.
    run(&["--output", "summary"]);
    let output = dir.run(&[
        "cov.xml",
        "--diff-file=a.diff",
        "--output=summary",
        "--json-all-files",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stderr(&output).contains("--json-all-files has no effect without --output json=PATH"));
}

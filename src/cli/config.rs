//! Settings from a TOML file. A setting has the name of its command-line option and
//! takes the same values, so options need no code here.

use std::path::{Path, PathBuf};

use clap::parser::ValueSource;
use clap::{Arg, ArgAction, ArgMatches, Command};
use toml::{Table, Value};

/// Read from the current directory if it exists.
const DEFAULT_CONFIG_FILE: &str = "diff-coverage.toml";
/// These options decide which file is read, so they cannot be in it.
const NOT_SETTINGS: [&str; 2] = ["config_file", "no_config"];

/// The settings file in the current directory, if there is one.
pub fn default_config_file() -> Option<PathBuf> {
    let path = Path::new(DEFAULT_CONFIG_FILE);
    path.is_file().then(|| path.to_path_buf())
}

/// Makes the settings in the file the defaults of `command`. `matches` is what the command
/// line contains: its options win, also over settings that cannot be used with them.
pub fn with_config_file(
    command: Command,
    matches: &ArgMatches,
    path: &Path,
) -> Result<Command, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|err| format!("Failed to read settings file {}: {err}", path.display()))?;
    eprintln!("Using settings from {}.", path.display());
    with_settings(command, matches, &text).map_err(|err| config_error(path, &err))
}

pub fn config_error(path: &Path, message: &str) -> String {
    let message = message.strip_prefix("error: ").unwrap_or(message);
    format!("Invalid settings file {}: {message}", path.display())
}

fn with_settings(
    mut command: Command,
    matches: &ArgMatches,
    text: &str,
) -> Result<Command, String> {
    let table: Table = text
        .parse()
        .map_err(|err: toml::de::Error| err.to_string())?;

    let mut settings: Vec<(Arg, Vec<String>)> = Vec::new();
    for (name, value) in &table {
        let arg = find_setting(&command, name)?;
        let values = values_of(arg, name, value)?;
        // `false` and an empty list are the same as no setting.
        if !values.is_empty() {
            settings.push((arg.clone(), values));
        }
    }

    for (index, (arg, _)) in settings.iter().enumerate() {
        for (other, _) in &settings[..index] {
            if are_in_conflict(&command, arg, other) {
                return Err(format!(
                    "`{}` cannot be used with `{}`",
                    setting_name(other),
                    setting_name(arg)
                ));
            }
        }
    }

    let from_command_line: Vec<Arg> = command
        .get_arguments()
        .filter(|arg| matches.value_source(arg.get_id().as_str()) == Some(ValueSource::CommandLine))
        .cloned()
        .collect();
    for (arg, values) in settings {
        let is_overridden = from_command_line
            .iter()
            .any(|given| given.get_id() == arg.get_id() || are_in_conflict(&command, given, &arg));
        if is_overridden {
            continue;
        }
        command = command.mut_arg(arg.get_id().clone(), |arg| {
            // Without this, clap refuses more than one default for most lists.
            let arg = if is_list(&arg) {
                arg.num_args(1..)
            } else {
                arg
            };
            arg.default_values(values)
        });
    }
    Ok(command)
}

fn find_setting<'a>(command: &'a Command, name: &str) -> Result<&'a Arg, String> {
    let settings = || {
        command
            .get_arguments()
            .filter(|arg| !NOT_SETTINGS.contains(&arg.get_id().as_str()))
    };
    settings()
        .find(|arg| setting_name(arg) == name)
        .ok_or_else(|| {
            let names: Vec<String> = settings().map(setting_name).collect();
            format!(
                "unknown setting `{name}`, the settings are: {}",
                names.join(", ")
            )
        })
}

/// The long name of an option, such as `fail-under`, or `coverage-paths`.
fn setting_name(arg: &Arg) -> String {
    match arg.get_long() {
        Some(long) => long.to_string(),
        None => arg.get_id().as_str().replace('_', "-"),
    }
}

fn is_list(arg: &Arg) -> bool {
    matches!(arg.get_action(), ArgAction::Append)
}

fn are_in_conflict(command: &Command, a: &Arg, b: &Arg) -> bool {
    let names = |arg: &Arg, other: &Arg| {
        command
            .get_arg_conflicts_with(arg)
            .iter()
            .any(|conflict| conflict.get_id() == other.get_id())
    };
    names(a, b) || names(b, a)
}

/// The values as they would be written on the command line, where clap checks them.
fn values_of(arg: &Arg, name: &str, value: &Value) -> Result<Vec<String>, String> {
    if matches!(arg.get_action(), ArgAction::SetTrue) {
        return match value {
            Value::Boolean(true) => Ok(vec!["true".to_string()]),
            Value::Boolean(false) => Ok(Vec::new()),
            _ => Err(format!("`{name}` has to be true or false")),
        };
    }
    match value {
        Value::Array(items) if is_list(arg) => items
            .iter()
            .map(|item| {
                scalar(item)
                    .ok_or_else(|| format!("`{name}` has to be a list of strings or numbers"))
            })
            .collect(),
        _ => match scalar(value) {
            Some(text) => Ok(vec![text]),
            None if is_list(arg) => Err(format!("`{name}` has to be a string or a list")),
            None => Err(format!("`{name}` has to be a single string or number")),
        },
    }
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Integer(number) => Some(number.to_string()),
        Value::Float(number) => Some(number.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use clap::FromArgMatches;

    use super::super::{cli_command, CliOptions, OutputFormat};
    use super::with_settings;

    /// The options from a command line and the text of a settings file.
    fn parse(args: &[&str], text: &str) -> Result<CliOptions, String> {
        let args: Vec<OsString> = ["bin"].iter().chain(args).map(OsString::from).collect();
        let command = || cli_command().arg_required_else_help(false);
        let matches = command()
            .try_get_matches_from(&args)
            .expect("valid command line");
        let matches = with_settings(command(), &matches, text)?
            .try_get_matches_from(args)
            .map_err(|err| err.to_string())?;
        CliOptions::from_arg_matches(&matches).map_err(|err| err.to_string())
    }

    fn coverage_paths(options: &CliOptions) -> Vec<&str> {
        let paths = options.coverage_paths.iter();
        paths.map(|path| path.to_str().expect("UTF-8")).collect()
    }

    fn skipped(options: &CliOptions) -> Vec<&str> {
        let lists = options.skip_coverage_path_lists.iter();
        lists
            .flat_map(|list| &list.0)
            .map(|regex| regex.as_str())
            .collect()
    }

    #[test]
    fn reads_every_kind_of_setting() {
        let text = r#"
            coverage-paths = ["a.xml", "-b.xml"]
            compare-branch = "origin/dev"
            diff-range-notation = ".."
            fail-under = 80
            missing-coverage = "uncovered"
            output = ["cli", "json=out.json"]
            show-uncovered = true
            ignore-staged = false
            skip-coverage-path = ["^a{1,2}/", "^b/,^c/"]
            src-roots = []
        "#;
        let options = parse(&[], text).expect("parse");
        assert_eq!(coverage_paths(&options), ["a.xml", "-b.xml"]);
        assert_eq!(options.git.compare_branch, "origin/dev");
        assert_eq!(options.fail_under, Some(80.0));
        assert_eq!(options.outputs.len(), 2);
        assert_eq!(options.outputs[1].format, OutputFormat::Json);
        assert!(options.show_uncovered);
        assert!(!options.git.ignore_staged);
        assert_eq!(skipped(&options), ["^a{1,2}/", "^b/", "^c/"]);
        assert!(options.src_roots.is_empty());
    }

    #[test]
    fn accepts_other_ways_to_write_values() {
        let options =
            parse(&[], "fail-under = 82.5\ncoverage-paths = \"a.xml,b.xml\"").expect("parse");
        assert_eq!(options.fail_under, Some(82.5));
        assert_eq!(coverage_paths(&options), ["a.xml", "b.xml"]);
        let options = parse(&[], "fail-under = \"70\"").expect("parse");
        assert_eq!(options.fail_under, Some(70.0));
        let options = parse(&[], "\u{feff}# only a comment\r\n").expect("parse");
        assert_eq!(options.fail_under, None);
    }

    #[test]
    fn prefers_the_command_line() {
        let text = r#"
            coverage-paths = ["a.xml", "b.xml"]
            fail-under = 80
            skip-coverage-path = ["^a/", "^b/"]
            output = ["cli", "summary"]
        "#;
        let args = [
            "--fail-under=50",
            "--skip-coverage-path=^c/",
            "--output",
            "json=c.json",
            "--",
            "c.xml",
        ];
        let options = parse(&args, text).expect("parse");
        assert_eq!(coverage_paths(&options), ["c.xml"]);
        assert_eq!(options.fail_under, Some(50.0));
        assert_eq!(skipped(&options), ["^c/"]);
        assert_eq!(options.outputs.len(), 1);
        // Also when it repeats the built-in default.
        let options = parse(
            &["--compare-branch=origin/main"],
            "compare-branch = \"dev\"",
        );
        assert_eq!(options.expect("parse").git.compare_branch, "origin/main");
    }

    #[test]
    fn drops_settings_that_the_command_line_rules_out() {
        let git = "compare-branch = \"dev\"\nignore-staged = true";
        let options = parse(&["--diff-file", "a.diff"], git).expect("parse");
        assert!(options.diff_file.is_some());
        assert!(!options.git.ignore_staged);

        let options = parse(&["--ignore-staged"], "diff-file = \"a.diff\"").expect("parse");
        assert!(options.diff_file.is_none());
        assert!(options.git.ignore_staged);
    }

    #[test]
    fn rejects_wrong_settings() {
        for (text, expected) in [
            ("fail_under = 80", "unknown setting `fail_under`"),
            ("config-file = \"a.toml\"", "unknown setting `config-file`"),
            ("no-config = true", "unknown setting `no-config`"),
            ("help = true", "unknown setting `help`"),
            ("[report]\nfail-under = 80", "unknown setting `report`"),
            ("show-uncovered = \"yes\"", "has to be true or false"),
            ("fail-under = true", "single string or number"),
            ("fail-under = [80]", "single string or number"),
            ("coverage-paths = true", "a string or a list"),
            ("coverage-paths = [\"a\", true]", "a list of strings"),
            ("fail-under = \"many\"", "--fail-under"),
            ("diff-file = \"\"", "--diff-file"),
            ("missing-coverage = \"no\"", "uncovered, ignore"),
            ("output = [\"json\"]", "FORMAT=PATH"),
            ("skip-coverage-path = [\"(\"]", "unclosed group"),
            (
                "diff-file = \"a\"\ncompare-branch = \"b\"",
                "`compare-branch` cannot be used with `diff-file`",
            ),
            ("fail-under = ", "line 1"),
            ("fail-under = 1\nfail-under = 2", "duplicate key"),
        ] {
            let err = parse(&[], text).expect_err(text);
            assert!(err.contains(expected), "{text}: {err}");
        }
    }
}

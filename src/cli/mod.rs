mod config;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::OnceLock;

use clap::parser::ValueSource;
use clap::{ArgMatches, Args, CommandFactory, FromArgMatches, Parser, ValueEnum, ValueHint};
use regex::Regex;

pub use config::default_config_file;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, ValueEnum)]
#[value(rename_all = "kebab_case")]
pub enum OutputFormat {
    Cli,
    Summary,
    Github,
    Gitlab,
    Html,
    Json,
    Markdown,
}

pub const DEFAULT_OUTPUT_FORMAT: OutputFormat = OutputFormat::Cli;

impl OutputFormat {
    pub fn label(self) -> String {
        self.to_possible_value()
            .expect("output format possible value")
            .get_name()
            .to_string()
    }

    pub fn requires_path(self) -> bool {
        match self {
            OutputFormat::Cli | OutputFormat::Summary | OutputFormat::Github => false,
            OutputFormat::Gitlab
            | OutputFormat::Html
            | OutputFormat::Json
            | OutputFormat::Markdown => true,
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        OutputFormat::value_variants()
            .iter()
            .copied()
            .find(|format| format.label().eq_ignore_ascii_case(raw))
    }

    fn labels() -> Vec<String> {
        OutputFormat::value_variants()
            .iter()
            .map(|format| format.label())
            .collect()
    }

    fn labels_without_path() -> Vec<String> {
        OutputFormat::value_variants()
            .iter()
            .copied()
            .filter(|format| !format.requires_path())
            .map(|format| format.label())
            .collect()
    }

    fn labels_requiring_path() -> Vec<String> {
        OutputFormat::value_variants()
            .iter()
            .copied()
            .filter(|format| format.requires_path())
            .map(|format| format.label())
            .collect()
    }
}

/// How GitHub shows the annotations of `--output github`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "kebab_case")]
pub enum AnnotationLevel {
    Notice,
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, ValueEnum)]
#[value(rename_all = "kebab_case")]
pub enum MissingCoverageMode {
    Uncovered,
    Ignore,
}

/// Where the changes of a branch start, written the way `git diff` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DiffRange {
    /// At the commit where the branch left the compare branch.
    #[value(name = "...")]
    ThreeDots,
    /// At the tip of the compare branch.
    #[value(name = "..")]
    TwoDots,
}

/// What to compare when git makes the diff.
#[derive(Debug, Args)]
pub struct GitOptions {
    #[arg(
        long,
        value_name = "BRANCH",
        default_value = "origin/main",
        conflicts_with = "diff_file",
        help = "Branch, tag or commit that git compares the working tree with"
    )]
    pub compare_branch: String,
    #[arg(
        long,
        value_name = "NOTATION",
        default_value = "...",
        conflicts_with = "diff_file",
        help = "Compare with the last commit shared with the branch (...) or with its tip (..)"
    )]
    pub diff_range_notation: DiffRange,
    #[arg(
        long,
        conflicts_with = "diff_file",
        help = "Do not count lines where only whitespace changed"
    )]
    pub ignore_whitespace: bool,
    #[arg(
        long,
        conflicts_with = "diff_file",
        help = "Do not count staged changes"
    )]
    pub ignore_staged: bool,
    #[arg(
        long,
        conflicts_with = "diff_file",
        help = "Do not count unstaged changes"
    )]
    pub ignore_unstaged: bool,
    #[arg(
        long,
        conflicts_with = "diff_file",
        help = "Count all lines of files that git does not track yet"
    )]
    pub include_untracked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputTarget {
    pub format: OutputFormat,
    pub path: Option<PathBuf>,
}

#[derive(Debug, Parser)]
#[command(
    name = "diff-coverage",
    version,
    about = "Scan diffs for coverage changes.",
    arg_required_else_help = true
)]
pub struct CliOptions {
    #[arg(
        long,
        value_name = "PATH",
        help = "TOML file with settings [default: diff-coverage.toml, if it exists]"
    )]
    config_file: Option<PathBuf>,
    #[arg(
        long,
        conflicts_with = "config_file",
        help = "Do not read settings from diff-coverage.toml"
    )]
    no_config: bool,
    #[arg(
        long,
        value_name = "PATH",
        help = "Diff to analyze; without it, git compares the working tree with --compare-branch"
    )]
    pub diff_file: Option<PathBuf>,
    #[command(flatten)]
    pub git: GitOptions,
    #[arg(
        value_name = "COVERAGE",
        help = "Coverage file or directory; can be repeated or comma-separated",
        action = clap::ArgAction::Append,
        value_delimiter = ',',
        value_hint = ValueHint::AnyPath
    )]
    pub coverage_paths: Vec<PathBuf>,
    #[arg(long, value_name = "PERCENT")]
    pub fail_under: Option<f64>,
    #[arg(
        long,
        value_name = "LINES",
        default_value_t = 0,
        help = "Ignore --fail-under if fewer changed lines than this are measured"
    )]
    pub minimum_change: usize,
    #[arg(
        long = "missing-coverage",
        value_name = "MODE",
        default_value = "ignore",
        help = "How to handle files missing from coverage: uncovered or ignore"
    )]
    pub missing_coverage: MissingCoverageMode,
    #[arg(
        long,
        help = "Count a line as uncovered when only some of its branches ran"
    )]
    pub branch_coverage: bool,
    #[arg(
        long = "skip-coverage-path",
        value_name = "REGEX",
        help = "Regex of file paths to exclude from uncovered line calculations; repeatable or comma-separated (commas that are escaped or inside (), [] or {} belong to the regex)",
        action = clap::ArgAction::Append,
        value_parser = parse_regex_list
    )]
    skip_coverage_path_lists: Vec<RegexList>,
    #[arg(skip)]
    pub skip_coverage_paths: Vec<Regex>,
    #[arg(
        long = "src-roots",
        value_name = "DIRECTORY",
        help = "Source directories of the files in JaCoCo reports; repeatable or comma-separated",
        action = clap::ArgAction::Append,
        value_delimiter = ',',
        value_hint = ValueHint::DirPath
    )]
    pub src_roots: Vec<PathBuf>,
    #[arg(
        long = "output",
        id = "output",
        value_name = "FORMAT=PATH",
        help = "Output target(s); can be repeated or comma-separated",
        action = clap::ArgAction::Append,
        value_delimiter = ',',
        value_parser = parse_output_target
    )]
    pub outputs: Vec<OutputTarget>,
    #[arg(
        long,
        help = "Only for --output json=PATH: list all files with their covered lines too"
    )]
    pub json_all_files: bool,
    #[arg(long, help = "Show the code of uncovered lines in the cli output")]
    pub show_uncovered: bool,
    #[arg(
        long,
        help = "Only for --output html=PATH: show the code of covered lines too, in green"
    )]
    pub html_show_covered: bool,
    #[arg(
        long,
        value_name = "LEVEL",
        default_value = "warning",
        help = "How GitHub shows the annotations of --output github"
    )]
    pub annotation_level: AnnotationLevel,
    #[arg(
        short,
        long,
        help = "Show only the report and errors, no other messages"
    )]
    pub quiet: bool,
    #[arg(
        short,
        long,
        conflicts_with = "quiet",
        help = "Also show the settings file, the loaded reports and the files missing from them"
    )]
    pub verbose: bool,
    /// The settings file that was read.
    #[arg(skip)]
    pub settings_file: Option<PathBuf>,
    /// Options on the command line that have no effect, each with the output that it needs.
    #[arg(skip)]
    pub unused_options: Vec<(&'static str, &'static str)>,
}

/// The regexes given to one `--skip-coverage-path` occurrence.
#[derive(Debug, Clone)]
struct RegexList(Vec<Regex>);

fn parse_regex_list(raw: &str) -> Result<RegexList, String> {
    // An empty regex matches every path, so it would skip every file.
    if raw.is_empty() {
        return Err("the regex cannot be empty".to_string());
    }
    split_regex_list(raw)
        .into_iter()
        .filter(|piece| !piece.is_empty())
        .map(Regex::new)
        .collect::<Result<_, _>>()
        .map(RegexList)
        .map_err(|err| err.to_string())
}

/// Splits a comma-separated list of regexes, keeping the commas that are part
/// of a regex: escaped ones and those inside `()`, `[]` or `{}`.
fn split_regex_list(raw: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let (mut parens, mut braces, mut classes) = (0u32, 0u32, 0u32);
    let mut chars = raw.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '\\' => {
                chars.next();
            }
            '[' => {
                classes += 1;
                // A `]` right after `[` or `[^` is a literal, not the end.
                chars.next_if(|&(_, next)| next == '^');
                chars.next_if(|&(_, next)| next == ']');
            }
            ']' => classes = classes.saturating_sub(1),
            _ if classes > 0 => {}
            '(' => parens += 1,
            ')' => parens = parens.saturating_sub(1),
            '{' => braces += 1,
            '}' => braces = braces.saturating_sub(1),
            ',' if parens == 0 && braces == 0 => {
                pieces.push(&raw[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    pieces.push(&raw[start..]);
    pieces
}

fn parse_output_target(raw: &str) -> Result<OutputTarget, String> {
    let (format_raw, path_raw) = match raw.split_once('=') {
        Some((format_raw, path_raw)) => (format_raw, Some(path_raw)),
        None => (raw, None),
    };
    let format = OutputFormat::parse(format_raw).ok_or_else(|| {
        format!(
            "output target format must be one of: {}",
            OutputFormat::labels().join(", ")
        )
    })?;
    match (format.requires_path(), path_raw) {
        (false, None) => Ok(OutputTarget { format, path: None }),
        (false, Some(_)) => Err(format!("{} output does not take a path", format.label())),
        (true, None) => Err(format!(
            "output target must be FORMAT=PATH for formats that require a path: {}",
            OutputFormat::labels_requiring_path().join(", ")
        )),
        (true, Some(path_raw)) if path_raw.is_empty() => {
            Err("output target path cannot be empty".to_string())
        }
        (true, Some(path_raw)) => Ok(OutputTarget {
            format,
            path: Some(PathBuf::from(path_raw)),
        }),
    }
}

fn output_help() -> &'static str {
    static OUTPUT_HELP: OnceLock<String> = OnceLock::new();
    OUTPUT_HELP.get_or_init(|| {
        let formats = OutputFormat::labels().join(", ");
        let no_path_formats = OutputFormat::labels_without_path().join(", ");
        let default_format = DEFAULT_OUTPUT_FORMAT.label();
        format!(
            "Output target(s); can be repeated or comma-separated [default: {default_format}] [possible values: {formats}] [formats that do not take a path: {no_path_formats}]"
        )
    })
    .as_str()
}

fn cli_command() -> clap::Command {
    let output_help = output_help();
    CliOptions::command().mut_arg("output", |arg| arg.help(output_help).long_help(output_help))
}

pub fn parse_args<I>(args: I) -> Result<CliOptions, String>
where
    I: IntoIterator<Item = OsString>,
{
    let args: Vec<OsString> = args.into_iter().collect();
    // Without any argument, everything can still come from the settings file.
    let command = || cli_command().arg_required_else_help(args.len() > 1);
    let mut matches = match command().try_get_matches_from(&args) {
        Ok(matches) => matches,
        Err(err) => {
            if matches!(
                err.kind(),
                clap::error::ErrorKind::DisplayHelp
                    | clap::error::ErrorKind::DisplayVersion
                    | clap::error::ErrorKind::MissingRequiredArgument
            ) {
                print!("{err}");
                std::process::exit(0);
            }
            return Err(err.to_string());
        }
    };

    let settings_file = config_file(&matches);
    if let Some(path) = &settings_file {
        // The command line alone is valid, so an error now is in the file.
        matches = config::with_config_file(command(), &matches, path)?
            .try_get_matches_from(&args)
            .map_err(|err| config::config_error(path, &err.to_string()))?;
    }

    let mut options = CliOptions::from_arg_matches(&matches).map_err(|err| err.to_string())?;
    options.skip_coverage_paths = std::mem::take(&mut options.skip_coverage_path_lists)
        .into_iter()
        .flat_map(|list| list.0)
        .collect();
    options.settings_file = settings_file;
    options.unused_options = unused_options(&matches, &options.outputs);
    Ok(options)
}

/// Only looks at the command line, because a settings file can be shared by runs with
/// different outputs.
fn unused_options(
    matches: &ArgMatches,
    outputs: &[OutputTarget],
) -> Vec<(&'static str, &'static str)> {
    let mut unused = Vec::new();
    for (id, option, format, output) in [
        (
            "json_all_files",
            "--json-all-files",
            OutputFormat::Json,
            "--output json=PATH",
        ),
        (
            "html_show_covered",
            "--html-show-covered",
            OutputFormat::Html,
            "--output html=PATH",
        ),
    ] {
        let is_given = matches.value_source(id) == Some(ValueSource::CommandLine);
        if is_given && !outputs.iter().any(|target| target.format == format) {
            unused.push((option, output));
        }
    }
    unused
}

fn config_file(matches: &ArgMatches) -> Option<PathBuf> {
    if matches.get_flag("no_config") {
        return None;
    }
    let given = matches.get_one::<PathBuf>("config_file").cloned();
    given.or_else(default_config_file)
}

pub fn print_help() {
    let mut cmd = cli_command();
    cmd.print_help().expect("print help");
    println!();
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{parse_args, DiffRange, MissingCoverageMode, OutputFormat};

    #[test]
    fn parses_quiet_and_verbose() {
        let parse = |arg: &str| super::parse_args(["bin", "a.xml", arg].map(OsString::from));
        for (arg, expected) in [
            ("b.xml", (false, false)),
            ("-q", (true, false)),
            ("--quiet", (true, false)),
            ("-v", (false, true)),
            ("--verbose", (false, true)),
        ] {
            let options = parse(arg).expect("parse");
            assert_eq!((options.quiet, options.verbose), expected, "{arg}");
        }
        assert!(parse("-qv").expect_err("both").contains("cannot be used"));
    }

    #[test]
    fn parses_diff_file_flag() {
        let options = parse_args([
            OsString::from("bin"),
            OsString::from("--diff-file"),
            OsString::from("diff.txt"),
        ])
        .expect("parse");
        assert_eq!(options.diff_file.unwrap().to_string_lossy(), "diff.txt");
    }

    #[test]
    fn parses_diff_file_equals() {
        let options = parse_args([
            OsString::from("bin"),
            OsString::from("--diff-file=diff.txt"),
        ])
        .expect("parse");
        assert_eq!(options.diff_file.unwrap().to_string_lossy(), "diff.txt");
    }

    #[test]
    fn parses_git_options() {
        let parse = |args: &[&str]| {
            let args = ["bin", "cov.xml"].iter().chain(args);
            parse_args(args.map(OsString::from))
        };

        let git = parse(&[]).expect("parse").git;
        assert_eq!(git.compare_branch, "origin/main");
        assert_eq!(git.diff_range_notation, DiffRange::ThreeDots);
        assert!(!git.ignore_staged && !git.ignore_unstaged);
        assert!(!git.ignore_whitespace && !git.include_untracked);

        let git = parse(&["--compare-branch", "dev", "--diff-range-notation", ".."])
            .expect("parse")
            .git;
        assert_eq!(git.compare_branch, "dev");
        assert_eq!(git.diff_range_notation, DiffRange::TwoDots);
        assert!(parse(&["--diff-range-notation", "...."]).is_err());
    }

    #[test]
    fn parses_branch_coverage() {
        let parse = |args: &[&str]| super::parse_args(args.iter().map(OsString::from));
        assert!(!parse(&["bin", "cov.xml"]).expect("parse").branch_coverage);
        let options = parse(&["bin", "cov.xml", "--branch-coverage"]).expect("parse");
        assert!(options.branch_coverage);
    }

    #[test]
    fn rejects_git_options_with_a_diff_file() {
        for option in [
            "--compare-branch=dev",
            "--diff-range-notation=..",
            "--ignore-whitespace",
            "--ignore-staged",
            "--ignore-unstaged",
            "--include-untracked",
        ] {
            let args = ["bin", "cov.xml", "--diff-file", "a.diff", option];
            let err = parse_args(args.map(OsString::from)).expect_err(option);
            assert!(err.contains("cannot be used with"), "{err}");
        }
    }

    #[test]
    fn parses_coverage_paths_single() {
        let options =
            parse_args([OsString::from("bin"), OsString::from("cov.xml")]).expect("parse");
        assert_eq!(options.coverage_paths.len(), 1);
        assert_eq!(options.coverage_paths[0].to_string_lossy(), "cov.xml");
    }

    #[test]
    fn parses_coverage_paths_multiple() {
        let options = parse_args([
            OsString::from("bin"),
            OsString::from("a.xml"),
            OsString::from("b"),
        ])
        .expect("parse");
        assert_eq!(options.coverage_paths.len(), 2);
        assert_eq!(options.coverage_paths[0].to_string_lossy(), "a.xml");
        assert_eq!(options.coverage_paths[1].to_string_lossy(), "b");
    }

    #[test]
    fn parses_coverage_paths_comma_separated() {
        let options =
            parse_args([OsString::from("bin"), OsString::from("a.xml,b.xml")]).expect("parse");
        assert_eq!(options.coverage_paths.len(), 2);
        assert_eq!(options.coverage_paths[0].to_string_lossy(), "a.xml");
        assert_eq!(options.coverage_paths[1].to_string_lossy(), "b.xml");
    }

    #[test]
    fn parses_fail_under_flag() {
        let options = parse_args([
            OsString::from("bin"),
            OsString::from("--fail-under"),
            OsString::from("82.5"),
        ])
        .expect("parse");
        assert_eq!(options.fail_under, Some(82.5));
    }

    #[test]
    fn parses_output_target() {
        let options = parse_args([
            OsString::from("bin"),
            OsString::from("--output"),
            OsString::from("gitlab=code-quality.json"),
        ])
        .expect("parse");
        assert_eq!(options.outputs.len(), 1);
        assert_eq!(options.outputs[0].format, OutputFormat::Gitlab);
        assert_eq!(
            options.outputs[0].path.as_ref().unwrap().to_string_lossy(),
            "code-quality.json"
        );
    }

    #[test]
    fn parses_output_target_cli_without_path() {
        let options = parse_args([
            OsString::from("bin"),
            OsString::from("--output"),
            OsString::from("cli"),
        ])
        .expect("parse");
        assert_eq!(options.outputs.len(), 1);
        assert_eq!(options.outputs[0].format, OutputFormat::Cli);
        assert!(options.outputs[0].path.is_none());
    }

    #[test]
    fn parses_output_target_summary_without_path() {
        let options = parse_args([
            OsString::from("bin"),
            OsString::from("--output"),
            OsString::from("summary"),
        ])
        .expect("parse");
        assert_eq!(options.outputs.len(), 1);
        assert_eq!(options.outputs[0].format, OutputFormat::Summary);
        assert!(options.outputs[0].path.is_none());
    }

    #[test]
    fn parses_output_target_json() {
        let options = parse_args([
            OsString::from("bin"),
            OsString::from("--output"),
            OsString::from("json=report.json"),
        ])
        .expect("parse");
        assert_eq!(options.outputs.len(), 1);
        assert_eq!(options.outputs[0].format, OutputFormat::Json);
        assert_eq!(
            options.outputs[0].path.as_ref().unwrap().to_string_lossy(),
            "report.json"
        );
    }

    #[test]
    fn parses_github_output_and_annotation_level() {
        let parse = |args: &[&str]| parse_args(["bin"].iter().chain(args).map(OsString::from));

        let options = parse(&["--output", "github"]).expect("parse");
        assert_eq!(options.outputs[0].format, OutputFormat::Github);
        assert_eq!(options.annotation_level, super::AnnotationLevel::Warning);
        let options = parse(&["--annotation-level", "error"]).expect("parse");
        assert_eq!(options.annotation_level, super::AnnotationLevel::Error);
        assert!(parse(&["--output", "github=error"]).is_err());
        assert!(parse(&["--annotation-level", "debug"]).is_err());
    }

    #[test]
    fn parses_missing_coverage_mode() {
        let options = parse_args([
            OsString::from("bin"),
            OsString::from("--diff-file"),
            OsString::from("diff.txt"),
            OsString::from("--missing-coverage"),
            OsString::from("ignore"),
        ])
        .expect("parse");
        assert_eq!(options.missing_coverage, MissingCoverageMode::Ignore);
    }

    #[test]
    fn parses_skip_coverage_paths() {
        let options = parse_args([
            OsString::from("bin"),
            OsString::from("--skip-coverage-path"),
            OsString::from("^pkg/mongodb"),
            OsString::from("--skip-coverage-path"),
            OsString::from("vendor/.*"),
        ])
        .expect("parse");
        assert_eq!(options.skip_coverage_paths.len(), 2);
        assert_eq!(options.skip_coverage_paths[0].as_str(), "^pkg/mongodb");
        assert_eq!(options.skip_coverage_paths[1].as_str(), "vendor/.*");
    }

    #[test]
    fn parses_skip_coverage_paths_comma_separated() {
        let options = parse_args([
            OsString::from("bin"),
            OsString::from("--skip-coverage-path"),
            OsString::from("^pkg/mongodb,vendor/.*"),
        ])
        .expect("parse");
        assert_eq!(options.skip_coverage_paths.len(), 2);
        assert_eq!(options.skip_coverage_paths[0].as_str(), "^pkg/mongodb");
        assert_eq!(options.skip_coverage_paths[1].as_str(), "vendor/.*");
    }

    fn skip_patterns(raw: &str) -> Vec<String> {
        parse_args([
            OsString::from("bin"),
            OsString::from("--skip-coverage-path"),
            OsString::from(raw),
        ])
        .expect("parse")
        .skip_coverage_paths
        .iter()
        .map(|regex| regex.as_str().to_string())
        .collect()
    }

    #[test]
    fn keeps_commas_that_belong_to_the_regex() {
        for raw in [
            "a{1,3}",
            "a{2,}",
            "(a,b|c)",
            "((a),b)",
            "[a,b]",
            "[],]",
            "[^],]",
            "[[:alpha:],]",
            "[(,]",
            r"a\,b",
            r"[\],]",
            r"\x{2c}",
        ] {
            assert_eq!(skip_patterns(raw), [raw], "{raw}");
        }
    }

    #[test]
    fn splits_commas_between_regexes() {
        assert_eq!(skip_patterns("a{1,3},b"), ["a{1,3}", "b"]);
        assert_eq!(skip_patterns("[(],b"), ["[(]", "b"]);
        assert_eq!(skip_patterns("[{],b"), ["[{]", "b"]);
        assert_eq!(skip_patterns(r"\(,b"), [r"\(", "b"]);
        assert_eq!(skip_patterns(r"\[,b"), [r"\[", "b"]);
        assert_eq!(skip_patterns(r"a\\,b"), [r"a\\", "b"]);
        assert_eq!(skip_patterns("a},b]"), ["a}", "b]"]);
        assert_eq!(skip_patterns("ą{1,2},ż"), ["ą{1,2}", "ż"]);
    }

    #[test]
    fn parses_minimum_change() {
        let parse = |args: &[&str]| super::parse_args(args.iter().map(OsString::from));
        assert_eq!(parse(&["bin", "cov.xml"]).expect("parse").minimum_change, 0);
        let options = parse(&["bin", "cov.xml", "--minimum-change", "10"]).expect("parse");
        assert_eq!(options.minimum_change, 10);
        for value in ["-1", "1.5", "many", ""] {
            let option = format!("--minimum-change={value}");
            assert!(parse(&["bin", "cov.xml", &option]).is_err(), "{value}");
        }
    }

    #[test]
    fn ignores_empty_skip_list_items() {
        assert_eq!(skip_patterns("a,"), ["a"]);
        assert_eq!(skip_patterns(",a,,b"), ["a", "b"]);
        assert!(skip_patterns(",").is_empty());
    }

    #[test]
    fn parses_html_show_covered() {
        let parse = |args: &[&str]| super::parse_args(args.iter().map(OsString::from));
        assert!(!parse(&["bin", "cov.xml"]).expect("parse").html_show_covered);
        let options = parse(&["bin", "cov.xml", "--html-show-covered"]).expect("parse");
        assert!(options.html_show_covered);
        assert_eq!(
            options.unused_options,
            [("--html-show-covered", "--output html=PATH")]
        );
        let args = ["bin", "cov.xml", "--html-show-covered", "--output=html=a"];
        assert!(parse(&args).expect("parse").unused_options.is_empty());
    }

    #[test]
    fn rejects_invalid_skip_regex_in_list() {
        let err = parse_args([
            OsString::from("bin"),
            OsString::from("--skip-coverage-path"),
            OsString::from("ok,(unclosed"),
        ])
        .expect_err("invalid regex");
        assert!(err.contains("(unclosed"), "{err}");
    }
}

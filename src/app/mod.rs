mod error;
mod files;
mod output;
mod reporting;
mod validation;

use std::io::Write;

use crate::coverage::Parsers;
use crate::diff::types::ChangedFile;
use crate::util::io::PieceWriter;
use crate::util::messages::{self, Level};
use crate::{cli, coverage};
use error::AppError;
use files::{
    collect_coverage_files, load_changed_files, load_changes_and_reports, load_diff_and_reports,
};
use output::build_output_plan;
use reporting::write_reports;
use validation::{validate_fail_under, validate_output_requirements};

pub fn run(options: cli::CliOptions) -> Result<(), AppError> {
    messages::set_level(match (options.quiet, options.verbose) {
        (true, _) => Level::Quiet,
        (_, true) => Level::Verbose,
        _ => Level::Normal,
    });
    if let Some(path) = &options.settings_file {
        messages::detail(format_args!("Using settings from {}.", path.display()));
    }
    for (option, output) in &options.unused_options {
        messages::warning(format_args!("{option} has no effect without {output}"));
    }

    let diff_file = options.diff_file;
    let coverage_paths = options.coverage_paths;
    let fail_under = options.fail_under;
    let output_targets = options.outputs;
    let missing_coverage = options.missing_coverage;
    let skip_coverage_paths = options.skip_coverage_paths;

    let coverage_files = collect_coverage_files(coverage_paths).map_err(AppError::usage)?;

    validate_fail_under(fail_under, &coverage_files)?;

    let output_plan = build_output_plan(output_targets)?;
    validate_output_requirements(&output_plan, &coverage_files)?;

    match (diff_file, coverage_files.is_empty()) {
        (diff_file, false) => {
            let parsers = Parsers::new(&options.src_roots, options.branch_coverage);
            let (changed, coverage) = match diff_file {
                Some(diff_file) => load_diff_and_reports(&diff_file, &coverage_files, &parsers),
                None => load_changes_and_reports(&options.git, &coverage_files, &parsers),
            }
            .map_err(AppError::usage)?;

            let treat_missing_as_uncovered =
                matches!(missing_coverage, cli::MissingCoverageMode::Uncovered);
            let outputs = output_plan.order();
            let list_covered_lines = (options.json_all_files
                && outputs.contains(&cli::OutputFormat::Json))
                || (options.html_show_covered && outputs.contains(&cli::OutputFormat::Html));
            let report = coverage::analyze_changed_coverage(
                &changed,
                &coverage,
                treat_missing_as_uncovered,
                &skip_coverage_paths,
                list_covered_lines,
            )
            .map_err(|err| AppError::usage(err.to_string()))?;
            write_reports(
                &report,
                &output_plan,
                options.annotation_level,
                options.json_all_files,
                options.show_uncovered,
                options.html_show_covered,
            )?;

            if let Some(threshold) = fail_under {
                let percent = report.coverage_percent();
                if percent + 1e-9 < threshold {
                    let error = AppError::fail_under(percent, threshold);
                    if report.total_changed >= options.minimum_change {
                        return Err(error);
                    }
                    messages::notice(format_args!(
                        "{}, but this passes: measured changed lines are {}, fewer than --minimum-change {}.",
                        error.message, report.total_changed, options.minimum_change
                    ));
                }
            }
        }
        (Some(diff_file), true) => {
            let changed = load_changed_files(&diff_file).map_err(AppError::usage)?;

            // Fails the way `println!` does, which would write every line on its own.
            print_changed_files(&changed)
                .unwrap_or_else(|err| panic!("failed printing to stdout: {err}"));
        }
        (None, true) => {
            cli::print_help();
        }
    }

    Ok(())
}

fn print_changed_files(files: &[ChangedFile]) -> std::io::Result<()> {
    let mut out = PieceWriter::new(std::io::stdout().lock());
    for file in files {
        writeln!(out, "{}: {:?}", file.path, file.changed_lines)?;
    }
    out.flush()
}

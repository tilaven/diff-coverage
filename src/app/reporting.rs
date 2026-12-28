use std::io::IsTerminal;
use std::path::Path;

use crate::report::ReportGenerator;
use crate::util::messages;
use crate::{cli, report};

use super::error::AppError;
use super::output::OutputPlan;

pub(crate) fn write_reports(
    report: &report::CoverageReport,
    output_plan: &OutputPlan,
    annotation_level: cli::AnnotationLevel,
    json_all_files: bool,
    show_uncovered: bool,
    show_covered: bool,
) -> Result<(), AppError> {
    let sources = report::SourceDirs::find();
    for format in output_plan.order() {
        match format {
            cli::OutputFormat::Cli => {
                let mut stdout = std::io::stdout();
                let use_color = stdout.is_terminal();
                let generator = report::CliReportGenerator {
                    use_color,
                    sources: show_uncovered.then_some(&sources),
                };
                if let Err(err) = generator.write_report(report, &mut stdout) {
                    return Err(AppError::usage(format!(
                        "Failed to write CLI report: {err}"
                    )));
                }
                messages::notice("Success: CLI report generated.");
            }
            cli::OutputFormat::Summary => {
                let mut stdout = std::io::stdout();
                let use_color = stdout.is_terminal();
                let generator = report::SummaryReportGenerator { use_color };
                if let Err(err) = generator.write_report(report, &mut stdout) {
                    return Err(AppError::usage(format!(
                        "Failed to write summary report: {err}"
                    )));
                }
                messages::notice("Success: summary report generated.");
            }
            cli::OutputFormat::Github => {
                let generator = report::GithubReportGenerator {
                    level: annotation_level,
                };
                generator
                    .write_report(report, &mut std::io::stdout())
                    .map_err(|err| {
                        AppError::usage(format!("Failed to write GitHub annotations: {err}"))
                    })?;
                messages::notice("Success: GitHub annotations generated.");
            }
            cli::OutputFormat::Gitlab => {
                let path = output_plan
                    .path_for(format)
                    .expect("gitlab output path present");
                let generator = report::GitlabReportGenerator;
                write_report_to_path(&generator, report, path, "GitLab code quality")
                    .map_err(AppError::usage)?;
                messages::notice(format_args!(
                    "Success: GitLab report written to {}.",
                    path.display()
                ));
            }
            cli::OutputFormat::Html => {
                let path = output_plan
                    .path_for(format)
                    .expect("html output path present");
                let generator = report::HtmlReportGenerator {
                    sources: &sources,
                    show_covered,
                };
                write_report_to_path(&generator, report, path, "HTML").map_err(AppError::usage)?;
                messages::notice(format_args!(
                    "Success: HTML report written to {}.",
                    path.display()
                ));
            }
            cli::OutputFormat::Json => {
                let path = output_plan
                    .path_for(format)
                    .expect("json output path present");
                let generator = report::JsonReportGenerator {
                    all_files: json_all_files,
                };
                write_report_to_path(&generator, report, path, "JSON").map_err(AppError::usage)?;
                messages::notice(format_args!(
                    "Success: JSON report written to {}.",
                    path.display()
                ));
            }
            cli::OutputFormat::Markdown => {
                let path = output_plan
                    .path_for(format)
                    .expect("markdown output path present");
                let generator = report::MarkdownReportGenerator { sources: &sources };
                write_report_to_path(&generator, report, path, "Markdown")
                    .map_err(AppError::usage)?;
                messages::notice(format_args!(
                    "Success: Markdown report written to {}.",
                    path.display()
                ));
            }
        }
    }

    Ok(())
}

fn write_report_to_path<G: ReportGenerator>(
    generator: &G,
    report: &report::CoverageReport,
    path: &Path,
    label: &str,
) -> Result<(), String> {
    let mut file = std::fs::File::create(path)
        .map_err(|err| format!("Failed to write {label} report {}: {err}", path.display()))?;
    generator
        .write_report(report, &mut file)
        .map_err(|err| format!("Failed to write {label} report {}: {err}", path.display()))
}

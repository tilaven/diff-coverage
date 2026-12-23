use std::collections::HashSet;
use std::io::{ErrorKind, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use owo_colors::OwoColorize;

use crate::coverage::CoverageParser;
use crate::{coverage, diff};

pub(crate) fn load_changed_files(path: &Path) -> Result<Vec<diff::types::ChangedFile>, String> {
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    let reader = std::io::BufReader::new(file);
    diff::git::parse_unified_diff(reader).map_err(|err| err.to_string())
}

pub(crate) fn load_coverage_files(
    paths: &[PathBuf],
) -> Result<coverage::store::CoverageStore, String> {
    let mut store = coverage::store::CoverageStore::default();
    // Symlinks and overlapping arguments can lead to the same file again.
    let mut read_files = HashSet::new();
    for path in paths {
        // Some readable paths, such as /dev/stdin, cannot be canonicalized.
        let identity = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        if read_files.insert(identity) {
            load_coverage_file(path, &mut store)?;
        }
    }
    store.prepare_lookup();
    Ok(store)
}

fn load_coverage_file(
    path: &Path,
    store: &mut coverage::store::CoverageStore,
) -> Result<(), String> {
    let cobertura = coverage::cobertura::CoberturaParser;
    if try_parse_coverage(&cobertura, path, store)? {
        return Ok(());
    }

    let clover = coverage::clover::CloverParser;
    if try_parse_coverage(&clover, path, store)? {
        return Ok(());
    }

    Err(format!(
        "No supported coverage parser matched the file {}",
        path.display()
    ))
}

fn try_parse_coverage<P: CoverageParser>(
    parser: &P,
    path: &Path,
    store: &mut coverage::store::CoverageStore,
) -> Result<bool, String> {
    let mut file = std::fs::File::open(path)
        .map_err(|err| format!("Failed to read coverage file {}: {err}", path.display()))?;
    let can_parse = parser
        .can_parse(&mut file)
        .map_err(|err| format!("Failed to read coverage file {}: {err}", path.display()))?;
    if !can_parse {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|err| format!("Failed to seek coverage file {}: {err}", path.display()))?;
    parser
        .parse(file, store)
        .map_err(|err| format!("Invalid coverage file {}: {err}", path.display()))?;
    Ok(true)
}

pub(crate) fn collect_coverage_files(coverage_paths: Vec<PathBuf>) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for path in coverage_paths {
        let metadata = std::fs::metadata(&path)
            .map_err(|err| format!("Failed to read coverage path {}: {err}", path.display()))?;
        if metadata.is_file() {
            files.push(path);
        } else if metadata.is_dir() {
            let mut dir_files = list_files_recursive(&path, &mut HashSet::new())?;
            let found = dir_files.len();
            dir_files.retain(|file| !is_ignored(file));
            if dir_files.is_empty() && found > 0 {
                return Err(format!(
                    "No supported coverage report found in directory {}",
                    path.display()
                ));
            }
            files.append(&mut dir_files);
        } else {
            return Err(format!(
                "Coverage path {} is not a file or directory",
                path.display()
            ));
        }
    }
    Ok(files)
}

/// Whether a file found in a coverage directory is one that tools and operating
/// systems leave behind: a hidden file without a report extension, `Thumbs.db`
/// or `desktop.ini`. Every other file has to be a report.
fn is_ignored(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if name.eq_ignore_ascii_case("Thumbs.db") || name.eq_ignore_ascii_case("desktop.ini") {
        return true;
    }
    let has_report_extension = path.extension().is_some_and(|extension| {
        ["xml", "clover", "cobertura"]
            .iter()
            .any(|report| extension.eq_ignore_ascii_case(report))
    });
    name.starts_with('.') && !has_report_extension
}

/// Lists the files below `path`, following symlinks. Every directory in
/// `visited` is skipped, which also breaks symlink cycles.
fn list_files_recursive(
    path: &Path,
    visited: &mut HashSet<PathBuf>,
) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let canonical = std::fs::canonicalize(path).map_err(|err| {
        format!(
            "Failed to read coverage directory {}: {err}",
            path.display()
        )
    })?;
    if !visited.insert(canonical) {
        return Ok(files);
    }
    let entries = std::fs::read_dir(path).map_err(|err| {
        format!(
            "Failed to read coverage directory {}: {err}",
            path.display()
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            format!(
                "Failed to read coverage directory {}: {err}",
                path.display()
            )
        })?;
        let entry_path = entry.path();
        let mut file_type = entry.file_type().map_err(|err| {
            format!(
                "Failed to read coverage directory {}: {err}",
                path.display()
            )
        })?;
        if file_type.is_symlink() {
            match std::fs::metadata(&entry_path) {
                Ok(metadata) => file_type = metadata.file_type(),
                // Such a link cannot lead to a report.
                Err(err) if err.kind() == ErrorKind::NotFound || links_to_itself(&entry_path) => {
                    if !is_ignored(&entry_path) {
                        eprintln!(
                            "{} skipping {}: cannot follow symlink: {err}",
                            "Warning:".yellow().bold(),
                            entry_path.display()
                        );
                    }
                    continue;
                }
                Err(err) => {
                    return Err(format!(
                        "Failed to follow coverage symlink {}: {err}",
                        entry_path.display()
                    ));
                }
            }
        }
        if file_type.is_dir() {
            files.extend(list_files_recursive(&entry_path, visited)?);
        } else if file_type.is_file() {
            files.push(entry_path);
        }
    }
    Ok(files)
}

/// Whether the symlink at `path` names itself as its target.
fn links_to_itself(path: &Path) -> bool {
    std::fs::read_link(path)
        .is_ok_and(|target| path.parent().is_some_and(|dir| dir.join(target) == path))
}

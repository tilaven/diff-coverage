use std::collections::HashSet;
use std::io::{ErrorKind, Seek, SeekFrom};
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use crate::cli::GitOptions;
use crate::coverage::store::CoverageStore;
use crate::coverage::{CoverageParser, Parsers};
use crate::diff;
use crate::diff::repository::Comparison;
use crate::diff::types::ChangedFile;
use crate::util::io::BUFFER_SIZE;
use crate::util::messages;

/// Reads the diff and the reports, at the same time if the diff is large.
pub(crate) fn load_diff_and_reports(
    diff_file: &Path,
    coverage_files: &[PathBuf],
    parsers: &Parsers,
) -> Result<(Vec<ChangedFile>, CoverageStore), String> {
    if !is_worth_a_thread(diff_file) {
        let changed = load_changed_files(diff_file)?;
        return Ok((changed, load_coverage_files(coverage_files, parsers)?));
    }
    load_together(
        || load_changed_files(diff_file),
        || load_coverage_files(coverage_files, parsers),
    )
}

/// Lets git make the diff, and reads the reports while it does.
pub(crate) fn load_changes_and_reports(
    options: &GitOptions,
    coverage_files: &[PathBuf],
    parsers: &Parsers,
) -> Result<(Vec<ChangedFile>, CoverageStore), String> {
    let in_changes = |err| format!("Failed to get changes: {err}");
    // Finds a wrong branch or a missing repository before any report is read.
    let comparison = Comparison::find(options).map_err(in_changes)?;
    let load_changes = || comparison.changed_files().map_err(in_changes);
    let load_reports = || load_coverage_files(coverage_files, parsers);
    if messages::is_verbose() {
        // The warnings of git come before the messages about reports, not between them.
        return Ok((load_changes()?, load_reports()?));
    }
    load_together(load_changes, load_reports)
}

/// Loads the changes on another thread, if one can be started, and the reports on this one.
/// An error in the changes comes first, as if the reports were read after them.
fn load_together(
    load_changes: impl Fn() -> Result<Vec<ChangedFile>, String> + Sync,
    load_reports: impl Fn() -> Result<CoverageStore, String>,
) -> Result<(Vec<ChangedFile>, CoverageStore), String> {
    std::thread::scope(|scope| {
        let Ok(changes) = std::thread::Builder::new().spawn_scoped(scope, &load_changes) else {
            return Ok((load_changes()?, load_reports()?));
        };
        let coverage = load_reports();
        let changed = changes
            .join()
            .unwrap_or_else(|panic| resume_unwind(panic))?;
        Ok((changed, coverage?))
    })
}

/// Whether the diff is a large file. A pipe is not: what writes it may write a report next.
fn is_worth_a_thread(diff_file: &Path) -> bool {
    std::fs::metadata(diff_file)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() >= MIN_BYTES_PER_THREAD)
        && std::thread::available_parallelism().is_ok_and(|cpus| cpus.get() > 1)
}

pub(crate) fn load_changed_files(path: &Path) -> Result<Vec<ChangedFile>, String> {
    let read = || {
        let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
        let reader = std::io::BufReader::with_capacity(BUFFER_SIZE, file);
        diff::git::parse_unified_diff(reader).map_err(|err| err.to_string())
    };
    read().map_err(|err| format!("Failed to parse diff file {}: {err}", path.display()))
}

/// Each thread has to have this many bytes to read, or starting it takes longer
/// than it saves.
const MIN_BYTES_PER_THREAD: u64 = 1024 * 1024;
/// Every thread collects a store of its own, so more of them need more memory.
const MAX_THREADS: usize = 4;

pub(crate) fn load_coverage_files(
    paths: &[PathBuf],
    parsers: &Parsers,
) -> Result<CoverageStore, String> {
    // Symlinks and overlapping arguments can lead to the same file again.
    let mut identities = HashSet::new();
    let files: Vec<&Path> = paths
        .iter()
        .map(PathBuf::as_path)
        // Some readable paths, such as /dev/stdin, cannot be canonicalized.
        .filter(|path| {
            identities.insert(std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
        })
        .collect();
    read_with_threads(&files, thread_count(&files), parsers)
}

fn thread_count(files: &[&Path]) -> usize {
    if files.len() < 2 {
        return 1;
    }
    let bytes: u64 = files
        .iter()
        .filter_map(|file| std::fs::metadata(file).ok())
        .map(|metadata| metadata.len())
        .sum();
    let useful = usize::try_from(bytes / MIN_BYTES_PER_THREAD)
        .unwrap_or(MAX_THREADS)
        .min(MAX_THREADS)
        .min(files.len());
    if useful < 2 {
        return 1;
    }
    std::thread::available_parallelism().map_or(1, |cpus| useful.min(cpus.get()))
}

/// Reads the files on the current thread and `threads - 1` others.
fn read_with_threads(
    files: &[&Path],
    threads: usize,
    parsers: &Parsers,
) -> Result<CoverageStore, String> {
    let next = AtomicUsize::new(0);
    // The format of every file that was read, for the messages of --verbose.
    let formats: Vec<OnceLock<&str>> = files.iter().map(|_| OnceLock::new()).collect();
    // Reads files until none is left. An error comes with the index of its file.
    let read_files = || {
        let mut store = CoverageStore::default();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(file) = files.get(index) else {
                return Ok(store);
            };
            match load_coverage_file(file, parsers, &mut store) {
                Ok(format) => formats[index].set(format).expect("read once"),
                Err(message) => {
                    // No thread has to start another file.
                    next.store(files.len(), Ordering::Relaxed);
                    return Err((index, message));
                }
            }
        }
    };

    let results = std::thread::scope(|scope| {
        // If a thread cannot be started, the others read its share.
        let helpers: Vec<_> = (1..threads)
            .map_while(|_| {
                std::thread::Builder::new()
                    .spawn_scoped(scope, read_files)
                    .ok()
            })
            .collect();
        let mut results = vec![read_files()];
        for helper in helpers {
            results.push(helper.join().unwrap_or_else(|panic| resume_unwind(panic)));
        }
        results
    });

    // Up to the first broken file, if there is one.
    for (file, format) in files.iter().zip(&formats) {
        let Some(format) = format.get() else { break };
        messages::detail(format_args!(
            "Loaded coverage report {} ({format}).",
            file.display()
        ));
    }

    let mut merged = CoverageStore::default();
    let mut first_error: Option<(usize, String)> = None;
    for result in results {
        match result {
            Ok(store) if merged.files.is_empty() => merged = store,
            Ok(store) => merged.merge(store),
            // Files are started in order, so all those before a broken one were read
            // too, and the first broken one is always among the errors.
            Err(error) => {
                if first_error.as_ref().is_none_or(|first| error.0 < first.0) {
                    first_error = Some(error);
                }
            }
        }
    }
    match first_error {
        Some((_, message)) => Err(message),
        None => Ok(merged),
    }
}

/// Returns the name of the format.
fn load_coverage_file(
    path: &Path,
    parsers: &Parsers,
    store: &mut CoverageStore,
) -> Result<&'static str, String> {
    if try_parse_coverage(&parsers.cobertura, path, store)? {
        return Ok("Cobertura");
    }

    if try_parse_coverage(&parsers.jacoco, path, store)? {
        return Ok("JaCoCo");
    }

    if try_parse_coverage(&parsers.clover, path, store)? {
        return Ok("Clover");
    }

    if try_parse_coverage(&parsers.lcov, path, store)? {
        return Ok("LCOV");
    }

    Err(format!(
        "No supported coverage parser matched the file {}",
        path.display()
    ))
}

fn try_parse_coverage<P: CoverageParser>(
    parser: &P,
    path: &Path,
    store: &mut CoverageStore,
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
            dir_files.retain(|file| !is_ignored(file));
            if dir_files.is_empty() {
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
                        messages::warning(format_args!(
                            "skipping {}: cannot follow symlink: {err}",
                            entry_path.display()
                        ));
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

#[cfg(test)]
mod tests {
    use super::{
        load_coverage_files, load_diff_and_reports, read_with_threads, thread_count,
        MIN_BYTES_PER_THREAD,
    };
    use crate::coverage::Parsers;
    use std::path::{Path, PathBuf};

    /// A scratch directory, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("diff_coverage_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }

        fn write(&self, name: &str, content: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, content).expect("write file");
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `line` of `shared.rs` is covered, `line + 1` is not. `own.rs` has its own entry.
    fn report(line: usize) -> String {
        format!(
            r#"<coverage><packages><package><classes>
            <class filename="shared.rs"><lines>
            <line number="{line}" hits="1"/><line number="{}" hits="0"/></lines></class>
            <class filename="own_{line}.rs"><lines><line number="1" hits="1"/></lines></class>
            </classes></package></packages></coverage>"#,
            line + 1
        )
    }

    fn as_paths(files: &[PathBuf]) -> Vec<&Path> {
        files.iter().map(PathBuf::as_path).collect()
    }

    #[test]
    fn reads_small_and_large_diffs_the_same() {
        let dir = TempDir::new("inputs");
        let reports = [dir.write("a.xml", &report(1))];
        let broken = [dir.write("broken.xml", "<coverage>")];
        let comment = "#".repeat(MIN_BYTES_PER_THREAD as usize);
        for padding in ["", &comment] {
            let text = format!("{padding}\n+++ b/shared.rs\n@@ -0,0 +1 @@\n+a\n");
            let diff = dir.write("a.diff", &text);
            let (changed, store) =
                load_diff_and_reports(&diff, &reports, &Parsers::new(&[], false)).expect("inputs");
            assert_eq!(changed.len(), 1);
            assert_eq!(changed[0].changed_lines, [1]);
            assert!(store
                .file_coverage("shared.rs")
                .is_ok_and(|file| file.is_some()));

            let error = load_diff_and_reports(&diff, &broken, &Parsers::new(&[], false))
                .err()
                .expect("error");
            assert!(error.contains("broken.xml"), "{error}");

            // With two errors, the one in the diff is reported.
            let diff = dir.write("b.diff", &format!("{padding}\nno diff\n"));
            let error = load_diff_and_reports(&diff, &broken, &Parsers::new(&[], false))
                .err()
                .expect("error");
            assert!(error.starts_with("Failed to parse diff file"), "{error}");
        }
    }

    #[test]
    fn merges_reports_the_same_with_any_number_of_threads() {
        let dir = TempDir::new("merge");
        let files: Vec<PathBuf> = (1..=20)
            .map(|line| dir.write(&format!("{line}.xml"), &report(line)))
            .collect();

        for threads in [1, 2, 4, 30] {
            let store = read_with_threads(&as_paths(&files), threads, &Parsers::new(&[], false))
                .expect("store");
            assert_eq!(store.files.len(), 21, "{threads}");
            let shared = store.get("shared.rs").expect("shared");
            assert_eq!(shared.measured_lines(), (1..=21).collect::<Vec<_>>());
            assert_eq!(shared.covered_lines(), (1..=20).collect::<Vec<_>>());
            for line in 1..=20 {
                let own = store.get(&format!("own_{line}.rs")).expect("own");
                assert_eq!(own.covered_lines(), [1]);
            }
        }
    }

    #[test]
    fn reports_the_first_broken_file_with_any_number_of_threads() {
        let dir = TempDir::new("broken");
        let mut files = vec![dir.write("good.xml", &report(1))];
        // The first broken one takes the longest to be recognized as such.
        let lines = r#"<line number="1" hits="1"/>"#.repeat(20_000);
        files.push(dir.write(
            "first.xml",
            &format!("<coverage><packages>{lines}</coverage>"),
        ));
        files.push(dir.write("text.xml", "text"));
        files.push(dir.0.join("missing.xml"));
        files.push(dir.write("cut.xml", "<coverage><packages>"));

        for _ in 0..20 {
            let expected = read_with_threads(&as_paths(&files), 1, &Parsers::new(&[], false)).err();
            assert!(expected
                .as_ref()
                .is_some_and(|message| message.contains("first.xml")));
            for threads in [2, 4, 30] {
                let error =
                    read_with_threads(&as_paths(&files), threads, &Parsers::new(&[], false)).err();
                assert_eq!(error, expected, "{threads}");
            }
        }
    }

    #[test]
    fn starts_threads_only_for_several_large_files() {
        let dir = TempDir::new("threads");
        let small = dir.write("small.xml", &report(1));
        let large = dir.write("large.xml", "");
        std::fs::File::options()
            .write(true)
            .open(&large)
            .and_then(|file| file.set_len(100 * MIN_BYTES_PER_THREAD))
            .expect("resize");
        let (small, large) = (small.as_path(), large.as_path());

        assert_eq!(thread_count(&[]), 1);
        assert_eq!(thread_count(&[large]), 1);
        assert_eq!(thread_count(&[small; 50]), 1);
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        assert_eq!(thread_count(&[small, large]), cpus.min(2));
        assert_eq!(thread_count(&[large; 50]), cpus.min(4));
    }

    #[test]
    fn reads_a_repeated_file_once() {
        let dir = TempDir::new("repeated");
        let file = dir.write("report.xml", &report(1));
        let other_name = dir.0.join(".").join("report.xml");

        let store =
            load_coverage_files(&[file, other_name], &Parsers::new(&[], false)).expect("store");
        assert_eq!(store.files.len(), 2);
    }
}

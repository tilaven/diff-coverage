use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;

use owo_colors::OwoColorize;

use super::CoverageSink;

#[derive(Default)]
pub struct CoverageStore {
    pub files: HashMap<String, FileCoverage>,
    normalized_ready: bool,
}

#[derive(Default, Clone, Debug)]
pub struct FileCoverage {
    pub measured_lines: Vec<u32>,
    pub covered_lines: Vec<u32>,
    dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageLookupError {
    pub path: String,
    pub matches: Vec<String>,
}

impl fmt::Display for CoverageLookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Ambiguous coverage match for '{}': {}",
            self.path,
            self.matches.join(", ")
        )
    }
}

impl std::error::Error for CoverageLookupError {}

impl CoverageStore {
    pub fn prepare_lookup(&mut self) {
        for coverage in self.files.values_mut() {
            coverage.normalize_in_place();
        }
        self.normalized_ready = true;
    }

    pub fn file_coverage<'a>(
        &'a self,
        path: &str,
    ) -> Result<Option<Cow<'a, FileCoverage>>, CoverageLookupError> {
        if let Some(coverage) = self.coverage_for(path) {
            return Ok(Some(coverage));
        }

        let mut matches = Vec::new();
        for key in self.files.keys() {
            if is_segment_suffix(key, path) || is_segment_suffix(path, key) {
                matches.push(key);
            }
        }

        match matches.len() {
            0 => Ok(None),
            1 => Ok(self.coverage_for(matches[0]).map(Some).unwrap_or(None)),
            _ => {
                matches.sort_unstable();
                let names: Vec<&str> = matches.iter().map(|key| key.as_str()).collect();
                eprintln!(
                    "{} '{path}' matches several coverage entries, merging: {}",
                    "Warning:".yellow().bold(),
                    names.join(", ")
                );
                let mut merged = FileCoverage::default();
                for key in matches {
                    if let Some(coverage) = self.coverage_for(key) {
                        merged
                            .measured_lines
                            .extend(coverage.measured_lines.iter().copied());
                        merged
                            .covered_lines
                            .extend(coverage.covered_lines.iter().copied());
                    }
                }
                merged.dirty = true;
                merged.normalize_in_place();
                Ok(Some(Cow::Owned(merged)))
            }
        }
    }

    fn coverage_for<'a>(&'a self, key: &str) -> Option<Cow<'a, FileCoverage>> {
        if self.normalized_ready {
            return self.files.get(key).map(Cow::Borrowed);
        }
        self.files
            .get(key)
            .map(|coverage| Cow::Owned(coverage.clone().normalized()))
    }
}

impl CoverageSink for CoverageStore {
    fn on_file(&mut self, file_path: &str) {
        self.normalized_ready = false;
        if !self.files.contains_key(file_path) {
            self.files
                .insert(file_path.to_string(), FileCoverage::default());
        }
    }

    fn on_line(&mut self, file_path: &str, line: u32, hits: u32) {
        self.normalized_ready = false;
        // Not `entry`, which needs an owned key even when the file is already there.
        match self.files.get_mut(file_path) {
            Some(coverage) => coverage.record_line(line, hits),
            None => self
                .files
                .entry(file_path.to_string())
                .or_default()
                .record_line(line, hits),
        }
    }
}

impl FileCoverage {
    pub fn record_line(&mut self, line: u32, hits: u32) {
        self.measured_lines.push(line);
        if hits > 0 {
            self.covered_lines.push(line);
        }
        self.dirty = true;
    }

    pub fn is_measured(&self, line: u32) -> bool {
        if self.dirty {
            return self.measured_lines.iter().any(|value| *value == line);
        }
        self.measured_lines.binary_search(&line).is_ok()
    }

    pub fn is_covered(&self, line: u32) -> bool {
        if self.dirty {
            return self.covered_lines.iter().any(|value| *value == line);
        }
        self.covered_lines.binary_search(&line).is_ok()
    }

    pub fn normalized(mut self) -> Self {
        self.normalize_in_place();
        self
    }

    fn normalize_in_place(&mut self) {
        if !self.dirty {
            return;
        }
        sort_and_dedup(&mut self.measured_lines);
        sort_and_dedup(&mut self.covered_lines);
        self.dirty = false;
    }
}

/// True when `suffix` is made of the last whole path segments of `full`.
fn is_segment_suffix(full: &str, suffix: &str) -> bool {
    let full = full.trim_start_matches("./");
    // A leading "/" is ignored: a subfolder mounted at the filesystem root reports "/src/..".
    let suffix = suffix.trim_start_matches("./").trim_start_matches('/');
    !suffix.is_empty()
        && full
            .strip_suffix(suffix)
            .is_some_and(|head| head.is_empty() || head.ends_with('/'))
}

fn sort_and_dedup(values: &mut Vec<u32>) {
    values.sort_unstable();
    values.dedup();
}

#[cfg(test)]
mod tests {
    use super::{CoverageStore, FileCoverage};
    use crate::coverage::CoverageSink;

    #[test]
    fn merges_ambiguous_path_matches() {
        let mut store = CoverageStore::default();
        store.on_line("src/foo.rs", 12, 0);
        store.on_line("src/foo.rs", 10, 2);
        store.on_line("lib/foo.rs", 14, 1);
        store.on_line("lib/foo.rs", 12, 1);

        let merged = store
            .file_coverage("foo.rs")
            .expect("lookup")
            .expect("merged coverage");
        assert!(merged.is_measured(10));
        assert!(merged.is_measured(12));
        assert!(merged.is_measured(14));
        assert!(merged.is_covered(10));
        assert!(merged.is_covered(12));
        assert!(merged.is_covered(14));
    }

    #[test]
    fn prefers_exact_match_before_suffix_merge() {
        let mut store = CoverageStore::default();
        store.on_line("src/foo.rs", 12, 0);
        store.on_line("src/foo.rs", 10, 1);
        store.on_line("lib/foo.rs", 12, 1);

        let exact = store
            .file_coverage("src/foo.rs")
            .expect("lookup")
            .expect("exact coverage");
        assert_eq!(exact.measured_lines, vec![10, 12]);
        assert_eq!(exact.covered_lines, vec![10]);
    }

    #[test]
    fn suffix_match_requires_whole_path_segments() {
        let mut store = CoverageStore::default();
        store.on_line("foobar.py", 1, 1);
        store.on_line("src/baz.py", 1, 1);

        for path in ["bar.py", "lib/foobar.py_", "src/foobaz.py", "rc/baz.py"] {
            assert!(
                store.file_coverage(path).expect("lookup").is_none(),
                "{path}"
            );
        }
        for path in ["ci/foobar.py", "baz.py", "app/src/baz.py"] {
            assert!(
                store.file_coverage(path).expect("lookup").is_some(),
                "{path}"
            );
        }
    }

    #[test]
    fn root_mounted_absolute_entry_matches_deeper_path() {
        let mut store = CoverageStore::default();
        store.on_line("/src/foo.rs", 3, 1);

        let coverage = store
            .file_coverage("backend/src/foo.rs")
            .expect("lookup")
            .expect("coverage");
        assert!(coverage.is_covered(3));
    }

    #[test]
    fn ignores_dot_slash_prefix_when_matching() {
        let mut store = CoverageStore::default();
        store.on_line("./src/foo.rs", 1, 1);
        store.on_line("./bar.rs", 1, 1);

        for path in ["src/foo.rs", "foo.rs", "app/src/foo.rs", "app/bar.rs"] {
            assert!(
                store.file_coverage(path).expect("lookup").is_some(),
                "{path}"
            );
        }
    }

    #[test]
    fn empty_coverage_path_matches_nothing() {
        let mut store = CoverageStore::default();
        store.on_line("", 1, 1);
        store.on_line("./", 1, 1);

        for path in ["src/foo.rs", "src/"] {
            assert!(
                store.file_coverage(path).expect("lookup").is_none(),
                "{path}"
            );
        }
    }

    #[test]
    fn repeated_records_share_one_entry() {
        let mut store = CoverageStore::default();
        store.on_file("src/foo.rs");
        store.on_line("src/foo.rs", 1, 1);
        store.on_file("src/foo.rs");
        store.on_line("src/foo.rs", 2, 0);
        store.on_file("src/empty.rs");

        assert_eq!(store.files.len(), 2);
        let coverage = store
            .file_coverage("src/foo.rs")
            .expect("lookup")
            .expect("coverage");
        assert!(coverage.is_covered(1));
        assert!(coverage.is_measured(2));
        assert!(store
            .file_coverage("src/empty.rs")
            .expect("lookup")
            .is_some());
    }

    #[test]
    fn normalize_sorts_and_dedups_lines() {
        let mut coverage = FileCoverage::default();
        coverage.record_line(4, 1);
        coverage.record_line(2, 1);
        coverage.record_line(4, 1);
        coverage.record_line(3, 0);

        let normalized = coverage.normalized();
        assert_eq!(normalized.measured_lines, vec![2, 3, 4]);
        assert_eq!(normalized.covered_lines, vec![2, 4]);
    }
}

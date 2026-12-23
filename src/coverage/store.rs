use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::rc::Rc;

use owo_colors::OwoColorize;

use super::CoverageSink;

#[derive(Default)]
pub struct CoverageStore {
    pub files: HashMap<Rc<str>, FileCoverage>,
    /// The keys of `files` ordered by last path segment, built by the first
    /// lookup that needs it.
    keys_by_name: OnceCell<Vec<Rc<str>>>,
}

#[derive(Default, Clone, Debug)]
pub struct FileCoverage {
    /// Bitmaps of 64 lines each, keyed by `line / 64`: a line takes the same
    /// bit however many records or reports repeat it.
    blocks: BTreeMap<u32, LineBlock>,
}

#[derive(Default, Clone, Copy, Debug)]
struct LineBlock {
    measured: u64,
    covered: u64,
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
    pub fn file_coverage<'a>(
        &'a self,
        path: &str,
    ) -> Result<Option<Cow<'a, FileCoverage>>, CoverageLookupError> {
        if let Some(coverage) = self.files.get(path) {
            return Ok(Some(Cow::Borrowed(coverage)));
        }

        let mut matches = self.matching_keys(path);

        match matches.len() {
            0 => Ok(None),
            1 => Ok(self.files.get(matches[0]).map(Cow::Borrowed)),
            _ => {
                matches.sort_unstable();
                eprintln!(
                    "{} '{path}' matches several coverage entries, merging: {}",
                    "Warning:".yellow().bold(),
                    matches.join(", ")
                );
                let mut merged = FileCoverage::default();
                for key in matches {
                    merged.merge(&self.files[key]);
                }
                Ok(Some(Cow::Owned(merged)))
            }
        }
    }

    fn matching_keys(&self, path: &str) -> Vec<&str> {
        let keys = self.keys_by_name.get_or_init(|| {
            let mut keys: Vec<Rc<str>> = self.files.keys().cloned().collect();
            keys.sort_unstable_by(|a, b| file_name(a).cmp(file_name(b)));
            keys
        });
        // A path can only be a segment suffix of one that has the same last segment.
        let name = file_name(path);
        let first = keys.partition_point(|key| file_name(key) < name);
        let count = keys[first..].partition_point(|key| file_name(key) == name);
        keys[first..first + count]
            .iter()
            .map(|key| &**key)
            .filter(|key| is_matching_path(key, path))
            .collect()
    }

    /// Adds a file that is not in the store yet.
    fn add_file(&mut self, file_path: &str) -> &mut FileCoverage {
        self.keys_by_name.take();
        self.files.entry(Rc::from(file_path)).or_default()
    }
}

impl CoverageSink for CoverageStore {
    fn on_file(&mut self, file_path: &str) {
        if !self.files.contains_key(file_path) {
            self.add_file(file_path);
        }
    }

    fn on_line(&mut self, file_path: &str, line: u32, hits: u32) {
        // Not `entry`, which needs an owned key even when the file is already there.
        match self.files.get_mut(file_path) {
            Some(coverage) => coverage.record_line(line, hits),
            None => self.add_file(file_path).record_line(line, hits),
        }
    }
}

impl FileCoverage {
    pub fn record_line(&mut self, line: u32, hits: u32) {
        let block = self.blocks.entry(line / 64).or_default();
        let bit = 1 << (line % 64);
        block.measured |= bit;
        if hits > 0 {
            block.covered |= bit;
        }
    }

    pub fn is_measured(&self, line: u32) -> bool {
        self.block(line).measured & (1 << (line % 64)) != 0
    }

    pub fn is_covered(&self, line: u32) -> bool {
        self.block(line).covered & (1 << (line % 64)) != 0
    }

    fn block(&self, line: u32) -> LineBlock {
        self.blocks.get(&(line / 64)).copied().unwrap_or_default()
    }

    fn merge(&mut self, other: &Self) {
        for (&key, other) in &other.blocks {
            let block = self.blocks.entry(key).or_default();
            block.measured |= other.measured;
            block.covered |= other.covered;
        }
    }

    #[cfg(test)]
    pub fn measured_lines(&self) -> Vec<u32> {
        self.lines_where(|block| block.measured)
    }

    #[cfg(test)]
    pub fn covered_lines(&self) -> Vec<u32> {
        self.lines_where(|block| block.covered)
    }

    #[cfg(test)]
    fn lines_where(&self, bits: fn(&LineBlock) -> u64) -> Vec<u32> {
        self.blocks
            .iter()
            .flat_map(|(&key, block)| {
                let bits = bits(block);
                (0..64)
                    .filter(move |bit| bits & (1 << bit) != 0)
                    .map(move |bit| key * 64 + bit)
            })
            .collect()
    }
}

fn file_name(path: &str) -> &str {
    path.rfind('/').map_or(path, |slash| &path[slash + 1..])
}

fn is_matching_path(key: &str, path: &str) -> bool {
    is_segment_suffix(key, path) || is_segment_suffix(path, key)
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

#[cfg(test)]
mod tests {
    use super::{is_matching_path, CoverageStore};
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
        assert_eq!(exact.measured_lines(), vec![10, 12]);
        assert_eq!(exact.covered_lines(), vec![10]);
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
    fn lookup_matches_the_same_entries_as_checking_every_one() {
        let shapes = [
            "",
            ".",
            "..",
            "/",
            "./",
            "a.rs",
            "./a.rs",
            "././a.rs",
            "/a.rs",
            "/./a.rs",
            ".//a.rs",
            "../a.rs",
            "a.rs/",
            "a.rs/b.rs",
            "b.rs",
            "xa.rs",
            "src/",
            "app/src/",
            "src/a.rs",
            "/src/a.rs",
            "./src/a.rs",
            "src//a.rs",
            "src/./a.rs",
            "xsrc/a.rs",
            "src/xa.rs",
            "lib/a.rs",
            "app/src/a.rs",
            "/build/app/src/a.rs",
            "C:/app/src/a.rs",
        ];
        let mut store = CoverageStore::default();
        for (index, key) in shapes.iter().enumerate() {
            // Both ways of adding a file.
            if index % 2 == 0 {
                store.on_file(key);
            } else {
                store.on_line(key, 1, 1);
            }
        }

        let mut matched = 0;
        for path in shapes {
            let mut expected: Vec<&str> = shapes
                .into_iter()
                .filter(|key| is_matching_path(key, path))
                .collect();
            expected.sort_unstable();
            let mut found = store.matching_keys(path);
            found.sort_unstable();

            matched += found.len();
            assert_eq!(found, expected, "{path:?}");
        }
        assert!(matched > shapes.len());
    }

    #[test]
    fn files_added_after_a_lookup_are_found() {
        let mut store = CoverageStore::default();
        store.on_line("src/a.rs", 1, 1);
        assert!(store.file_coverage("b.rs").expect("lookup").is_none());

        store.on_line("src/b.rs", 1, 1);
        assert!(store.file_coverage("b.rs").expect("lookup").is_some());
    }

    #[test]
    fn repeated_lines_are_stored_once() {
        let mut store = CoverageStore::default();
        for (line, hits) in [(4, 0), (2, 1), (4, 1), (3, 0), (4, 0)] {
            store.on_line("src/foo.rs", line, hits);
        }

        let coverage = &store.files["src/foo.rs"];
        assert_eq!(coverage.blocks.len(), 1);
        assert_eq!(coverage.measured_lines(), vec![2, 3, 4]);
        assert_eq!(coverage.covered_lines(), vec![2, 4]);
    }

    #[test]
    fn keeps_lines_apart_across_block_boundaries() {
        let mut store = CoverageStore::default();
        let lines = [u32::MAX, 128, 0, 64, 63, 127];
        for line in lines {
            store.on_line("src/foo.rs", line, u32::from(line % 2 == 1));
        }

        let coverage = &store.files["src/foo.rs"];
        assert_eq!(coverage.measured_lines(), [0, 63, 64, 127, 128, u32::MAX]);
        assert_eq!(coverage.covered_lines(), [63, 127, u32::MAX]);
        for line in [1, 62, 65, 191, u32::MAX - 1] {
            assert!(!coverage.is_measured(line), "{line}");
            assert!(!coverage.is_covered(line), "{line}");
        }
    }
}

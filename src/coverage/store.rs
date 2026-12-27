use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

use owo_colors::OwoColorize;

use super::CoverageSink;

#[derive(Default)]
pub struct CoverageStore {
    /// The index in `coverage` of every file, by its key.
    pub files: HashMap<Arc<str>, usize>,
    coverage: Vec<FileCoverage>,
    /// The file used last. Reports list the lines of a file one after another, so
    /// most lines need no search in `files`.
    last_file: Option<(Arc<str>, usize)>,
    /// Set once a key carries the full path of its file, see `source_key`.
    has_full_paths: bool,
    /// The keys of `files` ordered by the last segment of the file name, built by
    /// the first lookup that needs it.
    keys_by_name: OnceCell<Vec<Arc<str>>>,
}

#[derive(Default, Clone, Debug)]
pub struct FileCoverage {
    /// Bitmaps of 64 lines each, keyed by `line / 64`: a line takes the same
    /// bit however many records or reports repeat it.
    blocks: BTreeMap<u32, LineBlock>,
    /// The key and the lines of the block recorded last, not in `blocks` until
    /// another block is recorded. Reports list most lines in rising order, so
    /// most lines need no search in `blocks`, which may hold older lines of this
    /// block.
    last_block: (u32, LineBlock),
}

#[derive(Default, Clone, Copy, Debug)]
struct LineBlock {
    measured: u64,
    covered: u64,
}

impl LineBlock {
    fn add(&mut self, other: Self) {
        self.measured |= other.measured;
        self.covered |= other.covered;
    }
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
    /// The coverage of exactly this key.
    pub fn get(&self, key: &str) -> Option<&FileCoverage> {
        self.files.get(key).map(|&index| &self.coverage[index])
    }

    pub fn file_coverage<'a>(
        &'a self,
        path: &str,
    ) -> Result<Option<Cow<'a, FileCoverage>>, CoverageLookupError> {
        // Without full paths a key is a file name, and an exact one needs no search.
        if !self.has_full_paths {
            if let Some(coverage) = self.get(path) {
                return Ok(Some(Cow::Borrowed(coverage)));
            }
        }

        let mut matches = self.matching_keys(path);
        // An exact file name wins over partial matches.
        if matches.iter().any(|key| name_of(key) == path) {
            matches.retain(|key| name_of(key) == path);
        }
        narrow_by_full_path(&mut matches, path);

        match matches.len() {
            0 => Ok(None),
            1 => Ok(self.get(matches[0]).map(Cow::Borrowed)),
            _ => {
                // "\0" sorts first, so entries of one name stay together.
                matches.sort_unstable();
                let mut names: Vec<&str> = matches.iter().map(|key| name_of(key)).collect();
                names.dedup();
                if names.len() > 1 {
                    eprintln!(
                        "{} '{path}' matches several coverage entries, merging: {}",
                        "Warning:".yellow().bold(),
                        names.join(", ")
                    );
                }
                let mut merged = FileCoverage::default();
                for key in matches {
                    merged.merge(&self.coverage[self.files[key]]);
                }
                Ok(Some(Cow::Owned(merged)))
            }
        }
    }

    /// Keys whose file name shares its trailing segments with `path`.
    fn matching_keys(&self, path: &str) -> Vec<&str> {
        let keys = self.keys_by_name.get_or_init(|| {
            let mut keys: Vec<Arc<str>> = self.files.keys().cloned().collect();
            keys.sort_unstable_by(|a, b| file_name(name_of(a)).cmp(file_name(name_of(b))));
            keys
        });
        // A path can only be a segment suffix of one that has the same last segment.
        let name = file_name(path);
        let first = keys.partition_point(|key| file_name(name_of(key)) < name);
        let count = keys[first..].partition_point(|key| file_name(name_of(key)) == name);
        keys[first..first + count]
            .iter()
            .map(|key| &**key)
            .filter(|key| is_matching_path(name_of(key), path))
            .collect()
    }

    /// The coverage to record into, added if the file is not in the store yet.
    fn file_mut(&mut self, file_path: &str) -> &mut FileCoverage {
        let index = match &self.last_file {
            Some((key, index)) if **key == *file_path => *index,
            _ => self.find_or_add_file(file_path),
        };
        &mut self.coverage[index]
    }

    /// Makes the file the last used one and returns its index.
    fn find_or_add_file(&mut self, file_path: &str) -> usize {
        let (key, index) = match self.files.get_key_value(file_path) {
            Some((key, &index)) => (Arc::clone(key), index),
            None => {
                let key: Arc<str> = Arc::from(file_path);
                let index = self.coverage.len();
                self.coverage.push(FileCoverage::default());
                self.files.insert(Arc::clone(&key), index);
                self.has_full_paths |= full_of(file_path).is_some();
                self.keys_by_name.take();
                (key, index)
            }
        };
        self.last_file = Some((key, index));
        index
    }

    /// Adds everything that `other` holds.
    pub(crate) fn merge(&mut self, other: Self) {
        for (key, index) in other.files {
            self.file_mut(&key).merge(&other.coverage[index]);
        }
    }
}

impl CoverageSink for CoverageStore {
    fn on_file(&mut self, file_path: &str) {
        self.file_mut(file_path);
    }

    fn on_line(&mut self, file_path: &str, line: u32, hits: u32) {
        self.file_mut(file_path).record_line(line, hits);
    }
}

impl FileCoverage {
    pub fn record_line(&mut self, line: u32, hits: u32) {
        let bit = 1 << (line % 64);
        let covered = if hits > 0 { bit } else { 0 };
        self.add_block(
            line / 64,
            LineBlock {
                measured: bit,
                covered,
            },
        );
    }

    fn add_block(&mut self, key: u32, block: LineBlock) {
        let (last_key, last) = self.last_block;
        if key == last_key {
            self.last_block.1.add(block);
            return;
        }
        // Nothing is measured before the first line.
        if last.measured != 0 {
            self.blocks.entry(last_key).or_default().add(last);
        }
        self.last_block = (key, block);
    }

    pub fn is_measured(&self, line: u32) -> bool {
        self.block(line).measured & (1 << (line % 64)) != 0
    }

    pub fn is_covered(&self, line: u32) -> bool {
        self.block(line).covered & (1 << (line % 64)) != 0
    }

    fn block(&self, line: u32) -> LineBlock {
        let key = line / 64;
        let mut block = self.blocks.get(&key).copied().unwrap_or_default();
        let (last_key, last) = self.last_block;
        if key == last_key {
            block.add(last);
        }
        block
    }

    fn merge(&mut self, other: &Self) {
        for (&key, &block) in &other.blocks {
            self.add_block(key, block);
        }
        let (last_key, last) = other.last_block;
        self.add_block(last_key, last);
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
        let mut blocks = self.blocks.clone();
        let (last_key, last) = self.last_block;
        blocks.entry(last_key).or_default().add(last);
        blocks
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

/// The key of a file for which the report's source gives a `full` path besides the
/// `name`. Files are matched by name. `\0` is not a legal XML character, so it
/// cannot be part of either one.
pub(crate) fn source_key(name: &str, full: &str) -> String {
    format!("{name}\0{full}")
}

fn name_of(key: &str) -> &str {
    key.split_once('\0').map_or(key, |(name, _)| name)
}

fn full_of(key: &str) -> Option<&str> {
    key.split_once('\0').map(|(_, full)| full)
}

/// Drops the entries that their full path places away from `path`, but only when the
/// full path of another one places it there. Entries without one are always kept.
fn narrow_by_full_path(matches: &mut Vec<&str>, path: &str) {
    let exact = matches.iter().any(|key| full_of(key) == Some(path));
    let is_there = |full: &str| {
        if exact {
            full == path
        } else {
            is_matching_path(full, path)
        }
    };
    if matches.iter().any(|key| full_of(key).is_some_and(is_there)) {
        matches.retain(|key| full_of(key).is_none_or(is_there));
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
    use super::{is_matching_path, name_of, CoverageStore};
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
    fn keeps_lines_of_alternating_files_apart() {
        let mut store = CoverageStore::default();
        // The empty name, names of equal length, and one name with two full paths.
        let keys = ["", "a.rs", "b.rs", "a.rs\0src/a.rs", "a.rs\0lib/a.rs"];
        for round in 0..3 {
            for (index, key) in (0..).zip(keys) {
                store.on_line(key, round * 100 + index, round % 2);
            }
        }

        assert_eq!(store.files.len(), keys.len());
        for (index, key) in (0..).zip(keys) {
            let coverage = store.get(key).expect("coverage");
            assert_eq!(
                coverage.measured_lines(),
                [index, 100 + index, 200 + index],
                "{key:?}"
            );
            assert_eq!(coverage.covered_lines(), [100 + index], "{key:?}");
        }
    }

    #[test]
    fn announcing_a_file_does_not_redirect_lines_of_another() {
        let mut store = CoverageStore::default();
        store.on_file("a.rs");
        store.on_line("a.rs", 1, 1);
        store.on_file("b.rs");
        store.on_line("a.rs", 2, 1);
        store.on_line("never_announced.rs", 3, 1);
        store.on_file("a.rs");
        store.on_line("b.rs", 4, 1);

        for (key, lines) in [
            ("a.rs", &[1, 2][..]),
            ("b.rs", &[4]),
            ("never_announced.rs", &[3]),
        ] {
            let coverage = store.get(key).expect("coverage");
            assert_eq!(coverage.covered_lines(), lines, "{key}");
        }
    }

    #[test]
    fn merges_another_store() {
        let mut store = CoverageStore::default();
        store.on_line("a.rs", 1, 1);
        store.on_line("a.rs", 2, 0);
        let mut other = CoverageStore::default();
        // Other positions in the store than above, and a key with a full path.
        other.on_line("b.rs\0lib/b.rs", 5, 1);
        other.on_file("empty.rs");
        other.on_line("a.rs", 2, 1);
        other.on_line("a.rs", 300, 0);
        assert!(store.file_coverage("b.rs").expect("lookup").is_none());

        store.merge(other);

        assert_eq!(store.files.len(), 3);
        let coverage = store.get("a.rs").expect("coverage");
        assert_eq!(coverage.measured_lines(), [1, 2, 300]);
        assert_eq!(coverage.covered_lines(), [1, 2]);
        for path in ["b.rs", "empty.rs"] {
            assert!(store.file_coverage(path).expect("lookup").is_some());
        }
        assert!(store.has_full_paths);
    }

    #[test]
    fn lines_added_after_a_lookup_are_found() {
        let mut store = CoverageStore::default();
        store.on_line("src/a.rs", 1, 1);
        assert!(store.file_coverage("a.rs").expect("lookup").is_some());

        store.on_line("src/a.rs", 2, 1);
        store.on_line("lib/a.rs", 3, 1);
        let merged = store
            .file_coverage("a.rs")
            .expect("lookup")
            .expect("merged coverage");
        assert_eq!(merged.covered_lines(), [1, 2, 3]);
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
            "a.rs\0src/a.rs",
            "a.rs\0lib/x/a.rs",
            "./a.rs\0src/a.rs",
            "src/a.rs\0app/src/a.rs",
            "b.rs\0src/b.rs",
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
        // A diff path is a name, never a whole key.
        for path in shapes.map(name_of) {
            let mut expected: Vec<&str> = shapes
                .into_iter()
                .filter(|key| is_matching_path(name_of(key), path))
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

        let coverage = store.get("src/foo.rs").expect("coverage");
        assert!(coverage.blocks.is_empty());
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

        let coverage = store.get("src/foo.rs").expect("coverage");
        assert_eq!(coverage.measured_lines(), [0, 63, 64, 127, 128, u32::MAX]);
        assert_eq!(coverage.covered_lines(), [63, 127, u32::MAX]);
        for line in [1, 62, 65, 191, u32::MAX - 1] {
            assert!(!coverage.is_measured(line), "{line}");
            assert!(!coverage.is_covered(line), "{line}");
        }
    }

    #[test]
    fn any_order_of_lines_gives_the_same_coverage() {
        let lines: Vec<u32> = (0..2000).step_by(3).collect();
        let descending: Vec<u32> = lines.iter().rev().copied().collect();
        // Every line is in another block than the one before it.
        let jumping: Vec<u32> = (0..lines.len())
            .map(|index| lines[index * 100 % lines.len()])
            .collect();
        let repeated = [&lines[..], &descending, &jumping].concat();

        for order in [&lines, &descending, &jumping, &repeated] {
            let mut store = CoverageStore::default();
            for &line in order {
                store.on_line("a.rs", line, line % 2);
            }

            let coverage = store.get("a.rs").expect("coverage");
            assert_eq!(coverage.measured_lines(), lines);
            assert!(coverage.blocks.len() <= 2000 / 64 + 1);
            for line in 0..2100 {
                let measured = line < 2000 && line % 3 == 0;
                assert_eq!(coverage.is_measured(line), measured, "{line}");
                assert_eq!(coverage.is_covered(line), measured && line % 2 == 1);
            }
        }
    }

    #[test]
    fn returning_to_a_block_keeps_its_older_lines() {
        let mut store = CoverageStore::default();
        for (line, hits) in [(1, 1), (2, 0), (100, 1), (3, 1), (2, 1), (1, 0)] {
            store.on_line("a.rs", line, hits);
        }

        let coverage = store.get("a.rs").expect("coverage");
        assert_eq!(coverage.measured_lines(), [1, 2, 3, 100]);
        for line in [1, 2, 3, 100] {
            assert!(coverage.is_covered(line), "{line}");
        }
    }

    #[test]
    fn merging_keeps_the_last_blocks_of_every_file() {
        let mut store = CoverageStore::default();
        for (path, line, hits) in [
            ("a/x.rs", 1, 1),
            ("a/x.rs", 300, 0),
            ("b/x.rs", 300, 1),
            ("b/x.rs", 2, 0),
            ("c/x.rs", 70, 1),
        ] {
            store.on_line(path, line, hits);
        }
        // Without any line.
        store.on_file("d/x.rs");

        let merged = store
            .file_coverage("x.rs")
            .expect("lookup")
            .expect("merged coverage");
        assert_eq!(merged.measured_lines(), [1, 2, 70, 300]);
        assert_eq!(merged.covered_lines(), [1, 70, 300]);
    }
}

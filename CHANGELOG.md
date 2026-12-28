# 0.8.1 - 2026-12-28

This release is only faster. Options, results and output are the same as in 0.8.0.

Faster
- Reports with source code: HTML takes about 60 ms instead of 330 ms for 600 files. Markdown and `--show-uncovered` take less than half the time. From 16 files on they use up to 4 threads and about 1 MB more memory
- JaCoCo reports: about half the time
- Clover, Cobertura and LCOV reports: about a quarter to a third less time for a large report
- Without `--diff-file`: git is started less often, and the reports are read while it works. If git and a report both have a warning, the two can appear in a different order

# 0.8.0 - 2026-12-28

This release adds most of what diff_cover has and diff-coverage did not: git without a diff file, LCOV and JaCoCo, HTML and Markdown reports, GitHub annotations, and a settings file. Results for existing commands with `--diff-file` are the same as in 0.7.0.

Before you update
- Coverage files without `--diff-file` used to be an error. Now git makes the diff against `origin/main`
- LCOV and JaCoCo reports in a coverage directory used to be an error. Now they are read
- A file named `diff-coverage.toml` in the current directory is now read as settings. Use `--no-config` to ignore it, for example when you check code that you do not trust
- The Docker images do not contain git, so they still need `--diff-file`

Added
- Without `--diff-file`, git compares the working tree with a branch: `--compare-branch`, `--diff-range-notation`, `--ignore-whitespace`, `--ignore-staged`, `--ignore-unstaged` and `--include-untracked`
- LCOV reports
- JaCoCo reports, with `--src-roots` for modules that have files with the same package and name
- `--branch-coverage`: a line that ran but missed some of its branches counts as uncovered, in all four report formats
- `--minimum-change`: ignore `--fail-under` for small changes
- Settings in `diff-coverage.toml`, or in another file with `--config-file`
- `--output html=PATH`: a page with the code of uncovered lines in syntax colors, and with `--html-show-covered` also of covered lines
- `--output markdown=PATH`: the same for a pull request comment or the summary of a GitHub Actions job, without colors
- `--output github`: annotations in a pull request from GitHub Actions, with `--annotation-level`
- `--show-uncovered`: the code of uncovered lines in the cli output
- `--json-all-files`: all files with their covered and uncovered lines in the JSON report
- `-q`, `--quiet`: only the report and errors
- `-v`, `--verbose`: also the settings file, the loaded reports and the changed files that are in none of them

Fixed
- The tag of the Alpine image in the README

# 0.7.0 - 2026-12-27

This release fixes many cases where lines were measured wrongly, and it is much faster. Options and output formats are the same, but **results can differ from 0.6.1**, see "Before you update".

Before you update
- Coverage can change where 0.6.1 matched the wrong file or left out lines, so check a `--fail-under` threshold that was only just reached
- Displayed percentages are truncated and no longer rounded up: 99.999% is shown as 99.99%, not 100.00%
- GitLab fingerprints are new, so GitLab may once show existing issues as fixed and new
- Input that used to pass silently is now an error with exit status 2: a file that is not a diff, coverage XML that is cut off, a coverage directory without reports, and an empty `--skip-coverage-path`

Added
- `check_name` in the GitLab Code Quality report
- Diffs of merge commits (combined diffs) are supported
- A warning if no changed file has coverage
- Symlinks inside coverage directories are followed

Fixed
- Coverage paths are matched on whole path segments, so `bar.py` no longer matches `foobar.py`
- Files with the same name are no longer mixed up in Clover reports with a `path`, or in Cobertura reports with a single `<source>`
- Diffs with quoted file names, tabs after file names, no `a/` and `b/` prefixes, or bytes that are not UTF-8
- Changed lines that look like a file header, such as `++ x`, are counted as lines
- Cobertura lines with more than 4294967295 hits are measured
- OpenClover conditional lines without a count are measured
- The report format is detected from the XML structure
- `--fail-under` no longer fails for some values that are equal to the threshold, such as 57 of 100 lines with 57
- `--skip-coverage-path` accepts commas inside a regex, and empty items in its list no longer skip every file
- Hidden and system files such as `.DS_Store` in coverage directories are ignored
- GitLab fingerprints no longer depend on the Rust version of the build
- Docker examples in the README

Performance
- About 7 times faster for a 41 MB diff with 44 MB of coverage: 46 ms instead of 332 ms, and 8 MB of memory instead of 17 MB
- About 6 times faster with GitLab output, and 8 MB of memory instead of 69 MB
- Large diffs and reports are read at the same time, with up to five threads
- Faster Alpine and scratch images
- About a quarter smaller programs

# 0.6.1 - 2026-02-18

Added
- Push README to DockerHub as overview

# 0.6.0 - 2026-02-18

Added
- Push README to DockerHub as overview

# 0.5.0 - 2026-02-18

Added
- `--skip-coverage-path` regex option to exclude matching paths from uncovered line calculations and list skipped paths in the summary output
- cargo fmt to GitHub workflow

Changed
- CLI output lines order

# 0.4.1 - 2026-02-15

Fixed
- Bump version in Cargo.toml

# 0.4.0 - 2026-02-15

Changed
- Change entrypoint to cmd to simplify CI usage

# 0.3.2 - 2026-02-11

Fixed 
- dockerhub release

# 0.3.1 - 2026-02-11

Fixed
- Fix Docker releases

# 0.3.0 - 2026-02-11

Changed
- Output binaries as archives in releases
- Dockerhub AND GHCR release

# 0.2.1 - 2026-02-10

Added
- Dockerhub release 

# 0.2.0 - 2026-02-10

Changed
- Output binaries in releases instead of archives with README

# 0.1.6 - 2026-01-30

Fixed
- Invalid version in Cargo.toml

# 0.1.5 - 2026-01-30

Fixed
- Fix coverage of files with the same name in different directories

# 0.1.4 - 2026-01-30

Added
- Add auto publishing to crates.io

# 0.1.2 - 2026-01-29

Fixes
- Fix GitHub Actions release matrix targets - install Cross

# 0.1.1 - 2026-01-29

Fixes
- Fix GitHub Actions release matrix targets (remove stray trailing commas) so macOS builds resolve the correct Rust target.

# 0.1.0 - 2026-01-29

We're excited to ship the very first release of diff-coverage, a developer‑focused CLI that makes coverage on changed code 
fast, reliable, and CI‑friendly. Built for teams who want actionable coverage signals without slow or unreliable pipelines.

What's new
- Blazing‑fast runs: up to ~108× faster mean wall‑time vs Python diff‑cover in larger runs
- Memory‑efficient processing: ~21–28× lower peak RSS memory usage
- Coverage directories supported: point to directories (not just single files) for flexible CI setups
- `--fail-under` support: enforce quality gates directly in your pipeline

Why it matters diff-coverage is designed for modern dev workflows—fast enough for tight inner loops, strict enough for 
CI, and predictable across mono‑repos and multi‑coverage setups.

Thanks for being part of the very first release — more to come!

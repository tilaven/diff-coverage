# ⚡🧠️ diff-coverage

Diff-cover, supercharged in Rust 🦀. Get instant, actionable coverage insights at ⚡ blazing speed ⚡ with
a 🧠️ tiny memory footprint 🧠️. Built for modern CI and massive repos, it turns slow coverage checks into
fast, reliable feedback you can trust.

## Usage

```shell
# Compare the working tree with origin/main (needs git)
diff-coverage coverage.xml

# Compare with another branch
diff-coverage coverage.xml --compare-branch origin/develop

# Use a diff that you already have
diff-coverage coverage.xml --diff-file diff.diff

# Multiple coverage inputs (repeat or comma‑separated)
diff-coverage coverage1.xml coverage2.xml --diff-file diff.diff

# Multiple coverage inputs in a directory
diff-coverage ./coverage/ --diff-file diff.diff

# Fail the build if diff coverage drops below a threshold
diff-coverage ./coverage/ coverage.xml --diff-file diff.diff --fail-under 80

# Output to CI formats
diff-coverage coverage.xml --diff-file diff.diff --output gitlab=diff-cover.json
diff-coverage coverage.xml --diff-file diff.diff --output json=diff-cover.json --output summary

# Show the code of uncovered lines
diff-coverage coverage.xml --diff-file diff.diff --show-uncovered

# Reports with the code of uncovered lines: a page for a browser, and Markdown, for example for
# the summary of a GitHub Actions job
diff-coverage coverage.xml --diff-file diff.diff --output html=diff-cover.html
diff-coverage coverage.xml --diff-file diff.diff --output markdown=diff-cover.md

# Mark uncovered lines in a pull request from GitHub Actions
diff-coverage coverage.xml --diff-file diff.diff --output github --output summary

# Skip external packages from uncovered line calculations (regex supported)
diff-coverage coverage.xml --diff-file diff.diff --skip-coverage-path '^pkg/mongodb'

# JaCoCo report of several modules that have files with the same package and name
diff-coverage jacoco.xml --diff-file diff.diff --src-roots app/src/main/java,lib/src/main/java
```

Coverage reports can be in the Cobertura, Clover, JaCoCo or LCOV format. The format is recognized from the content of the file.

## Options

- <a id="config-file"></a>`--config-file <PATH>`: TOML file with [settings](#settings-file) (default: `diff-coverage.toml` in the current directory, if it exists)
- <a id="no-config"></a>`--no-config`: do not read settings from `diff-coverage.toml`
- <a id="diff-file"></a>`--diff-file <PATH>`: diff to analyze. Without it, git compares the working tree with `--compare-branch`, so committed, staged and unstaged changes count
- <a id="compare-branch"></a>`--compare-branch <BRANCH>`: branch, tag or commit to compare with (default: `origin/main`)
- <a id="diff-range-notation"></a>`--diff-range-notation <NOTATION>`: `...` compares with the last commit shared with the branch, `..` with its tip (default: `...`)
- <a id="ignore-whitespace"></a>`--ignore-whitespace`: do not count lines where only whitespace changed
- <a id="ignore-staged"></a>`--ignore-staged`: do not count staged changes
- <a id="ignore-unstaged"></a>`--ignore-unstaged`: do not count unstaged changes
- <a id="include-untracked"></a>`--include-untracked`: count all lines of files that git does not track yet
- <a id="fail-under"></a>`--fail-under <PERCENT>`: minimum acceptable diff coverage
- <a id="minimum-change"></a>`--minimum-change <LINES>`: ignore `--fail-under` when fewer changed lines than this have coverage information, so that one uncovered line does not fail a tiny change (default: 0, never ignore)
- <a id="src-roots"></a>`--src-roots <DIRECTORY>`: source directories of the files in JaCoCo XML reports, relative to the current directory (repeatable or comma-separated). JaCoCo names only the package of a file, so without this option a file matches in any source directory
- <a id="missing-coverage"></a>`--missing-coverage <MODE>`: how to handle files missing from coverage (uncovered or ignore, default: ignore)
- <a id="branch-coverage"></a>`--branch-coverage`: count a line as uncovered when it ran but some of its branches did not. The report has to contain branches: `condition-coverage` in Cobertura, `truecount` and `falsecount` in Clover, `mb` in JaCoCo, `BRDA` in LCOV. With several reports, one in which all branches of the line ran is enough
- <a id="skip-coverage-path"></a>`--skip-coverage-path <REGEX>`: regex of file paths to skip from uncovered line calculations (repeatable or comma-separated)
- <a id="output"></a>`--output <FORMAT=PATH>`: output target(s), repeatable or comma‑separated Formats: cli, summary, github, gitlab, html, json, markdown (note: cli, summary and github don’t take a path)
- <a id="json-all-files"></a>`--json-all-files`: only for `--output json=PATH`. List all files whose changed lines have coverage information in `files`, each with its `path`, `coverage_percent`, `covered_lines` and `uncovered_lines`
- <a id="show-uncovered"></a>`--show-uncovered`: show the code of uncovered lines in the cli output (html and markdown always have it, html also colors the syntax of common languages). It is read from the files in the git repository or the current directory, so they have to be the version that the diff leads to
- <a id="html-show-covered"></a>`--html-show-covered`: only for `--output html=PATH`. Show the code of covered lines too, marked green
- <a id="annotation-level"></a>`--annotation-level <LEVEL>`: how GitHub shows the annotations of `--output github` (notice, warning or error, default: warning)
- <a id="quiet"></a>`-q, --quiet`: show only the report and errors, no "Success" messages, warnings or notes
- <a id="verbose"></a>`-v, --verbose`: also show the settings file, the loaded coverage reports with their formats, and the changed files that are in none of them. Helps when a result looks wrong
- <a id="help"></a>`-h, --help`: show help
- <a id="version"></a>`-V, --version`: show version

## Settings file

Options that are always the same can be in a file. `diff-coverage.toml` in the current directory is
read automatically, `--config-file` reads another file instead. A setting has the name of its option
without the `--`, and `coverage-paths` are the coverage files and directories:

```toml
coverage-paths = ["coverage/"]
compare-branch = "origin/develop"
fail-under = 80
skip-coverage-path = ["^vendor/", "_generated\\.go$"]
output = ["cli", "json=diff-cover.json"]
show-uncovered = true
```

With this file, `diff-coverage` needs no arguments.

- An option on the command line wins over the file. A list replaces the list from the file
- `--diff-file` on the command line also turns off the git settings of the file, such as `compare-branch`, and the other way round
- Paths are relative to the current directory, also with `--config-file`
- Unknown settings are errors
- The file can change what counts and where reports are written. To check code that you do not trust, use `--no-config`

## Performance highlights

diff-coverage 0.8.1 compared with the Python tool
[diff_cover](https://github.com/Bachmann1234/diff-cover) 12.0.0:
**61 to 3,000 times faster, with 8 to 98 times less memory.**

A pull request with 100 files:

| Format | Faster | Less memory | Time | Memory |
|---|---:|---:|---:|---:|
| Cobertura | ⚡&nbsp;**71×** | **12×** | 2.8&nbsp;ms vs. 197&nbsp;ms | 4.4&nbsp;MB vs. 53.9&nbsp;MB |
| Clover | ⚡&nbsp;**74×** | **12×** | 2.8&nbsp;ms vs. 208&nbsp;ms | 4.4&nbsp;MB vs. 54.6&nbsp;MB |
| JaCoCo | ⚡&nbsp;**89×** | **12×** | 3.0&nbsp;ms vs. 264&nbsp;ms | 4.4&nbsp;MB vs. 51.7&nbsp;MB |
| LCOV | ⚡&nbsp;**61×** | **8×** | 2.9&nbsp;ms vs. 175&nbsp;ms | 4.5&nbsp;MB vs. 37.6&nbsp;MB |

A very large diff with 3,000 files (41 MB):

| Format | Faster | Less memory | Time | Memory |
|---|---:|---:|---:|---:|
| Cobertura | ⚡&nbsp;**244×** | **94×** | 41&nbsp;ms vs. 10.1&nbsp;s | 8.3&nbsp;MB vs. 781&nbsp;MB |
| Cobertura, 50 reports | ⚡&nbsp;**236×** | **86×** | 45&nbsp;ms vs. 10.6&nbsp;s | 9.1&nbsp;MB vs. 781&nbsp;MB |
| Clover | ⚡&nbsp;**254×** | **98×** | 41&nbsp;ms vs. 10.5&nbsp;s | 8.3&nbsp;MB vs. 817&nbsp;MB |
| JaCoCo | ⚡&nbsp;**3,000×** | **87×** | 47&nbsp;ms vs. 142&nbsp;s | 8.3&nbsp;MB vs. 727&nbsp;MB |
| LCOV | ⚡&nbsp;**208×** | **29×** | 42&nbsp;ms vs. 8.7&nbsp;s | 10.1&nbsp;MB vs. 289&nbsp;MB |

Reports that show the source code, for a pull request with 600 files:

| Report | Faster | Less memory | Time | Memory |
|---|---:|---:|---:|---:|
| HTML | ⚡&nbsp;**766×** | **79×** | 61&nbsp;ms vs. 46.8&nbsp;s | 6.7&nbsp;MB vs. 528&nbsp;MB |
| Markdown | ⚡&nbsp;**1,300×** | **69×** | 32&nbsp;ms vs. 42.0&nbsp;s | 6.3&nbsp;MB vs. 436&nbsp;MB |

Both tools found the same uncovered lines in every format.
Median time and peak memory, always diff-coverage vs. diff_cover. Measured with generated data on 4 CPUs; your numbers will differ.  
[Full benchmark results](docs/benchmark_results.md)

## Installation

### Prebuilt binaries

Download the prebuilt archives from the [GitHub Releases page](https://github.com/tilaven/diff-coverage/releases).

### Cargo install

```bash
cargo install diff-coverage
```

### Docker

The images do not contain git, so they always need `--diff-file`.

```bash
docker run --rm -v "$PWD":/work -w /work tilaven/diff-coverage:<version>-alpine-3.20 \
  diff-coverage coverage.xml --diff-file diff.diff
```

Debian-based image (e.g. trixie) is available via versioned tags:

```bash
docker run --rm -v "$PWD":/work -w /work tilaven/diff-coverage:<version>-debian-trixie \
  diff-coverage coverage.xml --diff-file diff.diff
```

Minimal scratch image is available via versioned tags:

```bash
docker run --rm -v "$PWD":/work -w /work tilaven/diff-coverage:<version>-scratch \
  diff-coverage coverage.xml --diff-file diff.diff
```

## Build

```bash
cargo build
```

## Run

```bash
cargo run
```

## Test

```bash
cargo test
```

## Release (GitHub Actions)

Push a version tag and GitHub Actions will run tests and attach executables to the GitHub Release:

```bash
git tag v0.1.0
git push origin v0.1.0
```

Download the prebuilt archives from the GitHub Releases page.

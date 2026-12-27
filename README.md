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

# Skip external packages from uncovered line calculations (regex supported)
diff-coverage coverage.xml --diff-file diff.diff --skip-coverage-path '^pkg/mongodb'

# JaCoCo report of several modules that have files with the same package and name
diff-coverage jacoco.xml --diff-file diff.diff --src-roots app/src/main/java,lib/src/main/java
```

Coverage reports can be in the Cobertura, Clover, JaCoCo or LCOV format. The format is recognized from the content of the file.

## Options

- <a id="diff-file"></a>`--diff-file <PATH>`: diff to analyze. Without it, git compares the working tree with `--compare-branch`, so committed, staged and unstaged changes count
- <a id="compare-branch"></a>`--compare-branch <BRANCH>`: branch, tag or commit to compare with (default: `origin/main`)
- <a id="diff-range-notation"></a>`--diff-range-notation <NOTATION>`: `...` compares with the last commit shared with the branch, `..` with its tip (default: `...`)
- <a id="ignore-whitespace"></a>`--ignore-whitespace`: do not count lines where only whitespace changed
- <a id="ignore-staged"></a>`--ignore-staged`: do not count staged changes
- <a id="ignore-unstaged"></a>`--ignore-unstaged`: do not count unstaged changes
- <a id="include-untracked"></a>`--include-untracked`: count all lines of files that git does not track yet
- <a id="fail-under"></a>`--fail-under <PERCENT>`: minimum acceptable diff coverage
- <a id="src-roots"></a>`--src-roots <DIRECTORY>`: source directories of the files in JaCoCo XML reports, relative to the current directory (repeatable or comma-separated). JaCoCo names only the package of a file, so without this option a file matches in any source directory
- <a id="missing-coverage"></a>`--missing-coverage <MODE>`: how to handle files missing from coverage (uncovered or ignore, default: ignore)
- <a id="skip-coverage-path"></a>`--skip-coverage-path <REGEX>`: regex of file paths to skip from uncovered line calculations (repeatable or comma-separated)
- <a id="output"></a>`--output <FORMAT=PATH>`: output target(s), repeatable or comma‑separated Formats: cli, summary, gitlab, json (note: cli and summary don’t take a path)
- <a id="help"></a>`-h, --help`: show help
- <a id="version"></a>`-V, --version`: show version

## Performance highlights

### Benchmark 1

- Git diff file: 40MB size and 1,808,684 lines long
- Coverage file: 46MB size and 1,115,971 lines long

| Metric | Rust | Python | Improvement (Python / Rust) |
|---|---:|---:|---:|
| Mean wall time | 2.47s | 108.23s | 43.90× |
| Max wall time | 3.66s | 109.74s | 29.98× |
| Mean peak RSS | 22.66 MB | 640.37 MB | 28.26× |
| Max peak RSS | 22.84 MB | 640.66 MB | 28.05× |

### Benchmark 2

- Git diff file: 40MB size and 1,808,684 lines long
- 50 coverage files: each 620KB size and 24,116 lines long

| Metric | Rust | Python | Improvement (Python / Rust) |
|---|---:|---:|---:|
| Mean wall time | 2.10s | 227.24s | 108.24× |
| Max wall time | 4.11s | 240.35s | 58.48× |
| Mean peak RSS | 22.69 MB | 494.35 MB | 21.78× |
| Max peak RSS | 22.84 MB | 494.64 MB | 21.65× |

*Peak RSS shown in MB (kB ÷ 1024).*  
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
docker run --rm -v "$PWD":/work -w /work tilaven/diff-coverage:<version>-alpine \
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

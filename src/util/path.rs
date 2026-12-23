use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The working directory, looked up once: a report can hold many absolute paths.
pub fn current_dir() -> Option<&'static Path> {
    static CURRENT_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    CURRENT_DIR
        .get_or_init(|| std::env::current_dir().ok())
        .as_deref()
}

pub fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

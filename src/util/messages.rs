//! Messages for people on stderr, apart from errors. `--quiet` and `--verbose` choose which
//! ones are shown.

use std::fmt::Display;
use std::sync::OnceLock;

use owo_colors::OwoColorize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Quiet,
    Normal,
    Verbose,
}

static LEVEL: OnceLock<Level> = OnceLock::new();

/// Works once, at the start of the program.
pub fn set_level(level: Level) {
    let _ = LEVEL.set(level);
}

pub fn is_verbose() -> bool {
    is_shown_at(Level::Verbose)
}

fn is_shown_at(level: Level) -> bool {
    *LEVEL.get().unwrap_or(&Level::Normal) >= level
}

/// Shown unless the user asked for quiet.
pub fn notice(message: impl Display) {
    if is_shown_at(Level::Normal) {
        eprintln!("{message}");
    }
}

/// Shown unless the user asked for quiet, after a colored `Warning:`.
pub fn warning(message: impl Display) {
    if is_shown_at(Level::Normal) {
        eprintln!("{} {message}", "Warning:".yellow().bold());
    }
}

/// Shown only with `--verbose`.
pub fn detail(message: impl Display) {
    if is_verbose() {
        eprintln!("{message}");
    }
}

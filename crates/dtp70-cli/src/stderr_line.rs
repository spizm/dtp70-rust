//! How a line on standard error ends and starts while a prompt has the terminal.
//!
//! The console (`terminal`) records here whether the terminal is in raw mode
//! and whether standard output was left in the middle of a line (a prompt
//! waiting for its answer). The logger and the interrupt line of `signals`
//! read it, so that a line on standard error ends in CR LF in raw mode, where
//! a newline does not return the cursor, and does not run on after a prompt.
//! Global, because the logger writes to standard error from anywhere in the
//! driver.

use std::io::{self, IsTerminal};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the terminal is in raw mode, so that output needs CR LF.
static RAW_MODE: AtomicBool = AtomicBool::new(false);

/// Whether standard output ends in the middle of a line (a prompt waiting for
/// its answer), so that a line on standard error must start a new one.
static MID_LINE: AtomicBool = AtomicBool::new(false);

/// Whether standard output and standard error are the same terminal, as far
/// as can be told: both are terminals. Only then do their lines run on.
static SHARED_TERMINAL: LazyLock<bool> =
    LazyLock::new(|| io::stdout().is_terminal() && io::stderr().is_terminal());

/// Records whether the terminal is in raw mode; returns whether it was.
pub(crate) fn set_raw_mode(on: bool) -> bool {
    RAW_MODE.swap(on, Ordering::Relaxed)
}

/// Whether the terminal is in raw mode.
#[must_use]
pub(crate) fn raw_mode() -> bool {
    RAW_MODE.load(Ordering::Relaxed)
}

/// Records whether standard output now ends in the middle of a line.
pub(crate) fn set_mid_line(mid_line: bool) {
    MID_LINE.store(mid_line, Ordering::Relaxed);
}

/// The end of a line for output right now: `"\r\n"` in raw mode.
#[must_use]
pub(crate) fn line_ending() -> &'static str {
    if raw_mode() { "\r\n" } else { "\n" }
}

/// What a line on standard error starts with: a line ending if standard
/// output, on the same terminal, has been left in the middle of a line (a
/// prompt), so that the line does not run on after the prompt.
#[must_use]
pub(crate) fn line_start() -> &'static str {
    if MID_LINE.swap(false, Ordering::Relaxed) && *SHARED_TERMINAL { line_ending() } else { "" }
}

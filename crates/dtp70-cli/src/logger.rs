//! The log on standard error.
//!
//! The driver reports what it does through the `log` crate: `info` is a line
//! per step, `debug` the commands and replies, `trace` the packets. This is
//! the logger that shows them. It is a few lines rather than `env_logger`
//! because the command wants exactly two things of it: the level comes from
//! `-v` and `-q` (not from `RUST_LOG`, which would let the environment turn
//! on a packet trace unasked), and every line ends as the terminal needs it
//! while a prompt has the terminal in raw mode ([`crate::terminal::line_ending`])
//! and starts on a line of its own after a prompt that waits on the same
//! terminal ([`crate::terminal::log_line_start`]).

use std::io::Write;

use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::terminal::{line_ending, log_line_start};

/// The level `-v` and `-q` ask for.
///
/// | flags | level | shows |
/// |---|---|---|
/// | `-q` | error | what stops the run |
/// | none | warn | and what the user should act on |
/// | `-v` | info | and a line per step of the instrument |
/// | `-vv` | debug | and every command and reply |
/// | `-vvv` | trace | and every packet |
#[must_use]
pub(crate) fn level_for(verbose: u8, quiet: bool) -> LevelFilter {
    if quiet {
        return LevelFilter::Error;
    }
    match verbose {
        0 => LevelFilter::Warn,
        1 => LevelFilter::Info,
        2 => LevelFilter::Debug,
        _ => LevelFilter::Trace,
    }
}

/// The logger: lines on standard error, chosen by the level set with
/// [`log::set_max_level`].
#[derive(Debug)]
struct StderrLogger;

/// The text of one record: warnings and errors say what they are, the rest
/// is the message, the finer levels marked.
fn format_record(level: Level, message: &str) -> String {
    match level {
        Level::Error => format!("error: {message}"),
        Level::Warn => format!("warning: {message}"),
        Level::Info => message.to_owned(),
        Level::Debug => format!("debug: {message}"),
        Level::Trace => format!("trace: {message}"),
    }
}

impl Log for StderrLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            let line = format_record(record.level(), &record.args().to_string());
            let mut err = std::io::stderr().lock();
            // A closed standard error must not stop a read half way.
            let _ = write!(err, "{}{line}{}", log_line_start(), line_ending());
        }
    }

    fn flush(&self) {}
}

/// Installs the logger at the level `-v` and `-q` ask for. Does nothing if a
/// logger is installed already (a test binary, for one).
pub(crate) fn init(verbose: u8, quiet: bool) {
    static LOGGER: StderrLogger = StderrLogger;
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(level_for(verbose, quiet));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_the_flags() {
        assert_eq!(level_for(0, false), LevelFilter::Warn);
        assert_eq!(level_for(1, false), LevelFilter::Info);
        assert_eq!(level_for(2, false), LevelFilter::Debug);
        assert_eq!(level_for(3, false), LevelFilter::Trace);
        assert_eq!(level_for(9, false), LevelFilter::Trace);
        assert_eq!(level_for(0, true), LevelFilter::Error);
        assert_eq!(level_for(2, true), LevelFilter::Error, "quiet wins");
    }

    #[test]
    fn records_say_their_level() {
        assert_eq!(format_record(Level::Warn, "lamp hot"), "warning: lamp hot");
        assert_eq!(format_record(Level::Error, "x"), "error: x");
        assert_eq!(format_record(Level::Info, "step"), "step");
        assert_eq!(format_record(Level::Debug, "MN"), "debug: MN");
    }
}

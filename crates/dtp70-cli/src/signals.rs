//! Interrupt signals and job control while the instrument is in use.
//!
//! [`install`] makes the signals that would end the program (Ctrl-C's
//! `SIGINT`, Ctrl-\\'s `SIGQUIT`, `SIGTERM`, `SIGHUP`; on Windows Ctrl-C and
//! Ctrl-Break) set a flag instead, which the console reports as
//! [`Key::Interrupt`](crate::console::Key::Interrupt) at its next poll, so
//! that the lamp is switched off, the sheet ejected and the session closed
//! before the program ends. The flag is never cleared: once the user has asked
//! to stop, every later question is answered by giving up.
//!
//! While an [`InstrumentHold`] exists (from just before the session starts
//! until after it is closed), Ctrl-Z (`SIGTSTP`) is ignored: a stopped program
//! would leave the instrument streaming with nobody reading. Outside it,
//! Ctrl-Z stops the program as usual. A second interrupt while the instrument
//! is held does not end the program either; it prints, once, that the
//! program stops as soon as the instrument is released.
//!
//! A program that never calls [`install`] (the tests) keeps the default
//! actions; the flag and the hold count still work.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::Duration;

use crate::terminal::log_line_start;

/// Set by the signal handlers and by a Ctrl-C typed in raw mode; read by
/// every poll for a key. Never cleared.
static INTERRUPTED: LazyLock<Arc<AtomicBool>> = LazyLock::new(Arc::default);

/// Set by the signal handlers for the watcher thread, which takes it back:
/// how the watcher counts the interrupts.
static PENDING: LazyLock<Arc<AtomicBool>> = LazyLock::new(Arc::default);

/// Whether Ctrl-Z may stop the program: no [`InstrumentHold`] exists.
static STOP_ALLOWED: LazyLock<Arc<AtomicBool>> = LazyLock::new(|| Arc::new(AtomicBool::new(true)));

/// Interrupts so far.
static INTERRUPTS: AtomicUsize = AtomicUsize::new(0);

/// [`InstrumentHold`]s alive.
static HOLDS: AtomicUsize = AtomicUsize::new(0);

/// Whether the "stopping once released" line has been printed.
static TOLD: AtomicBool = AtomicBool::new(false);

/// How often the watcher thread looks for a new interrupt (ours): a second
/// interrupt is acknowledged within this time.
const WATCH_INTERVAL: Duration = Duration::from_millis(50);

/// The line a second interrupt prints while the instrument is held.
const STOPPING: &str = "dtp70: stopping as soon as the instrument is released (the lamp \
     switched off, a held sheet ejected; a row being scanned finishes first)";

/// The signals that ask the program to end.
#[cfg(unix)]
const INTERRUPT_SIGNALS: [std::ffi::c_int; 4] = {
    use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
    [SIGINT, SIGQUIT, SIGTERM, SIGHUP]
};

/// The signals that ask the program to end: Ctrl-C, Ctrl-Break and
/// `SIGTERM`. Closing the console window is not among them (Windows ends the
/// program a few seconds later whatever it does).
#[cfg(windows)]
const INTERRUPT_SIGNALS: [std::ffi::c_int; 3] = {
    use signal_hook::consts::signal::{SIGBREAK, SIGINT, SIGTERM};
    [SIGINT, SIGBREAK, SIGTERM]
};

/// Installs the handlers described in the module documentation and starts the
/// thread that counts interrupts. Call once, early in `main`, for a command
/// that opens the instrument.
///
/// # Errors
///
/// The system's error if a handler cannot be installed or the thread cannot
/// start; the handlers installed before it stay.
pub(crate) fn install() -> io::Result<()> {
    for signal in INTERRUPT_SIGNALS {
        signal_hook::flag::register(signal, Arc::clone(&INTERRUPTED))?;
        signal_hook::flag::register(signal, Arc::clone(&PENDING))?;
    }
    #[cfg(unix)]
    signal_hook::flag::register_conditional_default(
        signal_hook::consts::signal::SIGTSTP,
        Arc::clone(&STOP_ALLOWED),
    )?;
    thread::Builder::new().name("dtp70 signals".to_owned()).spawn(|| {
        loop {
            if PENDING.swap(false, Ordering::SeqCst) {
                note_interrupt();
            }
            thread::sleep(WATCH_INTERVAL);
        }
    })?;
    Ok(())
}

/// Whether the user has asked the program to stop.
#[must_use]
pub(crate) fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

/// Notes an interrupt (a signal, or Ctrl-C typed while the terminal is in
/// raw mode): sets the flag, and, at the second one while the instrument is
/// held, says once that the program is stopping.
pub(crate) fn note_interrupt() {
    INTERRUPTED.store(true, Ordering::SeqCst);
    let count = INTERRUPTS.fetch_add(1, Ordering::SeqCst).saturating_add(1);
    if is_repeat_while_held(count, HOLDS.load(Ordering::SeqCst) > 0)
        && !TOLD.swap(true, Ordering::SeqCst)
    {
        let mut err = io::stderr().lock();
        let ending = crate::terminal::line_ending();
        // Nothing can be done about a closed standard error.
        let _ = write!(err, "{}{STOPPING}{ending}", log_line_start());
        let _ = err.flush();
    }
}

/// Whether the `count`th interrupt calls for the "stopping once released"
/// line: a second or later one while the instrument is held.
const fn is_repeat_while_held(count: usize, held: bool) -> bool {
    count >= 2 && held
}

/// The instrument is in use: while one of these exists, Ctrl-Z is ignored and
/// a second interrupt is answered with a line on standard error. Made just
/// before a session is started and dropped after it is closed.
#[derive(Debug)]
pub(crate) struct InstrumentHold(());

impl InstrumentHold {
    /// Starts holding the instrument.
    #[must_use]
    pub(crate) fn new() -> Self {
        HOLDS.fetch_add(1, Ordering::SeqCst);
        STOP_ALLOWED.store(false, Ordering::SeqCst);
        Self(())
    }
}

impl Default for InstrumentHold {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for InstrumentHold {
    fn drop(&mut self) {
        if HOLDS.fetch_sub(1, Ordering::SeqCst) == 1 {
            STOP_ALLOWED.store(true, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_repeated_interrupt_while_held_is_answered() {
        assert!(!is_repeat_while_held(1, true), "the first interrupt only stops the program");
        assert!(is_repeat_while_held(2, true) && is_repeat_while_held(5, true));
        assert!(!is_repeat_while_held(2, false), "nothing is held: the program ends anyway");
    }

    #[test]
    fn a_hold_forbids_stopping_until_it_is_dropped() {
        let first = InstrumentHold::new();
        assert!(!STOP_ALLOWED.load(Ordering::SeqCst));
        let second = InstrumentHold::new();
        drop(first);
        assert!(!STOP_ALLOWED.load(Ordering::SeqCst), "another hold remains");
        drop(second);
    }
}

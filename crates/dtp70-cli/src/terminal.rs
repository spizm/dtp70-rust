//! The real [`Console`]: the terminal, in raw mode for single keys.
//!
//! Raw mode is entered the first time a key is wanted and left when the
//! [`TerminalConsole`] is dropped, which happens on every way out of the
//! program, an error included (a guard, `RawModeGuard`, is the one place that
//! restores the terminal). While it is on, a newline does not return the
//! cursor, so every line this module writes ends in CR LF, and so does the
//! logger ([`line_ending`]).
//!
//! Without a terminal on standard input (a pipe or a file) there is no
//! keyboard and no raw mode, but what is piped in is still read, byte by
//! byte, as keys: `printf '\n' | dtp70 read ...` starts the first sheet. A
//! sheet then also starts with the instrument's button, and a question that
//! finds the input ended is answered by giving up. Ctrl-C, `SIGTERM` and
//! `SIGHUP` do not end the
//! program at once ([`install_interrupt_handler`]): they are reported as
//! [`Key::Interrupt`] at the next poll, so that the lamp is switched off and
//! the sheet ejected before the program ends.

use std::io::{self, IsTerminal, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};

use crate::console::{Console, Key, Phase};

/// How long a wait for a key sleeps between polls (ours).
const KEY_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Set by the signal handler, read by every poll. Never cleared: once the
/// user has asked to stop, every later question is answered by giving up.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Whether the terminal is in raw mode, so that output needs CR LF. Global
/// because the logger, which writes to standard error from anywhere in the
/// driver, has to follow the console's mode.
static RAW_MODE: AtomicBool = AtomicBool::new(false);

/// The end of a line for output right now: `"\r\n"` in raw mode.
#[must_use]
pub fn line_ending() -> &'static str {
    if RAW_MODE.load(Ordering::Relaxed) { "\r\n" } else { "\n" }
}

/// Makes Ctrl-C, `SIGTERM` and `SIGHUP` (the console's close and shutdown
/// events on Windows) set a flag instead of ending the program, which the
/// console reports as [`Key::Interrupt`]. Call once, early in `main`.
///
/// # Errors
///
/// [`ctrlc::Error`] if a handler is installed already or the system refuses.
pub fn install_interrupt_handler() -> Result<(), ctrlc::Error> {
    ctrlc::set_handler(|| INTERRUPTED.store(true, Ordering::SeqCst))
}

/// Puts the terminal in raw mode and puts it back when dropped.
#[derive(Debug)]
struct RawModeGuard;

impl RawModeGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        RAW_MODE.store(true, Ordering::Relaxed);
        Ok(Self)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        RAW_MODE.store(false, Ordering::Relaxed);
        // Nothing can be done about a terminal that cannot be restored.
        let _ = disable_raw_mode();
    }
}

/// Standard input and output as the operator's console.
#[derive(Debug)]
pub struct TerminalConsole {
    interactive: bool,
    raw: Option<RawModeGuard>,
    /// The bytes of a standard input that is not a terminal, as keys.
    piped: Option<Receiver<Key>>,
}

impl TerminalConsole {
    /// The console of this process. Interactive if standard input is a
    /// terminal. The terminal is not touched until a key is wanted.
    #[must_use]
    pub fn new() -> Self {
        Self { interactive: io::stdin().is_terminal(), raw: None, piped: None }
    }

    /// Enters raw mode if it is not on. On failure the console stops being
    /// interactive: there is no keyboard to read.
    fn ensure_raw(&mut self) {
        if self.interactive && self.raw.is_none() {
            match RawModeGuard::enter() {
                Ok(guard) => self.raw = Some(guard),
                Err(error) => {
                    log::warn!(
                        "the terminal cannot be put in single-key mode ({error}): keys are ignored"
                    );
                    self.interactive = false;
                }
            }
        }
    }

    /// The keys piped to a standard input that is not a terminal, read on a
    /// thread that ends with the input.
    fn piped_keys(&mut self) -> &Receiver<Key> {
        self.piped.get_or_insert_with(|| {
            let (sender, receiver) = mpsc::channel();
            thread::spawn(move || {
                let mut input = io::stdin().lock();
                let mut byte = [0_u8; 1];
                while matches!(input.read(&mut byte), Ok(1)) {
                    if sender.send(key_of_byte(byte[0])).is_err() {
                        break;
                    }
                }
            });
            receiver
        })
    }

    /// The text with every newline as the terminal needs it now.
    fn terminal_text(text: &str) -> String {
        if RAW_MODE.load(Ordering::Relaxed) { text.replace('\n', "\r\n") } else { text.to_owned() }
    }
}

impl Default for TerminalConsole {
    fn default() -> Self {
        Self::new()
    }
}

/// The key a piped byte stands for.
fn key_of_byte(byte: u8) -> Key {
    match byte {
        b'\n' | b'\r' => Key::Enter,
        b' ' => Key::Space,
        0x1b => Key::Escape,
        0x03 => Key::Interrupt,
        0x21..=0x7e => Key::Char(char::from(byte)),
        _ => Key::Other,
    }
}

/// The key of a terminal event, if it is a key press.
fn key_of(event: &Event) -> Option<Key> {
    let Event::Key(key) = event else { return None };
    if key.kind != KeyEventKind::Press {
        return None;
    }
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    Some(match key.code {
        KeyCode::Char('c' | 'C') if control => Key::Interrupt,
        KeyCode::Char(' ') => Key::Space,
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Escape,
        _ => Key::Other,
    })
}

impl Console for TerminalConsole {
    fn is_interactive(&self) -> bool {
        self.interactive
    }

    fn say(&mut self, text: &str) {
        let mut out = io::stdout().lock();
        // A closed pipe or a full disk must not stop a read half way.
        let _ = out.write_all(Self::terminal_text(text).as_bytes());
        let _ = out.flush();
    }

    fn warn(&mut self, text: &str) {
        let mut err = io::stderr().lock();
        let _ = err.write_all(Self::terminal_text(text).as_bytes());
        let _ = err.write_all(line_ending().as_bytes());
    }

    fn discard_pending_keys(&mut self) {
        // What is piped in is meant for the prompts: it is not type-ahead.
        self.ensure_raw();
        while self.interactive && event::poll(Duration::ZERO).unwrap_or(false) {
            if event::read().is_err() {
                break;
            }
        }
    }

    fn poll_key(&mut self, _phase: Phase) -> Option<Key> {
        if INTERRUPTED.load(Ordering::SeqCst) {
            return Some(Key::Interrupt);
        }
        self.ensure_raw();
        if !self.interactive {
            // Nothing yet, or the input has ended: no key either way.
            return self.piped_keys().try_recv().ok();
        }
        while event::poll(Duration::ZERO).unwrap_or(false) {
            match event::read() {
                Ok(event) => {
                    if let Some(key) = key_of(&event) {
                        return Some(key);
                    }
                }
                Err(_) => return Some(Key::EndOfInput),
            }
        }
        None
    }

    fn wait_key(&mut self) -> Key {
        loop {
            if INTERRUPTED.load(Ordering::SeqCst) {
                return Key::Interrupt;
            }
            if self.interactive {
                self.ensure_raw();
                if let Some(key) = self.poll_key(Phase::Start) {
                    return key;
                }
                thread::sleep(KEY_POLL_INTERVAL);
            } else {
                match self.piped_keys().recv_timeout(KEY_POLL_INTERVAL) {
                    Ok(key) => return key,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return Key::EndOfInput,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyEvent, KeyEventState};

    use super::*;

    fn press(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        })
    }

    #[test]
    fn terminal_events_become_keys() {
        let none = KeyModifiers::NONE;
        assert_eq!(key_of(&press(KeyCode::Enter, none)), Some(Key::Enter));
        assert_eq!(key_of(&press(KeyCode::Esc, none)), Some(Key::Escape));
        assert_eq!(key_of(&press(KeyCode::Char(' '), none)), Some(Key::Space));
        assert_eq!(key_of(&press(KeyCode::Char('q'), none)), Some(Key::Char('q')));
        assert_eq!(key_of(&press(KeyCode::Char('c'), KeyModifiers::CONTROL)), Some(Key::Interrupt));
        assert_eq!(key_of(&press(KeyCode::Up, none)), Some(Key::Other));
        let release = Event::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: none,
            kind: KeyEventKind::Release,
            state: KeyEventState::NONE,
        });
        assert_eq!(key_of(&release), None, "a release is not a key press");
        assert_eq!(key_of(&Event::FocusGained), None);
    }

    #[test]
    fn piped_bytes_become_keys() {
        assert_eq!(key_of_byte(b'\n'), Key::Enter);
        assert_eq!(key_of_byte(b' '), Key::Space);
        assert_eq!(key_of_byte(0x1b), Key::Escape);
        assert_eq!(key_of_byte(b'q'), Key::Char('q'));
        assert_eq!(key_of_byte(0x00), Key::Other);
    }

    #[test]
    fn newlines_follow_the_raw_mode() {
        assert_eq!(TerminalConsole::terminal_text("a\nb"), "a\nb");
        RAW_MODE.store(true, Ordering::Relaxed);
        assert_eq!(TerminalConsole::terminal_text("a\nb"), "a\r\nb");
        assert_eq!(line_ending(), "\r\n");
        RAW_MODE.store(false, Ordering::Relaxed);
    }
}

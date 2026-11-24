//! The real [`Console`]: the terminal, in raw mode for single keys.
//!
//! Raw mode is entered the first time a key is wanted and left when the
//! [`TerminalConsole`] is dropped, which happens on every way out of the
//! program, an error included (a guard, `RawModeGuard`, restores the
//! terminal; on a panic, the hook of [`install_panic_hook`] restores it before
//! the message is printed). While it is on, a newline does not return the
//! cursor, so every line this module writes ends in CR LF, and so does the
//! logger ([`line_ending`]).
//!
//! **Keys on a terminal.** Return, space, Esc and the printable characters
//! are keys; Ctrl-C and Ctrl-\\ are [`Key::Interrupt`] (and count as an
//! interrupt signal, see [`crate::signals`]); Ctrl-D is [`Key::EndOfInput`].
//! Every other control chord (Ctrl-Z among them, which raw mode does not turn
//! into a signal), Alt chords and keys without a character (arrows, function
//! keys, Tab, Backspace) are ignored: a question goes on waiting. Keys typed
//! during a read, other than those that abort it, are dropped, and so are keys
//! typed before a question (type-ahead).
//!
//! **Piped input.** Without a terminal on standard input (a pipe or a file)
//! there is no keyboard and no raw mode, but what is piped in is read, byte by
//! byte, as keys and kept in order for the prompts: `printf '\n\n\n' | dtp70
//! read ...` starts three sheets. While a sheet is read, only an abort key
//! (`q`, Esc, the Ctrl-C byte) at the front of the queue is taken; the rest
//! waits for the next prompt. When the input has ended, a question (after an
//! error, about a wrong sheet) is answered by giving up, but a sheet prompt
//! goes on waiting for the instrument's button, without end, as the button
//! starts a sheet whatever the input; Ctrl-C or a termination signal stops
//! it.

use std::collections::VecDeque;
use std::io::{self, IsTerminal, Read, Write};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};

use crate::console::{Console, Key, Phase};
use crate::signals;

/// How long a wait for a key sleeps between polls (ours).
const KEY_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Whether the terminal is in raw mode, so that output needs CR LF. Global
/// because the logger, which writes to standard error from anywhere in the
/// driver, has to follow the console's mode.
static RAW_MODE: AtomicBool = AtomicBool::new(false);

/// Whether standard output ends in the middle of a line (a prompt waiting for
/// its answer), so that a line on standard error must start a new one.
static MID_LINE: AtomicBool = AtomicBool::new(false);

/// Whether standard output and standard error are the same terminal, as far
/// as can be told: both are terminals. Only then do their lines run on.
static SHARED_TERMINAL: LazyLock<bool> =
    LazyLock::new(|| io::stdout().is_terminal() && io::stderr().is_terminal());

/// The end of a line for output right now: `"\r\n"` in raw mode.
#[must_use]
pub fn line_ending() -> &'static str {
    if RAW_MODE.load(Ordering::Relaxed) { "\r\n" } else { "\n" }
}

/// What a line on standard error starts with: a line ending if standard
/// output, on the same terminal, has been left in the middle of a line (a
/// prompt), so that the line does not run on after the prompt.
#[must_use]
pub fn log_line_start() -> &'static str {
    if MID_LINE.swap(false, Ordering::Relaxed) && *SHARED_TERMINAL { line_ending() } else { "" }
}

/// Restores the terminal if it is in raw mode. Nothing can be done about a
/// terminal that cannot be restored.
fn restore_terminal() {
    if RAW_MODE.swap(false, Ordering::Relaxed) {
        let _ = disable_raw_mode();
    }
}

/// Makes a panic restore the terminal before its message is printed. The
/// unwinding that follows drops what is in use: a held sheet's guard switches
/// the lamp off and ejects the sheet (see [`dtp70::HeldSheet`]); the session
/// is not closed, so the LED is not set idle. Call once, early in `main`.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        previous(info);
    }));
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
        restore_terminal();
    }
}

/// The keys piped to a standard input that is not a terminal, kept in order
/// for the prompts.
#[derive(Debug)]
struct PipedKeys {
    /// The keys read by the reading thread.
    receiver: Receiver<Key>,
    /// The keys received and not yet taken.
    queue: VecDeque<Key>,
    /// Whether the input has ended.
    ended: bool,
}

impl PipedKeys {
    /// Starts a thread that reads standard input byte by byte until it ends.
    fn start() -> Self {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let mut input = io::stdin().lock();
            let mut byte = [0_u8; 1];
            while matches!(input.read(&mut byte), Ok(1)) {
                if let Some(key) = key_of_byte(byte[0])
                    && sender.send(key).is_err()
                {
                    break;
                }
            }
        });
        Self { receiver, queue: VecDeque::new(), ended: false }
    }

    /// Moves the keys received so far to the queue.
    fn receive(&mut self) {
        loop {
            match self.receiver.try_recv() {
                Ok(key) => self.queue.push_back(key),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.ended = true;
                    break;
                }
            }
        }
    }

    /// The next key if the driver may take it now: while a sheet starts,
    /// whatever key is next; while it is read, only an abort key, so that the
    /// keys for the later prompts stay. `None` at the end of the input too.
    fn poll(&mut self, phase: Phase) -> Option<Key> {
        self.receive();
        match phase {
            Phase::Start => self.queue.pop_front(),
            Phase::Read => self.queue.pop_front_if(|key| key.is_abort()),
        }
    }

    /// Waits for the next key: [`Key::EndOfInput`] once the input has ended,
    /// [`Key::Interrupt`] if the program is interrupted meanwhile.
    fn wait(&mut self) -> Key {
        loop {
            self.receive();
            if let Some(key) = self.queue.pop_front() {
                return key;
            }
            if self.ended {
                return Key::EndOfInput;
            }
            if signals::interrupted() {
                return Key::Interrupt;
            }
            match self.receiver.recv_timeout(KEY_POLL_INTERVAL) {
                Ok(key) => self.queue.push_back(key),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => self.ended = true,
            }
        }
    }
}

/// Standard input and output as the operator's console.
#[derive(Debug)]
pub struct TerminalConsole {
    /// Standard input is a terminal that can be put in raw mode.
    keyboard: bool,
    raw: Option<RawModeGuard>,
    /// The bytes of a standard input that is not a terminal, as keys.
    piped: Option<PipedKeys>,
}

impl TerminalConsole {
    /// The console of this process: a keyboard if standard input is a
    /// terminal. The terminal is not touched until a key is wanted.
    #[must_use]
    pub fn new() -> Self {
        Self { keyboard: io::stdin().is_terminal(), raw: None, piped: None }
    }

    /// Enters raw mode if it is not on. On failure the terminal is read as
    /// piped input, a line at a time.
    fn ensure_raw(&mut self) {
        if self.keyboard && self.raw.is_none() {
            match RawModeGuard::enter() {
                Ok(guard) => self.raw = Some(guard),
                Err(error) => {
                    log::warn!(
                        "the terminal cannot be put in single-key mode ({error}): end each key with Return"
                    );
                    self.keyboard = false;
                }
            }
        }
    }

    /// The keys of a standard input that is not a terminal.
    fn piped_keys(&mut self) -> &mut PipedKeys {
        self.piped.get_or_insert_with(PipedKeys::start)
    }

    /// The next key of the terminal, if one was typed, ignoring what is not a
    /// key ([`key_of`]). A Ctrl-C or Ctrl-\\ is noted as an interrupt.
    fn next_terminal_key() -> Option<Key> {
        while event::poll(Duration::ZERO).unwrap_or(false) {
            match event::read() {
                Ok(event) => {
                    if let Some(key) = key_of(&event) {
                        if key == Key::Interrupt {
                            signals::note_interrupt();
                        }
                        return Some(key);
                    }
                }
                Err(_) => return Some(Key::EndOfInput),
            }
        }
        None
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

/// The key a piped byte stands for, `None` for a byte that is ignored.
fn key_of_byte(byte: u8) -> Option<Key> {
    match byte {
        b'\n' | b'\r' => Some(Key::Enter),
        b' ' => Some(Key::Space),
        0x1b => Some(Key::Escape),
        0x03 | 0x1c => Some(Key::Interrupt),
        0x04 => Some(Key::EndOfInput),
        0x21..=0x7e => Some(Key::Char(char::from(byte))),
        _ => None,
    }
}

/// The key of a terminal event, `None` for an event that is not a key press
/// or a key that is ignored (see the module documentation).
fn key_of(event: &Event) -> Option<Key> {
    let Event::Key(key) = event else { return None };
    if key.kind != KeyEventKind::Press {
        return None;
    }
    let chord = KeyModifiers::CONTROL
        | KeyModifiers::ALT
        | KeyModifiers::SUPER
        | KeyModifiers::HYPER
        | KeyModifiers::META;
    match key.code {
        // Ctrl-\ arrives as Ctrl-4 from a terminal that sends the control byte.
        KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::CONTROL) => {
            match c.to_ascii_lowercase() {
                'c' | '\\' | '4' => Some(Key::Interrupt),
                'd' => Some(Key::EndOfInput),
                _ => None,
            }
        }
        _ if key.modifiers.intersects(chord) => None,
        KeyCode::Char(' ') => Some(Key::Space),
        KeyCode::Char(c) if !c.is_control() => Some(Key::Char(c)),
        KeyCode::Enter => Some(Key::Enter),
        KeyCode::Esc => Some(Key::Escape),
        _ => None,
    }
}

impl Console for TerminalConsole {
    fn say(&mut self, text: &str) {
        let mut out = io::stdout().lock();
        // A closed pipe or a full disk must not stop a read half way.
        let _ = out.write_all(Self::terminal_text(text).as_bytes());
        let _ = out.flush();
        if !text.is_empty() {
            MID_LINE.store(!text.ends_with('\n'), Ordering::Relaxed);
        }
    }

    fn warn(&mut self, text: &str) {
        let mut err = io::stderr().lock();
        let _ = err.write_all(log_line_start().as_bytes());
        let _ = err.write_all(Self::terminal_text(text).as_bytes());
        let _ = err.write_all(line_ending().as_bytes());
    }

    fn discard_pending_keys(&mut self) {
        // What is piped in is meant for the prompts: it is not type-ahead.
        self.ensure_raw();
        if self.keyboard {
            while Self::next_terminal_key().is_some_and(|key| key != Key::Interrupt) {}
        }
    }

    fn poll_key(&mut self, phase: Phase) -> Option<Key> {
        if signals::interrupted() {
            return Some(Key::Interrupt);
        }
        self.ensure_raw();
        if self.keyboard { Self::next_terminal_key() } else { self.piped_keys().poll(phase) }
    }

    fn wait_key(&mut self) -> Key {
        self.ensure_raw();
        if !self.keyboard {
            return self.piped_keys().wait();
        }
        loop {
            if signals::interrupted() {
                return Key::Interrupt;
            }
            if let Some(key) = Self::next_terminal_key() {
                return key;
            }
            thread::sleep(KEY_POLL_INTERVAL);
        }
    }

    fn interrupt_requested(&mut self) -> bool {
        signals::interrupted()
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
        assert_eq!(
            key_of(&press(KeyCode::Char('R'), KeyModifiers::SHIFT)),
            Some(Key::Char('R')),
            "a capital is a character"
        );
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
    fn control_chords_interrupt_end_the_input_or_are_ignored() {
        let control = KeyModifiers::CONTROL;
        assert_eq!(key_of(&press(KeyCode::Char('c'), control)), Some(Key::Interrupt));
        assert_eq!(key_of(&press(KeyCode::Char('\\'), control)), Some(Key::Interrupt));
        assert_eq!(key_of(&press(KeyCode::Char('4'), control)), Some(Key::Interrupt), "Ctrl-\\");
        assert_eq!(key_of(&press(KeyCode::Char('d'), control)), Some(Key::EndOfInput));
        for ignored in ['z', 'a', 'j', 's', 'r', ' '] {
            assert_eq!(key_of(&press(KeyCode::Char(ignored), control)), None, "Ctrl-{ignored}");
        }
        assert_eq!(key_of(&press(KeyCode::Char('s'), KeyModifiers::ALT)), None, "Alt-s");
        assert_eq!(key_of(&press(KeyCode::Enter, KeyModifiers::ALT)), None, "Alt-Return");
        let none = KeyModifiers::NONE;
        for code in [
            KeyCode::Up,
            KeyCode::Left,
            KeyCode::F(1),
            KeyCode::Tab,
            KeyCode::Backspace,
            KeyCode::Home,
            KeyCode::Delete,
        ] {
            assert_eq!(key_of(&press(code, none)), None, "{code:?}");
        }
    }

    #[test]
    fn piped_bytes_become_keys() {
        assert_eq!(key_of_byte(b'\n'), Some(Key::Enter));
        assert_eq!(key_of_byte(b'\r'), Some(Key::Enter));
        assert_eq!(key_of_byte(b' '), Some(Key::Space));
        assert_eq!(key_of_byte(0x1b), Some(Key::Escape));
        assert_eq!(key_of_byte(0x03), Some(Key::Interrupt));
        assert_eq!(key_of_byte(0x1c), Some(Key::Interrupt));
        assert_eq!(key_of_byte(0x04), Some(Key::EndOfInput));
        assert_eq!(key_of_byte(b'q'), Some(Key::Char('q')));
        for ignored in [0x00, b'\t', 0x1a, 0x7f, 0xc3] {
            assert_eq!(key_of_byte(ignored), None, "{ignored:#x}");
        }
    }

    /// Piped keys for the later prompts stay queued while a sheet is read.
    #[test]
    fn a_read_takes_only_an_abort_key_from_the_front_of_the_pipe() {
        let (sender, receiver) = mpsc::channel();
        let mut keys = PipedKeys { receiver, queue: VecDeque::new(), ended: false };
        for key in [Key::Enter, Key::Enter, Key::Char('q')] {
            sender.send(key).unwrap();
        }
        assert_eq!(keys.poll(Phase::Start), Some(Key::Enter), "sheet 1 starts");
        assert_eq!(keys.poll(Phase::Read), None, "Return waits for sheet 2");
        assert_eq!(keys.poll(Phase::Read), None);
        assert_eq!(keys.poll(Phase::Start), Some(Key::Enter), "sheet 2 starts");
        assert_eq!(keys.poll(Phase::Read), Some(Key::Char('q')), "q aborts sheet 2");
        drop(sender);
        assert_eq!(keys.poll(Phase::Start), None, "the end of the input: wait for the button");
        assert!(keys.ended);
        assert_eq!(keys.wait(), Key::EndOfInput, "a question gives up");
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

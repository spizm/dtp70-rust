//! The operator's side of a session: prompts out, single key presses in.
//!
//! Every flow of the command talks to a [`Console`], never to the terminal
//! directly, so that a test can answer the prompts from a script
//! ([`ScriptedConsole`]) and the real one ([`crate::terminal::TerminalConsole`])
//! can own the raw terminal mode. [`ConsoleOperator`] adapts a console to the
//! driver's [`Operator`]: while the driver waits for a sheet to start, Return
//! or space starts it; while it reads, `q` or Esc abort.
//!
//! A key the console ignores (an arrow, a control chord) never reaches the
//! command: a question goes on waiting for a key it knows.

use std::collections::VecDeque;

use dtp70::{Armed, Measuring, Operator};

/// A key press, as far as the command distinguishes keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// Return or Enter.
    Enter,
    /// The space bar.
    Space,
    /// Esc.
    Escape,
    /// Ctrl-C or Ctrl-\\, or an interrupt or termination signal the program
    /// was sent: the program releases the instrument first, then stops.
    Interrupt,
    /// Any other printable character.
    Char(char),
    /// There is nothing more to read: Ctrl-D was typed, or piped input has
    /// ended. Treated as giving up wherever it is read.
    EndOfInput,
}

impl Key {
    /// Whether the key gives up: `q`, `Q`, Esc, Ctrl-C, Ctrl-\\, or the end
    /// of input.
    #[must_use]
    pub fn is_abort(self) -> bool {
        matches!(self, Self::Char('q' | 'Q') | Self::Escape | Self::Interrupt | Self::EndOfInput)
    }

    /// Whether the key starts a sheet: Return or space.
    #[must_use]
    pub fn is_trigger(self) -> bool {
        matches!(self, Self::Enter | Self::Space)
    }

    /// Whether the key is the given letter, in either case.
    #[must_use]
    pub fn is_letter(self, letter: char) -> bool {
        matches!(self, Self::Char(c) if c.eq_ignore_ascii_case(&letter))
    }
}

/// What the driver is doing when it polls for a key.
///
/// The terminal ignores it: a key typed is a key typed. A scripted console
/// uses it to offer each key of its script where the script's author meant it
/// to be typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Waiting for a sheet to start: Return or space triggers, `q` gives up.
    Start,
    /// Reading a sheet: `q` aborts the page.
    Read,
}

/// A terminal as the command uses it. See the module documentation.
pub trait Console {
    /// Writes dialogue to standard output: the prompts and the messages
    /// about the read. A write that fails is ignored.
    fn say(&mut self, text: &str);

    /// Writes a line to standard error.
    fn warn(&mut self, text: &str);

    /// Drops the keys typed so far, so that an old key does not answer the
    /// next question.
    fn discard_pending_keys(&mut self);

    /// The key pressed since the last call, if any. Returns at once. `phase`
    /// says why the driver asks: while a sheet is read
    /// ([`Phase::Read`]), a console whose keys are queued for later prompts
    /// (piped input) gives only an abort key and keeps the others. `None`
    /// also once the input has ended: a sheet then starts with the
    /// instrument's button only.
    fn poll_key(&mut self, phase: Phase) -> Option<Key>;

    /// Waits for a key: the answer to a question. Returns
    /// [`Key::EndOfInput`] once the input has ended (a pipe or file with
    /// nothing more), [`Key::Interrupt`] once the program is interrupted.
    fn wait_key(&mut self) -> Key;

    /// Whether the user has asked the program to stop (an interrupt or
    /// termination signal, or Ctrl-C), asked where no key is read: before
    /// the instrument is opened and once its session has started.
    fn interrupt_requested(&mut self) -> bool;
}

impl<K: Console + ?Sized> Console for &mut K {
    fn say(&mut self, text: &str) {
        (**self).say(text);
    }

    fn warn(&mut self, text: &str) {
        (**self).warn(text);
    }

    fn discard_pending_keys(&mut self) {
        (**self).discard_pending_keys();
    }

    fn poll_key(&mut self, phase: Phase) -> Option<Key> {
        (**self).poll_key(phase)
    }

    fn wait_key(&mut self) -> Key {
        (**self).wait_key()
    }

    fn interrupt_requested(&mut self) -> bool {
        (**self).interrupt_requested()
    }
}

/// The driver's [`Operator`] for a console: the keyboard starts and aborts.
///
/// - While the driver waits for a sheet to start ([`Operator::armed`]),
///   Return or space triggers, and `q`, Esc or Ctrl-C give up. The
///   instrument's button triggers as well; the driver polls it itself.
/// - Between the steps of a read ([`Operator::measuring`]), `q`, Esc or
///   Ctrl-C abort the page: the lamp is switched off and the sheet ejected.
///
/// Any other key the console gives is dropped.
#[derive(Debug)]
pub struct ConsoleOperator<'a, K: Console + ?Sized> {
    console: &'a mut K,
}

impl<'a, K: Console + ?Sized> ConsoleOperator<'a, K> {
    /// An operator that reads its keys from `console`.
    pub fn new(console: &'a mut K) -> Self {
        Self { console }
    }
}

impl<K: Console + ?Sized> Operator for ConsoleOperator<'_, K> {
    fn armed(&mut self) -> Armed {
        match self.console.poll_key(Phase::Start) {
            Some(key) if key.is_abort() => Armed::Abort,
            Some(key) if key.is_trigger() => Armed::Trigger,
            _ => Armed::Wait,
        }
    }

    /// Always `true`: without a keyboard the instrument's button still
    /// triggers, and the trigger mode of a read is "operator or button".
    fn can_trigger(&self) -> bool {
        true
    }

    fn measuring(&mut self) -> Measuring {
        match self.console.poll_key(Phase::Read) {
            Some(key) if key.is_abort() => Measuring::Abort,
            _ => Measuring::Continue,
        }
    }
}

/// What a [`ScriptedConsole`] was asked to do, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transcript {
    /// Text written to standard output.
    Said(String),
    /// A line written to standard error.
    Warned(String),
    /// The keys typed so far were dropped.
    KeysDiscarded,
}

/// How a scripted key is offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Offer {
    /// To a poll of this phase, after this many polls of it that find nothing.
    Poll(Phase, usize),
    /// To a question only.
    Answer,
}

/// A console that answers from a script, for tests and demonstrations.
///
/// The script is a queue of keys, each typed at the moment its place in the
/// queue comes and the driver is doing what the key is for:
///
/// - [`start`](Self::start): typed while the driver waits for a sheet to
///   start, after a number of polls that find nothing
///   ([`start_after`](Self::start_after)). Return or space starts the sheet,
///   `q` gives up. The driver polls every 250 ms of the instrument's time.
/// - [`during_read`](Self::during_read): typed while a sheet is being read,
///   after a number of polls (the driver polls between the steps of a read).
///   `q` aborts the page.
/// - [`answer`](Self::answer): the answer to a question (after an error, or
///   about a wrong sheet).
///
/// A question takes the next key of the queue whatever its kind; an
/// exhausted script answers [`Key::EndOfInput`], as ended piped input does,
/// and polls find nothing, so that a sheet then waits for the instrument's
/// button. A key not due yet holds back the keys behind it, as time does.
///
/// An interrupt outside the keys ([`Console::interrupt_requested`]) is
/// scripted with [`interrupt_after`](Self::interrupt_after).
#[derive(Debug, Default)]
pub struct ScriptedConsole {
    script: VecDeque<(Offer, Key)>,
    empty_polls_left: Option<usize>,
    /// Everything the command did to the console.
    pub transcript: Vec<Transcript>,
    polls: usize,
    /// Interrupt checks left before the interrupt, if one is scripted.
    checks_before_interrupt: Option<usize>,
}

impl ScriptedConsole {
    /// A console with an empty script.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Scripts an interrupt: [`Console::interrupt_requested`] answers `false`
    /// `checks` times, then `true` for good.
    #[must_use]
    pub fn interrupt_after(mut self, checks: usize) -> Self {
        self.checks_before_interrupt = Some(checks);
        self
    }

    /// Appends a key typed at the next wait for a sheet to start.
    #[must_use]
    pub fn start(self, key: Key) -> Self {
        self.start_after(0, key)
    }

    /// Appends a key typed at a wait for a sheet to start, after `polls`
    /// polls that find nothing.
    #[must_use]
    pub fn start_after(mut self, polls: usize, key: Key) -> Self {
        self.script.push_back((Offer::Poll(Phase::Start, polls), key));
        self
    }

    /// Appends a key typed during a read, after `polls` polls that find
    /// nothing.
    #[must_use]
    pub fn during_read(mut self, polls: usize, key: Key) -> Self {
        self.script.push_back((Offer::Poll(Phase::Read, polls), key));
        self
    }

    /// Appends the answer to a question.
    #[must_use]
    pub fn answer(mut self, key: Key) -> Self {
        self.script.push_back((Offer::Answer, key));
        self
    }

    /// Everything written to standard output, in one string.
    #[must_use]
    pub fn said(&self) -> String {
        self.transcript
            .iter()
            .filter_map(|entry| match entry {
                Transcript::Said(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Every line written to standard error.
    #[must_use]
    pub fn warned(&self) -> Vec<&str> {
        self.transcript
            .iter()
            .filter_map(|entry| match entry {
                Transcript::Warned(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// How many keys of the script have not been taken.
    #[must_use]
    pub fn keys_left(&self) -> usize {
        self.script.len()
    }

    /// How many times the driver polled for a key.
    #[must_use]
    pub fn polls(&self) -> usize {
        self.polls
    }
}

impl Console for ScriptedConsole {
    fn say(&mut self, text: &str) {
        self.transcript.push(Transcript::Said(text.to_owned()));
    }

    fn warn(&mut self, text: &str) {
        self.transcript.push(Transcript::Warned(text.to_owned()));
    }

    fn discard_pending_keys(&mut self) {
        self.transcript.push(Transcript::KeysDiscarded);
    }

    fn poll_key(&mut self, phase: Phase) -> Option<Key> {
        self.polls += 1;
        let &(Offer::Poll(due_in, delay), key) = self.script.front()? else {
            return None;
        };
        if due_in != phase {
            return None;
        }
        let left = self.empty_polls_left.get_or_insert(delay);
        if *left > 0 {
            *left -= 1;
            return None;
        }
        self.empty_polls_left = None;
        self.script.pop_front();
        Some(key)
    }

    fn wait_key(&mut self) -> Key {
        self.empty_polls_left = None;
        self.script.pop_front().map_or(Key::EndOfInput, |(_, key)| key)
    }

    fn interrupt_requested(&mut self) -> bool {
        match &mut self.checks_before_interrupt {
            None => false,
            Some(0) => true,
            Some(left) => {
                *left -= 1;
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_classified() {
        assert!(Key::Char('q').is_abort() && Key::Char('Q').is_abort());
        assert!(Key::Escape.is_abort() && Key::Interrupt.is_abort() && Key::EndOfInput.is_abort());
        assert!(!Key::Enter.is_abort() && !Key::Char('x').is_abort());
        assert!(Key::Enter.is_trigger() && Key::Space.is_trigger() && !Key::Char('a').is_trigger());
        assert!(Key::Char('R').is_letter('r') && !Key::Char('s').is_letter('r'));
    }

    #[test]
    fn the_operator_triggers_and_aborts_by_key() {
        let mut console = ScriptedConsole::new()
            .start_after(2, Key::Enter)
            .start(Key::Char('x'))
            .during_read(0, Key::Char('q'))
            .during_read(0, Key::Space)
            .answer(Key::Char('s'));
        let mut operator = ConsoleOperator::new(&mut console);
        assert!(operator.can_trigger());
        assert_eq!(operator.armed(), Armed::Wait);
        assert_eq!(operator.armed(), Armed::Wait);
        assert_eq!(operator.armed(), Armed::Trigger);
        assert_eq!(operator.armed(), Armed::Wait, "another key is dropped");
        assert_eq!(operator.measuring(), Measuring::Abort);
        assert_eq!(operator.measuring(), Measuring::Continue, "a trigger key does not abort");
        assert_eq!(operator.measuring(), Measuring::Continue, "an answer is not offered to a poll");
    }

    #[test]
    fn a_scripted_interrupt_comes_after_its_checks() {
        let mut console = ScriptedConsole::new();
        assert!(!console.interrupt_requested());
        let mut console = ScriptedConsole::new().interrupt_after(2);
        assert!(!console.interrupt_requested() && !console.interrupt_requested());
        assert!(console.interrupt_requested() && console.interrupt_requested());
    }

    #[test]
    fn a_question_takes_the_next_key_whatever_its_delay() {
        let mut console =
            ScriptedConsole::new().start_after(5, Key::Char('s')).answer(Key::Char('t'));
        assert_eq!(console.wait_key(), Key::Char('s'));
        assert_eq!(console.wait_key(), Key::Char('t'));
        assert_eq!(console.wait_key(), Key::EndOfInput);
        assert!(ScriptedConsole::new().poll_key(Phase::Start).is_none());
    }
}

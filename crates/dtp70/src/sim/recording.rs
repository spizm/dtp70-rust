//! What the instrument received, in order, and the reference sequence's text format.
//!
//! [`Recording::sequence_lines`] writes the lines of `../dtp70/driver/test/letter-sequence.txt`
//! (without its header comment): every frame numbered from 1 (`    1  MN`), payloads shown
//! by their length (`VI 1`, `FS 400`, `GC 0 1280`, `AS 540 189 2 0`, `MH 187 1146`), a
//! `*` after a stream, `      (wait 50 ms)` for every sleep of the clock and `# text` for
//! a note.

use std::fmt;
use std::time::Duration;

use crate::protocol::command::Mnemonic;
use crate::protocol::frame::STREAM_ID;
use crate::transport::TransportError;
use crate::units::{XTicks, YTicks};

/// A well-formed frame the instrument received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedCommand {
    /// Its number, from 1, among the frames received.
    pub number: u32,
    /// The virtual time it arrived.
    pub at: Duration,
    /// The reply id it asked for (0x02 command, 0x06 stream).
    pub reply_id: u8,
    /// The two mnemonic letters.
    pub letters: [u8; 2],
    /// The payload.
    pub payload: Vec<u8>,
    /// Head X when it arrived.
    pub x: XTicks,
    /// Paper Y when it arrived.
    pub y: YTicks,
}

impl ReceivedCommand {
    /// Whether it has this mnemonic.
    #[must_use]
    pub fn is(&self, mnemonic: Mnemonic) -> bool {
        self.letters == mnemonic.letters()
    }

    /// Whether it was sent as a stream (reply id 0x06).
    #[must_use]
    pub const fn is_stream(&self) -> bool {
        self.reply_id == STREAM_ID
    }

    /// The mnemonic as text.
    #[must_use]
    pub fn mnemonic_text(&self) -> String {
        self.letters.iter().map(|&byte| char::from(byte)).collect()
    }

    /// The reference sequence's text of the frame, unnumbered: the mnemonic, then the
    /// payload by its length (1 byte: u8; 2: u16; 4: two u16; 6: u16 u16 u8 u8; 8: two
    /// i32; otherwise its length in bytes), then ` *` for a stream.
    #[must_use]
    pub fn text(&self) -> String {
        let mnemonic = self.mnemonic_text();
        let u16_at = |at: usize| {
            let bytes =
                self.payload.get(at..at + 2).and_then(|bytes| <[u8; 2]>::try_from(bytes).ok());
            bytes.map_or(0, u16::from_be_bytes)
        };
        let i32_at = |at: usize| {
            let bytes =
                self.payload.get(at..at + 4).and_then(|bytes| <[u8; 4]>::try_from(bytes).ok());
            bytes.map_or(0, i32::from_be_bytes)
        };
        let byte_at = |at: usize| self.payload.get(at).copied().unwrap_or(0);
        let mut text = match self.payload.len() {
            0 => mnemonic,
            1 => format!("{mnemonic} {}", byte_at(0)),
            2 => format!("{mnemonic} {}", u16_at(0)),
            4 => format!("{mnemonic} {} {}", u16_at(0), u16_at(2)),
            6 => format!("{mnemonic} {} {} {} {}", u16_at(0), u16_at(2), byte_at(4), byte_at(5)),
            8 => format!("{mnemonic} {} {}", i32_at(0), i32_at(4)),
            length => format!("{mnemonic} ({length} bytes)"),
        };
        if self.is_stream() {
            text.push_str(" *");
        }
        text
    }
}

impl fmt::Display for ReceivedCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text())
    }
}

/// One entry of the recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// A frame the instrument received whole.
    Command(ReceivedCommand),
    /// A sleep of the clock.
    Wait(Duration),
    /// A note added by the test (a phase of the driver, say).
    Note(String),
    /// Bytes written that did not reach the instrument as a frame: a failed or short
    /// write (with the error, if the write failed), or bytes the instrument could not
    /// take as a frame.
    Unframed {
        /// When.
        at: Duration,
        /// The bytes written.
        bytes: Vec<u8>,
        /// The write's error.
        error: Option<TransportError>,
    },
}

/// Everything the instrument received, the clock's sleeps and the notes, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recording {
    entries: Vec<Entry>,
}

impl Recording {
    pub(crate) fn push(&mut self, entry: Entry) {
        self.entries.push(entry);
    }

    /// Every entry, in order.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The frames received, in order.
    pub fn commands(&self) -> impl Iterator<Item = &ReceivedCommand> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Command(command) => Some(command),
            Entry::Wait(_) | Entry::Note(_) | Entry::Unframed { .. } => None,
        })
    }

    /// The frames received as the reference sequence's unnumbered text (`"MH 187 1146"`).
    #[must_use]
    pub fn command_texts(&self) -> Vec<String> {
        self.commands().map(ReceivedCommand::text).collect()
    }

    /// How many frames with this mnemonic were received.
    #[must_use]
    pub fn count(&self, mnemonic: Mnemonic) -> usize {
        self.commands().filter(|command| command.is(mnemonic)).count()
    }

    /// The reference sequence's lines: numbered frames, waits and notes. Bytes that did
    /// not form a frame are left out.
    #[must_use]
    pub fn sequence_lines(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Command(command) => {
                    Some(format!("{:5}  {}", command.number, command.text()))
                }
                Entry::Wait(duration) => Some(format!("      (wait {})", wait_text(*duration))),
                Entry::Note(text) => Some(format!("# {text}")),
                Entry::Unframed { .. } => None,
            })
            .collect()
    }
}

/// A wait in whole milliseconds, or with a fraction where it has one.
fn wait_text(duration: Duration) -> String {
    if duration.subsec_nanos().is_multiple_of(1_000_000) {
        format!("{} ms", duration.as_millis())
    } else {
        format!("{} ms", duration.as_secs_f64() * 1000.0)
    }
}

impl fmt::Display for Recording {
    /// The sequence lines, one per line.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for line in self.sequence_lines() {
            writeln!(f, "{line}")?;
        }
        Ok(())
    }
}

/// What the instrument received that the driver must never send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViolationKind {
    /// A well-formed frame whose form (mnemonic, payload length, values, reply id) is not
    /// on the driver's allow list (`../dtp70/docs/command-reference.md` section 11). A
    /// write form is not carried out; the sim answers status 0x01.
    NotOnAllowList,
    /// A lone 0x0D byte where a frame should start (answered on id 0x0D, status 0x01).
    LoneCarriageReturn,
    /// A frame whose declared size no command has: the instrument waits for it forever.
    ImplausibleSize,
    /// A frame whose last byte is not 0x0D: the instrument is out of step for good.
    MissingTerminator,
    /// A write that ended inside a frame: the instrument waits for the rest.
    IncompleteFrame,
}

/// A frame (or bytes) the driver must never send, as the simulated instrument saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// When.
    pub at: Duration,
    /// What is wrong.
    pub kind: ViolationKind,
    /// The bytes.
    pub bytes: Vec<u8>,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    fn command(number: u32, reply_id: u8, letters: [u8; 2], payload: &[u8]) -> Entry {
        Entry::Command(ReceivedCommand {
            number,
            at: Duration::ZERO,
            reply_id,
            letters,
            payload: payload.to_vec(),
            x: XTicks::ZERO,
            y: YTicks::ZERO,
        })
    }

    #[test]
    fn lines_have_the_reference_format() {
        // Lines of ../dtp70/driver/test/letter-sequence.txt.
        let mut recording = Recording::default();
        recording.push(Entry::Note("init".to_owned()));
        recording.push(command(1, 2, *b"MN", &[]));
        recording.push(command(2, 2, *b"VI", &[1]));
        recording.push(command(6, 2, *b"FS", &[0x01, 0x90]));
        recording.push(command(57, 2, *b"GC", &[0, 0, 0x05, 0x00]));
        recording.push(command(72, 2, *b"MH", &[0, 0, 0, 187, 0, 0, 0x04, 0x7A]));
        recording.push(command(73, 6, *b"AS", &[0x02, 0x1C, 0, 189, 2, 0]));
        recording.push(Entry::Wait(Duration::from_millis(50)));
        recording.push(command(76, 2, *b"MH", &[0, 0, 0x02, 0x58, 0xFF, 0xFF, 0xFF, 0x43]));
        recording.push(command(89, 6, *b"CS", &[0, 1]));
        recording.push(command(124, 6, *b"MS", &[0xFF, 0xFF, 0xFD, 0xA9, 0, 0, 0, 0]));
        recording.push(command(125, 2, *b"MR", &[]));
        recording.push(Entry::Unframed { at: Duration::ZERO, bytes: vec![1], error: None });
        assert_eq!(
            recording.sequence_lines(),
            [
                "# init",
                "    1  MN",
                "    2  VI 1",
                "    6  FS 400",
                "   57  GC 0 1280",
                "   72  MH 187 1146",
                "   73  AS 540 189 2 0 *",
                "      (wait 50 ms)",
                "   76  MH 600 -189",
                "   89  CS 1 *",
                "  124  MS -599 0 *",
                "  125  MR",
            ]
        );
        assert_eq!(recording.count(Mnemonic::Mh), 2);
        assert_eq!(recording.command_texts().first().unwrap(), "MN");
        assert_eq!(wait_text(Duration::from_micros(12_500)), "12.5 ms");
        assert!(recording.to_string().starts_with("# init\n    1  MN\n"));
    }
}

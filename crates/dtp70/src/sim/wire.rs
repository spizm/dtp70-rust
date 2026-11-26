//! The instrument's side of the wire: taking frames from the bytes written, and queueing
//! frames for the host to read in packets.
//!
//! Frames are parsed here from raw bytes, by the firmware's rule (the size field), and
//! not with the driver's encoder, so that a mistake in the driver's encoding shows up as
//! a malformed or unexpected frame instead of being mirrored.

use std::collections::VecDeque;
use std::time::Duration;

use crate::protocol::frame::TERMINATOR;
use crate::transport::PACKET_SIZE;

/// Bytes of a received frame's header: id, size, mnemonic.
const HEADER_BYTES: usize = 7;

/// The largest payload the simulated firmware waits for, bytes. Every command's payload
/// is at most 8 bytes; a larger declared size is taken as the firmware takes it: it keeps
/// counting bytes that never come (stray ASCII such as `GI\r`, read as a header, declares
/// about 1.2 GB).
const MAX_PAYLOAD: u32 = 256;

/// A frame the firmware took from its input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InputFrame {
    pub(crate) reply_id: u8,
    pub(crate) letters: [u8; 2],
    pub(crate) payload: Vec<u8>,
    pub(crate) bytes: Vec<u8>,
}

/// What the firmware's receiver makes of its input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Received {
    /// A whole frame.
    Frame(InputFrame),
    /// A lone 0x0D where a frame should start.
    LoneCarriageReturn,
    /// A frame whose declared size is impossible: the firmware now waits forever.
    ImplausibleSize(Vec<u8>),
    /// A frame of the declared size whose last byte is not 0x0D.
    MissingTerminator(Vec<u8>),
}

/// The firmware's input buffer: frames are taken by their size field.
#[derive(Debug, Clone, Default)]
pub(crate) struct Receiver {
    buffer: Vec<u8>,
}

impl Receiver {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// Bytes held that do not form a whole frame yet.
    pub(crate) fn pending(&self) -> &[u8] {
        &self.buffer
    }

    pub(crate) fn clear(&mut self) {
        self.buffer.clear();
    }

    /// Takes the next thing from the input, if there is a whole one.
    pub(crate) fn next(&mut self) -> Option<Received> {
        if self.buffer.first() == Some(&TERMINATOR) {
            self.buffer.remove(0);
            return Some(Received::LoneCarriageReturn);
        }
        let (&[reply_id, s0, s1, s2, s3, first, second], _) =
            self.buffer.split_first_chunk::<HEADER_BYTES>()?;
        let size = u32::from_be_bytes([s0, s1, s2, s3]);
        if size > MAX_PAYLOAD {
            return Some(Received::ImplausibleSize(std::mem::take(&mut self.buffer)));
        }
        let total = HEADER_BYTES + usize::try_from(size).ok()? + 1;
        let frame = self.buffer.get(..total)?.to_vec();
        self.buffer.drain(..total);
        if frame.last() != Some(&TERMINATOR) {
            return Some(Received::MissingTerminator(frame));
        }
        let payload = frame.get(HEADER_BYTES..total - 1).unwrap_or_default().to_vec();
        Some(Received::Frame(InputFrame {
            reply_id,
            letters: [first, second],
            payload,
            bytes: frame,
        }))
    }
}

/// The bytes of a frame the instrument sends: id, size, status, payload.
pub(crate) fn frame(reply_id: u8, status: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(6 + payload.len());
    bytes.push(reply_id);
    bytes.extend_from_slice(&u32::try_from(payload.len()).unwrap_or(u32::MAX).to_be_bytes());
    bytes.push(status);
    bytes.extend_from_slice(payload);
    bytes
}

/// Event token: a stream starts.
pub(crate) const TOKEN_STREAM_START: u8 = 1;
/// Event token: a stream ended normally.
pub(crate) const TOKEN_STREAM_END: u8 = 2;
/// Event token: the button was pressed.
pub(crate) const TOKEN_BUTTON_PRESSED: u8 = 3;
/// Event token: the button was held.
pub(crate) const TOKEN_BUTTON_HELD: u8 = 4;
/// Event token: the lamp went off.
pub(crate) const TOKEN_LAMP_OFF: u8 = 5;
/// Event token: right behind every reply and stream.
pub(crate) const TOKEN_AFTER_REPLY: u8 = 6;

/// An event frame: status 0x7F, one token byte.
pub(crate) fn event(reply_id: u8, token: u8) -> Vec<u8> {
    frame(reply_id, 0x7F, &[token])
}

/// A chunk of output: a frame (or raw bytes) and when it is ready to be read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Chunk {
    at: Duration,
    bytes: Vec<u8>,
    taken: usize,
}

/// The instrument's output, in the order it is sent, each chunk with the virtual time it
/// becomes available.
#[derive(Debug, Clone, Default)]
pub(crate) struct Output {
    chunks: VecDeque<Chunk>,
}

impl Output {
    /// Queues bytes ready at `at`, behind everything ready at or before `at`.
    pub(crate) fn push(&mut self, at: Duration, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let position = self.chunks.partition_point(|chunk| chunk.at <= at);
        self.chunks.insert(position, Chunk { at, bytes, taken: 0 });
    }

    /// When the next byte is ready, if any is queued.
    pub(crate) fn next_ready(&self) -> Option<Duration> {
        self.chunks.front().map(|chunk| chunk.at)
    }

    /// Fills one packet with bytes ready at `now`: across chunks when `across_frames`,
    /// else from one chunk only. Returns the length (0 if nothing is ready).
    pub(crate) fn take_packet(
        &mut self,
        now: Duration,
        across_frames: bool,
        packet: &mut [u8; PACKET_SIZE],
    ) -> usize {
        let mut length = 0;
        while length < PACKET_SIZE {
            let Some(chunk) = self.chunks.front_mut() else { break };
            if chunk.at > now {
                break;
            }
            let rest = chunk.bytes.get(chunk.taken..).unwrap_or_default();
            let count = rest.len().min(PACKET_SIZE - length);
            if let (Some(target), Some(source)) =
                (packet.get_mut(length..length + count), rest.get(..count))
            {
                target.copy_from_slice(source);
            }
            length += count;
            chunk.taken += count;
            if chunk.taken >= chunk.bytes.len() {
                self.chunks.pop_front();
                if !across_frames {
                    break;
                }
            } else {
                break;
            }
        }
        length
    }
}

/// The big-endian u16 at byte `at` of a payload, if the payload holds it.
pub(crate) fn u16_at(payload: &[u8], at: usize) -> Option<u16> {
    payload.get(at..)?.first_chunk().copied().map(u16::from_be_bytes)
}

/// The big-endian i32 at byte `at` of a payload, if the payload holds it.
pub(crate) fn i32_at(payload: &[u8], at: usize) -> Option<i32> {
    payload.get(at..)?.first_chunk().copied().map(i32::from_be_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_taken_by_their_size() {
        let mut receiver = Receiver::default();
        receiver.push(&[0x02, 0, 0, 0, 2, b'S', b'R', 0x00]);
        assert_eq!(receiver.next(), None);
        receiver.push(&[0x64, 0x0D, 0x0D]);
        let Some(Received::Frame(frame)) = receiver.next() else { panic!() };
        assert_eq!((frame.reply_id, frame.letters, frame.payload), (2, *b"SR", vec![0, 0x64]));
        assert_eq!(receiver.next(), Some(Received::LoneCarriageReturn));
        assert_eq!(receiver.next(), None);
        // ASCII taken for a header declares a huge payload.
        receiver.push(b"GI\rSV\r");
        assert_eq!(receiver.next(), None);
        // The next command's first byte completes a header declaring 0x490D5356 bytes.
        receiver.push(&[0x02]);
        assert!(matches!(receiver.next(), Some(Received::ImplausibleSize(_))));
        assert_eq!(receiver.pending(), []);
        receiver.push(&[0x02, 0, 0, 0, 0, b'X', b'Y', 0x00]);
        assert!(matches!(receiver.next(), Some(Received::MissingTerminator(_))));
    }

    #[test]
    fn packets_take_what_is_ready() {
        let mut output = Output::default();
        output.push(Duration::from_millis(10), frame(2, 0, &[1, 2, 3, 4]));
        output.push(Duration::from_millis(10), event(0xFF, 6));
        output.push(Duration::from_millis(20), frame(6, 0, &[0; 70]));
        output.push(Duration::from_millis(5), event(0xFF, 3));
        let mut packet = [0; PACKET_SIZE];
        assert_eq!(output.take_packet(Duration::ZERO, true, &mut packet), 0);
        // The press, the reply and event 6 in one packet.
        assert_eq!(output.take_packet(Duration::from_millis(10), true, &mut packet), 7 + 10 + 7);
        assert_eq!(packet[..7], event(0xFF, 3)[..]);
        assert_eq!(output.next_ready(), Some(Duration::from_millis(20)));
        assert_eq!(output.take_packet(Duration::from_millis(20), true, &mut packet), 64);
        assert_eq!(output.take_packet(Duration::from_millis(20), true, &mut packet), 12);
        assert_eq!(output.next_ready(), None);
        // Frame-aligned packets end at each frame.
        output.push(Duration::ZERO, frame(2, 0, &[]));
        output.push(Duration::ZERO, event(0xFF, 6));
        assert_eq!(output.take_packet(Duration::ZERO, false, &mut packet), 6);
        assert_eq!(output.take_packet(Duration::ZERO, false, &mut packet), 7);
    }
}

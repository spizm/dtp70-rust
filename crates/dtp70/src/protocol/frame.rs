//! Frames: encoding a request, and reassembling received frames from 64-byte packets.
//!
//! Host to device: `reply_id | size u32 | two mnemonic letters | payload | 0x0D`, where
//! `size` counts the payload only. Device to host: `reply_id | size u32 | status |
//! payload`. All integers are big endian. There is no checksum, sequence number or
//! escaping: the instrument frames purely by the size field, so a frame is always built
//! whole and sent in one write, and a received size that cannot be right means the
//! framing is lost.
//!
//! Frames and packets are unrelated: one packet can hold several frames, and one frame
//! can span many packets.

use super::command::{MAX_REQUEST_PAYLOAD, Request};
use super::status::{InstrumentStatus, STATUS_EVENT, STATUS_OK};

/// Reply id of a command and its reply.
pub(crate) const COMMAND_ID: u8 = 0x02;

/// Reply id of a measurement stream, its tokens and its data frames.
pub(crate) const STREAM_ID: u8 = 0x06;

/// Reply id of instrument events (button, lamp off, token 6).
pub(crate) const EVENT_ID: u8 = 0xFF;

/// Last byte of every frame sent, not counted in its size.
pub(crate) const TERMINATOR: u8 = 0x0D;

/// Bytes of a sent frame before the payload: reply id, size, mnemonic.
const REQUEST_HEADER_BYTES: usize = 7;

/// Bytes of a received frame before the payload: reply id, size, status.
const REPLY_HEADER_BYTES: usize = 6;

/// Largest declared payload of a received frame, bytes. The largest legal reply is the
/// `GC` blob, whose length is a u16, so a larger size means the framing is lost.
pub(crate) const MAX_REPLY_PAYLOAD: u32 = 0x10000 + 16;

/// Most bytes of a sent frame: the header, the largest payload, the terminator.
const MAX_REQUEST_FRAME: usize = REQUEST_HEADER_BYTES + MAX_REQUEST_PAYLOAD + 1;

/// A request's whole frame, built inline, ready for one write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodedFrame {
    bytes: [u8; MAX_REQUEST_FRAME],
    length: usize,
}

impl EncodedFrame {
    /// The frame's bytes.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        self.bytes.get(..self.length).unwrap_or_default()
    }
}

impl std::ops::Deref for EncodedFrame {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

/// Builds the whole frame of a request: reply id 0x06 for a stream, else 0x02; the
/// payload size; the mnemonic; the payload; the terminator.
#[must_use]
pub fn encode(request: &Request) -> EncodedFrame {
    let payload = request.payload();
    let reply_id = if request.is_stream() { STREAM_ID } else { COMMAND_ID };
    let [s0, s1, s2, s3] = payload.size().to_be_bytes();
    let [m0, m1] = request.mnemonic().letters();
    let mut bytes = [0; MAX_REQUEST_FRAME];
    let header = [reply_id, s0, s1, s2, s3, m0, m1];
    let parts = header.iter().chain(payload.iter()).chain(std::iter::once(&TERMINATOR));
    let mut length = 0;
    for (slot, byte) in bytes.iter_mut().zip(parts) {
        *slot = *byte;
        length += 1;
    }
    EncodedFrame { bytes, length }
}

/// The id a received frame is addressed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameKind {
    /// 0x02: a command's reply.
    Reply,
    /// 0x06: a measurement stream's token or data frame.
    Stream,
    /// 0xFF: an instrument event.
    Event,
    /// Any other id: a frame the driver does not expect (the unit answers a lone 0x0D
    /// on id 0x0D).
    Other(u8),
}

impl FrameKind {
    /// The kind of a reply id byte.
    #[must_use]
    pub const fn from_byte(byte: u8) -> Self {
        match byte {
            COMMAND_ID => Self::Reply,
            STREAM_ID => Self::Stream,
            EVENT_ID => Self::Event,
            other => Self::Other(other),
        }
    }

    /// The reply id byte.
    #[must_use]
    pub const fn byte(self) -> u8 {
        match self {
            Self::Reply => COMMAND_ID,
            Self::Stream => STREAM_ID,
            Self::Event => EVENT_ID,
            Self::Other(byte) => byte,
        }
    }
}

/// The status byte of a received frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameStatus {
    /// 0x00: success.
    Ok,
    /// 0x7F: the frame is an event or a stream token.
    Event,
    /// Any other byte: an error code. A byte without a documented meaning, 0x80 and
    /// above included, is [`InstrumentStatus::Unlisted`].
    Error(InstrumentStatus),
}

impl FrameStatus {
    /// The status of a status byte.
    #[must_use]
    pub fn from_byte(byte: u8) -> Self {
        match byte {
            STATUS_OK => Self::Ok,
            STATUS_EVENT => Self::Event,
            code => Self::Error(InstrumentStatus::from_code(code)),
        }
    }

    /// The status byte.
    #[must_use]
    pub const fn byte(self) -> u8 {
        match self {
            Self::Ok => STATUS_OK,
            Self::Event => STATUS_EVENT,
            Self::Error(status) => status.code(),
        }
    }

    /// Whether it is status 0x14, "aborted by user".
    #[must_use]
    pub const fn is_user_abort(self) -> bool {
        matches!(self, Self::Error(InstrumentStatus::UserAbort))
    }
}

/// A complete frame from the instrument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedFrame {
    /// The id it is addressed to.
    pub kind: FrameKind,
    /// Its status.
    pub status: FrameStatus,
    /// The payload.
    pub payload: Vec<u8>,
}

/// A frame declared a payload larger than any legal reply: the framing is lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a frame declared {declared_length} payload bytes")]
pub struct FramingLost {
    /// The declared payload size.
    pub declared_length: u32,
}

/// Reassembles frames from the packets read. Bytes left over after a frame are kept for
/// the next.
#[derive(Debug, Clone, Default)]
pub struct Reassembler {
    buffer: Vec<u8>,
}

impl Reassembler {
    /// An empty reassembler.
    #[must_use]
    pub const fn new() -> Self {
        Self { buffer: Vec::new() }
    }

    /// Appends the bytes of a packet.
    pub fn push(&mut self, packet: &[u8]) {
        self.buffer.extend_from_slice(packet);
    }

    /// Bytes held that do not yet form a complete frame, or that follow one.
    #[must_use]
    pub fn buffered(&self) -> usize {
        self.buffer.len()
    }

    /// Takes the complete frame at the start of the buffer, if there is one.
    ///
    /// # Errors
    ///
    /// [`FramingLost`] if the frame at the start declares a payload above 0x10000 + 16
    /// bytes, more than any legal reply (`MAX_REPLY_PAYLOAD`). The buffer is left as it is: nothing after it can be
    /// trusted.
    pub fn next_frame(&mut self) -> Result<Option<ReceivedFrame>, FramingLost> {
        let Some((&[reply_id, s0, s1, s2, s3, status], rest)) =
            self.buffer.split_first_chunk::<REPLY_HEADER_BYTES>()
        else {
            return Ok(None);
        };
        let declared_length = u32::from_be_bytes([s0, s1, s2, s3]);
        if declared_length > MAX_REPLY_PAYLOAD {
            return Err(FramingLost { declared_length });
        }
        // At most MAX_REPLY_PAYLOAD, so it fits a usize.
        let Ok(length) = usize::try_from(declared_length) else {
            return Err(FramingLost { declared_length });
        };
        let Some(payload) = rest.get(..length) else {
            return Ok(None);
        };
        let frame = ReceivedFrame {
            kind: FrameKind::from_byte(reply_id),
            status: FrameStatus::from_byte(status),
            payload: payload.to_vec(),
        };
        self.buffer.drain(..REPLY_HEADER_BYTES + length);
        Ok(Some(frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::command::{
        AlignmentScan, Command, GripSheet, HeadMove, LedState, MoveHead, ReadHeadPosition,
        ReadingCount, SampleRate, ScanDirection, SetHeadSpeed, SetLed, SetSampleRate,
        StreamCommand, TickOffset,
    };
    use crate::units::{HeadSpeed, XTicks, YTicks};

    fn bytes(request: impl Into<Request>) -> Vec<u8> {
        encode(&request.into()).to_vec()
    }

    #[test]
    fn encodes_frames_as_captured_from_the_unit() {
        // Byte for byte as captured from the unit.
        assert_eq!(bytes(Command::from(ReadHeadPosition)), [0x02, 0, 0, 0, 0, b'X', b'Y', 0x0D]);
        assert_eq!(
            bytes(Command::from(SetSampleRate(SampleRate::PerSecond100))),
            [0x02, 0, 0, 0, 2, b'S', b'R', 0x00, 0x64, 0x0D]
        );
        assert_eq!(bytes(Command::from(GripSheet)), [0x02, 0, 0, 0, 0, 0x47, 0x50, 0x0D]);
        // AS 540 189 dir 2 step 0, as captured from the unit.
        let scan = AlignmentScan::new(ScanDirection::Forward, 189).unwrap();
        assert_eq!(
            bytes(StreamCommand::Alignment(scan)),
            [0x06, 0, 0, 0, 6, b'A', b'S', 0x02, 0x1C, 0x00, 0xBD, 0x02, 0x00, 0x0D]
        );
    }

    #[test]
    fn encodes_moves_and_settings() {
        let head_move =
            HeadMove::new(TickOffset::new(XTicks::new(-275), YTicks::new(588))).unwrap();
        assert_eq!(
            bytes(Command::from(MoveHead(head_move))),
            [0x02, 0, 0, 0, 8, b'M', b'H', 0xFF, 0xFF, 0xFE, 0xED, 0, 0, 0x02, 0x4C, 0x0D]
        );
        assert_eq!(
            bytes(Command::from(SetHeadSpeed(HeadSpeed::DEFAULT_ROW_MAX))),
            [0x02, 0, 0, 0, 2, b'H', b'S', 0x02, 0x93, 0x0D]
        );
        assert_eq!(
            bytes(Command::from(SetLed(LedState::Error))),
            [0x02, 0, 0, 0, 1, b'I', b'S', 2, 0x0D]
        );
        assert_eq!(
            bytes(StreamCommand::Stationary(ReadingCount::new(25).unwrap())),
            [0x06, 0, 0, 0, 2, b'C', b'S', 0, 25, 0x0D]
        );
    }

    #[test]
    fn reassembles_several_frames_from_one_packet() {
        // The first-contact reply as captured from the unit: two frames in one packet.
        let mut reassembler = Reassembler::new();
        reassembler.push(&[0xFF, 0, 0, 0, 1, 0x7F, 6, 0x02, 0, 0, 0, 4, 0, 0, 0, 1, 0x12]);
        let event = reassembler.next_frame().unwrap().unwrap();
        assert_eq!(
            (event.kind, event.status, event.payload.as_slice()),
            (FrameKind::Event, FrameStatus::Event, &[6][..])
        );
        let reply = reassembler.next_frame().unwrap().unwrap();
        assert_eq!((reply.kind, reply.status), (FrameKind::Reply, FrameStatus::Ok));
        assert_eq!(reply.payload, [0, 0, 1, 0x12]);
        assert_eq!(reassembler.next_frame().unwrap(), None);
        assert_eq!(reassembler.buffered(), 0);
    }

    #[test]
    fn reassembles_a_frame_split_across_packets() {
        // A 1286-byte blob reply arrives in 21 packets.
        let mut wire = vec![0x02, 0, 0, 0x05, 0x00, 0x00];
        wire.extend((0..1280).map(|i| u8::try_from(i % 251).unwrap()));
        let mut reassembler = Reassembler::new();
        let mut frames = Vec::new();
        for packet in wire.chunks(64) {
            reassembler.push(packet);
            while let Some(frame) = reassembler.next_frame().unwrap() {
                frames.push(frame);
            }
        }
        assert_eq!(wire.chunks(64).count(), 21);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].payload.len(), 1280);
        assert_eq!(REPLY_HEADER_BYTES + frames[0].payload.len(), 1286);
        // A header split inside the size field.
        reassembler.push(&[0x02, 0, 0]);
        assert_eq!(reassembler.next_frame().unwrap(), None);
        reassembler.push(&[0, 1, 0]);
        assert_eq!(reassembler.next_frame().unwrap(), None);
        assert_eq!(reassembler.buffered(), 6);
        reassembler.push(&[9, 0xFF]);
        assert_eq!(reassembler.next_frame().unwrap().unwrap().payload, [9]);
        assert_eq!(reassembler.buffered(), 1);
    }

    #[test]
    fn header_bytes_round_trip() {
        for byte in 0..=u8::MAX {
            assert_eq!(FrameKind::from_byte(byte).byte(), byte);
            assert_eq!(FrameStatus::from_byte(byte).byte(), byte);
        }
        assert_eq!(FrameKind::from_byte(0x0D), FrameKind::Other(0x0D));
        assert_eq!(FrameStatus::from_byte(0x14), FrameStatus::Error(InstrumentStatus::UserAbort));
        assert_eq!(
            FrameStatus::from_byte(0x93),
            FrameStatus::Error(InstrumentStatus::Unlisted(0x93))
        );
        assert!(FrameStatus::from_byte(0x14).is_user_abort());
        assert!(!FrameStatus::from_byte(0x94).is_user_abort());
    }

    #[test]
    fn an_oversized_declared_length_is_lost_framing() {
        let mut reassembler = Reassembler::new();
        // The limit itself is accepted (and waits for its payload) ...
        reassembler.push(&[0x02, 0x00, 0x01, 0x00, 0x10, 0x00]);
        assert_eq!(reassembler.next_frame(), Ok(None));
        // ... one more is not.
        let mut reassembler = Reassembler::new();
        reassembler.push(&[0x02, 0x00, 0x01, 0x00, 0x11, 0x00]);
        assert_eq!(reassembler.next_frame(), Err(FramingLost { declared_length: 0x10011 }));
        // ASCII text read as a header declares a size far past the limit.
        let mut reassembler = Reassembler::new();
        reassembler.push(b"GI\rGI\r");
        assert!(reassembler.next_frame().is_err());
    }
}

//! The replies: their types, the length limits, and the decoding of each command form's
//! reply.

use std::fmt;
use std::time::Duration;

use super::{
    CommandForm, EjectSheet, GripSheet, MoveHead, MoveToLocation, ReadAlignmentDivisor, ReadBlob,
    ReadBlobSize, ReadChannelWavelength, ReadHeadPosition, ReadHeadSpeed, ReadLampCompensation,
    ReadLampMode, ReadLampTemperature, ReadLampUsage, ReadModelName, ReadPlaqueReflectance,
    ReadSampleRate, ReadScaleFactors, ReadSerialNumber, ReadUvRatio, ReadVersion,
    ReadWhiteBaseline, Reset, SetHeadSpeed, SetLampMode, SetLed, SetSampleRate, SwitchLampOff,
    TickOffset,
};
use crate::units::{Celsius, XTicks, YTicks};

/// Most bytes of a reply whose payload is not used (an action): longer is an error, as
/// the reply cannot be right.
const ACTION_REPLY_LIMIT: usize = 64;

/// Most bytes of the `MN` reply ("DTP70" and a NUL on the unit).
const MODEL_REPLY_LIMIT: usize = 63;

/// Most bytes of a `VI` or `SN` reply (35 at most on the unit).
const IDENTITY_REPLY_LIMIT: usize = 128;

/// A reply payload that cannot be the answer to its command. The session stays alive:
/// the frame was consumed whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReplyError {
    /// The reply has fewer bytes than the command's reply must have.
    #[error("{actual} bytes, expected {expected}")]
    Length {
        /// Bytes required.
        expected: usize,
        /// Bytes received.
        actual: usize,
    },
    /// The reply has more bytes than the command's reply can have.
    #[error("{actual} bytes, at most {limit} expected")]
    TooLong {
        /// Most bytes allowed.
        limit: usize,
        /// Bytes received.
        actual: usize,
    },
}

/// A text reply (`MN`, `VI`, `SN`), as received: ASCII, not reliably NUL terminated.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TextReply(Vec<u8>);

impl TextReply {
    /// The bytes as received.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// Whether the reply starts with `prefix` (for example `b"DTP70"` for the model).
    #[must_use]
    pub fn starts_with(&self, prefix: &[u8]) -> bool {
        self.0.starts_with(prefix)
    }

    /// The reply as a printable string: up to the first NUL, each byte that is not
    /// printable ASCII replaced by '.', trailing spaces removed.
    #[must_use]
    pub fn to_display_string(&self) -> String {
        let text: String = self
            .0
            .iter()
            .take_while(|&&byte| byte != 0)
            .map(
                |&byte| {
                    if byte == b' ' || byte.is_ascii_graphic() { char::from(byte) } else { '.' }
                },
            )
            .collect();
        text.trim_end_matches(' ').to_owned()
    }
}

impl fmt::Display for TextReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_display_string())
    }
}

/// The raw `SF` reply: mm per tick = value / 32768 for each axis. See
/// [`ScaleFactors::from_raw`](crate::units::ScaleFactors::from_raw).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RawScale {
    /// X, u16.
    pub x: u16,
    /// Y, u16.
    pub y: u16,
}

/// The head position `XY` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    /// Head X.
    pub x: XTicks,
    /// Paper Y.
    pub y: YTicks,
}

impl Position {
    /// The position moved by `offset`, each axis saturating.
    #[must_use]
    pub const fn saturating_add(self, offset: TickOffset) -> Self {
        Self { x: self.x.saturating_add(offset.x), y: self.y.saturating_add(offset.y) }
    }

    /// The position moved back by `offset`, each axis saturating.
    #[must_use]
    pub const fn saturating_sub(self, offset: TickOffset) -> Self {
        Self { x: self.x.saturating_sub(offset.x), y: self.y.saturating_sub(offset.y) }
    }

    /// Decodes an `XY` reply.
    ///
    /// # Errors
    ///
    /// [`ReplyError`] unless the reply is exactly 4 bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ReplyError> {
        let [x0, x1, y0, y1] = exact::<4>(payload)?;
        Ok(Self {
            x: XTicks::from(i16::from_be_bytes([x0, x1])),
            y: YTicks::from(i16::from_be_bytes([y0, y1])),
        })
    }
}

/// Requires a reply of exactly `N` bytes.
fn exact<const N: usize>(payload: &[u8]) -> Result<[u8; N], ReplyError> {
    <[u8; N]>::try_from(payload).map_err(|_| {
        if payload.len() > N {
            ReplyError::TooLong { limit: N, actual: payload.len() }
        } else {
            ReplyError::Length { expected: N, actual: payload.len() }
        }
    })
}

/// Accepts any reply up to `limit` bytes.
fn at_most(payload: &[u8], limit: usize) -> Result<&[u8], ReplyError> {
    if payload.len() > limit {
        Err(ReplyError::TooLong { limit, actual: payload.len() })
    } else {
        Ok(payload)
    }
}

macro_rules! fixed_reply {
    ($($name:ident => $reply:ty, $decode:expr;)*) => {
        $(
            impl CommandForm for $name {
                type Reply = $reply;

                fn decode_reply(&self, payload: &[u8]) -> Result<Self::Reply, ReplyError> {
                    $decode(payload)
                }
            }
        )*
    };
}

fixed_reply! {
    ReadModelName => TextReply,
        |payload| at_most(payload, MODEL_REPLY_LIMIT).map(|bytes| TextReply(bytes.to_vec()));
    ReadVersion => TextReply,
        |payload| at_most(payload, IDENTITY_REPLY_LIMIT).map(|bytes| TextReply(bytes.to_vec()));
    ReadSerialNumber => TextReply,
        |payload| at_most(payload, IDENTITY_REPLY_LIMIT).map(|bytes| TextReply(bytes.to_vec()));
    ReadScaleFactors => RawScale, |payload| {
        exact::<4>(payload).map(|[x0, x1, y0, y1]| RawScale {
            x: u16::from_be_bytes([x0, x1]),
            y: u16::from_be_bytes([y0, y1]),
        })
    };
    ReadChannelWavelength => u32, |payload| exact::<4>(payload).map(u32::from_be_bytes);
    ReadLampCompensation => u32, |payload| exact::<4>(payload).map(u32::from_be_bytes);
    ReadPlaqueReflectance => i32, |payload| exact::<4>(payload).map(i32::from_be_bytes);
    ReadUvRatio => u32, |payload| exact::<4>(payload).map(u32::from_be_bytes);
    ReadBlobSize => u16, |payload| exact::<2>(payload).map(u16::from_be_bytes);
    ReadLampTemperature => Celsius,
        |payload| exact::<2>(payload).map(|bytes| Celsius::from_lamp_count(u16::from_be_bytes(bytes)));
    ReadLampUsage => Duration, |payload| {
        exact::<4>(payload).map(|bytes| Duration::from_secs(u64::from(u32::from_be_bytes(bytes))))
    };
    ReadHeadPosition => Position, Position::decode;
    ReadHeadSpeed => u16, |payload| exact::<2>(payload).map(u16::from_be_bytes);
    ReadSampleRate => u16, |payload| exact::<2>(payload).map(u16::from_be_bytes);
    ReadLampMode => u8, |payload| exact::<1>(payload).map(u8::from_be_bytes);
    ReadAlignmentDivisor => u8, |payload| exact::<1>(payload).map(u8::from_be_bytes);
    ReadWhiteBaseline => u16, |payload| exact::<2>(payload).map(u16::from_be_bytes);
    SetLed => (), action;
    SetHeadSpeed => (), action;
    SetSampleRate => (), action;
    SetLampMode => (), action;
    SwitchLampOff => (), action;
    GripSheet => (), action;
    EjectSheet => (), action;
    Reset => (), action;
    MoveToLocation => (), action;
    MoveHead => (), action;
}

impl CommandForm for ReadBlob {
    type Reply = Vec<u8>;

    fn decode_reply(&self, payload: &[u8]) -> Result<Self::Reply, ReplyError> {
        let expected = usize::from(self.length);
        match payload.len() {
            length if length > expected => {
                Err(ReplyError::TooLong { limit: expected, actual: length })
            }
            length if length < expected => Err(ReplyError::Length { expected, actual: length }),
            _ => Ok(payload.to_vec()),
        }
    }
}

/// The reply of an action: its payload is not used, but more than
/// [`ACTION_REPLY_LIMIT`] bytes cannot be right.
fn action(payload: &[u8]) -> Result<(), ReplyError> {
    at_most(payload, ACTION_REPLY_LIMIT).map(|_| ())
}

//! Every command the driver can send, as types.
//!
//! This module is the allow list. A command form exists here only if it has been sent to
//! the instrument in exactly that form and the owner approved it; its parameters are
//! range-checked types, so a value outside the permitted range cannot be written down.
//! The write forms of factory data (`SN`, `FS`, `LC`, `LW`, `UR`, `SS`, `GG` with a
//! longer payload), the blob writes, firmware loading and every command of unknown
//! effect have no type and cannot be sent.
//!
//! [`Command`] holds the forms answered by one reply; each form is also a type that
//! implements [`CommandForm`], which decodes its reply into a typed value.
//! [`StreamCommand`] holds the three measurement streams. [`Request`] is either.
//!
//! The forms, [`Command`], [`Request`] and the payload are here; the parameter types are in
//! `params`, the reply types and each form's reply decoding in `reply`, the streams and
//! their records in `stream`, and the timeouts in `timeout`. Everything is re-exported
//! here.

mod params;
mod reply;
mod stream;
#[cfg(test)]
mod tests;
mod timeout;

use std::fmt;
use std::time::Duration;

pub(crate) use params::PLAQUE_NOMINAL_X;
pub use params::{
    AlignmentScan, FormError, HeadMove, LampMode, LedState, Location, MAX_MOVE_TICKS, ReadingCount,
    RowScan, SampleRate, ScanDirection, SerialSlot, UvRatioIndex, VersionId,
};
pub use reply::{Position, RawScale, ReplyError, TextReply};
pub(crate) use stream::{ALIGNMENT_RECORD_BYTES, MEASUREMENT_RECORD_BYTES};
pub use stream::{AlignmentRecord, MeasurementRecord, StreamCommand, split_records};
pub use timeout::TimeoutClass;
// Outside this module, only tests read the query timeout.
#[cfg(test)]
pub(crate) use timeout::QUERY_TIMEOUT;

use crate::units::{Band, HeadSpeed, XTicks, YTicks};

/// The two letters that name a command on the wire. Only the mnemonics the driver may
/// send exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mnemonic {
    /// `MN`: model name.
    Mn,
    /// `VI`: version strings.
    Vi,
    /// `SN`: serial numbers.
    Sn,
    /// `SF`: mm per tick.
    Sf,
    /// `FS`: actual channel wavelength.
    Fs,
    /// `LC`: lamp compensation coefficient.
    Lc,
    /// `LW`: white plaque reflectance.
    Lw,
    /// `UR`: UV ratio.
    Ur,
    /// `GC`: protected blob (size, or a read).
    Gc,
    /// `MT`: lamp temperature.
    Mt,
    /// `GG`: usage counter.
    Gg,
    /// `IS`: LED.
    Is,
    /// `XY`: head position.
    Xy,
    /// `HS`: head speed.
    Hs,
    /// `SR`: sample rate.
    Sr,
    /// `LM`: lamp mode.
    Lm,
    /// `AF`: divisor of alignment scan positions.
    Af,
    /// `SS`: 560 nm white baseline.
    Ss,
    /// `LP`: lamp off.
    Lp,
    /// `GP`: grip paper.
    Gp,
    /// `EP`: eject paper.
    Ep,
    /// `MR`: reset of unknown scope.
    Mr,
    /// `ML`: move the head to a fixed location.
    Ml,
    /// `MH`: relative move.
    Mh,
    /// `CS`: counted stationary scan (stream).
    Cs,
    /// `MS`: scan while moving (stream).
    Ms,
    /// `AS`: alignment scan (stream).
    As,
}

impl Mnemonic {
    /// The two ASCII letters, as sent.
    #[must_use]
    pub const fn letters(self) -> [u8; 2] {
        match self {
            Self::Mn => *b"MN",
            Self::Vi => *b"VI",
            Self::Sn => *b"SN",
            Self::Sf => *b"SF",
            Self::Fs => *b"FS",
            Self::Lc => *b"LC",
            Self::Lw => *b"LW",
            Self::Ur => *b"UR",
            Self::Gc => *b"GC",
            Self::Mt => *b"MT",
            Self::Gg => *b"GG",
            Self::Is => *b"IS",
            Self::Xy => *b"XY",
            Self::Hs => *b"HS",
            Self::Sr => *b"SR",
            Self::Lm => *b"LM",
            Self::Af => *b"AF",
            Self::Ss => *b"SS",
            Self::Lp => *b"LP",
            Self::Gp => *b"GP",
            Self::Ep => *b"EP",
            Self::Mr => *b"MR",
            Self::Ml => *b"ML",
            Self::Mh => *b"MH",
            Self::Cs => *b"CS",
            Self::Ms => *b"MS",
            Self::As => *b"AS",
        }
    }
}

impl fmt::Display for Mnemonic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [first, second] = self.letters();
        write!(f, "{}{}", char::from(first), char::from(second))
    }
}

/// A command form answered by one reply, with its typed reply.
pub trait CommandForm: Into<Command> + Copy {
    /// The decoded reply.
    type Reply;

    /// Decodes the payload of a status 00 reply.
    ///
    /// # Errors
    ///
    /// [`ReplyError`] if the payload has the wrong length.
    fn decode_reply(&self, payload: &[u8]) -> Result<Self::Reply, ReplyError>;
}

macro_rules! command_forms {
    ($(
        $(#[$doc:meta])*
        $name:ident => $mnemonic:ident, $class:ident;
    )*) => {
        /// Every command form the driver may send that is answered by one reply.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Command {
            $(
                $(#[$doc])*
                $name($name),
            )*
        }

        $(
            impl From<$name> for Command {
                fn from(command: $name) -> Self {
                    Self::$name(command)
                }
            }
        )*

        impl Command {
            /// The command's mnemonic.
            #[must_use]
            pub const fn mnemonic(&self) -> Mnemonic {
                match self {
                    $(Self::$name(_) => Mnemonic::$mnemonic,)*
                }
            }

            /// The command's reply timeout class.
            #[must_use]
            pub const fn timeout_class(&self) -> TimeoutClass {
                match self {
                    $(Self::$name(_) => TimeoutClass::$class,)*
                }
            }
        }

        #[cfg(test)]
        impl Command {
            /// The name of every form, in declaration order: the allow-list test checks
            /// that it builds every one.
            const FORM_NAMES: &[&str] = &[$(stringify!($name)),*];

            /// The name of the form.
            const fn form_name(&self) -> &'static str {
                match self {
                    $(Self::$name(_) => stringify!($name),)*
                }
            }
        }
    };
}

command_forms! {
    /// `MN`: the model name.
    ReadModelName => Mn, Query;
    /// `VI id`: a version string.
    ReadVersion => Vi, Query;
    /// `SN id`: a serial number (read form).
    ReadSerialNumber => Sn, Query;
    /// `SF`: mm per tick of both axes.
    ReadScaleFactors => Sf, Query;
    /// `FS wl`: a channel's actual centre wavelength (read form).
    ReadChannelWavelength => Fs, Query;
    /// `LC wl`: a channel's lamp compensation coefficient (read form).
    ReadLampCompensation => Lc, Query;
    /// `LW wl`: the white plaque's reflectance in a channel (read form).
    ReadPlaqueReflectance => Lw, Query;
    /// `UR n`: a UV ratio (read form).
    ReadUvRatio => Ur, Query;
    /// `GC`: the protected blob's size.
    ReadBlobSize => Gc, Query;
    /// `GC off len`: part of the protected blob.
    ReadBlob => Gc, Query;
    /// `MT`: the lamp temperature, sent without a parameter.
    ReadLampTemperature => Mt, Query;
    /// `GG 00`: the lamp-on time, seconds (read form).
    ReadLampUsage => Gg, Query;
    /// `IS v`: set the LED (the query form is never sent).
    SetLed => Is, Query;
    /// `XY`: the head position.
    ReadHeadPosition => Xy, Query;
    /// `HS`: read the head speed.
    ReadHeadSpeed => Hs, Query;
    /// `SR`: read the sample rate.
    ReadSampleRate => Sr, Query;
    /// `LM`: read the lamp mode.
    ReadLampMode => Lm, Query;
    /// `AF`: the divisor of alignment scan positions.
    ReadAlignmentDivisor => Af, Query;
    /// `SS`: the 560 nm white baseline (read form; the 2-byte form would write it).
    ReadWhiteBaseline => Ss, Query;
    /// `HS v`: set the head speed.
    SetHeadSpeed => Hs, Query;
    /// `SR v`: set the sample rate.
    SetSampleRate => Sr, Query;
    /// `LM v`: set the lamp mode.
    SetLampMode => Lm, Query;
    /// `LP 00`: switch the lamp off now.
    SwitchLampOff => Lp, Query;
    /// `GP`: grip the sheet. Moves the paper.
    GripSheet => Gp, Move;
    /// `EP`: eject the sheet. Moves the paper.
    EjectSheet => Ep, Move;
    /// `MR`: reset of unknown scope; nothing has been seen to move.
    Reset => Mr, Move;
    /// `ML n`: move the head to a fixed location. Moves the head.
    MoveToLocation => Ml, Move;
    /// `MH dx dy`: relative move. Moves the head and the paper.
    MoveHead => Mh, Move;
}

/// `MN`: the model name ("DTP70" and a NUL on the unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadModelName;

/// `VI id`: a version string ("X-Rite DTP70 Firmware Version: G718" for id 1 on the unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadVersion(pub VersionId);

/// `SN id`: a serial number ("002367" for slot 0 on the unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadSerialNumber(pub SerialSlot);

/// `SF`: mm per tick of both axes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadScaleFactors;

/// `FS wl`: a channel's actual centre wavelength; the reply is nm x 100.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadChannelWavelength(pub Band);

/// `LC wl`: a channel's lamp compensation coefficient; the reply is the coefficient
/// x 1e7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadLampCompensation(pub Band);

/// `LW wl`: the white plaque's reflectance in a channel; the reply is signed, percent
/// x 1e6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadPlaqueReflectance(pub Band);

/// `UR n`: a UV ratio; the reply is the ratio x 1e7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadUvRatio(pub UvRatioIndex);

/// `GC`: the protected blob's size, bytes (1280 on the unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadBlobSize;

/// `GC off len`: `length` bytes of the protected blob from `offset`. The only payload
/// whose values the allow list does not check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadBlob {
    /// First byte, from the blob's start.
    pub offset: u16,
    /// Bytes to read; the reply must have exactly this many.
    pub length: u16,
}

/// `MT`: the lamp temperature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadLampTemperature;

/// `GG 00`: the lamp usage counter, seconds of lamp-on time. Gauges 1 and 2 do not exist
/// here: the unit answers both with 0x04 (bad parameters), so firmware G718 does not
/// implement them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadLampUsage;

/// `IS v`: set the LED.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SetLed(pub LedState);

/// `XY`: the head position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadHeadPosition;

/// `HS`: read the head speed, ticks/s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadHeadSpeed;

/// `SR`: read the sample rate, readings/s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadSampleRate;

/// `LM`: read the lamp mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadLampMode;

/// `AF`: the divisor of alignment scan positions (8 on the unit: positions are in 1/8
/// tick).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadAlignmentDivisor;

/// `SS`: the factory 560 nm white count (15961 on the unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadWhiteBaseline;

/// `HS v`: set the head speed, ticks/s; 1000 is the documented maximum setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SetHeadSpeed(pub HeadSpeed);

/// `SR v`: set the sample rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SetSampleRate(pub SampleRate);

/// `LM v`: set the lamp mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SetLampMode(pub LampMode);

/// `LP 00`: switch the lamp off now; event 5 follows. `LP` with any other value has never
/// been sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SwitchLampOff;

/// `GP`: grip the sheet and pull it in by 2-3 mm. Runs whether or not a sheet is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GripSheet;

/// `EP`: push the sheet out. Harmless with an empty feeder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EjectSheet;

/// `MR`: a reset of unknown scope, sent before each calibration. Nothing has been seen
/// to move; it is treated as potentially mechanical.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Reset;

/// `ML n`: move the head to a fixed location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MoveToLocation(pub Location);

/// `MH dx dy`: move the head and the paper relative to where they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MoveHead(pub HeadMove);

impl Command {
    /// The payload, big endian, in wire order.
    #[must_use]
    pub fn payload(&self) -> Payload {
        match *self {
            Self::ReadModelName(_)
            | Self::ReadScaleFactors(_)
            | Self::ReadBlobSize(_)
            | Self::ReadLampTemperature(_)
            | Self::ReadHeadPosition(_)
            | Self::ReadHeadSpeed(_)
            | Self::ReadSampleRate(_)
            | Self::ReadLampMode(_)
            | Self::ReadAlignmentDivisor(_)
            | Self::ReadWhiteBaseline(_)
            | Self::GripSheet(_)
            | Self::EjectSheet(_)
            | Self::Reset(_) => Payload::new([]),
            Self::ReadVersion(ReadVersion(id)) => Payload::new([id.byte()]),
            Self::ReadSerialNumber(ReadSerialNumber(slot)) => Payload::new([slot.byte()]),
            Self::ReadChannelWavelength(ReadChannelWavelength(band))
            | Self::ReadLampCompensation(ReadLampCompensation(band))
            | Self::ReadPlaqueReflectance(ReadPlaqueReflectance(band)) => {
                Payload::new(band.wavelength_nm().to_be_bytes())
            }
            Self::ReadUvRatio(ReadUvRatio(index)) => Payload::new([index.byte()]),
            Self::ReadBlob(ReadBlob { offset, length }) => {
                let [offset_high, offset_low] = offset.to_be_bytes();
                let [length_high, length_low] = length.to_be_bytes();
                Payload::new([offset_high, offset_low, length_high, length_low])
            }
            Self::ReadLampUsage(_) | Self::SwitchLampOff(_) => Payload::new([0]),
            Self::SetLed(SetLed(state)) => Payload::new([state.byte()]),
            Self::SetHeadSpeed(SetHeadSpeed(speed)) => {
                Payload::new(speed.ticks_per_second().to_be_bytes())
            }
            Self::SetSampleRate(SetSampleRate(rate)) => {
                Payload::new(rate.readings_per_second().to_be_bytes())
            }
            Self::SetLampMode(SetLampMode(mode)) => Payload::new([mode.byte()]),
            Self::MoveToLocation(MoveToLocation(location)) => Payload::new([location.byte()]),
            Self::MoveHead(MoveHead(head_move)) => move_payload(head_move.dx(), head_move.dy()),
        }
    }

    /// The reply timeout.
    #[must_use]
    pub const fn reply_timeout(&self) -> Duration {
        self.timeout_class().duration()
    }
}

/// The payload of `MH` and `MS`: i32 dx, then i32 dy.
fn move_payload(dx: XTicks, dy: YTicks) -> Payload {
    let [x0, x1, x2, x3] = dx.get().to_be_bytes();
    let [y0, y1, y2, y3] = dy.get().to_be_bytes();
    Payload::new([x0, x1, x2, x3, y0, y1, y2, y3])
}

/// Most payload bytes of a request: `MH` and `MS` carry 8.
pub(crate) const MAX_REQUEST_PAYLOAD: usize = 8;

/// A request's payload: at most 8 bytes (`MAX_REQUEST_PAYLOAD`), held inline. Its length is
/// fixed when it is built, from an array whose size is checked at compile time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Payload {
    bytes: [u8; MAX_REQUEST_PAYLOAD],
    length: u8,
}

impl Payload {
    /// The payload of `bytes`. An array longer than 8 bytes does not
    /// compile.
    #[must_use]
    pub fn new<const N: usize>(bytes: [u8; N]) -> Self {
        #[expect(clippy::cast_possible_truncation, reason = "N is at most 8, checked first")]
        let length = const {
            assert!(N <= MAX_REQUEST_PAYLOAD, "a request payload has at most 8 bytes");
            N as u8
        };
        let mut inline = [0; MAX_REQUEST_PAYLOAD];
        for (slot, byte) in inline.iter_mut().zip(bytes) {
            *slot = byte;
        }
        Self { bytes: inline, length }
    }

    /// The bytes.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.length)).unwrap_or_default()
    }

    /// The number of bytes, as the frame's size field carries it.
    #[must_use]
    pub const fn size(&self) -> u32 {
        // Lossless: at most 8.
        self.length as u32
    }
}

impl std::ops::Deref for Payload {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

/// A command or a stream: everything that can go on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Request {
    /// A command answered by one reply.
    Command(Command),
    /// A measurement stream.
    Stream(StreamCommand),
}

impl Request {
    /// The mnemonic.
    #[must_use]
    pub const fn mnemonic(&self) -> Mnemonic {
        match self {
            Self::Command(command) => command.mnemonic(),
            Self::Stream(stream) => stream.mnemonic(),
        }
    }

    /// The payload.
    #[must_use]
    pub fn payload(&self) -> Payload {
        match self {
            Self::Command(command) => command.payload(),
            Self::Stream(stream) => stream.payload(),
        }
    }

    /// Whether it is a stream (sent with reply id 0x06).
    #[must_use]
    pub const fn is_stream(&self) -> bool {
        matches!(self, Self::Stream(_))
    }
}

impl From<Command> for Request {
    fn from(command: Command) -> Self {
        Self::Command(command)
    }
}

impl From<StreamCommand> for Request {
    fn from(stream: StreamCommand) -> Self {
        Self::Stream(stream)
    }
}

impl fmt::Display for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.mnemonic())?;
        for byte in self.payload().iter() {
            write!(f, " {byte:02x}")?;
        }
        Ok(())
    }
}

//! The driver's error types.
//!
//! One public [`Error`], whose variants say what kind of thing went wrong and carry typed
//! detail; each `Display` is a sentence a user can act on. The only number that survives
//! from the wire is the instrument's own status byte, inside [`InstrumentStatus`].
//!
//! This module names types of the layers below it (the transport's, the protocol's, the
//! mechanism's refusal) because the error carries them; it depends on nothing else.

use crate::mechanism::Refusal;
use crate::protocol::command::{FormError, Mnemonic, ReplyError};
use crate::protocol::frame::FramingLost;
use crate::protocol::status::InstrumentStatus;
use crate::transport::TransportError;
use crate::units::{Band, Celsius, ImplausibleScale, OutOfRange};

/// Everything that can go wrong in the driver.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// USB failed while a reply was due. The session is dead from this moment.
    #[error("{0} - power-cycle the DTP70 and try again")]
    Transport(#[from] TransportError),
    /// An earlier failure lost the framing, so nothing more is sent. The instrument
    /// must be power-cycled and a new session started.
    #[error("DTP70 communications lost earlier ({0}) - power-cycle the DTP70 and try again")]
    SessionDead(FatalError),
    /// A reply that cannot be right: framing lost, wrong length, an unexpected status.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    /// The instrument answered a command with a non-zero status.
    #[error("{status} (the DTP70 answered {command} with status {code:#04x})", code = .status.code())]
    Instrument {
        /// The command answered.
        command: Mnemonic,
        /// The status.
        status: InstrumentStatus,
    },
    /// The allow list or a guard refused a command; nothing was sent.
    #[error(transparent)]
    Refused(#[from] Refusal),
    /// The chart geometry failed a check.
    #[error(transparent)]
    Chart(#[from] ChartError),
    /// A calibration constant is missing or a calibration failed.
    #[error(transparent)]
    Calibration(#[from] CalibrationError),
    /// The chart could not be located on the sheet.
    #[error(transparent)]
    Alignment(#[from] AlignmentError),
    /// A patch could not be measured.
    #[error(transparent)]
    Measurement(#[from] MeasurementError),
    /// The page was aborted.
    #[error(transparent)]
    Aborted(#[from] AbortSource),
    /// The sheet could not be started, ejected or read.
    #[error(transparent)]
    Sheet(#[from] SheetError),
    /// The device did not answer the model query with "DTP70".
    #[error("Not a DTP70 (the model query answered \"{reply}\")")]
    UnknownModel {
        /// The reply, printable.
        reply: String,
    },
    /// An option was given a name or value it does not accept.
    #[error(transparent)]
    Option(#[from] OptionError),
}

impl Error {
    /// Whether the user or the operator stopped the work: a button press or hold, the
    /// operator's abort, or the instrument's "aborted by user" status.
    #[must_use]
    pub const fn is_user_abort(&self) -> bool {
        matches!(
            self,
            Self::Aborted(_)
                | Self::Instrument {
                    status: InstrumentStatus::UserAbort | InstrumentStatus::ScanCancelled,
                    ..
                }
        )
    }

    /// Whether the session is dead: nothing more is sent until the instrument is
    /// power-cycled and a new session started.
    #[must_use]
    pub const fn is_session_dead(&self) -> bool {
        matches!(
            self,
            Self::SessionDead(_)
                | Self::Transport(_)
                | Self::Protocol(ProtocolError::FramingLost(_) | ProtocolError::OutOfStep)
        )
    }

    /// Whether the read may succeed if the sheet is inserted again and the read
    /// repeated: the chart was not found where expected, a patch was missed, or a move
    /// left the safe range.
    #[must_use]
    pub const fn is_retryable_by_reinserting(&self) -> bool {
        match self {
            Self::Alignment(error) => !matches!(error, AlignmentError::NoAlignmentDivisor),
            Self::Measurement(_) => true,
            Self::Refused(refusal) => refusal.is_position_guard(),
            _ => false,
        }
    }
}

impl From<FatalError> for Error {
    fn from(error: FatalError) -> Self {
        match error {
            FatalError::Transport(error) => Self::Transport(error),
            FatalError::FramingLost(framing) => Self::Protocol(ProtocolError::FramingLost(framing)),
            FatalError::OutOfStep => Self::Protocol(ProtocolError::OutOfStep),
        }
    }
}

impl From<FormError> for Error {
    fn from(error: FormError) -> Self {
        Self::Refused(Refusal::Form(error))
    }
}

/// The failure that killed a session: after it, the instrument and the host may be out
/// of step, and only a power cycle is known to recover.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FatalError {
    /// A write or read failed, a write came up short, or a reply did not come in time.
    #[error(transparent)]
    Transport(TransportError),
    /// A frame declared an impossible size.
    #[error("reply framing lost: {0}")]
    FramingLost(FramingLost),
    /// The replies were found to be one out of step at the session start.
    #[error("replies out of step")]
    OutOfStep,
}

/// A reply or stream that cannot be right.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ProtocolError {
    /// A frame declared an impossible size. The session is dead.
    #[error("DTP70 reply framing lost ({0}) - power-cycle the DTP70 and try again")]
    FramingLost(FramingLost),
    /// The replies were found one out of step at the session start. The session is dead.
    #[error("DTP70 replies out of step - power-cycle the DTP70 and try again")]
    OutOfStep,
    /// A reply had fewer bytes than its command's reply must have.
    #[error(
        "Data from DTP70 didn't parse as expected (the {command} reply had {actual} bytes, \
         expected {expected})"
    )]
    ReplyLength {
        /// The command answered.
        command: Mnemonic,
        /// Bytes required.
        expected: usize,
        /// Bytes received.
        actual: usize,
    },
    /// A reply had more bytes than its command's reply can have. It was consumed whole.
    #[error(
        "DTP70 reply bigger than expected (the {command} reply had {actual} bytes, at most \
         {limit} expected)"
    )]
    ReplyTooLong {
        /// The command answered.
        command: Mnemonic,
        /// Most bytes allowed.
        limit: usize,
        /// Bytes received.
        actual: usize,
    },
    /// A stream's data passed the cap; the frames beyond it were read and dropped.
    #[error("DTP70 reply bigger than expected (the {command} stream passed {limit} bytes)")]
    StreamTooLong {
        /// The stream command.
        command: Mnemonic,
        /// The cap, bytes.
        limit: usize,
    },
    /// A stream's data is not a whole number of records.
    #[error(
        "Data from DTP70 didn't parse as expected (the {command} stream's {length} bytes are \
         not a whole number of {record_bytes}-byte records)"
    )]
    RecordLength {
        /// The stream command.
        command: Mnemonic,
        /// Bytes per record.
        record_bytes: usize,
        /// Bytes received.
        length: usize,
    },
    /// The instrument answered with a status the driver raises itself, or one of 0x80
    /// and above; none has been seen on the unit.
    #[error("Unexpected status from the DTP70 ({command} answered {status:#04x})")]
    UnexpectedStatus {
        /// The command answered.
        command: Mnemonic,
        /// The status byte.
        status: u8,
    },
}

impl ProtocolError {
    /// The error for a reply that failed to decode.
    #[must_use]
    pub const fn from_reply(command: Mnemonic, error: ReplyError) -> Self {
        match error {
            ReplyError::Length { expected, actual } => {
                Self::ReplyLength { command, expected, actual }
            }
            ReplyError::TooLong { limit, actual } => Self::ReplyTooLong { command, limit, actual },
        }
    }
}

/// The chart geometry failed a check. Nothing was sent for the read.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ChartError {
    /// The chart describes no DTP70 geometry.
    #[error("The chart file has no DTP70 geometry: make it with printtarg -i 70")]
    NoGeometry,
    /// The geometry breaks a limit, or does not fit the instrument.
    #[error("DTP70 chart geometry invalid or doesn't fit the instrument: {reason}")]
    Invalid {
        /// Which check failed, and why.
        reason: String,
    },
}

/// A calibration constant is missing, or a calibration or one of its checks failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum CalibrationError {
    /// A constant needed for the read (`SF`, `LW`, and for the conversion `FS` and the
    /// cross-talk matrix) was not read at start-up or is implausible.
    #[error("DTP70 calibration constants not loaded")]
    ConstantsNotLoaded,
    /// A calibration scan could not be averaged.
    #[error("DTP70 white/dark calibration failed (is the lamp working?)")]
    NoWhiteCalibration,
    /// The 560 nm white reads below 65 % of the factory baseline.
    #[error("Lamp brightness below tolerance")]
    LampDim,
    /// A channel reads below 500 counts on the white plaque.
    #[error("Calibration failed: a sensor channel reads too low on the white plaque")]
    SensorChannelLow,
    /// The dark reference reads above 2 %.
    #[error("Calibration failed: the dark reference reads above 2 %")]
    DarkReferenceHigh,
    /// The lamp went off, or its timer restarted, during the read.
    #[error("DTP70 lamp went off during the read")]
    LampReset,
    /// The lamp did not cool down within the wait.
    #[error("DTP70 lamp did not cool down - switch it off and let it cool")]
    CooldownTimeout,
    /// The UV filter state the caller required was not detected.
    #[error("UV filter verification failed")]
    UvFilterMismatch,
    /// The backer the caller required was not detected.
    #[error("Backer verification failed")]
    BackerMismatch,
    /// A channel's actual centre wavelength (`FS`) is not within 10 nm of its band, or
    /// does not exceed the previous channel's.
    #[error(
        "DTP70 channel wavelength implausible: the {band} channel reads {nanometres} nm (it \
         must be within 10 nm of nominal and above the channel before)"
    )]
    ImplausibleWavelength {
        /// The channel.
        band: Band,
        /// Its wavelength as read, nm.
        nanometres: f64,
    },
    /// A channel's plaque reflectance (`LW`) is outside 0.5 to 1.0.
    #[error(
        "DTP70 plaque reflectance implausible: the {band} channel reads {fraction} (expected \
         0.5 to 1.0)"
    )]
    ImplausiblePlaqueReflectance {
        /// The channel.
        band: Band,
        /// Its reflectance as read, a fraction.
        fraction: f64,
    },
    /// A diagonal entry of the cross-talk matrix is outside 0.5 to 1.5.
    #[error(
        "DTP70 cross-talk matrix implausible: the {band} diagonal entry is {value} (expected \
         0.5 to 1.5)"
    )]
    ImplausibleCrossTalk {
        /// The row.
        band: Band,
        /// The diagonal entry as read.
        value: f64,
    },
    /// The cross-talk matrix cannot be inverted.
    #[error("DTP70 cross-talk matrix is singular")]
    SingularCrossTalk,
    /// A constant needed for a read could not be read at start-up: its query failed (the
    /// failure was logged then).
    #[error("DTP70 calibration constants not loaded (the {constant} could not be read)")]
    ConstantNotRead {
        /// Which constant.
        constant: Constant,
    },
    /// The scale factors (`SF`) lie outside 0.5 to 2 times their nominal values.
    #[error(transparent)]
    ImplausibleScale(#[from] ImplausibleScale),
    /// The protected blob (`GC`) is too small to hold the cross-talk matrix, so it was not
    /// read.
    #[error(
        "DTP70 calibration constants not loaded (the protected blob has {size} bytes, too few \
         for the cross-talk matrix)"
    )]
    BlobTooSmall {
        /// The blob's size as the instrument reported it, bytes.
        size: u16,
    },
}

/// A calibration constant the driver needs for a read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Constant {
    /// `SF`: the scale factors, mm per tick.
    ScaleFactors,
    /// `FS`: the actual centre wavelength of each channel.
    ChannelWavelengths,
    /// `LW`: the white plaque's reflectance in each channel.
    PlaqueReflectance,
    /// The cross-talk matrix, in the protected blob (`GC`).
    CrossTalk,
}

impl std::fmt::Display for Constant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ScaleFactors => "scale factors (SF)",
            Self::ChannelWavelengths => "channel wavelengths (FS)",
            Self::PlaqueReflectance => "plaque reflectance (LW)",
            Self::CrossTalk => "cross-talk matrix (GC)",
        })
    }
}

/// The chart could not be located on the sheet.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum AlignmentError {
    /// An edge scan found no edge.
    #[error("No alignment edge found - is the chart printed at 100% scale and fed top edge first?")]
    NoEdge,
    /// An alignment mark was not found.
    #[error(
        "Alignment mark not found - is the chart printed at 100% scale and fed top edge first?"
    )]
    MarkNotFound,
    /// A row's offset passed the tolerance.
    #[error("Maximum offset exceeded")]
    MaxOffsetExceeded,
    /// The chart's position could not be fitted.
    #[error("Alignment failed")]
    AlignmentFailed,
    /// The head, or its readings, are not where a move put them.
    #[error("DTP70 head isn't where it was sent")]
    PositionMismatch,
    /// `AF` failed or returned 0.
    #[error("DTP70 AF query failed (needed for the edge scans)")]
    NoAlignmentDivisor,
}

/// A patch could not be measured. The sheet was ejected.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum MeasurementError {
    /// A patch window held no readings.
    #[error(
        "A patch had no readings in its window - the sheet was ejected, check it and read it \
         again"
    )]
    EmptyPatch,
    /// A patch had fewer readings than `MinReads`.
    #[error(
        "A patch had fewer readings than MinReads - the sheet was ejected, check it and read it \
         again"
    )]
    TooFewReadings,
    /// The instrument skipped readings in a row and a patch got none.
    #[error(
        "The DTP70 skipped readings in a row and a patch got none - the sheet was ejected, read \
         it again"
    )]
    ReadingsSkipped,
    /// A record had the wrong number of bytes.
    #[error(
        "Data from DTP70 didn't parse as expected (a measurement record had {length} bytes, \
         expected 40)"
    )]
    RecordLength {
        /// The bytes received.
        length: usize,
    },
    /// A measurement stream had no reading after its header record.
    #[error(
        "Data from DTP70 didn't parse as expected (a measurement stream had {records} \
         record(s), a header and at least one reading are needed)"
    )]
    StreamTooShort {
        /// The records received.
        records: usize,
    },
}

/// Who or what stopped the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AbortSource {
    /// The instrument's button was pressed.
    #[error("Aborted by the DTP70 button - the sheet was ejected")]
    ButtonPress,
    /// The instrument's button was held; the firmware ejected the sheet itself.
    #[error("Cancelled by holding the DTP70 button - the instrument ejected the sheet")]
    ButtonHold,
    /// The operator (the application) aborted.
    #[error("Aborted by user")]
    Operator,
    /// The instrument kept answering "aborted by user" for 20 s.
    #[error("DTP70 still answers 'aborted' (button held?) after 20 s - release the button")]
    ButtonStuck,
}

/// The sheet could not be started, ejected or read.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum SheetError {
    /// The lamp is too warm to start a page; nothing moved.
    #[error("DTP70 lamp too warm ({temperature}) - let it cool down")]
    LampTooHot {
        /// The lamp temperature read.
        temperature: Celsius,
    },
    /// Every eject attempt failed; the sheet may still be gripped.
    #[error(
        "The DTP70 did not eject the sheet - hold the DTP70 button to eject it, then try again"
    )]
    EjectFailed,
    /// The sheet held has been read already; nothing was sent.
    #[error("This DTP70 sheet has been read already - release it before reading again")]
    AlreadyRead,
}

/// An option was given a name or a value it does not accept.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum OptionError {
    /// No tolerance has this name.
    #[error("Unknown tolerance name \"{name}\"")]
    UnknownTolerance {
        /// The name given.
        name: String,
    },
    /// A tolerance value outside its range.
    #[error("Tolerance {name} {value} is outside {minimum}..={maximum}")]
    ToleranceOutOfRange {
        /// The tolerance's name.
        name: &'static str,
        /// The value given.
        value: f64,
        /// Smallest value accepted.
        minimum: f64,
        /// Largest value accepted.
        maximum: f64,
    },
    /// A tolerance that counts readings was given a fractional value.
    #[error("Tolerance {name} {value} is not a whole number")]
    ToleranceNotWhole {
        /// The tolerance's name.
        name: &'static str,
        /// The value given.
        value: f64,
    },
    /// A value outside its range, such as the maximum head speed.
    #[error(transparent)]
    OutOfRange(#[from] OutOfRange),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_sentences_from_the_user_guide() {
        let timeout = Error::Transport(TransportError::Timeout);
        assert_eq!(
            timeout.to_string(),
            "no reply from the DTP70 - power-cycle the DTP70 and try again"
        );
        assert!(timeout.is_session_dead());
        let dead = Error::SessionDead(FatalError::Transport(TransportError::Timeout));
        assert!(dead.to_string().starts_with("DTP70 communications lost earlier"));
        let aborted =
            Error::Instrument { command: Mnemonic::Xy, status: InstrumentStatus::UserAbort };
        assert_eq!(aborted.to_string(), "Aborted by user (the DTP70 answered XY with status 0x14)");
        assert!(aborted.is_user_abort());
        assert!(!aborted.is_session_dead());
        assert!(Error::Aborted(AbortSource::ButtonHold).is_user_abort());
        assert!(Error::Alignment(AlignmentError::NoEdge).is_retryable_by_reinserting());
        assert!(
            !Error::Alignment(AlignmentError::NoAlignmentDivisor).is_retryable_by_reinserting()
        );
    }

    #[test]
    fn fatal_errors_become_dead_session_errors() {
        let framing = FatalError::FramingLost(FramingLost { declared_length: 0x20000 });
        assert!(Error::from(framing).is_session_dead());
        assert!(Error::from(FatalError::OutOfStep).is_session_dead());
        let short = Error::from(FatalError::Transport(TransportError::ShortWrite {
            written: 3,
            length: 8,
        }));
        assert!(short.is_session_dead());
        assert!(
            !Error::Protocol(ProtocolError::ReplyLength {
                command: Mnemonic::Xy,
                expected: 4,
                actual: 2
            })
            .is_session_dead()
        );
    }
}

//! The status byte of a reply or stream frame.
//!
//! 0x00 is success and 0x7F marks an event; every other value is an error code. Only
//! 0x00, 0x01, 0x14 and 0x7F have been seen from the instrument; for the other codes it is
//! not known whether the firmware can produce them. Some are raised by host software that
//! checks the readings, this driver among them: such a code arriving from the instrument
//! is reported as unexpected, so that it can never pass for the driver's own finding.

use std::fmt;

/// Status byte of a successful reply.
pub const STATUS_OK: u8 = 0x00;

/// Status byte of an event frame.
pub const STATUS_EVENT: u8 = 0x7F;

/// Lowest status byte reserved for the host: the firmware is not expected to send 0x80
/// or above.
pub const FIRST_HOST_CODE: u8 = 0x80;

/// Who raises a status code, as far as is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusOrigin {
    /// The firmware.
    Instrument,
    /// This driver's own checks. Never expected from the instrument.
    Driver,
    /// Host software; not expected from the firmware.
    Host,
    /// Unknown: the text exists, but not who produces it.
    Unknown,
}

/// An error code from the status byte (any value but 0x00 and 0x7F).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum InstrumentStatus {
    /// 0x01: command mnemonic not recognised. Returned by the unit for a lone 0x0D byte.
    BadCommand,
    /// 0x02: missing parameter.
    MissingParameter,
    /// 0x03: setting made but parameter adjusted.
    ParameterAdjusted,
    /// 0x04: bad parameters.
    BadParameters,
    /// 0x05: problem in blob data.
    BlobProblem,
    /// 0x06: request past the end of the blob.
    BlobPastEnd,
    /// 0x07: scan buffer missing (a stream that is not a whole number of records).
    NoScanBuffer,
    /// 0x08: the instrument needs calibration.
    NeedsCalibration,
    /// 0x09: blob file not in the file table.
    BlobNotInFileTable,
    /// 0x0A: blob write validity check failed.
    BlobWriteCheck,
    /// 0x0B: calibration cannot determine the black or white backer.
    BackerUnknown,
    /// 0x0C: lamp life near or past its rating (a warning of the health check).
    LampLife,
    /// 0x0D: lamp brightness below tolerance (health check failure).
    LampDim,
    /// 0x10: firmware loading error.
    FirmwareLoad10,
    /// 0x11: firmware loading error.
    FirmwareLoad11,
    /// 0x12: firmware loading error.
    FirmwareLoad12,
    /// 0x13: restart needed after a boot download.
    FirmwareRestart,
    /// 0x14: aborted by the user. The unit answers a command pending during a button
    /// hold, and every command for about 3 s after it, with this status.
    UserAbort,
    /// 0x15: blob file-table version unsupported.
    BlobFileTableVersion,
    /// 0x1D: lamp brightness below 70 % of its factory value (a warning).
    LampDimWarning,
    /// 0x1E: a sensor channel reads too low on the white plaque.
    SensorChannel,
    /// 0x1F: the dark reference reads above 2 %.
    DarkReference,
    /// 0x20: colour conversion failed.
    ColourConversion,
    /// 0x28: target definition parse error.
    TargetDefinitionParse,
    /// 0x29: target definition parameter error.
    TargetDefinitionParameter,
    /// 0x2A: target definition field count error.
    TargetDefinitionFieldCount,
    /// 0x2B: target definition set count error.
    TargetDefinitionSetCount,
    /// 0x30: invalid sheet, grid, mark or field index.
    BadIndex30,
    /// 0x31: invalid index.
    BadIndex31,
    /// 0x32: invalid index.
    BadIndex32,
    /// 0x33: invalid index.
    BadIndex33,
    /// 0x34: invalid index.
    BadIndex34,
    /// 0x38: scan or alignment error.
    ScanAlignment,
    /// 0x39: maximum offset exceeded during alignment.
    MaxOffset,
    /// 0x3A: no edge found.
    NoEdge,
    /// 0x3B: alignment failed.
    AlignmentFailed,
    /// 0x3C: scan or measurement cancelled.
    ScanCancelled,
    /// 0x3D: alignment mark not found.
    MarkNotFound,
    /// 0x3E: grid undefined.
    GridUndefined,
    /// 0x3F: mark undefined.
    MarkUndefined,
    /// 0x44: scan grid failed.
    ScanGridFailed,
    /// 0x46: calibration failed.
    CalibrationFailed,
    /// 0x47: backer verification failed.
    BackerVerify,
    /// 0x48: UV filter verification failed.
    UvVerify,
    /// 0x49: unknown tolerance name.
    BadTolerance,
    /// A code below 0x80 without a text (0x16, 0x1B and 0x45
    /// have codes but no text; others are not named anywhere).
    Unlisted(u8),
}

/// What a status byte says about the frame it came in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WireStatus {
    /// 0x00: success.
    Ok,
    /// 0x7F: the frame is an event.
    Event,
    /// An error code the instrument may send.
    Failed(InstrumentStatus),
    /// A code the driver raises itself, or one of 0x80 and above: never expected from
    /// the instrument, and reported as such so it cannot pass for the driver's finding.
    Unexpected(u8),
}

impl WireStatus {
    /// Classifies a status byte.
    #[must_use]
    pub fn from_byte(byte: u8) -> Self {
        match byte {
            STATUS_OK => Self::Ok,
            STATUS_EVENT => Self::Event,
            FIRST_HOST_CODE.. => Self::Unexpected(byte),
            _ => {
                let status = InstrumentStatus::from_code(byte);
                if status.origin() == StatusOrigin::Driver {
                    Self::Unexpected(byte)
                } else {
                    Self::Failed(status)
                }
            }
        }
    }
}

impl InstrumentStatus {
    /// Every named code, in code order.
    pub const NAMED: [Self; 45] = [
        Self::BadCommand,
        Self::MissingParameter,
        Self::ParameterAdjusted,
        Self::BadParameters,
        Self::BlobProblem,
        Self::BlobPastEnd,
        Self::NoScanBuffer,
        Self::NeedsCalibration,
        Self::BlobNotInFileTable,
        Self::BlobWriteCheck,
        Self::BackerUnknown,
        Self::LampLife,
        Self::LampDim,
        Self::FirmwareLoad10,
        Self::FirmwareLoad11,
        Self::FirmwareLoad12,
        Self::FirmwareRestart,
        Self::UserAbort,
        Self::BlobFileTableVersion,
        Self::LampDimWarning,
        Self::SensorChannel,
        Self::DarkReference,
        Self::ColourConversion,
        Self::TargetDefinitionParse,
        Self::TargetDefinitionParameter,
        Self::TargetDefinitionFieldCount,
        Self::TargetDefinitionSetCount,
        Self::BadIndex30,
        Self::BadIndex31,
        Self::BadIndex32,
        Self::BadIndex33,
        Self::BadIndex34,
        Self::ScanAlignment,
        Self::MaxOffset,
        Self::NoEdge,
        Self::AlignmentFailed,
        Self::ScanCancelled,
        Self::MarkNotFound,
        Self::GridUndefined,
        Self::MarkUndefined,
        Self::ScanGridFailed,
        Self::CalibrationFailed,
        Self::BackerVerify,
        Self::UvVerify,
        Self::BadTolerance,
    ];

    /// The status with this code. A code without a name is [`Self::Unlisted`]; so are
    /// 0x00 and 0x7F, which are not error codes.
    #[must_use]
    pub fn from_code(code: u8) -> Self {
        Self::NAMED.into_iter().find(|status| status.code() == code).unwrap_or(Self::Unlisted(code))
    }

    /// The status byte.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::BadCommand => 0x01,
            Self::MissingParameter => 0x02,
            Self::ParameterAdjusted => 0x03,
            Self::BadParameters => 0x04,
            Self::BlobProblem => 0x05,
            Self::BlobPastEnd => 0x06,
            Self::NoScanBuffer => 0x07,
            Self::NeedsCalibration => 0x08,
            Self::BlobNotInFileTable => 0x09,
            Self::BlobWriteCheck => 0x0A,
            Self::BackerUnknown => 0x0B,
            Self::LampLife => 0x0C,
            Self::LampDim => 0x0D,
            Self::FirmwareLoad10 => 0x10,
            Self::FirmwareLoad11 => 0x11,
            Self::FirmwareLoad12 => 0x12,
            Self::FirmwareRestart => 0x13,
            Self::UserAbort => 0x14,
            Self::BlobFileTableVersion => 0x15,
            Self::LampDimWarning => 0x1D,
            Self::SensorChannel => 0x1E,
            Self::DarkReference => 0x1F,
            Self::ColourConversion => 0x20,
            Self::TargetDefinitionParse => 0x28,
            Self::TargetDefinitionParameter => 0x29,
            Self::TargetDefinitionFieldCount => 0x2A,
            Self::TargetDefinitionSetCount => 0x2B,
            Self::BadIndex30 => 0x30,
            Self::BadIndex31 => 0x31,
            Self::BadIndex32 => 0x32,
            Self::BadIndex33 => 0x33,
            Self::BadIndex34 => 0x34,
            Self::ScanAlignment => 0x38,
            Self::MaxOffset => 0x39,
            Self::NoEdge => 0x3A,
            Self::AlignmentFailed => 0x3B,
            Self::ScanCancelled => 0x3C,
            Self::MarkNotFound => 0x3D,
            Self::GridUndefined => 0x3E,
            Self::MarkUndefined => 0x3F,
            Self::ScanGridFailed => 0x44,
            Self::CalibrationFailed => 0x46,
            Self::BackerVerify => 0x47,
            Self::UvVerify => 0x48,
            Self::BadTolerance => 0x49,
            Self::Unlisted(code) => code,
        }
    }

    /// The code's text (the instrument's message file, except where the driver words its own
    /// finding).
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::BadCommand => "Command not recognised",
            Self::MissingParameter => "Missing parameter",
            Self::ParameterAdjusted => "Setting made but parameter adjusted",
            Self::BadParameters => "Bad parameters",
            Self::BlobProblem => "Problem in BLOB data",
            Self::BlobPastEnd => "Request past end of BLOB",
            Self::NoScanBuffer => "Scan buffer missing",
            Self::NeedsCalibration => "Instrument needs calibration",
            Self::BlobNotInFileTable => "BLOB file not in FAT",
            Self::BlobWriteCheck => "BLOB write validity check failed",
            Self::BackerUnknown => "Calibration can't determine black/white backer state",
            Self::LampLife => "Lamp life near or past rating",
            Self::LampDim => "Lamp brightness below tolerance",
            Self::FirmwareLoad10 | Self::FirmwareLoad11 | Self::FirmwareLoad12 => {
                "Firmware loading error"
            }
            Self::FirmwareRestart => "Restart needed after boot download",
            Self::UserAbort => "Aborted by user",
            Self::BlobFileTableVersion => "BLOB FAT version unsupported",
            Self::LampDimWarning => "Lamp brightness below 70 % of its factory value",
            Self::SensorChannel => {
                "Calibration failed: a sensor channel reads too low on the white plaque"
            }
            Self::DarkReference => "Calibration failed: the dark reference reads above 2 %",
            Self::ColourConversion => "Colour conversion failed",
            Self::TargetDefinitionParse
            | Self::TargetDefinitionParameter
            | Self::TargetDefinitionFieldCount
            | Self::TargetDefinitionSetCount => "Target definition error",
            Self::BadIndex30
            | Self::BadIndex31
            | Self::BadIndex32
            | Self::BadIndex33
            | Self::BadIndex34 => "Invalid sheet, grid, mark or field index",
            Self::ScanAlignment => "Scan alignment error",
            Self::MaxOffset => "Maximum offset exceeded",
            Self::NoEdge => {
                "No alignment edge found - is the chart printed at 100% scale and fed top edge \
                 first?"
            }
            Self::AlignmentFailed => "Alignment failed",
            Self::ScanCancelled => "Scan or measurement cancelled",
            Self::MarkNotFound => {
                "Alignment mark not found - is the chart printed at 100% scale and fed top \
                 edge first?"
            }
            Self::GridUndefined => "Grid undefined",
            Self::MarkUndefined => "Mark undefined",
            Self::ScanGridFailed => "Scan grid failed",
            Self::CalibrationFailed => "Calibration failed",
            Self::BackerVerify => "Backer verification failed",
            Self::UvVerify => "UV filter verification failed",
            Self::BadTolerance => "Unknown tolerance name",
            Self::Unlisted(_) => "Unknown error code",
        }
    }

    /// Who raises the code.
    #[must_use]
    pub const fn origin(self) -> StatusOrigin {
        match self {
            Self::BadCommand | Self::UserAbort => StatusOrigin::Instrument,
            Self::LampLife
            | Self::LampDim
            | Self::LampDimWarning
            | Self::SensorChannel
            | Self::DarkReference
            | Self::MaxOffset
            | Self::NoEdge
            | Self::AlignmentFailed
            | Self::MarkNotFound
            | Self::BackerVerify
            | Self::UvVerify
            | Self::BadTolerance => StatusOrigin::Driver,
            Self::BadParameters
            | Self::BlobProblem
            | Self::NoScanBuffer
            | Self::NeedsCalibration
            | Self::BackerUnknown
            | Self::BlobFileTableVersion
            | Self::ColourConversion
            | Self::TargetDefinitionParse
            | Self::TargetDefinitionParameter
            | Self::TargetDefinitionFieldCount
            | Self::TargetDefinitionSetCount
            | Self::BadIndex30
            | Self::BadIndex31
            | Self::BadIndex32
            | Self::BadIndex33
            | Self::BadIndex34
            | Self::ScanAlignment
            | Self::ScanCancelled
            | Self::GridUndefined
            | Self::MarkUndefined
            | Self::ScanGridFailed
            | Self::CalibrationFailed => StatusOrigin::Host,
            Self::MissingParameter
            | Self::ParameterAdjusted
            | Self::BlobPastEnd
            | Self::BlobNotInFileTable
            | Self::BlobWriteCheck
            | Self::FirmwareLoad10
            | Self::FirmwareLoad11
            | Self::FirmwareLoad12
            | Self::FirmwareRestart
            | Self::Unlisted(_) => StatusOrigin::Unknown,
        }
    }
}

impl fmt::Display for InstrumentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for status in InstrumentStatus::NAMED {
            assert!(seen.insert(status.code()), "{status:?} twice");
            assert_eq!(InstrumentStatus::from_code(status.code()), status);
            assert!(status.code() > STATUS_OK && status.code() < STATUS_EVENT);
        }
        assert_eq!(InstrumentStatus::from_code(0x16), InstrumentStatus::Unlisted(0x16));
        assert_eq!(InstrumentStatus::Unlisted(0x45).message(), "Unknown error code");
    }

    #[test]
    fn driver_codes_from_the_wire_are_unexpected() {
        // dtp70_core.h tags these "driver": the instrument must not seem to raise them.
        let driver_codes = [0x0C, 0x0D, 0x1D, 0x1E, 0x1F, 0x39, 0x3A, 0x3B, 0x3D, 0x47, 0x48, 0x49];
        for code in driver_codes {
            assert_eq!(WireStatus::from_byte(code), WireStatus::Unexpected(code), "{code:#x}");
        }
        for code in [0x80, 0x93, 0xFF] {
            assert_eq!(WireStatus::from_byte(code), WireStatus::Unexpected(code));
        }
        assert_eq!(WireStatus::from_byte(0x00), WireStatus::Ok);
        assert_eq!(WireStatus::from_byte(0x7F), WireStatus::Event);
        assert_eq!(WireStatus::from_byte(0x14), WireStatus::Failed(InstrumentStatus::UserAbort));
        assert_eq!(
            WireStatus::from_byte(0x04),
            WireStatus::Failed(InstrumentStatus::BadParameters)
        );
        assert_eq!(
            WireStatus::from_byte(0x16),
            WireStatus::Failed(InstrumentStatus::Unlisted(0x16))
        );
    }

    #[test]
    fn origins_follow_the_core_header() {
        use InstrumentStatus as S;
        assert_eq!(S::BadCommand.origin(), StatusOrigin::Instrument);
        assert_eq!(S::UserAbort.origin(), StatusOrigin::Instrument);
        assert_eq!(S::MissingParameter.origin(), StatusOrigin::Unknown);
        assert_eq!(S::BadParameters.origin(), StatusOrigin::Host);
        assert_eq!(S::LampDim.origin(), StatusOrigin::Driver);
        assert_eq!(S::ScanCancelled.origin(), StatusOrigin::Host);
    }
}

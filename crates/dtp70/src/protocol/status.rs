//! The status byte of a reply or stream frame.
//!
//! 0x00 is success and 0x7F marks an event; every other value is an error code. Codes are
//! seven-bit values. Only 0x00, 0x01, 0x04, 0x14 and 0x7F have been seen from the instrument
//! (0x04 for `GG 01` and `GG 02`, gauges the firmware does not implement); for the other
//! codes it is not known whether the firmware can produce them. Many are raised
//! by host software (target definitions, script commands, verification targets), some by
//! software that checks the readings, this driver among them: such a code arriving from
//! the instrument is reported as unexpected, so that it can never pass for the driver's own
//! finding.
//!
//! Bit 7 is documented for the vendor's host protocol as set when earlier errors are
//! pending. No status with bit 7 set has ever been seen from the instrument; one is
//! reported as unexpected, with the meaning of its low seven bits in the message
//! ([`UnexpectedStatusDetail`]).

use std::fmt;

/// Status byte of a successful reply.
pub const STATUS_OK: u8 = 0x00;

/// Status byte of an event frame: the documented marker of a token or event.
pub const STATUS_EVENT: u8 = 0x7F;

/// Lowest status byte with bit 7 set. Status codes are seven-bit values; for the vendor's
/// host protocol bit 7 is documented as set when the error stack holds errors. No status
/// of 0x80 or above has ever been seen from the instrument, and one is classified as
/// [`WireStatus::Unexpected`].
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
    /// Unknown: the meaning is documented, but not who produces it.
    Unknown,
}

/// An error code from the status byte (any value but 0x00 and 0x7F).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum InstrumentStatus {
    /// 0x01: command mnemonic not recognised. Returned by the unit for a lone 0x0D byte.
    BadCommand,
    /// 0x02: a required parameter is missing.
    MissingParameter,
    /// 0x03: the setting was made, but a parameter was adjusted when set.
    ParameterAdjusted,
    /// 0x04: bad parameters. The unit answers `GG 01` and `GG 02` (the reserved odometers)
    /// with it, without a payload, and stays in step.
    BadParameters,
    /// 0x05: a problem in the BLOB or in the data sent with the total-configuration
    /// command.
    BlobProblem,
    /// 0x06: a request for bytes past the end of the BLOB memory range.
    BlobPastEnd,
    /// 0x07: the raw or compensated scan buffer was requested but does not exist.
    NoScanBuffer,
    /// 0x08: the instrument needs calibration.
    NeedsCalibration,
    /// 0x09: BLOB data requested that is not in the BLOB's file table.
    BlobNotInFileTable,
    /// 0x0A: the validity (size) check of a write to the BLOB failed.
    BlobWriteCheck,
    /// 0x0B: calibration cannot determine whether the black or the white backer is in.
    BackerUnknown,
    /// 0x0C: lamp life near or past its rating (a warning of the health check).
    LampLife,
    /// 0x0D: the lamp-side sensor's brightness has dropped below tolerance (the failure
    /// of the health check).
    LampDim,
    /// 0x0E: the instrument's user memory (the BLOB) is full.
    BlobFull,
    /// 0x0F: the BLOB is invalid, uninitialised or corrupt.
    BlobInvalid,
    /// 0x10: the firmware's id byte does not match the software id given for the load.
    FirmwareIdMismatch,
    /// 0x11: the firmware being loaded is incompatible with the boot version.
    FirmwareBootIncompatible,
    /// 0x12: the firmware file is corrupt.
    FirmwareCorrupt,
    /// 0x13: restart needed after a boot download; every command is answered with this
    /// until the restart.
    FirmwareRestart,
    /// 0x14: aborted by the user before the command finished. The unit answers a command
    /// pending during a button hold, and every command for about 3 s after it, with this
    /// status.
    UserAbort,
    /// 0x15: the BLOB's format is newer than the host software.
    BlobFormatTooNew,
    /// 0x16: the scan could not be interpreted as a `CheckMate` verification target.
    NotACheckMate,
    /// 0x17: the `CheckMate` target's barcode and the measured sheet's version, batch or
    /// serial number do not match.
    CheckMateSheetMismatch,
    /// 0x18: the `CheckMate` history data in the BLOB has a version newer than the host
    /// software.
    CheckMateHistoryVersion,
    /// 0x19: the `CheckMate` data in the BLOB is invalid.
    CheckMateDataInvalid,
    /// 0x1A: the `CheckMate` target has been measured more often than its recommended
    /// measurement count (a warning).
    CheckMateMeasurementCount,
    /// 0x1B: the `CheckMate` target is past its recommended service age (a warning).
    CheckMateTargetAge,
    /// 0x1C: the `CheckMate` barcode's checksum did not match.
    CheckMateBarcode,
    /// 0x1D: lamp brightness falling and nearing the failure threshold (a warning). The
    /// driver raises it for a 560 nm white below 70 % of its factory value.
    LampDimWarning,
    /// 0x1E: one or more sensor channels read extremely low on the white plaque.
    SensorChannel,
    /// 0x1F: the black calibration reference's reflectance is out of tolerance (too
    /// high). The driver raises it for a dark reference above 2 %.
    DarkReference,
    /// 0x20: a colour computation failed.
    ColourConversion,
    /// 0x21: the host software's version is incompatible with the instrument firmware.
    HostFirmwareIncompatible,
    /// 0x28: the target definition has a syntax error and could not be parsed.
    TargetDefinitionParse,
    /// 0x29: a target definition command or statement has a parameter of the wrong type
    /// or value.
    TargetDefinitionParameter,
    /// 0x2A: the number of fields in a target definition's data format does not match its
    /// `NUMBER_OF_FIELDS`.
    TargetDefinitionFieldCount,
    /// 0x2B: the number of data sets in a target definition's data does not match its
    /// `NUMBER_OF_SETS`.
    TargetDefinitionSetCount,
    /// 0x30: a target command has an invalid index.
    InvalidIndex,
    /// 0x31: a target command has an invalid sheet index.
    InvalidSheetIndex,
    /// 0x32: a target command has an invalid grid index.
    InvalidGridIndex,
    /// 0x33: a target command has an invalid alignment mark index.
    InvalidMarkIndex,
    /// 0x34: a target command has an invalid reporting field index.
    InvalidFieldIndex,
    /// 0x38: an error during a scan or alignment command.
    ScanAlignment,
    /// 0x39: a mid-scan alignment correction was too large.
    MaxOffset,
    /// 0x3A: alignment found no edge in the scan data.
    NoEdge,
    /// 0x3B: the target could not be aligned.
    AlignmentFailed,
    /// 0x3C: the page or target scan was cancelled, by a command or by a button press or
    /// hold.
    ScanCancelled,
    /// 0x3D: an alignment mark could not be found in the scan data.
    MarkNotFound,
    /// 0x3E: a grid a script command needs is not defined in the target definition.
    GridUndefined,
    /// 0x3F: an alignment mark a script command needs is not defined in the target
    /// definition.
    MarkUndefined,
    /// 0x40: the `AlignOnMark` script command failed.
    AlignOnMarkFailed,
    /// 0x41: the `AlignOnMarks` script command failed.
    AlignOnMarksFailed,
    /// 0x42: the `AlignOnPatch` script command failed.
    AlignOnPatchFailed,
    /// 0x43: the `AlignOnPatches` script command failed.
    AlignOnPatchesFailed,
    /// 0x44: the `ScanGrid` script command failed.
    ScanGridFailed,
    /// 0x45: the `ScanGridAlign` script command failed.
    ScanGridAlignFailed,
    /// 0x46: calibration failed during a target scan.
    CalibrationFailed,
    /// 0x47: the backer setting could not be verified.
    BackerVerify,
    /// 0x48: the UV filter setting could not be verified.
    UvVerify,
    /// 0x49: an unknown tolerance type (for the driver, an unknown tolerance name).
    BadTolerance,
    /// 0x4A: a positional accuracy scan was attempted on a grid of more than one row and
    /// more than one column (an orientation mismatch).
    OrientationMismatch,
    /// 0x4B: an alignment stream was attempted on a diagonal.
    AlignmentDiagonal,
    /// 0x4C: a barcode could not be read.
    BarcodeReadFailed,
    /// 0x4D: a barcode a script command needs is not defined in the target definition.
    BarcodeUndefined,
    /// A code below 0x80 that has no meaning documented: 0x22 to 0x27, 0x2C to 0x2F, 0x35
    /// to 0x37 and 0x4E to 0x7E. [`InstrumentStatus::from_code`] also gives this for 0x00
    /// and 0x7F, which are not error codes, and for a byte of 0x80 or above.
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
    pub const NAMED: [Self; 64] = [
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
        Self::BlobFull,
        Self::BlobInvalid,
        Self::FirmwareIdMismatch,
        Self::FirmwareBootIncompatible,
        Self::FirmwareCorrupt,
        Self::FirmwareRestart,
        Self::UserAbort,
        Self::BlobFormatTooNew,
        Self::NotACheckMate,
        Self::CheckMateSheetMismatch,
        Self::CheckMateHistoryVersion,
        Self::CheckMateDataInvalid,
        Self::CheckMateMeasurementCount,
        Self::CheckMateTargetAge,
        Self::CheckMateBarcode,
        Self::LampDimWarning,
        Self::SensorChannel,
        Self::DarkReference,
        Self::ColourConversion,
        Self::HostFirmwareIncompatible,
        Self::TargetDefinitionParse,
        Self::TargetDefinitionParameter,
        Self::TargetDefinitionFieldCount,
        Self::TargetDefinitionSetCount,
        Self::InvalidIndex,
        Self::InvalidSheetIndex,
        Self::InvalidGridIndex,
        Self::InvalidMarkIndex,
        Self::InvalidFieldIndex,
        Self::ScanAlignment,
        Self::MaxOffset,
        Self::NoEdge,
        Self::AlignmentFailed,
        Self::ScanCancelled,
        Self::MarkNotFound,
        Self::GridUndefined,
        Self::MarkUndefined,
        Self::AlignOnMarkFailed,
        Self::AlignOnMarksFailed,
        Self::AlignOnPatchFailed,
        Self::AlignOnPatchesFailed,
        Self::ScanGridFailed,
        Self::ScanGridAlignFailed,
        Self::CalibrationFailed,
        Self::BackerVerify,
        Self::UvVerify,
        Self::BadTolerance,
        Self::OrientationMismatch,
        Self::AlignmentDiagonal,
        Self::BarcodeReadFailed,
        Self::BarcodeUndefined,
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
            Self::BlobFull => 0x0E,
            Self::BlobInvalid => 0x0F,
            Self::FirmwareIdMismatch => 0x10,
            Self::FirmwareBootIncompatible => 0x11,
            Self::FirmwareCorrupt => 0x12,
            Self::FirmwareRestart => 0x13,
            Self::UserAbort => 0x14,
            Self::BlobFormatTooNew => 0x15,
            Self::NotACheckMate => 0x16,
            Self::CheckMateSheetMismatch => 0x17,
            Self::CheckMateHistoryVersion => 0x18,
            Self::CheckMateDataInvalid => 0x19,
            Self::CheckMateMeasurementCount => 0x1A,
            Self::CheckMateTargetAge => 0x1B,
            Self::CheckMateBarcode => 0x1C,
            Self::LampDimWarning => 0x1D,
            Self::SensorChannel => 0x1E,
            Self::DarkReference => 0x1F,
            Self::ColourConversion => 0x20,
            Self::HostFirmwareIncompatible => 0x21,
            Self::TargetDefinitionParse => 0x28,
            Self::TargetDefinitionParameter => 0x29,
            Self::TargetDefinitionFieldCount => 0x2A,
            Self::TargetDefinitionSetCount => 0x2B,
            Self::InvalidIndex => 0x30,
            Self::InvalidSheetIndex => 0x31,
            Self::InvalidGridIndex => 0x32,
            Self::InvalidMarkIndex => 0x33,
            Self::InvalidFieldIndex => 0x34,
            Self::ScanAlignment => 0x38,
            Self::MaxOffset => 0x39,
            Self::NoEdge => 0x3A,
            Self::AlignmentFailed => 0x3B,
            Self::ScanCancelled => 0x3C,
            Self::MarkNotFound => 0x3D,
            Self::GridUndefined => 0x3E,
            Self::MarkUndefined => 0x3F,
            Self::AlignOnMarkFailed => 0x40,
            Self::AlignOnMarksFailed => 0x41,
            Self::AlignOnPatchFailed => 0x42,
            Self::AlignOnPatchesFailed => 0x43,
            Self::ScanGridFailed => 0x44,
            Self::ScanGridAlignFailed => 0x45,
            Self::CalibrationFailed => 0x46,
            Self::BackerVerify => 0x47,
            Self::UvVerify => 0x48,
            Self::BadTolerance => 0x49,
            Self::OrientationMismatch => 0x4A,
            Self::AlignmentDiagonal => 0x4B,
            Self::BarcodeReadFailed => 0x4C,
            Self::BarcodeUndefined => 0x4D,
            Self::Unlisted(code) => code,
        }
    }

    /// The code's text: its documented meaning, except where the driver words its own
    /// finding (the lamp warning's and the dark reference's thresholds, and the hints
    /// on a missing edge or mark).
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::BadCommand => "Command not recognised",
            Self::MissingParameter => "Missing parameter",
            Self::ParameterAdjusted => "Setting made but parameter adjusted",
            Self::BadParameters => "Bad parameters",
            Self::BlobProblem => "Problem in the BLOB or in the configuration data sent",
            Self::BlobPastEnd => "Request past the end of the BLOB",
            Self::NoScanBuffer => "Raw or compensated scan buffer requested but does not exist",
            Self::NeedsCalibration => "Instrument needs calibration",
            Self::BlobNotInFileTable => "BLOB file not in the file table",
            Self::BlobWriteCheck => "BLOB write validity check failed",
            Self::BackerUnknown => "Calibration can't determine black/white backer state",
            Self::LampLife => "Lamp life near or past rating",
            Self::LampDim => "Lamp-side sensor brightness below tolerance",
            Self::BlobFull => "Instrument user memory (BLOB) full",
            Self::BlobInvalid => "BLOB invalid, uninitialised or corrupt",
            Self::FirmwareIdMismatch => "Firmware id mismatch",
            Self::FirmwareBootIncompatible => "Firmware incompatible with the boot version",
            Self::FirmwareCorrupt => "Firmware file corrupt",
            Self::FirmwareRestart => "Restart needed after boot download",
            Self::UserAbort => "Aborted by user",
            Self::BlobFormatTooNew => "BLOB format newer than the host software",
            Self::NotACheckMate => "Scan is not a CheckMate verification target",
            Self::CheckMateSheetMismatch => {
                "CheckMate barcode and sheet version, batch or serial number do not match"
            }
            Self::CheckMateHistoryVersion => "CheckMate data version newer than the host software",
            Self::CheckMateDataInvalid => "CheckMate data invalid",
            Self::CheckMateMeasurementCount => {
                "CheckMate target past its recommended measurement count"
            }
            Self::CheckMateTargetAge => "CheckMate target past its recommended service age",
            Self::CheckMateBarcode => "CheckMate barcode checksum mismatch",
            Self::LampDimWarning => "Lamp brightness below 70 % of its factory value",
            Self::SensorChannel => {
                "Calibration failed: a sensor channel reads too low on the white plaque"
            }
            Self::DarkReference => "Calibration failed: the dark reference reads above 2 %",
            Self::ColourConversion => "Colour computation failed",
            Self::HostFirmwareIncompatible => {
                "Host software incompatible with the instrument firmware"
            }
            Self::TargetDefinitionParse => "Target definition syntax error",
            Self::TargetDefinitionParameter => {
                "Target definition parameter of the wrong type or value"
            }
            Self::TargetDefinitionFieldCount => {
                "Target definition field count does not match NUMBER_OF_FIELDS"
            }
            Self::TargetDefinitionSetCount => {
                "Target definition set count does not match NUMBER_OF_SETS"
            }
            Self::InvalidIndex => "Invalid index",
            Self::InvalidSheetIndex => "Invalid sheet index",
            Self::InvalidGridIndex => "Invalid grid index",
            Self::InvalidMarkIndex => "Invalid alignment mark index",
            Self::InvalidFieldIndex => "Invalid reporting field index",
            Self::ScanAlignment => "Scan or alignment error",
            Self::MaxOffset => "Mid-scan alignment correction too large",
            Self::NoEdge => {
                "No alignment edge found - is the chart printed at 100% scale and fed top edge \
                 first?"
            }
            Self::AlignmentFailed => "Target could not be aligned",
            Self::ScanCancelled => "Scan cancelled by a command or by the button",
            Self::MarkNotFound => {
                "Alignment mark not found - is the chart printed at 100% scale and fed top \
                 edge first?"
            }
            Self::GridUndefined => "Grid undefined",
            Self::MarkUndefined => "Alignment mark undefined",
            Self::AlignOnMarkFailed => "Align on mark failed",
            Self::AlignOnMarksFailed => "Align on marks failed",
            Self::AlignOnPatchFailed => "Align on patch failed",
            Self::AlignOnPatchesFailed => "Align on patches failed",
            Self::ScanGridFailed => "Scan grid failed",
            Self::ScanGridAlignFailed => "Scan grid with alignment failed",
            Self::CalibrationFailed => "Calibration failed during target scan",
            Self::BackerVerify => "Backer verification failed",
            Self::UvVerify => "UV filter verification failed",
            Self::BadTolerance => "Unknown tolerance name",
            Self::OrientationMismatch => {
                "Positional accuracy scan on a grid of more than one row and column"
            }
            Self::AlignmentDiagonal => "Alignment stream attempted on a diagonal",
            Self::BarcodeReadFailed => "Barcode could not be read",
            Self::BarcodeUndefined => "Barcode undefined",
            Self::Unlisted(_) => "Unknown error code",
        }
    }

    /// Who raises the code.
    #[must_use]
    pub const fn origin(self) -> StatusOrigin {
        match self {
            Self::BadCommand | Self::BadParameters | Self::UserAbort => StatusOrigin::Instrument,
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
            Self::BlobProblem
            | Self::NoScanBuffer
            | Self::NeedsCalibration
            | Self::BackerUnknown
            | Self::BlobFormatTooNew
            | Self::NotACheckMate
            | Self::CheckMateSheetMismatch
            | Self::CheckMateHistoryVersion
            | Self::CheckMateDataInvalid
            | Self::CheckMateMeasurementCount
            | Self::CheckMateTargetAge
            | Self::CheckMateBarcode
            | Self::ColourConversion
            | Self::HostFirmwareIncompatible
            | Self::TargetDefinitionParse
            | Self::TargetDefinitionParameter
            | Self::TargetDefinitionFieldCount
            | Self::TargetDefinitionSetCount
            | Self::InvalidIndex
            | Self::InvalidSheetIndex
            | Self::InvalidGridIndex
            | Self::InvalidMarkIndex
            | Self::InvalidFieldIndex
            | Self::ScanAlignment
            | Self::ScanCancelled
            | Self::GridUndefined
            | Self::MarkUndefined
            | Self::AlignOnMarkFailed
            | Self::AlignOnMarksFailed
            | Self::AlignOnPatchFailed
            | Self::AlignOnPatchesFailed
            | Self::ScanGridFailed
            | Self::ScanGridAlignFailed
            | Self::CalibrationFailed
            | Self::OrientationMismatch
            | Self::AlignmentDiagonal
            | Self::BarcodeReadFailed
            | Self::BarcodeUndefined => StatusOrigin::Host,
            Self::MissingParameter
            | Self::ParameterAdjusted
            | Self::BlobPastEnd
            | Self::BlobNotInFileTable
            | Self::BlobWriteCheck
            | Self::BlobFull
            | Self::BlobInvalid
            | Self::FirmwareIdMismatch
            | Self::FirmwareBootIncompatible
            | Self::FirmwareCorrupt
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

/// What a message adds after an unexpected status byte. For a byte with bit 7 set: that
/// the bit is set, its documented meaning, and the meaning of the low seven bits. For
/// any other byte: nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UnexpectedStatusDetail(pub u8);

impl fmt::Display for UnexpectedStatusDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(byte) = *self;
        if byte < FIRST_HOST_CODE {
            return Ok(());
        }
        let low = byte & !FIRST_HOST_CODE;
        let meaning = match low {
            STATUS_OK => "no error",
            STATUS_EVENT => "the event marker",
            _ => InstrumentStatus::from_code(low).message(),
        };
        write!(
            f,
            ": bit 7 set (documented as \"earlier errors are pending\"), low bits {low:#04x} \
             {meaning}"
        )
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
            assert_ne!(status.message(), "");
        }
        let codes: Vec<u8> = InstrumentStatus::NAMED.iter().map(|status| status.code()).collect();
        assert!(codes.is_sorted(), "NAMED is in code order");
        assert_eq!(InstrumentStatus::Unlisted(0x50).message(), "Unknown error code");
    }

    #[test]
    fn messages_are_distinct() {
        let mut seen = std::collections::HashSet::new();
        for status in InstrumentStatus::NAMED {
            assert!(seen.insert(status.message()), "{status:?} shares its message");
        }
    }

    #[test]
    fn only_undocumented_codes_remain_unlisted() {
        let unlisted: Vec<u8> = (STATUS_OK + 1..STATUS_EVENT)
            .filter(|&code| {
                matches!(InstrumentStatus::from_code(code), InstrumentStatus::Unlisted(_))
            })
            .collect();
        let expected: Vec<u8> =
            (0x22..=0x27).chain(0x2C..=0x2F).chain(0x35..=0x37).chain(0x4E..=0x7E).collect();
        assert_eq!(unlisted, expected);
    }

    #[test]
    fn newly_documented_codes_have_their_meaning() {
        use InstrumentStatus as S;
        for (code, status, message) in [
            (0x0E, S::BlobFull, "Instrument user memory (BLOB) full"),
            (0x0F, S::BlobInvalid, "BLOB invalid, uninitialised or corrupt"),
            (0x10, S::FirmwareIdMismatch, "Firmware id mismatch"),
            (0x11, S::FirmwareBootIncompatible, "Firmware incompatible with the boot version"),
            (0x12, S::FirmwareCorrupt, "Firmware file corrupt"),
            (0x16, S::NotACheckMate, "Scan is not a CheckMate verification target"),
            (0x1C, S::CheckMateBarcode, "CheckMate barcode checksum mismatch"),
            (
                0x21,
                S::HostFirmwareIncompatible,
                "Host software incompatible with the instrument firmware",
            ),
            (
                0x2A,
                S::TargetDefinitionFieldCount,
                "Target definition field count does not match NUMBER_OF_FIELDS",
            ),
            (0x33, S::InvalidMarkIndex, "Invalid alignment mark index"),
            (0x40, S::AlignOnMarkFailed, "Align on mark failed"),
            (0x45, S::ScanGridAlignFailed, "Scan grid with alignment failed"),
            (0x4B, S::AlignmentDiagonal, "Alignment stream attempted on a diagonal"),
            (0x4D, S::BarcodeUndefined, "Barcode undefined"),
        ] {
            assert_eq!(S::from_code(code), status);
            assert_eq!(status.message(), message);
        }
        assert_eq!(S::BlobFull.origin(), StatusOrigin::Unknown);
        assert_eq!(S::FirmwareCorrupt.origin(), StatusOrigin::Unknown);
        assert_eq!(S::NotACheckMate.origin(), StatusOrigin::Host);
        assert_eq!(S::HostFirmwareIncompatible.origin(), StatusOrigin::Host);
        assert_eq!(S::BarcodeUndefined.origin(), StatusOrigin::Host);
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
            WireStatus::Failed(InstrumentStatus::NotACheckMate)
        );
        assert_eq!(
            WireStatus::from_byte(0x50),
            WireStatus::Failed(InstrumentStatus::Unlisted(0x50))
        );
    }

    #[test]
    fn only_the_driver_codes_are_unexpected_below_0x80() {
        // Every other error code, named or not, is a failure the instrument may report.
        let unexpected: Vec<u8> = (STATUS_OK + 1..STATUS_EVENT)
            .filter(|&byte| WireStatus::from_byte(byte) == WireStatus::Unexpected(byte))
            .collect();
        assert_eq!(
            unexpected,
            [0x0C, 0x0D, 0x1D, 0x1E, 0x1F, 0x39, 0x3A, 0x3B, 0x3D, 0x47, 0x48, 0x49]
        );
    }

    #[test]
    fn origins_follow_the_core_header() {
        use InstrumentStatus as S;
        assert_eq!(S::BadCommand.origin(), StatusOrigin::Instrument);
        assert_eq!(S::UserAbort.origin(), StatusOrigin::Instrument);
        assert_eq!(S::MissingParameter.origin(), StatusOrigin::Unknown);
        assert_eq!(S::BadParameters.origin(), StatusOrigin::Instrument);
        assert_eq!(S::LampDim.origin(), StatusOrigin::Driver);
        assert_eq!(S::ScanCancelled.origin(), StatusOrigin::Host);
    }

    #[test]
    fn bit_7_is_explained_with_the_low_bits() {
        assert_eq!(
            UnexpectedStatusDetail(0x94).to_string(),
            ": bit 7 set (documented as \"earlier errors are pending\"), low bits 0x14 Aborted \
             by user"
        );
        assert_eq!(
            UnexpectedStatusDetail(0x80).to_string(),
            ": bit 7 set (documented as \"earlier errors are pending\"), low bits 0x00 no error"
        );
        assert_eq!(
            UnexpectedStatusDetail(0xFF).to_string(),
            ": bit 7 set (documented as \"earlier errors are pending\"), low bits 0x7f the \
             event marker"
        );
        assert_eq!(UnexpectedStatusDetail(0x3A).to_string(), "");
    }
}

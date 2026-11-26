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
//! Bit 7 is documented as set when earlier errors are pending. No status with bit 7 set has ever
//! been seen from the instrument; one is reported as unexpected, with the meaning of its low seven
//! bits in the message ([`UnexpectedStatusDetail`]).

use std::fmt;

/// Status byte of a successful reply.
pub(crate) const STATUS_OK: u8 = 0x00;

/// Status byte of an event frame: the documented marker of a token or event.
pub(crate) const STATUS_EVENT: u8 = 0x7F;

/// Lowest status byte with bit 7 set. Status codes are seven-bit values; bit 7 is documented as set
/// when the error stack holds errors. No status of 0x80 or above has ever been seen from the
/// instrument, and one is not [`InstrumentStatus::is_from_instrument`].
const FIRST_HOST_CODE: u8 = 0x80;

/// Who raises a status code, as far as is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum StatusOrigin {
    /// The firmware.
    Instrument,
    /// A driver's checks on the host, never the firmware: not expected from the
    /// instrument. This driver reports those findings with its own errors (for example
    /// [`HealthWarning`](crate::spectral::HealthWarning) and
    /// [`CalibrationError`](crate::error::CalibrationError)), not with these codes.
    Driver,
    /// Host software; not expected from the firmware.
    Host,
    /// Unknown: the meaning is documented, but not who produces it.
    Unknown,
}

/// Declares [`InstrumentStatus`] and its tables from one row per named code, in code order:
/// the variant's doc without its code, then the code, the variant, who raises it
/// ([`StatusOrigin`]) and its text.
macro_rules! instrument_statuses {
    ($(
        $(#[$doc:meta])*
        $code:literal => $name:ident, $origin:ident, $message:literal;
    )*) => {
        /// An error code from the status byte (any value but 0x00 and 0x7F).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum InstrumentStatus {
            $(
                #[doc = concat!(stringify!($code), ":")]
                $(#[$doc])*
                $name,
            )*
            /// A code below 0x80 that has no meaning documented: 0x22 to 0x27, 0x2C to 0x2F, 0x35
            /// to 0x37 and 0x4E to 0x7E. [`InstrumentStatus::from_code`] also gives this for 0x00
            /// and 0x7F, which are not error codes, and for a byte of 0x80 or above.
            Unlisted(u8),
        }

        impl InstrumentStatus {
            /// Every named code, in code order.
            pub const NAMED: [Self; [$(stringify!($name)),*].len()] = [$(Self::$name),*];

            /// The status with this code. A code without a name is [`Self::Unlisted`]; so are
            /// 0x00 and 0x7F, which are not error codes.
            #[must_use]
            pub const fn from_code(code: u8) -> Self {
                match code {
                    $($code => Self::$name,)*
                    _ => Self::Unlisted(code),
                }
            }

            /// The status byte.
            #[must_use]
            pub const fn code(self) -> u8 {
                match self {
                    $(Self::$name => $code,)*
                    Self::Unlisted(code) => code,
                }
            }

            /// The code's text: its documented meaning.
            #[must_use]
            pub const fn message(self) -> &'static str {
                match self {
                    $(Self::$name => $message,)*
                    Self::Unlisted(_) => "Unknown error code",
                }
            }

            /// Who raises the code.
            #[must_use]
            const fn origin(self) -> StatusOrigin {
                match self {
                    $(Self::$name => StatusOrigin::$origin,)*
                    Self::Unlisted(_) => StatusOrigin::Unknown,
                }
            }
        }
    };
}

instrument_statuses! {
    /// command mnemonic not recognised. Returned by the unit for a lone 0x0D byte.
    0x01 => BadCommand, Instrument, "Command not recognised";
    /// a required parameter is missing.
    0x02 => MissingParameter, Unknown, "Missing parameter";
    /// the setting was made, but a parameter was adjusted when set.
    0x03 => ParameterAdjusted, Unknown, "Setting made but parameter adjusted";
    /// bad parameters. The unit answers `GG 01` and `GG 02` with it, without a
    /// payload, and stays in step.
    0x04 => BadParameters, Instrument, "Bad parameters";
    /// a problem in the BLOB or in the data sent with the total-configuration
    /// command.
    0x05 => BlobProblem, Host, "Problem in the BLOB or in the configuration data sent";
    /// a request for bytes past the end of the BLOB memory range.
    0x06 => BlobPastEnd, Unknown, "Request past the end of the BLOB";
    /// the raw or compensated scan buffer was requested but does not exist.
    0x07 => NoScanBuffer, Host, "Raw or compensated scan buffer requested but does not exist";
    /// the instrument needs calibration.
    0x08 => NeedsCalibration, Host, "Instrument needs calibration";
    /// BLOB data requested that is not in the BLOB's file table.
    0x09 => BlobNotInFileTable, Unknown, "BLOB file not in the file table";
    /// the validity (size) check of a write to the BLOB failed.
    0x0A => BlobWriteCheck, Unknown, "BLOB write validity check failed";
    /// calibration cannot determine whether the black or the white backer is in.
    0x0B => BackerUnknown, Host, "Calibration can't determine black/white backer state";
    /// lamp life near or past its rating (a warning of the health check).
    0x0C => LampLife, Driver, "Lamp life near or past rating";
    /// the lamp-side sensor's brightness has dropped below tolerance (the failure
    /// of the health check).
    0x0D => LampDim, Driver, "Lamp-side sensor brightness below tolerance";
    /// the instrument's user memory (the BLOB) is full.
    0x0E => BlobFull, Unknown, "Instrument user memory (BLOB) full";
    /// the BLOB is invalid, uninitialised or corrupt.
    0x0F => BlobInvalid, Unknown, "BLOB invalid, uninitialised or corrupt";
    /// the firmware's id byte does not match the software id given for the load.
    0x10 => FirmwareIdMismatch, Unknown, "Firmware id mismatch";
    /// the firmware being loaded is incompatible with the boot version.
    0x11 => FirmwareBootIncompatible, Unknown, "Firmware incompatible with the boot version";
    /// the firmware file is corrupt.
    0x12 => FirmwareCorrupt, Unknown, "Firmware file corrupt";
    /// restart needed after a boot download; every command is answered with this
    /// until the restart.
    0x13 => FirmwareRestart, Unknown, "Restart needed after boot download";
    /// aborted by the user before the command finished. The unit answers a command
    /// pending during a button hold, and every command for about 3 s after it, with this
    /// status.
    0x14 => UserAbort, Instrument, "Aborted by user";
    /// the BLOB's format is newer than the host software.
    0x15 => BlobFormatTooNew, Host, "BLOB format newer than the host software";
    /// the scan could not be interpreted as a `CheckMate` verification target.
    0x16 => NotACheckMate, Host, "Scan is not a CheckMate verification target";
    /// the `CheckMate` target's barcode and the measured sheet's version, batch or
    /// serial number do not match.
    0x17 => CheckMateSheetMismatch, Host,
        "CheckMate barcode and sheet version, batch or serial number do not match";
    /// the `CheckMate` history data in the BLOB has a version newer than the host
    /// software.
    0x18 => CheckMateHistoryVersion, Host, "CheckMate data version newer than the host software";
    /// the `CheckMate` data in the BLOB is invalid.
    0x19 => CheckMateDataInvalid, Host, "CheckMate data invalid";
    /// the `CheckMate` target has been measured more often than its recommended
    /// measurement count (a warning).
    0x1A => CheckMateMeasurementCount, Host,
        "CheckMate target past its recommended measurement count";
    /// the `CheckMate` target is past its recommended service age (a warning).
    0x1B => CheckMateTargetAge, Host, "CheckMate target past its recommended service age";
    /// the `CheckMate` barcode's checksum did not match.
    0x1C => CheckMateBarcode, Host, "CheckMate barcode checksum mismatch";
    /// lamp brightness falling and nearing the failure threshold (a warning).
    0x1D => LampDimWarning, Driver, "Lamp brightness falling, near the failure threshold";
    /// one or more sensor channels read extremely low on the white plaque.
    0x1E => SensorChannel, Driver,
        "Calibration failed: a sensor channel reads too low on the white plaque";
    /// the black calibration reference's reflectance is out of tolerance (too
    /// high).
    0x1F => DarkReference, Driver, "Black calibration reference reflectance out of tolerance";
    /// a colour computation failed.
    0x20 => ColourConversion, Host, "Colour computation failed";
    /// the host software's version is incompatible with the instrument firmware.
    0x21 => HostFirmwareIncompatible, Host,
        "Host software incompatible with the instrument firmware";
    /// the target definition has a syntax error and could not be parsed.
    0x28 => TargetDefinitionParse, Host, "Target definition syntax error";
    /// a target definition command or statement has a parameter of the wrong type
    /// or value.
    0x29 => TargetDefinitionParameter, Host,
        "Target definition parameter of the wrong type or value";
    /// the number of fields in a target definition's data format does not match its
    /// `NUMBER_OF_FIELDS`.
    0x2A => TargetDefinitionFieldCount, Host,
        "Target definition field count does not match NUMBER_OF_FIELDS";
    /// the number of data sets in a target definition's data does not match its
    /// `NUMBER_OF_SETS`.
    0x2B => TargetDefinitionSetCount, Host,
        "Target definition set count does not match NUMBER_OF_SETS";
    /// a target command has an invalid index.
    0x30 => InvalidIndex, Host, "Invalid index";
    /// a target command has an invalid sheet index.
    0x31 => InvalidSheetIndex, Host, "Invalid sheet index";
    /// a target command has an invalid grid index.
    0x32 => InvalidGridIndex, Host, "Invalid grid index";
    /// a target command has an invalid alignment mark index.
    0x33 => InvalidMarkIndex, Host, "Invalid alignment mark index";
    /// a target command has an invalid reporting field index.
    0x34 => InvalidFieldIndex, Host, "Invalid reporting field index";
    /// an error during a scan or alignment command.
    0x38 => ScanAlignment, Host, "Scan or alignment error";
    /// a mid-scan alignment correction was too large.
    0x39 => MaxOffset, Driver, "Mid-scan alignment correction too large";
    /// alignment found no edge in the scan data.
    0x3A => NoEdge, Driver, "No alignment edge found in the scan data";
    /// the target could not be aligned.
    0x3B => AlignmentFailed, Driver, "Target could not be aligned";
    /// the page or target scan was cancelled, by a command or by a button press or
    /// hold.
    0x3C => ScanCancelled, Host, "Scan cancelled by a command or by the button";
    /// an alignment mark could not be found in the scan data.
    0x3D => MarkNotFound, Driver, "Alignment mark not found in the scan data";
    /// a grid a script command needs is not defined in the target definition.
    0x3E => GridUndefined, Host, "Grid undefined";
    /// an alignment mark a script command needs is not defined in the target
    /// definition.
    0x3F => MarkUndefined, Host, "Alignment mark undefined";
    /// the `AlignOnMark` script command failed.
    0x40 => AlignOnMarkFailed, Host, "Align on mark failed";
    /// the `AlignOnMarks` script command failed.
    0x41 => AlignOnMarksFailed, Host, "Align on marks failed";
    /// the `AlignOnPatch` script command failed.
    0x42 => AlignOnPatchFailed, Host, "Align on patch failed";
    /// the `AlignOnPatches` script command failed.
    0x43 => AlignOnPatchesFailed, Host, "Align on patches failed";
    /// the `ScanGrid` script command failed.
    0x44 => ScanGridFailed, Host, "Scan grid failed";
    /// the `ScanGridAlign` script command failed.
    0x45 => ScanGridAlignFailed, Host, "Scan grid with alignment failed";
    /// calibration failed during a target scan.
    0x46 => CalibrationFailed, Host, "Calibration failed during target scan";
    /// the backer setting could not be verified.
    0x47 => BackerVerify, Driver, "Backer verification failed";
    /// the UV filter setting could not be verified.
    0x48 => UvVerify, Driver, "UV filter verification failed";
    /// an unknown tolerance type (for the driver, an unknown tolerance name).
    0x49 => BadTolerance, Driver, "Unknown tolerance name";
    /// a positional accuracy scan was attempted on a grid of more than one row and
    /// more than one column (an orientation mismatch).
    0x4A => OrientationMismatch, Host,
        "Positional accuracy scan on a grid of more than one row and column";
    /// an alignment stream was attempted on a diagonal.
    0x4B => AlignmentDiagonal, Host, "Alignment stream attempted on a diagonal";
    /// a barcode could not be read.
    0x4C => BarcodeReadFailed, Host, "Barcode could not be read";
    /// a barcode a script command needs is not defined in the target definition.
    0x4D => BarcodeUndefined, Host, "Barcode undefined";
}

impl InstrumentStatus {
    /// Whether the instrument may send this status. A code only a driver's checks on the
    /// host raise, or one of 0x80 and above, is never expected from the instrument, and is
    /// reported as such so it cannot pass for one of this driver's own findings.
    #[must_use]
    pub const fn is_from_instrument(self) -> bool {
        self.code() < FIRST_HOST_CODE && !matches!(self.origin(), StatusOrigin::Driver)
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
    fn codes_round_trip_and_codes_and_messages_are_unique() {
        let mut codes = std::collections::HashSet::new();
        let mut messages = std::collections::HashSet::new();
        for status in InstrumentStatus::NAMED {
            assert!(codes.insert(status.code()), "{status:?} twice");
            assert_eq!(InstrumentStatus::from_code(status.code()), status);
            assert!(status.code() > STATUS_OK && status.code() < STATUS_EVENT);
            assert_ne!(status.message(), "");
            assert!(messages.insert(status.message()), "{status:?} shares its message");
        }
        let codes: Vec<u8> = InstrumentStatus::NAMED.iter().map(|status| status.code()).collect();
        assert!(codes.is_sorted(), "NAMED is in code order");
        assert_eq!(InstrumentStatus::Unlisted(0x50).message(), "Unknown error code");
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
    fn codes_the_instrument_may_send() {
        // Bit 7 set is unexpected; any other code below 0x80 that is not a driver's is a
        // failure the instrument may report, named or not.
        for code in [0x80, 0x93, 0xFF] {
            assert!(!InstrumentStatus::from_code(code).is_from_instrument(), "{code:#04x}");
        }
        for code in [0x14, 0x04, 0x16, 0x50] {
            assert!(InstrumentStatus::from_code(code).is_from_instrument(), "{code:#04x}");
        }
    }

    #[test]
    fn only_the_driver_codes_are_unexpected_below_0x80() {
        // The codes only a driver's checks raise are unexpected from the wire: the
        // instrument must not seem to raise them. Every other error code, named or not, is
        // a failure the instrument may report.
        let unexpected: Vec<u8> = (STATUS_OK + 1..STATUS_EVENT)
            .filter(|&code| !InstrumentStatus::from_code(code).is_from_instrument())
            .collect();
        assert_eq!(
            unexpected,
            [0x0C, 0x0D, 0x1D, 0x1E, 0x1F, 0x39, 0x3A, 0x3B, 0x3D, 0x47, 0x48, 0x49]
        );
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

    /// Every named code with its code, origin and text, one per line in code order.
    const PINNED_TABLE: &str = "\
0x01 BadCommand Instrument: Command not recognised
0x02 MissingParameter Unknown: Missing parameter
0x03 ParameterAdjusted Unknown: Setting made but parameter adjusted
0x04 BadParameters Instrument: Bad parameters
0x05 BlobProblem Host: Problem in the BLOB or in the configuration data sent
0x06 BlobPastEnd Unknown: Request past the end of the BLOB
0x07 NoScanBuffer Host: Raw or compensated scan buffer requested but does not exist
0x08 NeedsCalibration Host: Instrument needs calibration
0x09 BlobNotInFileTable Unknown: BLOB file not in the file table
0x0a BlobWriteCheck Unknown: BLOB write validity check failed
0x0b BackerUnknown Host: Calibration can't determine black/white backer state
0x0c LampLife Driver: Lamp life near or past rating
0x0d LampDim Driver: Lamp-side sensor brightness below tolerance
0x0e BlobFull Unknown: Instrument user memory (BLOB) full
0x0f BlobInvalid Unknown: BLOB invalid, uninitialised or corrupt
0x10 FirmwareIdMismatch Unknown: Firmware id mismatch
0x11 FirmwareBootIncompatible Unknown: Firmware incompatible with the boot version
0x12 FirmwareCorrupt Unknown: Firmware file corrupt
0x13 FirmwareRestart Unknown: Restart needed after boot download
0x14 UserAbort Instrument: Aborted by user
0x15 BlobFormatTooNew Host: BLOB format newer than the host software
0x16 NotACheckMate Host: Scan is not a CheckMate verification target
0x17 CheckMateSheetMismatch Host: CheckMate barcode and sheet version, batch or serial number do not match
0x18 CheckMateHistoryVersion Host: CheckMate data version newer than the host software
0x19 CheckMateDataInvalid Host: CheckMate data invalid
0x1a CheckMateMeasurementCount Host: CheckMate target past its recommended measurement count
0x1b CheckMateTargetAge Host: CheckMate target past its recommended service age
0x1c CheckMateBarcode Host: CheckMate barcode checksum mismatch
0x1d LampDimWarning Driver: Lamp brightness falling, near the failure threshold
0x1e SensorChannel Driver: Calibration failed: a sensor channel reads too low on the white plaque
0x1f DarkReference Driver: Black calibration reference reflectance out of tolerance
0x20 ColourConversion Host: Colour computation failed
0x21 HostFirmwareIncompatible Host: Host software incompatible with the instrument firmware
0x28 TargetDefinitionParse Host: Target definition syntax error
0x29 TargetDefinitionParameter Host: Target definition parameter of the wrong type or value
0x2a TargetDefinitionFieldCount Host: Target definition field count does not match NUMBER_OF_FIELDS
0x2b TargetDefinitionSetCount Host: Target definition set count does not match NUMBER_OF_SETS
0x30 InvalidIndex Host: Invalid index
0x31 InvalidSheetIndex Host: Invalid sheet index
0x32 InvalidGridIndex Host: Invalid grid index
0x33 InvalidMarkIndex Host: Invalid alignment mark index
0x34 InvalidFieldIndex Host: Invalid reporting field index
0x38 ScanAlignment Host: Scan or alignment error
0x39 MaxOffset Driver: Mid-scan alignment correction too large
0x3a NoEdge Driver: No alignment edge found in the scan data
0x3b AlignmentFailed Driver: Target could not be aligned
0x3c ScanCancelled Host: Scan cancelled by a command or by the button
0x3d MarkNotFound Driver: Alignment mark not found in the scan data
0x3e GridUndefined Host: Grid undefined
0x3f MarkUndefined Host: Alignment mark undefined
0x40 AlignOnMarkFailed Host: Align on mark failed
0x41 AlignOnMarksFailed Host: Align on marks failed
0x42 AlignOnPatchFailed Host: Align on patch failed
0x43 AlignOnPatchesFailed Host: Align on patches failed
0x44 ScanGridFailed Host: Scan grid failed
0x45 ScanGridAlignFailed Host: Scan grid with alignment failed
0x46 CalibrationFailed Host: Calibration failed during target scan
0x47 BackerVerify Driver: Backer verification failed
0x48 UvVerify Driver: UV filter verification failed
0x49 BadTolerance Driver: Unknown tolerance name
0x4a OrientationMismatch Host: Positional accuracy scan on a grid of more than one row and column
0x4b AlignmentDiagonal Host: Alignment stream attempted on a diagonal
0x4c BarcodeReadFailed Host: Barcode could not be read
0x4d BarcodeUndefined Host: Barcode undefined
";

    #[test]
    fn every_named_code_keeps_its_code_origin_and_message() {
        let table: Vec<String> = InstrumentStatus::NAMED
            .iter()
            .map(|status| {
                format!(
                    "{:#04x} {status:?} {:?}: {}",
                    status.code(),
                    status.origin(),
                    status.message()
                )
            })
            .collect();
        assert_eq!(table, PINNED_TABLE.lines().collect::<Vec<_>>());
        let unlisted = InstrumentStatus::Unlisted(0x50);
        assert_eq!((unlisted.code(), unlisted.origin()), (0x50, StatusOrigin::Unknown));
    }
}

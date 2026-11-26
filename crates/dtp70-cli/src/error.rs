//! What can end a command, and the exit status each ends with.
//!
//! Every flow returns `Result<(), CliError>`; `main` turns the error into a
//! message on standard error and an [`ExitStatus`]. A few ends were already
//! explained to the operator in the dialogue (giving up, a chart left
//! incomplete): [`CliError::is_reported`] is `true` for those and `main`
//! prints nothing more.

use std::path::PathBuf;
use std::process::ExitCode;

use dtp70::usb::UsbError;
use dtp70::{Error, SheetError};
use thiserror::Error;

use crate::chart::ChartError;
use crate::files::FileError;
use crate::generate::TooManyPasses;
use crate::generate::patches::PatchSetError;
use crate::output::OutputError;
use crate::output::partial::PartialError;

/// How the program ends. The numbers are part of the interface and are listed
/// in `dtp70 --help` and `docs/reference.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExitStatus {
    /// The work was done: the result is written, or the instrument was
    /// listed, described or ejected, or the head moved.
    Success,
    /// The program found a fault in itself ([`CliError::Internal`]).
    Failure,
    /// The command line is wrong, or names a value the driver refuses.
    Usage,
    /// The chart, the partial file or the output path cannot be used;
    /// nothing was read. Found before the instrument is opened, except a
    /// sheet too wide for the head's travel.
    Input,
    /// No instrument could be opened (none attached, no permission, another
    /// program has it), or it did not answer as a DTP70 or could not be
    /// initialised.
    NoInstrument,
    /// An instrument or measurement error ended the read and the user gave
    /// up after it, or the session of `info` or `eject` could not be closed,
    /// or `head` could not move the head.
    InstrumentError,
    /// The communication with the instrument failed: the session is dead and
    /// the instrument must be switched off and on again.
    SessionDead,
    /// The user gave up: at a prompt, with Esc or `q`, or by pressing or
    /// holding the instrument's button; or the program was interrupted
    /// (Ctrl-C, Ctrl-\\, a termination signal) and released the instrument
    /// first.
    UserAbort,
    /// The read ended without giving up but the chart is not complete: a
    /// sheet was skipped, or `--sheet` left sheets out.
    Incomplete,
    /// Sheets were read but the result or the partial file could not be
    /// written.
    OutputNotWritten,
}

impl ExitStatus {
    /// Every status, in the order of their numbers.
    pub const ALL: [Self; 10] = [
        Self::Success,
        Self::Failure,
        Self::Usage,
        Self::Input,
        Self::NoInstrument,
        Self::InstrumentError,
        Self::SessionDead,
        Self::UserAbort,
        Self::Incomplete,
        Self::OutputNotWritten,
    ];

    /// The process exit code.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Success => 0,
            Self::Failure => 1,
            Self::Usage => 2,
            Self::Input => 3,
            Self::NoInstrument => 4,
            Self::InstrumentError => 5,
            Self::SessionDead => 6,
            Self::UserAbort => 7,
            Self::Incomplete => 8,
            Self::OutputNotWritten => 9,
        }
    }

    /// What the status means, for the documentation.
    #[must_use]
    pub const fn meaning(self) -> &'static str {
        match self {
            Self::Success => {
                "done: the result or the chart is written, or the instrument was listed, described or ejected, or the head moved"
            }
            Self::Failure => "an internal error of the program (please report it)",
            Self::Usage => {
                "bad command line, or an option value the driver or a chart's layout refuses"
            }
            Self::Input => {
                "the chart, the patch set, the partial file or an output path cannot be used (an OUTPUT.partial left without --resume included); nothing was read or made. Found before the instrument is opened, except a sheet too wide for the head's travel, which is found once the session has started"
            }
            Self::NoInstrument => {
                "no instrument could be opened or initialised (none attached, no permission, not a DTP70), or `list` found none"
            }
            Self::InstrumentError => {
                "an instrument or measurement error ended the read, and you gave up after it; or the session of `info` or `eject` could not be closed; or `head` could not move the head"
            }
            Self::SessionDead => {
                "communication with the instrument failed: switch it off and on again"
            }
            Self::UserAbort => {
                "you gave up (q, Esc, or the instrument's button), or the program was interrupted (Ctrl-C, Ctrl-\\, SIGTERM, SIGHUP); the instrument was released first"
            }
            Self::Incomplete => {
                "the chart is not complete (a sheet was skipped, or --sheet left sheets out); the sheets read are in OUTPUT.partial"
            }
            Self::OutputNotWritten => {
                "sheets were read but the result or the partial file could not be written (the message says where the readings were kept, if anywhere); or `chart` could not write its files"
            }
        }
    }
}

impl From<ExitStatus> for ExitCode {
    fn from(status: ExitStatus) -> Self {
        Self::from(status.code())
    }
}

/// A chart, partial file or output path that cannot be used. Found before
/// the instrument is opened, except [`InputError::Sheet`] for a sheet too
/// wide for the head's travel, which needs the instrument's constants and is
/// found once the session has started (nothing has been read then).
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum InputError {
    /// A file cannot be read.
    #[error(transparent)]
    File(#[from] FileError),
    /// The chart is not usable; the message names the keyword or patch.
    #[error("{path}: {error}", path = .path.display())]
    Chart {
        /// The `.ti2`.
        path: PathBuf,
        /// What is wrong with it.
        error: ChartError,
    },
    /// The patch set of `dtp70 chart` is not usable; the message names the
    /// keyword, field or patch.
    #[error("{path}: {error}", path = .path.display())]
    Patches {
        /// The `.ti1`.
        path: PathBuf,
        /// What is wrong with it.
        error: PatchSetError,
    },
    /// The patches of a `.ti1` do not fit a chart.
    #[error("{path}: {error}", path = .path.display())]
    ChartTooLarge {
        /// The `.ti1`.
        path: PathBuf,
        /// Why.
        error: TooManyPasses,
    },
    /// Two of the files of `dtp70 chart` are one file.
    #[error(
        "{first} and {second} are the same file: the patch set, the chart and the PDF must be three files",
        first = .first.display(),
        second = .second.display()
    )]
    SameFile {
        /// One path.
        first: PathBuf,
        /// The other.
        second: PathBuf,
    },
    /// The file is CGATS but not a `.ti2`.
    #[error("{path} is not a .ti2 file (it starts with {found}, not CTI2)", path = .path.display())]
    NotTi2 {
        /// The file.
        path: PathBuf,
        /// Its identifier.
        found: String,
    },
    /// A sheet's grid does not fit the instrument.
    #[error("{path}: sheet {sheet} cannot be read: {error}", path = .path.display())]
    Sheet {
        /// The `.ti2`.
        path: PathBuf,
        /// The 1-based sheet.
        sheet: usize,
        /// The driver's reason.
        error: dtp70::ChartError,
    },
    /// The partial file cannot be read.
    #[error("--resume: {0}")]
    PartialFile(FileError),
    /// A partial file exists and `--resume` was not given: a read without it
    /// would replace the sheets it holds.
    #[error(
        "{path} holds the sheets of an earlier read that stopped: give --resume to read the others, or --discard-partial to delete it and read the chart from the start",
        path = .path.display()
    )]
    PartialExists {
        /// The partial file.
        path: PathBuf,
    },
    /// The partial file is not of this chart or run.
    #[error("--resume: {path}: {error}", path = .path.display())]
    Partial {
        /// The partial file.
        path: PathBuf,
        /// Why it does not fit (boxed: it is large, and rare).
        error: Box<PartialError>,
    },
    /// `--sheet` names a sheet the chart does not have.
    #[error("--sheet {sheet}: the chart has {count} sheet{}", if *.count == 1 { "" } else { "s" })]
    NoSuchSheet {
        /// The sheet asked for.
        sheet: usize,
        /// Sheets in the chart.
        count: usize,
    },
    /// The output would overwrite the chart.
    #[error("the output file must not be the chart file")]
    OutputIsChart,
    /// A file `dtp70 chart` would write exists, and `--force` was not given.
    #[error(
        "{path} exists: sheets printed from the chart it belongs to could no longer be read once it is replaced. Give another name, or --force to replace it",
        path = .path.display()
    )]
    OutputExists {
        /// The file.
        path: PathBuf,
    },
    /// The output path names a directory or another file that is not a
    /// regular file.
    #[error("{output} is a directory or another kind of file that a result cannot replace", output = .output.display())]
    OutputNotAFile {
        /// The output path.
        output: PathBuf,
    },
    /// The output cannot be created, found out before the instrument is
    /// touched.
    #[error(
        "cannot create {temporary}, so {output} could not be written either; nothing was sent to the instrument ({source})",
        temporary = .error.path.display(), output = .output.display(), source = .error.source
    )]
    OutputNotWritable {
        /// The output file.
        output: PathBuf,
        /// What failed.
        error: FileError,
    },
}

/// A result that cannot be written.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum OutputFailure {
    /// The values cannot be put in the format.
    #[error(transparent)]
    Render(#[from] OutputError),
    /// The file cannot be written.
    #[error(transparent)]
    Write(#[from] FileError),
}

/// Where readings were kept that could not go to their file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavedTo {
    /// In the partial file, where `--resume` takes them.
    Partial(PathBuf),
    /// In a new file elsewhere (the current directory), because the partial
    /// file could not be written either.
    Elsewhere(PathBuf),
}

/// What [`CliError::Output`] says about where the readings are.
fn saved_text(saved: Option<&SavedTo>) -> String {
    match saved {
        Some(SavedTo::Partial(path)) => format!(
            "; the readings are kept in {}: run the same command with --resume to write the result without reading again",
            path.display()
        ),
        Some(SavedTo::Elsewhere(path)) => format!(
            "; the readings are kept in {}: move it to OUTPUT.partial and run the same command with --resume to write the result without reading again",
            path.display()
        ),
        None => "; the readings could not be kept".to_owned(),
    }
}

/// What ended a command.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CliError {
    /// A command line the driver or the chart cannot satisfy.
    #[error("{0}")]
    Usage(String),
    /// The chart, partial file or output path.
    #[error(transparent)]
    Input(#[from] InputError),
    /// The instrument could not be found, opened or initialised.
    #[error("{}", open_message(.0))]
    NoInstrument(Error),
    /// The session of `info` or `eject` could not be closed: a sheet may
    /// still be gripped, or the communication failed.
    #[error("the session with the instrument could not be closed: {0}")]
    Instrument(Error),
    /// `head clean` or `head park` could not move the head: the move was
    /// refused (nothing sent) or failed. The session was closed.
    #[error("the head move was refused or failed: {0}")]
    Head(Error),
    /// The user gave up, or an error ended the read and the user gave up
    /// after it. Already shown in the dialogue.
    #[error("stopped before the chart was complete")]
    GaveUp {
        /// The error the user gave up after, if any.
        cause: Option<Error>,
    },
    /// Sheets are missing and nobody gave up. Already shown in the dialogue.
    #[error("the chart is not complete")]
    Incomplete,
    /// Sheets were read but their file (the result or the partial file)
    /// could not be written.
    #[error("{path} could not be written: {error}{}", saved_text(.saved.as_ref()), path = .path.display())]
    Output {
        /// The file that failed.
        path: PathBuf,
        /// Why.
        error: OutputFailure,
        /// Where the readings were kept instead, if anywhere.
        saved: Option<SavedTo>,
    },
    /// A file of `dtp70 chart` could not be written. Nothing was measured, so
    /// nothing is lost.
    #[error("{0}")]
    NotWritten(FileError),
    /// The program was interrupted (an interrupt or termination signal, or
    /// Ctrl-C) outside a read's dialogue. If the instrument was opened, its
    /// session was closed first.
    #[error("{}", if *.instrument_opened {
        "interrupted: the session with the instrument was closed before stopping"
    } else {
        "interrupted before the instrument was opened: nothing was sent to it"
    })]
    Interrupted {
        /// Whether a session had been started.
        instrument_opened: bool,
    },
    /// No instrument is attached (for `list`).
    #[error("{0}")]
    NoneAttached(UsbError),
    /// The program found something wrong with itself: a bug.
    #[error("internal error (please report it): {0}")]
    Internal(String),
}

/// The text for an instrument that could not be opened or initialised.
fn open_message(error: &Error) -> String {
    match error {
        Error::Usb(_) | Error::UnknownModel { .. } => error.to_string(),
        _ => format!("the instrument could not be initialised: {error}"),
    }
}

impl CliError {
    /// The exit status this ends the program with.
    #[must_use]
    pub fn status(&self) -> ExitStatus {
        match self {
            Self::Usage(_) => ExitStatus::Usage,
            Self::Input(_) => ExitStatus::Input,
            Self::NoInstrument(_) | Self::NoneAttached(_) => ExitStatus::NoInstrument,
            Self::Instrument(error) | Self::Head(error) => status_of(error),
            Self::GaveUp { cause } => cause.as_ref().map_or(ExitStatus::UserAbort, status_of),
            Self::Interrupted { .. } => ExitStatus::UserAbort,
            Self::Incomplete => ExitStatus::Incomplete,
            Self::Output { .. } | Self::NotWritten(_) => ExitStatus::OutputNotWritten,
            Self::Internal(_) => ExitStatus::Failure,
        }
    }

    /// Whether the operator has been told already, in the dialogue, so that
    /// nothing more is printed.
    #[must_use]
    pub fn is_reported(&self) -> bool {
        matches!(self, Self::GaveUp { .. } | Self::Incomplete)
    }
}

/// The status an error of the driver ends the program with.
fn status_of(error: &Error) -> ExitStatus {
    if error.is_session_dead() {
        ExitStatus::SessionDead
    } else if error.is_user_abort() {
        ExitStatus::UserAbort
    } else {
        ExitStatus::InstrumentError
    }
}

/// Argyll's name for the class of an instrument status code. Every named code has
/// its own arm; a code the driver does not name (and one a later driver may
/// add) is a "Hardware Failure". Codes of the vendor's script commands and target
/// definitions, which the driver never sends, are classed by what they say.
#[must_use]
#[expect(
    clippy::match_same_arms,
    reason = "the named hardware codes are listed apart from the wildcard of later codes"
)]
pub fn instrument_status_class(status: dtp70::InstrumentStatus) -> &'static str {
    use dtp70::InstrumentStatus as S;
    match status {
        S::UserAbort | S::ScanCancelled => "User hit Abort Key",
        S::NeedsCalibration => "Instrument needs calibration",
        S::BackerUnknown => "Wrong Sensor Position",
        S::BadCommand | S::MissingParameter | S::BlobPastEnd => "Communication protocol breakdown",
        S::ParameterAdjusted
        | S::BadParameters
        | S::TargetDefinitionParse
        | S::TargetDefinitionParameter
        | S::TargetDefinitionFieldCount
        | S::TargetDefinitionSetCount
        | S::InvalidIndex
        | S::InvalidSheetIndex
        | S::InvalidGridIndex
        | S::InvalidMarkIndex
        | S::InvalidFieldIndex
        | S::BadTolerance => "Bad Parameter Value",
        S::NoScanBuffer
        | S::ScanAlignment
        | S::MaxOffset
        | S::NoEdge
        | S::AlignmentFailed
        | S::MarkNotFound
        | S::AlignOnMarkFailed
        | S::AlignOnMarksFailed
        | S::AlignOnPatchFailed
        | S::AlignOnPatchesFailed
        | S::ScanGridFailed
        | S::ScanGridAlignFailed
        | S::OrientationMismatch
        | S::AlignmentDiagonal
        | S::BarcodeReadFailed
        | S::NotACheckMate
        | S::CheckMateBarcode => "Measurement misread",
        S::GridUndefined
        | S::MarkUndefined
        | S::BarcodeUndefined
        | S::BackerVerify
        | S::UvVerify
        | S::HostFirmwareIncompatible
        | S::BlobFormatTooNew
        | S::CheckMateSheetMismatch
        | S::CheckMateHistoryVersion
        | S::CheckMateMeasurementCount
        | S::CheckMateTargetAge => "Wrong or conflicting setup",
        S::BlobProblem
        | S::BlobNotInFileTable
        | S::BlobWriteCheck
        | S::LampLife
        | S::LampDim
        | S::BlobFull
        | S::BlobInvalid
        | S::FirmwareIdMismatch
        | S::FirmwareBootIncompatible
        | S::FirmwareCorrupt
        | S::FirmwareRestart
        | S::CheckMateDataInvalid
        | S::LampDimWarning
        | S::SensorChannel
        | S::DarkReference
        | S::ColourConversion
        | S::CalibrationFailed
        | S::Unlisted(_) => "Hardware Failure",
        // The enum is non-exhaustive: a code a later driver names.
        _ => "Hardware Failure",
    }
}

/// Argyll's name for the class of an error, as `chartread` shows it in "Got
/// 'class' (message) error."
#[must_use]
pub fn error_class(error: &Error) -> &'static str {
    match error {
        Error::Transport(_) | Error::SessionDead(_) => "Communications failure",
        Error::Protocol(_) => "Communication protocol breakdown",
        Error::Instrument { status, .. } => instrument_status_class(*status),
        Error::Refused(_) | Error::Chart(_) | Error::Sheet(SheetError::AlreadyRead) => {
            "Wrong or conflicting setup"
        }
        Error::Calibration(_) | Error::Sheet(_) => "Hardware Failure",
        Error::Alignment(_) | Error::Measurement(_) => "Measurement misread",
        Error::Aborted(_) => "User hit Abort Key",
        Error::UnknownModel { .. } => "Not expected instrument model",
        Error::Option(_) => "Bad Parameter Value",
        _ => "Non-specific error",
    }
}

#[cfg(test)]
mod tests {
    use dtp70::{AbortSource, AlignmentError, FatalError, InstrumentStatus, TransportError};

    use super::*;

    #[test]
    fn the_statuses_have_distinct_numbers_in_order() {
        let codes: Vec<u8> = ExitStatus::ALL.iter().map(|status| status.code()).collect();
        assert_eq!(codes, (0..10).collect::<Vec<u8>>());
        assert!(ExitStatus::ALL.iter().all(|status| !status.meaning().is_empty()));
    }

    #[test]
    fn errors_end_with_their_status() {
        let dead = Error::SessionDead(FatalError::Transport(TransportError::Timeout));
        assert_eq!(CliError::GaveUp { cause: Some(dead) }.status(), ExitStatus::SessionDead);
        let misread = Error::Alignment(AlignmentError::NoEdge);
        assert_eq!(CliError::GaveUp { cause: Some(misread) }.status(), ExitStatus::InstrumentError);
        let abort = Error::Aborted(AbortSource::Operator);
        assert_eq!(CliError::GaveUp { cause: Some(abort) }.status(), ExitStatus::UserAbort);
        assert_eq!(CliError::GaveUp { cause: None }.status(), ExitStatus::UserAbort);
        assert_eq!(CliError::Incomplete.status(), ExitStatus::Incomplete);
        assert!(CliError::Incomplete.is_reported());
        assert!(!CliError::Usage("x".into()).is_reported());
    }

    #[test]
    fn every_named_status_has_its_class() {
        use dtp70::InstrumentStatus as S;
        let expected = |status: S| match status.code() {
            0x14 | 0x3C => "User hit Abort Key",
            0x08 => "Instrument needs calibration",
            0x0B => "Wrong Sensor Position",
            0x01 | 0x02 | 0x06 => "Communication protocol breakdown",
            0x03 | 0x04 | 0x28..=0x2B | 0x30..=0x34 | 0x49 => "Bad Parameter Value",
            0x07 | 0x16 | 0x1C | 0x38..=0x3B | 0x3D | 0x40..=0x45 | 0x4A..=0x4C => {
                "Measurement misread"
            }
            0x15 | 0x17 | 0x18 | 0x1A | 0x1B | 0x21 | 0x3E | 0x3F | 0x47 | 0x48 | 0x4D => {
                "Wrong or conflicting setup"
            }
            0x05 | 0x09 | 0x0A | 0x0C..=0x13 | 0x19 | 0x1D..=0x20 | 0x46 => "Hardware Failure",
            code => panic!("no class pinned for 0x{code:02X}"),
        };
        for status in S::NAMED {
            assert_eq!(instrument_status_class(status), expected(status), "{status:?}");
            let error =
                Error::Instrument { command: dtp70::protocol::command::Mnemonic::Ms, status };
            assert_eq!(error_class(&error), expected(status), "{status:?}");
            // The exit status follows the class: an abort ends with 7, every other code
            // with 5.
            let exit = if expected(status) == "User hit Abort Key" {
                ExitStatus::UserAbort
            } else {
                ExitStatus::InstrumentError
            };
            assert_eq!(status_of(&error), exit, "{status:?}");
        }
        assert_eq!(instrument_status_class(S::from_code(0x22)), "Hardware Failure");
    }

    #[test]
    fn classes_are_chartreads() {
        assert_eq!(error_class(&Error::Alignment(AlignmentError::NoEdge)), "Measurement misread");
        assert_eq!(error_class(&Error::Aborted(AbortSource::Operator)), "User hit Abort Key");
        assert_eq!(
            error_class(&Error::Instrument {
                command: dtp70::protocol::command::Mnemonic::Xy,
                status: InstrumentStatus::UserAbort
            }),
            "User hit Abort Key"
        );
        assert_eq!(
            error_class(&Error::Transport(TransportError::Timeout)),
            "Communications failure"
        );
    }
}

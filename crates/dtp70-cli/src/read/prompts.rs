//! What a read says to the operator and what it asks.
//!
//! The wording is `chartread`'s: the prompt that asks for a sheet, "Got
//! 'class' (message) error." with its hint, and the questions after an error
//! and after a sheet that looks wrong.

use dtp70::{Error, SheetError};

use crate::chart::SheetCheck;
use crate::console::Console;

/// What the operator chose after an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    /// Try again.
    Retry,
    /// Leave this sheet out and go on with the next.
    Skip,
    /// Stop reading.
    GiveUp,
}

/// What the operator chose about a sheet that looks wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    /// Keep the values.
    Keep,
    /// Read the sheet again.
    Retry,
    /// Stop reading.
    GiveUp,
}

/// The prompt that asks for a sheet. The first has no blank line before it.
pub(super) fn ask_for_sheet(console: &mut impl Console, sheet: usize, total: usize, first: bool) {
    console.discard_pending_keys();
    console.say(&format!(
        "{}Please insert sheet {sheet} of {total} into the instrument's feeder,\n\
         printed side up, top edge first, then\n",
        if first { "" } else { "\n" }
    ));
    console.say(&start_prompt(false));
}

/// The line that asks to start the sheet: the end of the sheet prompt, and,
/// capitalised, the reminder after an error.
pub(super) fn start_prompt(capitalised: bool) -> String {
    let lead = if capitalised { "Press" } else { "press" };
    format!("{lead} the instrument's button or hit return to continue, Esc or 'q' to give up")
}

/// "Got 'class' (message) error." and, for a dead session, what to do.
pub(super) fn report_error(console: &mut impl Console, error: &Error) {
    console.say(&format!("Got '{}' ({error}) error.\n", error_class(error)));
    if error.is_session_dead() {
        console.say("The DTP70 must be switched off and on again before it is used again.\n");
    }
}

/// Reports an error and asks what to do: retry, skip the sheet (where
/// `can_skip`) or give up. A dead session is not offered for retry: only a power cycle helps.
pub(super) fn ask_after_error(console: &mut impl Console, error: &Error, can_skip: bool) -> Choice {
    console.discard_pending_keys();
    report_error(console, error);
    if error.is_session_dead() {
        return Choice::GiveUp;
    }
    console.say("If the sheet has been ejected, insert it again before retrying.\n");
    console.say(&format!(
        "Hit Esc or 'q' to give up,{} any other key to retry:",
        if can_skip { " 's' to skip this sheet," } else { "" }
    ));
    let key = console.wait_key();
    console.say("\n");
    if key.is_abort() {
        Choice::GiveUp
    } else if can_skip && key.is_letter('s') {
        Choice::Skip
    } else {
        Choice::Retry
    }
}

/// Tells the operator what is wrong with a sheet just read, and asks what to
/// do. `sheet` is 0-based.
pub(super) fn ask_about_sheet(
    console: &mut impl Console,
    sheet: usize,
    check: &SheetCheck,
) -> Verdict {
    console.discard_pending_keys();
    if let Some(other) = check.other_page {
        console.say(&format!(
            "Sheet {} looks like page {}, not page {} (L* correlation with the .ti2 {:.3}, with \
             page {} {:.3}).\n",
            sheet + 1,
            other.page + 1,
            sheet + 1,
            other.own_correlation,
            other.page + 1,
            other.best_correlation
        ));
    }
    if let Some(repeated) = check.repeated_sheet {
        console.say(&format!(
            "Sheet {} reads like sheet {} again (mean L* difference {:.2}): the same page fed \
             twice?\n",
            sheet + 1,
            repeated.sheet + 1,
            repeated.mean_delta_l
        ));
    }
    console.say(&format!(
        "Hit 'r' to read sheet {} again, Esc or 'q' to give up, any other key to keep these \
         values:",
        sheet + 1
    ));
    let key = console.wait_key();
    console.say("\n");
    if key.is_abort() {
        Verdict::GiveUp
    } else if key.is_letter('r') {
        Verdict::Retry
    } else {
        Verdict::Keep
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
fn instrument_status_class(status: dtp70::InstrumentStatus) -> &'static str {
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
fn error_class(error: &Error) -> &'static str {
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
    use dtp70::{AbortSource, AlignmentError, TransportError};

    use super::*;
    use crate::console::{Key, ScriptedConsole};

    fn answer_after_error(key: Key) -> Choice {
        let mut console = ScriptedConsole::new().answer(key);
        ask_after_error(&mut console, &Error::Alignment(AlignmentError::NoEdge), true)
    }

    /// The keys a console gives at the error prompt. Keys a terminal ignores
    /// (arrows, control chords) never reach it: see `terminal::key_of`.
    #[test]
    fn the_error_prompt_retries_on_any_other_key_and_gives_up_on_the_abort_keys() {
        for key in [Key::Enter, Key::Space, Key::Char('x'), Key::Char('R'), Key::Char('1')] {
            assert_eq!(answer_after_error(key), Choice::Retry, "{key:?}");
        }
        assert_eq!(answer_after_error(Key::Char('s')), Choice::Skip);
        assert_eq!(answer_after_error(Key::Char('S')), Choice::Skip);
        for key in [Key::Escape, Key::Char('q'), Key::Interrupt, Key::EndOfInput] {
            assert_eq!(answer_after_error(key), Choice::GiveUp, "{key:?}");
        }
        // Without a skip, `s` is any other key.
        let mut console = ScriptedConsole::new().answer(Key::Char('s'));
        let error = Error::Alignment(AlignmentError::NoEdge);
        assert_eq!(ask_after_error(&mut console, &error, false), Choice::Retry);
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
        }
        assert_eq!(instrument_status_class(S::from_code(0x22)), "Hardware Failure");
    }

    #[test]
    fn classes_are_chartreads() {
        assert_eq!(error_class(&Error::Alignment(AlignmentError::NoEdge)), "Measurement misread");
        assert_eq!(error_class(&Error::Aborted(AbortSource::Operator)), "User hit Abort Key");
        assert_eq!(
            error_class(&Error::Transport(TransportError::Timeout)),
            "Communications failure"
        );
    }
}

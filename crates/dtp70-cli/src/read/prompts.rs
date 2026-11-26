//! What a read says to the operator and what it asks.
//!
//! The wording is `chartread`'s: the prompt that asks for a sheet, "Got
//! 'class' (message) error." with its hint, and the questions after an error
//! and after a sheet that looks wrong.

use dtp70::Error;

use crate::chart::SheetCheck;
use crate::console::Console;
use crate::error::error_class;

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

#[cfg(test)]
mod tests {
    use dtp70::AlignmentError;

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
}

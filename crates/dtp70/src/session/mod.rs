//! The session around the pages: start-up, the LED and the button, the trigger wait, page
//! start and finish, abort checks, and the close.
//!
//! Everything here works on an [`Instrument`] the caller
//! owns, with the session's [`Options`](crate::options::Options) and, where the
//! application is asked, an [`Operator`](crate::operator::Operator). The layers above
//! call it in this order:
//!
//! 1. [`start_session`]: `MN`, getting back in step with replies an earlier session left
//!    queued, and the model check.
//! 2. [`identify`]: `VI 01` (and the check that the replies are in step), `VI 00`,
//!    `SN 00`, then the caller's loading of the calibration constants, all read again if
//!    a button hold made the instrument answer 0x14 meanwhile.
//! 3. [`finish_initialisation`]: `EP` (unless
//!    [`Options::eject_at_init`](crate::options::Options::eject_at_init) is off),
//!    `HS 1000`, `LM 1`, `SR 100`, the LED idle.
//! 4. Per page: [`start_page`] (LED ready, trigger wait, lamp temperature, `GP`); the
//!    page itself calls [`check_abort`] between its steps and [`abandon_page`] on an
//!    error; [`finish_page`] (lamp off, `EP`) when the sheet is released.
//! 5. [`close_session`]: lamp off and eject if needed, the LED idle.
//!
//! The LED (`IS`) is sent only when its value changes, never when
//! [`Options::use_led`](crate::options::Options::use_led) is off, and never again in the
//! session once an `IS` was answered with an error other than 0x14: a read never fails
//! because of the LED.
//!
//! A button hold makes the firmware eject the sheet, switch the lamp off and set the LED
//! idle by itself, then answer every command with status 0x14 for a few seconds.
//! [`wait_button_release`] waits that out, polling with `IS 01` (or `XY`), so that the
//! commands after it are not refused.

mod page;
mod panel;
mod start;
#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod testing;

pub use page::{
    EJECT_ATTEMPTS, EJECT_RETRY_PAUSE, GripFailure, PAGE_START_LAMP_MAX, abandon_page, check_abort,
    clean_up_failed_page, eject_again_after_failed_eject, eject_sheet, finish_page, grip_sheet,
    start_page,
};
pub use panel::{
    HOLD_MAX_WAIT, HOLD_POLL_INTERVAL, TRIGGER_POLL_INTERVAL, set_led, set_page_error_led,
    wait_button_release, wait_for_trigger,
};
pub use start::{
    FIRMWARE_PREFIX, INIT_ROUNDS, Identity, MODEL_NAME, Model, STALE_REPLY_MAX_READS, SessionStage,
    close_session, finish_initialisation, identify, sheet_at_start, start_session,
};

use crate::error::Error;
use crate::instrument::Instrument;
use crate::protocol::status::InstrumentStatus;
use crate::transport::{Clock, Transport};

/// Whether `result` is a reply with status 0x14 ("aborted by user"): the answer to a
/// command pending during a button hold, and to every command for a few seconds after
/// it.
fn is_user_abort_status<R>(result: &Result<R, Error>) -> bool {
    matches!(result, Err(Error::Instrument { status: InstrumentStatus::UserAbort, .. }))
}

/// The error that killed the session, if it is dead: what an operation reports when the
/// session died under it.
fn death_error<T: Transport, C: Clock>(instrument: &Instrument<T, C>) -> Option<Error> {
    instrument.link().death().cloned().map(Error::from)
}

//! Page start and finish, the clean-up after a failed page, and the abort check between
//! the steps of a page.
//!
//! `GP` grips the sheet and `EP` ejects it: both **move the paper**. `LP 00` switches the
//! lamp off. The order of the commands, the pauses and the conditions that skip a step
//! are the behaviour run on the instrument.

use std::time::Duration;

use log::{debug, info};

use super::is_user_abort_status;
use super::panel::{set_led, set_page_error_led, wait_button_release, wait_for_trigger};
use crate::error::{AbortSource, Error, SheetError};
use crate::instrument::Instrument;
use crate::mechanism::{Lamp, Sheet};
use crate::operator::{Measuring, Operator};
use crate::options::{Options, TriggerMode};
use crate::protocol::command::LedState;
use crate::transport::{Clock, Transport};
use crate::units::Celsius;

/// Highest lamp temperature at which a page is started: above it the page is refused
/// before anything moves. A safety limit of the driver.
const PAGE_START_LAMP_MAX: Celsius = Celsius::new(48.0);

/// Most `EP`s sent for one eject: an `EP` answered with an instrument error is sent again
/// (such an error has never been seen).
const EJECT_ATTEMPTS: u32 = 3;

/// Pause before an `EP` is sent again.
pub(super) const EJECT_RETRY_PAUSE: Duration = Duration::from_millis(500);

/// A page start that failed, by how far it got.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum GripFailure {
    /// The page ended before `GP` was sent (the `MT` query failed, or the lamp is too
    /// warm): nothing moved.
    BeforeGrip(Error),
    /// `GP` was sent and failed (or killed the session): a sheet may be gripped.
    GripSent(Error),
}

/// Grips the sheet for a page: reads the lamp temperature (`MT`) and refuses the page
/// above [`PAGE_START_LAMP_MAX`] with nothing moved, then sends `GP`, which **grips the
/// sheet and pulls it in** by 2-3 mm (the rollers run whether or not a sheet is in).
///
/// The button press and hold records are cleared before `GP`, and the press again after
/// it, whatever `GP` answered: the press that started the page (or its bounce) cannot
/// abort it, and from here a press aborts the page. A hold that arrives during `GP` is
/// kept, so it is reported as a hold (never tried on the instrument: the firmware reports
/// a hold only on release, several seconds in, so one cannot be timed to fall inside
/// `GP`).
///
/// `HS`, `LM` and `SR` are not read back or restored around the page: the instrument
/// record tracks the values set.
///
/// # Errors
///
/// [`GripFailure::BeforeGrip`] with the `MT` error or [`SheetError::LampTooHot`];
/// [`GripFailure::GripSent`] with the `GP` error.
pub(super) fn grip_sheet<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<(), GripFailure> {
    let temperature = instrument.lamp_temperature().map_err(GripFailure::BeforeGrip)?;
    info!("lamp temperature {temperature}");
    if temperature.get() > PAGE_START_LAMP_MAX.get() {
        debug!("lamp at {temperature}, not starting");
        return Err(GripFailure::BeforeGrip(SheetError::LampTooHot { temperature }.into()));
    }
    info!("grip the sheet");
    let events = instrument.events_mut();
    events.clear_button_press();
    events.clear_button_hold();
    let result = instrument.grip_sheet();
    // From here a press aborts the page.
    instrument.events_mut().clear_button_press();
    result.map_err(GripFailure::GripSent)
}

/// Starts a page: the LED ready (`IS 01`, if it is not already), the trigger wait for
/// `trigger` ([`wait_for_trigger`]; pass [`TriggerMode::Program`] for none), then the lamp
/// temperature and `GP` ([`grip_sheet`]). **Moves the paper.**
///
/// If `GP` fails with the session alive, the page is abandoned ([`abandon_page`]): a
/// button hold is waited out, the LED set red unless the error is a user abort, the lamp
/// switched off and the sheet ejected.
///
/// # Errors
///
/// The error that killed the session (from `IS 01`, nothing else sent); the trigger
/// wait's error (nothing mechanical sent); the `MT` error or
/// [`SheetError::LampTooHot`] (`GP` not sent); the `GP` error, or the button error the
/// release wait found instead.
pub(crate) fn start_page<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    options: &Options,
    operator: &mut impl Operator,
    trigger: TriggerMode,
) -> Result<(), Error> {
    let frames_sent_at_start = instrument.link().frames_sent();
    instrument.events_mut().clear_user_abort_status();
    set_led(instrument, options, LedState::Ready)?;
    wait_for_trigger(instrument, options, operator, trigger)?;
    match grip_sheet(instrument) {
        Ok(()) => Ok(()),
        Err(GripFailure::BeforeGrip(error)) => Err(error),
        Err(GripFailure::GripSent(error)) => {
            Err(abandon_page(instrument, options, error, frames_sent_at_start))
        }
    }
}

/// Ejects the sheet with `EP`, which **moves the paper** (harmless with an empty feeder).
/// An `EP` answered with an instrument error is sent again [`EJECT_RETRY_PAUSE`] later,
/// up to [`EJECT_ATTEMPTS`] in all. No retry after status 0x14 (a button hold, whose own
/// eject the event records), on a dead session, or once no sheet is recorded as held.
///
/// If a sheet may still be gripped when this gives up, the sheet is recorded as
/// [`Sheet::EjectFailed`]: the next page then ejects again before it grips
/// ([`eject_again_after_failed_eject`]) rather than take the sheet as gripped by its own
/// `GP`.
///
/// # Errors
///
/// [`SheetError::EjectFailed`] after [`EJECT_ATTEMPTS`] failed `EP`s; the error of an `EP`
/// that ended the retries (a dead session, status 0x14).
pub(crate) fn eject_sheet<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<(), Error> {
    let mut attempt: u32 = 1;
    let result = loop {
        let result = instrument.eject_sheet();
        let Err(error) = &result else { break result };
        if instrument.is_session_dead()
            || !instrument.mechanism().sheet().is_held()
            || is_user_abort_status(&result)
        {
            break result;
        }
        if attempt >= EJECT_ATTEMPTS {
            debug!("EP failed {attempt} times (last: {error}): the sheet may still be gripped");
            break Err(SheetError::EjectFailed.into());
        }
        debug!("EP failed ({error}): sending it again in {} ms", EJECT_RETRY_PAUSE.as_millis());
        instrument.sleep(EJECT_RETRY_PAUSE);
        attempt = attempt.saturating_add(1);
    };
    if result.is_err() && instrument.mechanism().sheet().is_held() && !instrument.is_session_dead()
    {
        instrument.mark_eject_failed();
    }
    result
}

/// The end of a page: `LP 00` if the lamp may be on, then `EP` ([`eject_sheet`]) at once
/// if a sheet is held. Each step that applies is tried even if the one before failed.
/// No pause between them: a pause after `LP 00` is needed only before a dark reading, and
/// none follows.
fn switch_lamp_off_and_eject<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<(), Error> {
    let mut result = Ok(());
    if instrument.mechanism().lamp() == Lamp::MayBeOn {
        result = instrument.switch_lamp_off();
    }
    if instrument.mechanism().sheet().is_held() {
        let ejected = eject_sheet(instrument);
        if result.is_ok() {
            result = ejected;
        }
    }
    result
}

/// Finishes a page (the sheet's release, the session close, a refused chart read): **lamp
/// off** with `LP 00` if it may be on, then `EP`, which **moves the paper**, if a sheet is
/// held. A successful read leaves the lamp on and the sheet held for this. The lamp is
/// always switched off: leaving it on gains nothing, as the instrument switches it off by
/// itself about 5 s after the last measurement.
///
/// # Errors
///
/// [`Error::SessionDead`] on a dead session (nothing sent); the first `LP` or eject error
/// ([`eject_sheet`]).
pub(crate) fn finish_page<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<(), Error> {
    instrument.ensure_alive()?;
    info!("finish: lamp off, eject");
    switch_lamp_off_and_eject(instrument)
}

/// Cleans up after an error in a page: lamp off and eject as [`finish_page`], with no
/// result. Sends nothing on a dead session, nor after a button hold (the sheet and the
/// lamp are then recorded as out and off).
pub(super) fn clean_up_failed_page<T: Transport, C: Clock>(instrument: &mut Instrument<T, C>) {
    if instrument.is_session_dead() {
        return;
    }
    info!("error clean-up: lamp off, eject");
    if let Err(error) = switch_lamp_off_and_eject(instrument) {
        debug!("the clean-up failed: {error}");
    }
}

/// Abandons a page that failed with `error`, in this order: waits out a button hold or a
/// 0x14 period ([`wait_button_release`]) and takes its button error in place of `error`;
/// sets the LED red ([`set_page_error_led`]) if a frame was sent since
/// `frames_sent_at_start` (a set-up error that sent nothing leaves the LED as it is);
/// switches the lamp off and ejects ([`clean_up_failed_page`]). Sends nothing on a dead
/// session. **Moves the paper** (`EP`) unless a hold already ejected it.
///
/// `frames_sent_at_start` is [`Link::frames_sent`](crate::link::Link::frames_sent) when
/// the page began. Returns the page's error.
pub(crate) fn abandon_page<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    options: &Options,
    error: Error,
    frames_sent_at_start: u64,
) -> Error {
    if instrument.is_session_dead() {
        return error;
    }
    let error = wait_button_release(instrument, options).err().unwrap_or(error);
    debug!("page failed ({error}), cleaning up");
    if instrument.link().frames_sent() != frames_sent_at_start {
        set_page_error_led(instrument, options, &error);
    }
    clean_up_failed_page(instrument);
    error
}

/// If every `EP` of the last eject failed ([`Sheet::EjectFailed`]), ejects again before a
/// page grips: the sheet recorded as held was not gripped by this page's `GP`, so it must
/// not be read as if it were. Sends `LP 00` if the lamp may be on, then `EP`
/// ([`finish_page`]); nothing otherwise.
///
/// # Errors
///
/// As [`finish_page`] ([`SheetError::EjectFailed`] after its retries).
pub(crate) fn eject_again_after_failed_eject<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<(), Error> {
    if instrument.mechanism().sheet() != Sheet::EjectFailed {
        return Ok(());
    }
    debug!("the last eject failed: ejecting again before the page");
    finish_page(instrument)
}

/// Checks for a pending abort, between the steps of a page: the instrument has no abort
/// command, so a running command always finishes first. Checked in this order: a button
/// hold (event 4), a button press (event 3), then [`Operator::measuring`]. Sends nothing.
///
/// # Errors
///
/// [`AbortSource::ButtonHold`], [`AbortSource::ButtonPress`] or
/// [`AbortSource::Operator`].
pub(crate) fn check_abort<T: Transport, C: Clock>(
    instrument: &Instrument<T, C>,
    operator: &mut impl Operator,
) -> Result<(), AbortSource> {
    if instrument.events().button_held() {
        debug!("button held (event 4): cancelling the page");
        return Err(AbortSource::ButtonHold);
    }
    if instrument.events().button_pressed() {
        debug!("button pressed (event 3): aborting the page");
        return Err(AbortSource::ButtonPress);
    }
    if operator.measuring() == Measuring::Abort {
        debug!("the operator aborted");
        return Err(AbortSource::Operator);
    }
    Ok(())
}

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
pub(crate) const PAGE_START_LAMP_MAX: Celsius = Celsius(48.0);

/// Most `EP`s sent for one eject: an `EP` answered with an instrument error is sent again
/// (such an error has never been seen).
pub(crate) const EJECT_ATTEMPTS: u32 = 3;

/// Pause before an `EP` is sent again.
pub(crate) const EJECT_RETRY_PAUSE: Duration = Duration::from_millis(500);

/// A page start that failed, by how far it got.
#[derive(Debug, Clone, PartialEq)]
pub enum GripFailure {
    /// The page ended before `GP` was sent (the `MT` query failed, or the lamp is too
    /// warm): nothing moved.
    BeforeGrip(Error),
    /// `GP` was sent and failed (or killed the session): a sheet may be gripped.
    GripSent(Error),
}

impl GripFailure {
    /// Whether `GP` was sent.
    #[must_use]
    pub const fn grip_sent(&self) -> bool {
        matches!(self, Self::GripSent(_))
    }

    /// The error.
    #[must_use]
    pub fn into_error(self) -> Error {
        match self {
            Self::BeforeGrip(error) | Self::GripSent(error) => error,
        }
    }
}

impl From<GripFailure> for Error {
    fn from(failure: GripFailure) -> Self {
        failure.into_error()
    }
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
pub(crate) fn grip_sheet<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<(), GripFailure> {
    let temperature = instrument.lamp_temperature().map_err(GripFailure::BeforeGrip)?;
    info!("dtp70: lamp temperature {temperature}");
    if temperature.get() > PAGE_START_LAMP_MAX.get() {
        debug!("dtp70: lamp at {temperature}, not starting");
        return Err(GripFailure::BeforeGrip(SheetError::LampTooHot { temperature }.into()));
    }
    info!("dtp70: grip the sheet");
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
        if result.is_ok()
            || instrument.is_session_dead()
            || !instrument.mechanism().sheet().is_held()
            || is_user_abort_status(&result)
        {
            break result;
        }
        if let Err(error) = &result {
            if attempt >= EJECT_ATTEMPTS {
                debug!(
                    "dtp70: EP failed {attempt} times (last: {error}): the sheet may still be gripped"
                );
                break Err(SheetError::EjectFailed.into());
            }
            debug!(
                "dtp70: EP failed ({error}): sending it again in {} ms",
                EJECT_RETRY_PAUSE.as_millis()
            );
        }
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
    if let Some(cause) = instrument.link().death() {
        return Err(Error::SessionDead(cause.clone()));
    }
    info!("dtp70: finish: lamp off, eject");
    switch_lamp_off_and_eject(instrument)
}

/// Cleans up after an error in a page: lamp off and eject as [`finish_page`], with no
/// result. Sends nothing on a dead session, nor after a button hold (the sheet and the
/// lamp are then recorded as out and off).
pub(crate) fn clean_up_failed_page<T: Transport, C: Clock>(instrument: &mut Instrument<T, C>) {
    if instrument.is_session_dead() {
        return;
    }
    info!("dtp70: error clean-up: lamp off, eject");
    if let Err(error) = switch_lamp_off_and_eject(instrument) {
        debug!("dtp70: the clean-up failed: {error}");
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
    debug!("dtp70: page failed ({error}), cleaning up");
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
    debug!("dtp70: the last eject failed: ejecting again before the page");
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
        debug!("dtp70: button held (event 4): cancelling the page");
        return Err(AbortSource::ButtonHold);
    }
    if instrument.events().button_pressed() {
        debug!("dtp70: button pressed (event 3): aborting the page");
        return Err(AbortSource::ButtonPress);
    }
    if operator.measuring() == Measuring::Abort {
        debug!("dtp70: the operator aborted");
        return Err(AbortSource::Operator);
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use crate::error::AlignmentError;
    use crate::mechanism::SheetAtStart;
    use crate::operator::Armed;
    use crate::protocol::command::Mnemonic;
    use crate::protocol::event::Event;
    use crate::protocol::status::InstrumentStatus;
    use crate::session::testing::{
        ScriptedOperator, TestInstrument, hold_reply, light_lamp, ok_after_event, start, statuses,
    };
    use crate::test_support::{Script, event, reply};
    use crate::transport::TransportError;

    /// An `MT` reply for `celsius`, in sixteenths of a degree.
    fn temperature(script: &Script, sixteenths: u16) {
        script.ok(&sixteenths.to_be_bytes());
    }

    /// 29.5 C.
    fn cool(script: &Script) {
        temperature(script, 472);
    }

    /// Commands that move the paper or the head.
    const MOVING: [&str; 5] = ["GP", "EP", "MH", "ML", "MR"];

    fn moved(script: &Script) -> bool {
        script.sent().iter().any(|command| MOVING.iter().any(|m| command.starts_with(m)))
    }

    /// A sheet gripped by a page, with the lamp lit, the LED ready.
    fn page(options: &Options) -> (Script, TestInstrument) {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[]);
        cool(&script);
        script.ok(&[]);
        start_page(
            &mut instrument,
            options,
            &mut ScriptedOperator::default(),
            TriggerMode::Program,
        )
        .unwrap();
        light_lamp(&script, &mut instrument);
        (script, instrument)
    }

    #[test]
    fn a_grip() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        cool(&script);
        script.ok(&[]);
        // A press and a hold recorded before the grip are forgotten.
        instrument.events_mut().record(Event::ButtonPressed);
        grip_sheet(&mut instrument).unwrap();
        assert_eq!(script.sent(), ["MT", "GP"]);
        assert!(instrument.mechanism().sheet().is_held());
        assert!(!instrument.events().button_pressed());
    }

    #[test]
    fn a_hot_lamp_refuses_the_page_before_anything_moves() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        // 48.0625 C: just above the limit.
        temperature(&script, 769);
        let failure = grip_sheet(&mut instrument).unwrap_err();
        assert!(!failure.grip_sent());
        assert_eq!(
            failure.into_error(),
            Error::Sheet(SheetError::LampTooHot { temperature: Celsius(48.0625) })
        );
        assert_eq!(script.sent(), ["MT"]);
        // 48.0 C exactly is accepted.
        temperature(&script, 768);
        script.ok(&[]);
        grip_sheet(&mut instrument).unwrap();
        assert_eq!(script.sent()[1..], ["MT", "GP"]);
        // Through the page start: the LED ready, MT, nothing that moves.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[]);
        temperature(&script, 800);
        assert!(matches!(
            start_page(
                &mut instrument,
                &Options::default(),
                &mut ScriptedOperator::default(),
                TriggerMode::Program
            ),
            Err(Error::Sheet(SheetError::LampTooHot { .. }))
        ));
        assert_eq!(script.sent(), ["IS 01", "MT"]);
        assert!(!moved(&script));
    }

    #[test]
    fn a_failed_temperature_query_is_before_the_grip() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.status(0x04);
        let failure = grip_sheet(&mut instrument).unwrap_err();
        assert!(matches!(failure, GripFailure::BeforeGrip(Error::Instrument { .. })));
        assert!(!moved(&script));
    }

    #[test]
    fn a_hold_during_the_grip_is_kept_and_a_press_is_not() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        cool(&script);
        ok_after_event(&script, 3, &[]);
        grip_sheet(&mut instrument).unwrap();
        assert!(!instrument.events().button_pressed());
        cool(&script);
        hold_reply(&script);
        let failure = grip_sheet(&mut instrument).unwrap_err();
        assert!(failure.grip_sent());
        assert!(instrument.events().button_held());
    }

    #[test]
    fn a_page_start() {
        // letter-sequence.txt, 65-67: IS 1, MT, GP.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let options = Options::default();
        script.ok(&[]);
        cool(&script);
        script.ok(&[]);
        let mut operator = ScriptedOperator::default();
        start_page(&mut instrument, &options, &mut operator, TriggerMode::Program).unwrap();
        assert_eq!(script.sent(), ["IS 01", "MT", "GP"]);
        // The LED already ready: MT, GP only.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[]);
        set_led(&mut instrument, &options, LedState::Ready).unwrap();
        cool(&script);
        script.ok(&[]);
        start_page(&mut instrument, &options, &mut operator, TriggerMode::Program).unwrap();
        assert_eq!(script.sent(), ["IS 01", "MT", "GP"]);
    }

    #[test]
    fn a_page_start_waits_for_its_trigger() {
        // test_dtp70.c, (c): IS 1, XY x 4 (a press in front of the fourth reply), MT, GP.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[]);
        for _ in 0..3 {
            script.ok(&[0, 0, 0, 0]);
        }
        ok_after_event(&script, 3, &[0, 0, 0, 0]);
        cool(&script);
        script.ok(&[]);
        start_page(
            &mut instrument,
            &Options::default(),
            &mut ScriptedOperator::default(),
            TriggerMode::OperatorOrButton,
        )
        .unwrap();
        assert_eq!(script.sent(), ["IS 01", "XY", "XY", "XY", "XY", "MT", "GP"]);
        // The starting press does not abort the page.
        check_abort(&instrument, &mut ScriptedOperator::default()).unwrap();
        // An operator abort while waiting: no MT, no GP.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[]);
        let mut operator = ScriptedOperator::armed_after(1, Armed::Abort);
        assert_eq!(
            start_page(&mut instrument, &Options::default(), &mut operator, TriggerMode::Operator)
                .unwrap_err(),
            Error::Aborted(AbortSource::Operator)
        );
        assert_eq!(script.sent(), ["IS 01"]);
    }

    #[test]
    fn a_failed_grip_is_cleaned_up() {
        // test_core.c, review fixes: GP answered 0x04 is that error; the clean-up ejects.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[]);
        cool(&script);
        script.status(0x04);
        script.ok(&[]);
        script.ok(&[]);
        let error = start_page(
            &mut instrument,
            &Options::default(),
            &mut ScriptedOperator::default(),
            TriggerMode::Program,
        )
        .unwrap_err();
        assert_eq!(
            error,
            Error::Instrument { command: Mnemonic::Gp, status: InstrumentStatus::BadParameters }
        );
        // The lamp is off, so no LP 00.
        assert_eq!(script.sent(), ["IS 01", "MT", "GP", "IS 02", "EP"]);
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
    }

    #[test]
    fn a_hold_at_the_grip_is_a_cancel_with_no_eject() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[]);
        cool(&script);
        hold_reply(&script);
        statuses(&script, 0x14, 2);
        script.ok(&[]);
        let error = start_page(
            &mut instrument,
            &Options::default(),
            &mut ScriptedOperator::default(),
            TriggerMode::Program,
        )
        .unwrap_err();
        assert_eq!(error, Error::Aborted(AbortSource::ButtonHold));
        // The release polls, then nothing: no IS 02, no LP 00, no EP.
        assert_eq!(script.sent(), ["IS 01", "MT", "GP", "IS 01", "IS 01", "IS 01"]);
    }

    #[test]
    fn a_grip_that_kills_the_session_sends_nothing_more() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[]);
        cool(&script);
        script.fail_read(TransportError::Timeout);
        assert_eq!(
            start_page(
                &mut instrument,
                &Options::default(),
                &mut ScriptedOperator::default(),
                TriggerMode::Program
            )
            .unwrap_err(),
            Error::Transport(TransportError::Timeout)
        );
        assert_eq!(script.sent(), ["IS 01", "MT", "GP"]);
        // An IS 01 that kills the session: nothing else sent.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.fail_read(TransportError::Disconnected);
        assert!(
            start_page(
                &mut instrument,
                &Options::default(),
                &mut ScriptedOperator::default(),
                TriggerMode::Program
            )
            .unwrap_err()
            .is_session_dead()
        );
        assert_eq!(script.sent(), ["IS 01"]);
    }

    #[test]
    fn an_eject() {
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.ok(&[]);
        eject_sheet(&mut instrument).unwrap();
        assert_eq!(script.sent(), ["EP"]);
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
        assert_eq!(script.now(), Duration::ZERO);
    }

    #[test]
    fn a_failed_ep_is_sent_again() {
        // test_core.c, review fixes: one failed EP, sent again 500 ms later.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.status(0x01);
        script.ok(&[]);
        eject_sheet(&mut instrument).unwrap();
        assert_eq!(script.sent(), ["EP", "EP"]);
        assert_eq!(script.now(), EJECT_RETRY_PAUSE);
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
    }

    #[test]
    fn three_failed_eps_give_up_and_the_next_page_ejects_first() {
        // test_core.c, review fixes: three failed EPs, then the hold ejects before it grips.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        statuses(&script, 0x01, 3);
        assert_eq!(
            eject_sheet(&mut instrument).unwrap_err(),
            Error::Sheet(SheetError::EjectFailed)
        );
        assert_eq!(script.sent(), ["EP", "EP", "EP"]);
        assert_eq!(script.now(), EJECT_RETRY_PAUSE * 2);
        assert_eq!(instrument.mechanism().sheet(), Sheet::EjectFailed);
        script.ok(&[]);
        eject_again_after_failed_eject(&mut instrument).unwrap();
        assert_eq!(script.sent()[3..], ["EP"]);
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
        // Nothing left to eject: nothing sent.
        eject_again_after_failed_eject(&mut instrument).unwrap();
        assert_eq!(script.sent().len(), 4);
    }

    #[test]
    fn no_retry_after_0x14_or_on_a_dead_session() {
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.status(0x14);
        assert!(eject_sheet(&mut instrument).unwrap_err().is_user_abort());
        assert_eq!(script.sent(), ["EP"]);
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.fail_read(TransportError::Timeout);
        assert!(eject_sheet(&mut instrument).unwrap_err().is_session_dead());
        assert_eq!(script.sent(), ["EP"]);
        // A hold's event with the failed EP: the sheet is out, no retry.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.bytes(&[event(0xFF, 4), reply(0x01, &[]), event(0xFF, 6)].concat());
        assert!(eject_sheet(&mut instrument).is_err());
        assert_eq!(script.sent(), ["EP"]);
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
    }

    #[test]
    fn a_page_finish() {
        // letter-sequence.txt, 193-194: LP 0, EP, with no pause between them.
        let options = Options::default();
        let (script, mut instrument) = page(&options);
        let sent = script.sent().len();
        let before = script.now();
        script.ok(&[]);
        script.ok(&[]);
        finish_page(&mut instrument).unwrap();
        assert_eq!(script.sent()[sent..], ["LP 00", "EP"]);
        assert_eq!(script.now(), before);
        assert_eq!(instrument.mechanism().lamp(), Lamp::Off);
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
        // Nothing lit, nothing held: nothing sent.
        finish_page(&mut instrument).unwrap();
        assert_eq!(script.sent().len(), sent + 2);
    }

    #[test]
    fn a_failed_lp_still_ejects() {
        let options = Options::default();
        let (script, mut instrument) = page(&options);
        let sent = script.sent().len();
        script.status(0x01);
        script.ok(&[]);
        assert!(matches!(
            finish_page(&mut instrument),
            Err(Error::Instrument { command: Mnemonic::Lp, .. })
        ));
        assert_eq!(script.sent()[sent..], ["LP 00", "EP"]);
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
    }

    #[test]
    fn a_dead_session_finishes_nothing() {
        let options = Options::default();
        let (script, mut instrument) = page(&options);
        script.fail_read(TransportError::Timeout);
        assert!(instrument.head_position().is_err());
        let sent = script.sent().len();
        assert!(matches!(finish_page(&mut instrument), Err(Error::SessionDead(_))));
        clean_up_failed_page(&mut instrument);
        let error = Error::Alignment(AlignmentError::NoEdge);
        assert_eq!(abandon_page(&mut instrument, &options, error.clone(), 0), error);
        assert_eq!(eject_again_after_failed_eject(&mut instrument), Ok(()));
        assert_eq!(script.sent().len(), sent);
    }

    #[test]
    fn an_abandoned_page() {
        // test_dtp70.c, (f): a real error: IS 2, then LP 0 and EP at once.
        let options = Options::default();
        let (script, mut instrument) = page(&options);
        let sent = script.sent().len();
        statuses(&script, 0, 3);
        let error = Error::Alignment(AlignmentError::NoEdge);
        assert_eq!(abandon_page(&mut instrument, &options, error.clone(), 0), error);
        assert_eq!(script.sent()[sent..], ["IS 02", "LP 00", "EP"]);
        assert_eq!(instrument.led(), Some(LedState::Error));
    }

    #[test]
    fn an_abandoned_page_that_sent_nothing_keeps_the_led() {
        let options = Options::default();
        let (script, mut instrument) = page(&options);
        let sent = script.sent().len();
        statuses(&script, 0, 2);
        let frames = instrument.link().frames_sent();
        let error = Error::Alignment(AlignmentError::NoEdge);
        assert_eq!(abandon_page(&mut instrument, &options, error.clone(), frames), error);
        assert_eq!(script.sent()[sent..], ["LP 00", "EP"]);
    }

    #[test]
    fn a_page_abandoned_after_a_press() {
        // test_dtp70.c, (e): no red LED, lamp off and eject at once.
        let options = Options::default();
        let (script, mut instrument) = page(&options);
        instrument.events_mut().record(Event::ButtonPressed);
        let error: Error =
            check_abort(&instrument, &mut ScriptedOperator::default()).unwrap_err().into();
        let sent = script.sent().len();
        let before = script.now();
        statuses(&script, 0, 2);
        assert_eq!(
            abandon_page(&mut instrument, &options, error, 0),
            AbortSource::ButtonPress.into()
        );
        assert_eq!(script.sent()[sent..], ["LP 00", "EP"]);
        assert_eq!(script.now(), before);
    }

    #[test]
    fn a_page_abandoned_after_a_hold() {
        // test_dtp70.c, (e) and (g): a hold that first failed a check is reported as the
        // hold; no IS 02, no LP 00, no EP after the polls.
        let options = Options::default();
        let (script, mut instrument) = page(&options);
        hold_reply(&script);
        assert!(instrument.head_position().is_err());
        let sent = script.sent().len();
        statuses(&script, 0x14, 2);
        script.ok(&[]);
        let error = abandon_page(
            &mut instrument,
            &options,
            Error::Alignment(AlignmentError::PositionMismatch),
            0,
        );
        assert_eq!(error, Error::Aborted(AbortSource::ButtonHold));
        assert_eq!(script.sent()[sent..], ["IS 01", "IS 01", "IS 01"]);
        assert_eq!(instrument.led(), Some(LedState::Ready));
    }

    #[test]
    fn abort_precedence() {
        // sheet-reading.md 16.1: button hold, then button press, then the operator.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let mut operator = ScriptedOperator::measuring(Measuring::Abort);
        instrument.events_mut().record(Event::ButtonHeld);
        instrument.events_mut().record(Event::ButtonPressed);
        assert_eq!(check_abort(&instrument, &mut operator), Err(AbortSource::ButtonHold));
        instrument.events_mut().clear_button_hold();
        assert_eq!(check_abort(&instrument, &mut operator), Err(AbortSource::ButtonPress));
        // The operator is not asked while a button event decides.
        assert_eq!(operator.measuring_calls, 0);
        instrument.events_mut().clear_button_press();
        assert_eq!(check_abort(&instrument, &mut operator), Err(AbortSource::Operator));
        assert_eq!(check_abort(&instrument, &mut operator), Ok(()));
        assert_eq!(operator.measuring_calls, 2);
        assert_eq!(script.writes().len(), 0);
    }
}

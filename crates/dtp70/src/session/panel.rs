//! The front panel: the LED (`IS`), the button, the trigger wait, and the wait for the
//! end of the 0x14 period after a button hold.
//!
//! The firmware's LED: `IS 00` amber (idle), `IS 01` green (ready), `IS 02` red (error),
//! answered at once. A red LED stays red when the button is pressed; only the host clears
//! it. The firmware flashes the LED green by itself while it scans a row.
//!
//! The firmware's button: a short press sends event 3, whatever the LED and whether or
//! not a sheet is loaded; it does not stop a running command. A hold (several seconds)
//! makes the firmware eject the sheet, switch the lamp off and set the LED idle, then
//! send event 4 alone. A command pending meanwhile is answered only after that (about
//! 4.8 s of silence) with status 0x14, and every command is answered 0x14 for about 3 s
//! after it.

use std::time::Duration;

use log::{debug, info};

use super::{death_error, is_user_abort_status};
use crate::error::{AbortSource, Error};
use crate::instrument::Instrument;
use crate::operator::{Armed, Operator};
use crate::options::{Options, TriggerMode};
use crate::protocol::command::LedState;
use crate::transport::{Clock, Transport};

/// Interval of the `XY` polls while the trigger wait watches the button. A poll always
/// gets a reply, which brings the events queued in front of it, so no read times out (on
/// macOS a read timeout makes the USB layer send a clear-halt to the instrument).
pub(crate) const TRIGGER_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Interval of the polls while the instrument answers 0x14 after a button hold (the
/// interval X-Rite's software uses).
pub(crate) const HOLD_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Longest wait for the 0x14 answers to end, from the first poll; then the wait gives up
/// with [`AbortSource::ButtonStuck`]. A limit of the driver's choosing.
pub(crate) const HOLD_MAX_WAIT: Duration = Duration::from_secs(20);

/// Whether an `IS` is sent even when the LED is known to show its value already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedSend {
    /// Only if the LED is not known to show it.
    IfChanged,
    /// Always: a poll after a button hold, whose answer says whether 0x14 is over.
    Always,
}

/// When the first poll of [`poll_while_user_abort`] is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FirstPoll {
    /// At once.
    Now,
    /// After one [`HOLD_POLL_INTERVAL`].
    AfterInterval,
}

/// What [`poll_while_user_abort`] ended with.
#[derive(Debug)]
pub(super) struct Polled<R> {
    /// The first poll result that was not status 0x14, or
    /// [`AbortSource::ButtonStuck`] if the answer was still 0x14 after
    /// [`HOLD_MAX_WAIT`].
    pub(super) result: Result<R, Error>,
    /// The number of polls made.
    pub(super) polls: u32,
}

/// Whether the LED may be used: the option is on and no `IS` has failed in this session.
fn led_in_use<T: Transport, C: Clock>(instrument: &Instrument<T, C>, options: &Options) -> bool {
    options.use_led && !instrument.led_unsupported()
}

/// Sends `IS state`, unless the LED is not used, the session is dead, or (with
/// [`LedSend::IfChanged`]) the LED is known to show `state` already. An `IS` answered with
/// an error other than 0x14 marks the LED unsupported for the rest of the session and is
/// not an error. Nothing moves.
///
/// Returns the `IS` error only for a dead session or status 0x14 (a button hold).
fn send_led<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    options: &Options,
    state: LedState,
    send: LedSend,
) -> Result<(), Error> {
    if !led_in_use(instrument, options) || instrument.is_session_dead() {
        return Ok(());
    }
    if send == LedSend::IfChanged && instrument.led() == Some(state) {
        return Ok(());
    }
    let result = instrument.set_led(state);
    match result {
        Ok(()) => Ok(()),
        Err(_) if instrument.is_session_dead() || is_user_abort_status(&result) => result,
        Err(error) => {
            debug!(
                "dtp70: IS {state:?} failed ({error}): the LED is not used for the rest of the session"
            );
            instrument.mark_led_unsupported();
            Ok(())
        }
    }
}

/// Sets the LED to `state` with `IS`, only if it is not known to show it already, and
/// never when [`Options::use_led`] is off or an earlier `IS` failed. Sends `IS` at most;
/// nothing moves. A failed `IS` is not an error: one answered 0x14 is sent again next
/// time, any other failure stops the LED being used for the session.
///
/// # Errors
///
/// Only a dead session, whether it died now or before (then nothing is sent): the error
/// that killed it.
pub(crate) fn set_led<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    options: &Options,
    state: LedState,
) -> Result<(), Error> {
    if let Err(error) = send_led(instrument, options, state, LedSend::IfChanged) {
        debug!("dtp70: IS {state:?} not acknowledged ({error})");
    }
    death_error(instrument).map_or(Ok(()), Err)
}

/// After an error in a page that sent something, sets the LED red (`IS 02`) before the
/// clean-up. Sends nothing for a user abort ([`Error::is_user_abort`]: a button press or
/// hold, status 0x14, the operator) or on a dead session. Nothing moves.
pub(crate) fn set_page_error_led<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    options: &Options,
    error: &Error,
) {
    if instrument.is_session_dead() || error.is_user_abort() {
        return;
    }
    info!("dtp70: error in the page: LED red (IS 02) before the clean-up");
    // A dead session is reported by the clean-up's own check.
    let _ = set_led(instrument, options, LedState::Error);
}

/// Polls while the answer is status 0x14: calls `poll`, and again every
/// [`HOLD_POLL_INTERVAL`] while it returns 0x14, for at most [`HOLD_MAX_WAIT`] from the
/// start. Sends what `poll` sends. Logs nothing; the callers log the outcome.
pub(super) fn poll_while_user_abort<T: Transport, C: Clock, R>(
    instrument: &mut Instrument<T, C>,
    first: FirstPoll,
    mut poll: impl FnMut(&mut Instrument<T, C>) -> Result<R, Error>,
) -> Polled<R> {
    let start = instrument.now();
    if first == FirstPoll::AfterInterval {
        instrument.sleep(HOLD_POLL_INTERVAL);
    }
    let mut polls: u32 = 0;
    loop {
        let result = poll(instrument);
        polls = polls.saturating_add(1);
        if !is_user_abort_status(&result) {
            return Polled { result, polls };
        }
        if instrument.now().saturating_sub(start) >= HOLD_MAX_WAIT {
            return Polled { result: Err(AbortSource::ButtonStuck.into()), polls };
        }
        instrument.sleep(HOLD_POLL_INTERVAL);
    }
}

/// One poll of the button release wait: `IS 01`, sent even if the LED is ready already,
/// or `XY` when the LED is not used. If the `IS` fails with a status other than 0x14 the
/// LED is no longer used and an `XY` follows at once, as the failed `IS` says nothing
/// about the button (such a failure has never been seen).
fn poll_button_release<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    options: &Options,
) -> Result<(), Error> {
    if led_in_use(instrument, options) {
        let result = send_led(instrument, options, LedState::Ready, LedSend::Always);
        if !instrument.led_unsupported() {
            return result;
        }
    }
    instrument.head_position().map(|_| ())
}

/// Waits out a button hold or a status 0x14 period, so that the commands that follow are
/// not answered 0x14. Does nothing unless a hold (event 4) or a 0x14 answer has been
/// recorded and not yet waited out, or if the session is dead.
///
/// After a hold the firmware has already ejected the sheet, switched the lamp off and set
/// the LED idle: that is recorded again (a command since may have changed the record), so
/// the clean-up that follows sends neither `LP 00` nor `EP`. After a bare 0x14 nothing is
/// recorded and the normal clean-up follows.
///
/// Then polls with `IS 01` (or `XY` when the LED is not used) every
/// [`HOLD_POLL_INTERVAL`] while the answer is 0x14; any other answer, an error included,
/// ends the wait. **Sends** `IS 01` or `XY` only; nothing moves. Clears the hold and the
/// 0x14 records.
///
/// # Errors
///
/// [`AbortSource::ButtonHold`] after a hold (whatever command the hold made fail);
/// [`AbortSource::ButtonStuck`] if the 0x14 answers last [`HOLD_MAX_WAIT`]; the error
/// that killed the session if a poll did.
pub(crate) fn wait_button_release<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    options: &Options,
) -> Result<(), Error> {
    if instrument.is_session_dead() || !instrument.events().release_wait_pending() {
        return Ok(());
    }
    let was_held = instrument.events().button_held();
    if was_held {
        instrument.events_mut().clear_button_hold();
        debug!("dtp70: button held: the instrument has ejected the sheet itself");
        instrument.record_hold_aftermath();
    }
    info!(
        "dtp70: button held or status 0x14: polling every {} ms while 0x14 (at most {} s)",
        HOLD_POLL_INTERVAL.as_millis(),
        HOLD_MAX_WAIT.as_secs()
    );
    let polled = poll_while_user_abort(instrument, FirstPoll::Now, |instrument| {
        poll_button_release(instrument, options)
    });
    instrument.events_mut().clear_user_abort_status();
    if let Err(stuck @ Error::Aborted(AbortSource::ButtonStuck)) = polled.result {
        debug!(
            "dtp70: still status 0x14 after {} polls ({} s): cleaning up anyway",
            polled.polls,
            HOLD_MAX_WAIT.as_secs()
        );
        return Err(stuck);
    }
    if let Some(death) = death_error(instrument) {
        debug!("dtp70: the session died while waiting for the button release");
        return Err(death);
    }
    debug!("dtp70: button released after {} polls", polled.polls);
    if was_held { Err(AbortSource::ButtonHold.into()) } else { Ok(()) }
}

/// Forgets the button press and hold recorded.
fn forget_button<T: Transport, C: Clock>(instrument: &mut Instrument<T, C>) {
    let events = instrument.events_mut();
    events.clear_button_press();
    events.clear_button_hold();
}

/// Waits for the trigger that starts a page, with no time limit.
///
/// - [`TriggerMode::Program`]: no wait, nothing sent.
/// - [`TriggerMode::Operator`]: asks [`Operator::armed`] every [`TRIGGER_POLL_INTERVAL`]
///   until it answers [`Armed::Trigger`] or [`Armed::Abort`]. Sends nothing. With an
///   operator that never triggers (such as [`NoOperator`](crate::operator::NoOperator))
///   this waits for ever: the caller must not choose this mode then.
/// - [`TriggerMode::OperatorOrButton`]: each round sends `XY` (whose reply brings the
///   events queued in front of it), then asks the operator. A button press (event 3)
///   starts the page; a hold (event 4), an `XY` answered with an error, or the operator's
///   abort ends the wait with nothing mechanical sent. After a hold or a 0x14 answer the
///   0x14 period is waited out first ([`wait_button_release`]), so an immediate retry is
///   not refused. Sends `XY`, and `IS 01` while waiting out a hold.
///
/// The press that started the page is forgotten, so it cannot abort the page; on a
/// trigger [`Operator::triggered`] is called.
///
/// # Errors
///
/// [`AbortSource::Operator`] when the operator aborts; [`AbortSource::ButtonHold`] on a
/// hold; [`AbortSource::ButtonStuck`] if its 0x14 answers last 20 s; the `XY` error (status
/// 0x14 among them).
pub(crate) fn wait_for_trigger<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    options: &Options,
    operator: &mut impl Operator,
    mode: TriggerMode,
) -> Result<(), Error> {
    let use_button = match mode {
        TriggerMode::Program => return Ok(()),
        TriggerMode::Operator => {
            info!("dtp70: waiting for the operator");
            false
        }
        TriggerMode::OperatorOrButton => {
            info!(
                "dtp70: waiting for the button or the operator: XY every {} ms",
                TRIGGER_POLL_INTERVAL.as_millis()
            );
            true
        }
    };
    forget_button(instrument);
    loop {
        if use_button {
            let answer = instrument.head_position();
            let user_abort = is_user_abort_status(&answer);
            if let Err(mut error) = answer {
                // Wait out the 0x14 period so that a retry is not refused.
                if (user_abort || instrument.events().button_held())
                    && let Err(release) = wait_button_release(instrument, options)
                {
                    error = release;
                }
                forget_button(instrument);
                instrument.events_mut().clear_user_abort_status();
                return Err(error);
            }
            if instrument.events().button_held() {
                debug!("dtp70: button held while waiting: cancelled");
                let released = wait_button_release(instrument, options);
                forget_button(instrument);
                return Err(released.err().unwrap_or_else(|| AbortSource::ButtonHold.into()));
            }
            if instrument.events().button_pressed() {
                debug!("dtp70: button pressed: starting");
                break;
            }
        }
        match operator.armed() {
            Armed::Abort => {
                debug!("dtp70: the operator aborted the wait");
                return Err(AbortSource::Operator.into());
            }
            Armed::Trigger => break,
            Armed::Wait => {}
        }
        instrument.sleep(TRIGGER_POLL_INTERVAL);
    }
    forget_button(instrument);
    operator.triggered();
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use crate::mechanism::{Lamp, Sheet, SheetAtStart};
    use crate::protocol::event::Event;
    use crate::session::testing::{
        ScriptedOperator, TestInstrument, hold_reply, light_lamp, ok_after_event, position, start,
        statuses,
    };
    use crate::test_support::Script;
    use crate::transport::TransportError;

    fn no_led() -> Options {
        Options { use_led: false, ..Options::default() }
    }

    /// The pauses since `before`, in whole polls of `interval`.
    fn waited(script: &Script, before: Duration, interval: Duration) -> u128 {
        script.now().saturating_sub(before).as_millis() / interval.as_millis()
    }

    #[test]
    fn the_led_is_sent_only_to_change_it() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let options = Options::default();
        script.ok(&[]);
        script.ok(&[]);
        set_led(&mut instrument, &options, LedState::Idle).unwrap();
        set_led(&mut instrument, &options, LedState::Idle).unwrap();
        set_led(&mut instrument, &options, LedState::Ready).unwrap();
        set_led(&mut instrument, &options, LedState::Ready).unwrap();
        assert_eq!(script.sent(), ["IS 00", "IS 01"]);
    }

    #[test]
    fn no_led_sends_no_is() {
        // test_dtp70.c, (b): the no-LED option drops every IS.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        for state in [LedState::Idle, LedState::Ready, LedState::Error] {
            set_led(&mut instrument, &no_led(), state).unwrap();
        }
        set_page_error_led(
            &mut instrument,
            &no_led(),
            &Error::Sheet(crate::error::SheetError::EjectFailed),
        );
        assert_eq!(script.writes().len(), 0);
    }

    #[test]
    fn a_failed_is_stops_the_led_for_the_session() {
        // test_dtp70.c, (h): one IS answered with an error, none after it.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let options = Options::default();
        script.status(0x01);
        set_led(&mut instrument, &options, LedState::Idle).unwrap();
        assert!(instrument.led_unsupported());
        set_led(&mut instrument, &options, LedState::Ready).unwrap();
        set_led(&mut instrument, &options, LedState::Error).unwrap();
        assert_eq!(script.sent(), ["IS 00"]);
        assert!(!instrument.is_session_dead());
    }

    #[test]
    fn an_is_answered_0x14_is_sent_again() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let options = Options::default();
        script.status(0x14);
        set_led(&mut instrument, &options, LedState::Ready).unwrap();
        assert!(!instrument.led_unsupported());
        assert_eq!(instrument.led(), None);
        script.ok(&[]);
        set_led(&mut instrument, &options, LedState::Ready).unwrap();
        assert_eq!(script.sent(), ["IS 01", "IS 01"]);
    }

    #[test]
    fn an_is_that_kills_the_session_is_an_error() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let options = Options::default();
        script.fail_read(TransportError::Disconnected);
        assert_eq!(
            set_led(&mut instrument, &options, LedState::Ready).unwrap_err(),
            Error::Transport(TransportError::Disconnected)
        );
        // Dead: nothing more is sent, and every call says so.
        assert_eq!(
            set_led(&mut instrument, &options, LedState::Idle).unwrap_err(),
            Error::Transport(TransportError::Disconnected)
        );
        assert_eq!(script.sent(), ["IS 01"]);
    }

    #[test]
    fn the_page_error_led_is_not_set_for_a_user_abort() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let options = Options::default();
        for error in [
            Error::Aborted(AbortSource::ButtonPress),
            Error::Aborted(AbortSource::ButtonHold),
            Error::Aborted(AbortSource::ButtonStuck),
            Error::Aborted(AbortSource::Operator),
            Error::Instrument {
                command: crate::protocol::command::Mnemonic::Ms,
                status: crate::protocol::status::InstrumentStatus::UserAbort,
            },
        ] {
            set_page_error_led(&mut instrument, &options, &error);
        }
        assert_eq!(script.writes().len(), 0);
        script.ok(&[]);
        set_page_error_led(
            &mut instrument,
            &options,
            &Error::Alignment(crate::error::AlignmentError::NoEdge),
        );
        assert_eq!(script.sent(), ["IS 02"]);
    }

    #[test]
    fn nothing_to_wait_out() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        wait_button_release(&mut instrument, &Options::default()).unwrap();
        assert_eq!(script.writes().len(), 0);
        assert_eq!(script.now(), Duration::ZERO);
    }

    /// A gripped sheet, the lamp lit and the LED ready, then a hold answered as the unit
    /// does: the pending `XY` gets 0x14 behind event 4.
    fn held_during_a_page(options: &Options) -> (Script, TestInstrument) {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[]);
        set_led(&mut instrument, options, LedState::Ready).unwrap();
        script.ok(&[]);
        instrument.grip_sheet().unwrap();
        light_lamp(&script, &mut instrument);
        hold_reply(&script);
        assert!(instrument.head_position().is_err());
        (script, instrument)
    }

    #[test]
    fn a_hold_is_waited_out_with_is_01_polls() {
        // test_dtp70.c, (g): the hold, then IS 01 every 500 ms: 0x14, 0x14, 0x14, OK.
        let options = Options::default();
        let (script, mut instrument) = held_during_a_page(&options);
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
        // A stream since the hold's event lit the lamp again in the record.
        light_lamp(&script, &mut instrument);
        assert_eq!(instrument.mechanism().lamp(), Lamp::MayBeOn);
        let sent = script.sent().len();
        let before = script.now();
        statuses(&script, 0x14, 3);
        script.ok(&[]);
        assert_eq!(
            wait_button_release(&mut instrument, &options).unwrap_err(),
            Error::Aborted(AbortSource::ButtonHold)
        );
        assert_eq!(script.sent()[sent..], ["IS 01", "IS 01", "IS 01", "IS 01"]);
        assert_eq!(waited(&script, before, HOLD_POLL_INTERVAL), 3);
        // The firmware's eject and lamp off recorded; the LED ready again; all cleared.
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
        assert_eq!(instrument.mechanism().lamp(), Lamp::Off);
        assert_eq!(instrument.led(), Some(LedState::Ready));
        assert!(!instrument.events().release_wait_pending());
        // Waited out: a second call sends nothing.
        wait_button_release(&mut instrument, &options).unwrap();
        assert_eq!(script.sent().len(), sent + 4);
    }

    #[test]
    fn with_no_led_the_polls_are_xy() {
        let options = no_led();
        let (script, mut instrument) = held_during_a_page(&options);
        let sent = script.sent().len();
        statuses(&script, 0x14, 2);
        script.ok(&position(0, 0));
        assert!(wait_button_release(&mut instrument, &options).unwrap_err().is_user_abort());
        assert_eq!(script.sent()[sent..], ["XY", "XY", "XY"]);
        assert!(!script.sent().iter().any(|command| command.starts_with("IS")));
    }

    #[test]
    fn a_bare_0x14_is_waited_out_and_records_nothing() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let options = Options::default();
        script.ok(&[]);
        instrument.grip_sheet().unwrap();
        script.status(0x14);
        assert!(instrument.head_position().is_err());
        assert!(instrument.events().release_wait_pending());
        script.status(0x14);
        script.ok(&[]);
        wait_button_release(&mut instrument, &options).unwrap();
        assert_eq!(script.sent()[2..], ["IS 01", "IS 01"]);
        // No hold: the sheet is still recorded as held, so the clean-up ejects.
        assert!(instrument.mechanism().sheet().is_held());
        assert!(!instrument.events().release_wait_pending());
    }

    #[test]
    fn a_button_never_released() {
        // test_dtp70.c, (g): 0x14 for good: 20 s of polls, then the stuck error.
        let options = Options::default();
        let (script, mut instrument) = held_during_a_page(&options);
        let sent = script.sent().len();
        let before = script.now();
        statuses(&script, 0x14, 60);
        assert_eq!(
            wait_button_release(&mut instrument, &options).unwrap_err(),
            Error::Aborted(AbortSource::ButtonStuck)
        );
        let polls = script.sent().len() - sent;
        assert_eq!(polls, 41);
        assert!((30..=42).contains(&polls));
        assert_eq!(script.now().saturating_sub(before), HOLD_MAX_WAIT);
        assert!(!instrument.events().release_wait_pending());
        assert!(!instrument.is_session_dead());
    }

    #[test]
    fn an_is_error_while_polling_switches_to_xy() {
        let options = Options::default();
        let (script, mut instrument) = held_during_a_page(&options);
        let sent = script.sent().len();
        script.status(0x14);
        script.status(0x01);
        script.ok(&position(0, 0));
        assert_eq!(
            wait_button_release(&mut instrument, &options).unwrap_err(),
            Error::Aborted(AbortSource::ButtonHold)
        );
        // The failed IS is followed by an XY at once, with no pause.
        assert_eq!(script.sent()[sent..], ["IS 01", "IS 01", "XY"]);
        assert!(instrument.led_unsupported());
    }

    #[test]
    fn a_poll_that_kills_the_session() {
        let options = Options::default();
        let (script, mut instrument) = held_during_a_page(&options);
        script.status(0x14);
        script.fail_read(TransportError::Disconnected);
        assert_eq!(
            wait_button_release(&mut instrument, &options).unwrap_err(),
            Error::Transport(TransportError::Disconnected)
        );
        assert!(instrument.is_session_dead());
    }

    #[test]
    fn the_program_trigger_does_not_wait() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let mut operator = ScriptedOperator::default();
        wait_for_trigger(&mut instrument, &Options::default(), &mut operator, TriggerMode::Program)
            .unwrap();
        assert_eq!(script.writes().len(), 0);
        assert_eq!((operator.armed_calls, operator.triggered_calls), (0, 0));
    }

    #[test]
    fn the_operator_trigger_sends_nothing() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let mut operator = ScriptedOperator::armed_after(2, Armed::Trigger);
        wait_for_trigger(
            &mut instrument,
            &Options::default(),
            &mut operator,
            TriggerMode::Operator,
        )
        .unwrap();
        assert_eq!(script.writes().len(), 0);
        assert_eq!((operator.armed_calls, operator.triggered_calls), (3, 1));
        assert_eq!(script.now(), TRIGGER_POLL_INTERVAL * 2);
        // A press of the button does not start the page in this mode.
        let mut operator = ScriptedOperator::armed_after(1, Armed::Abort);
        instrument.events_mut().record(Event::ButtonPressed);
        assert_eq!(
            wait_for_trigger(
                &mut instrument,
                &Options::default(),
                &mut operator,
                TriggerMode::Operator
            )
            .unwrap_err(),
            Error::Aborted(AbortSource::Operator)
        );
        assert_eq!(operator.triggered_calls, 0);
        assert_eq!(script.writes().len(), 0);
    }

    #[test]
    fn a_button_press_starts_the_page() {
        // test_dtp70.c, (c): XY every 250 ms until a press comes in front of the fourth reply.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let mut operator = ScriptedOperator::default();
        // A press left from before the wait is forgotten.
        instrument.events_mut().record(Event::ButtonPressed);
        for _ in 0..3 {
            script.ok(&position(0, 0));
        }
        ok_after_event(&script, 3, &position(0, 0));
        wait_for_trigger(
            &mut instrument,
            &Options::default(),
            &mut operator,
            TriggerMode::OperatorOrButton,
        )
        .unwrap();
        assert_eq!(script.sent(), ["XY", "XY", "XY", "XY"]);
        assert_eq!(script.now(), TRIGGER_POLL_INTERVAL * 3);
        assert_eq!(script.read_timeouts(), 0);
        // The operator was asked after each poll but the last; the press is forgotten.
        assert_eq!((operator.armed_calls, operator.triggered_calls), (3, 1));
        assert!(!instrument.events().button_pressed());
    }

    #[test]
    fn the_operator_triggers_in_the_button_mode() {
        // test_dtp70.c, (d): the operator triggers at its third answer, after three XY.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let mut operator = ScriptedOperator::armed_after(2, Armed::Trigger);
        for _ in 0..3 {
            script.ok(&position(0, 0));
        }
        wait_for_trigger(
            &mut instrument,
            &Options::default(),
            &mut operator,
            TriggerMode::OperatorOrButton,
        )
        .unwrap();
        assert_eq!(script.sent(), ["XY", "XY", "XY"]);
        assert_eq!(operator.triggered_calls, 1);
        // An abort ends the wait with nothing mechanical sent.
        let mut operator = ScriptedOperator::armed_after(1, Armed::Abort);
        script.ok(&position(0, 0));
        script.ok(&position(0, 0));
        assert_eq!(
            wait_for_trigger(
                &mut instrument,
                &Options::default(),
                &mut operator,
                TriggerMode::OperatorOrButton
            )
            .unwrap_err(),
            Error::Aborted(AbortSource::Operator)
        );
        assert_eq!(script.sent()[3..], ["XY", "XY"]);
    }

    #[test]
    fn a_hold_while_waiting() {
        // test_dtp70.c, (d) and A2-05: the XY answered OK with the hold in front, then the
        // 0x14 period waited out with IS 01: only XY and IS 01 are sent.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let options = Options::default();
        let mut operator = ScriptedOperator::default();
        script.ok(&position(0, 0));
        ok_after_event(&script, 4, &position(0, 0));
        script.status(0x14);
        script.ok(&[]);
        assert_eq!(
            wait_for_trigger(
                &mut instrument,
                &options,
                &mut operator,
                TriggerMode::OperatorOrButton
            )
            .unwrap_err(),
            Error::Aborted(AbortSource::ButtonHold)
        );
        assert_eq!(script.sent(), ["XY", "XY", "IS 01", "IS 01"]);
        assert_eq!(operator.triggered_calls, 0);
        let events = *instrument.events();
        assert!(!events.button_held() && !events.button_pressed() && !events.user_abort_status());
    }

    #[test]
    fn a_hold_answered_0x14_while_waiting() {
        // test_dtp70.c, A2-05 "as the unit makes it": the pending XY is answered 0x14 behind
        // event 4, then three more commands are answered 0x14; four IS 01 polls.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let options = Options::default();
        let mut operator = ScriptedOperator::default();
        script.ok(&position(0, 0));
        hold_reply(&script);
        statuses(&script, 0x14, 3);
        script.ok(&[]);
        assert_eq!(
            wait_for_trigger(
                &mut instrument,
                &options,
                &mut operator,
                TriggerMode::OperatorOrButton
            )
            .unwrap_err(),
            Error::Aborted(AbortSource::ButtonHold)
        );
        assert_eq!(script.sent(), ["XY", "XY", "IS 01", "IS 01", "IS 01", "IS 01"]);
        let events = *instrument.events();
        assert!(!events.button_held() && !events.button_pressed() && !events.user_abort_status());
        // The release poll set the LED ready, so the next page's IS 01 is not needed; the
        // next wait starts at once.
        assert_eq!(instrument.led(), Some(LedState::Ready));
        let mut operator = ScriptedOperator::armed_after(0, Armed::Trigger);
        wait_for_trigger(&mut instrument, &options, &mut operator, TriggerMode::Operator).unwrap();
    }

    #[test]
    fn an_xy_answered_0x14_while_waiting() {
        // A bare 0x14 (no hold event): waited out, then the 0x14 error is the result.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let options = Options::default();
        let mut operator = ScriptedOperator::default();
        script.status(0x14);
        script.ok(&[]);
        let error = wait_for_trigger(
            &mut instrument,
            &options,
            &mut operator,
            TriggerMode::OperatorOrButton,
        )
        .unwrap_err();
        assert!(matches!(
            error,
            Error::Instrument { status: crate::protocol::status::InstrumentStatus::UserAbort, .. }
        ));
        assert!(error.is_user_abort());
        assert_eq!(script.sent(), ["XY", "IS 01"]);
        assert!(!instrument.events().release_wait_pending());
        // Another error ends the wait as it is, with no poll.
        script.status(0x04);
        assert!(matches!(
            wait_for_trigger(
                &mut instrument,
                &options,
                &mut operator,
                TriggerMode::OperatorOrButton
            ),
            Err(Error::Instrument { .. })
        ));
        assert_eq!(script.sent()[2..], ["XY"]);
    }
}

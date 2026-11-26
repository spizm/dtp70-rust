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

use super::is_user_abort_status;
use crate::error::{AbortSource, Error};
use crate::instrument::Instrument;
use crate::operator::{Armed, Operator};
use crate::options::{Options, TriggerMode};
use crate::protocol::command::LedState;
use crate::transport::{Clock, Transport};

/// Interval of the `XY` polls while the trigger wait watches the button. A poll always
/// gets a reply, which brings the events queued in front of it, so no read times out (on
/// macOS a read timeout makes the USB layer send a clear-halt to the instrument).
pub(super) const TRIGGER_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Interval of the polls while the instrument answers 0x14 after a button hold. Taken as
/// given, not varied on the instrument.
pub(super) const HOLD_POLL_INTERVAL: Duration = Duration::from_millis(500);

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
                "IS {state:?} failed ({error}): the LED is not used for the rest of the session"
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
        debug!("IS {state:?} not acknowledged ({error})");
    }
    instrument.ensure_survived()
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
    info!("error in the page: LED red (IS 02) before the clean-up");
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
        debug!("button held: the instrument has ejected the sheet itself");
        instrument.record_hold_aftermath();
    }
    info!(
        "button held or status 0x14: polling every {} ms while 0x14 (at most {} s)",
        HOLD_POLL_INTERVAL.as_millis(),
        HOLD_MAX_WAIT.as_secs()
    );
    let polled = poll_while_user_abort(instrument, FirstPoll::Now, |instrument| {
        poll_button_release(instrument, options)
    });
    instrument.events_mut().clear_user_abort_status();
    if let Err(stuck @ Error::Aborted(AbortSource::ButtonStuck)) = polled.result {
        debug!(
            "still status 0x14 after {} polls ({} s): cleaning up anyway",
            polled.polls,
            HOLD_MAX_WAIT.as_secs()
        );
        return Err(stuck);
    }
    instrument.ensure_survived().inspect_err(|_| {
        debug!("the session died while waiting for the button release");
    })?;
    debug!("button released after {} polls", polled.polls);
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
/// hold; [`AbortSource::ButtonStuck`] if its 0x14 answers last [`HOLD_MAX_WAIT`]; the `XY`
/// error (status 0x14 among them).
pub(crate) fn wait_for_trigger<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    options: &Options,
    operator: &mut impl Operator,
    mode: TriggerMode,
) -> Result<(), Error> {
    let use_button = match mode {
        TriggerMode::Program => return Ok(()),
        TriggerMode::Operator => {
            info!("waiting for the operator");
            false
        }
        TriggerMode::OperatorOrButton => {
            info!(
                "waiting for the button or the operator: XY every {} ms",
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
                debug!("button held while waiting: cancelled");
                let released = wait_button_release(instrument, options);
                forget_button(instrument);
                return Err(released.err().unwrap_or_else(|| AbortSource::ButtonHold.into()));
            }
            if instrument.events().button_pressed() {
                debug!("button pressed: starting");
                break;
            }
        }
        match operator.armed() {
            Armed::Abort => {
                debug!("the operator aborted the wait");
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

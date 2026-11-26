use std::time::Duration;

use crate::error::{AbortSource, Error};
use crate::mechanism::{Lamp, Sheet, SheetAtStart};
use crate::operator::Armed;
use crate::options::{Options, TriggerMode};
use crate::protocol::command::LedState;
use crate::protocol::event::Event;
use crate::session::panel::{
    HOLD_MAX_WAIT, HOLD_POLL_INTERVAL, TRIGGER_POLL_INTERVAL, set_led, set_page_error_led,
    wait_button_release, wait_for_trigger,
};
use crate::test_support::{
    Script, ScriptedOperator, TestInstrument, hold_reply, light_lamp, ok_after_event, position,
    start, statuses,
};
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
    // The no-LED option drops every IS.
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
    // One IS answered with an error, none after it.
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
    // The hold, then IS 01 every 500 ms: 0x14, 0x14, 0x14, OK.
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
    // 0x14 for good: 20 s of polls, then the stuck error.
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
    wait_for_trigger(&mut instrument, &Options::default(), &mut operator, TriggerMode::Operator)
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
    // XY every 250 ms until a press comes in front of the fourth reply.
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
    // The operator triggers at its third answer, after three XY.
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
    // The XY answered OK with the hold in front, then the 0x14 period waited out with IS 01:
    // only XY and IS 01 are sent.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let options = Options::default();
    let mut operator = ScriptedOperator::default();
    script.ok(&position(0, 0));
    ok_after_event(&script, 4, &position(0, 0));
    script.status(0x14);
    script.ok(&[]);
    assert_eq!(
        wait_for_trigger(&mut instrument, &options, &mut operator, TriggerMode::OperatorOrButton)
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
    // As the unit answers a hold: the pending XY is answered 0x14 behind event 4, then three
    // more commands are answered 0x14; four IS 01 polls.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let options = Options::default();
    let mut operator = ScriptedOperator::default();
    script.ok(&position(0, 0));
    hold_reply(&script);
    statuses(&script, 0x14, 3);
    script.ok(&[]);
    assert_eq!(
        wait_for_trigger(&mut instrument, &options, &mut operator, TriggerMode::OperatorOrButton)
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
    let error =
        wait_for_trigger(&mut instrument, &options, &mut operator, TriggerMode::OperatorOrButton)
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
        wait_for_trigger(&mut instrument, &options, &mut operator, TriggerMode::OperatorOrButton),
        Err(Error::Instrument { .. })
    ));
    assert_eq!(script.sent()[2..], ["XY"]);
}

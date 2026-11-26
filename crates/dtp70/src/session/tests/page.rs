use std::time::Duration;

use crate::error::AlignmentError;
use crate::error::{AbortSource, Error, SheetError};
use crate::mechanism::SheetAtStart;
use crate::mechanism::{Lamp, Sheet};
use crate::operator::Armed;
use crate::operator::Measuring;
use crate::options::{Options, TriggerMode};
use crate::protocol::command::LedState;
use crate::protocol::command::Mnemonic;
use crate::protocol::event::Event;
use crate::protocol::status::InstrumentStatus;
use crate::session::page::{
    EJECT_RETRY_PAUSE, GripFailure, abandon_page, check_abort, clean_up_failed_page,
    eject_again_after_failed_eject, eject_sheet, finish_page, grip_sheet, start_page,
};
use crate::session::panel::set_led;
use crate::test_support::{
    Script, ScriptedOperator, TestInstrument, event, hold_reply, light_lamp, ok_after_event, reply,
    start, statuses,
};
use crate::transport::TransportError;
use crate::units::Celsius;

/// Queues an `MT` reply of `sixteenths` sixteenths of a degree Celsius.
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
    start_page(&mut instrument, options, &mut ScriptedOperator::default(), TriggerMode::Program)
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
    assert_eq!(
        grip_sheet(&mut instrument).unwrap_err(),
        GripFailure::BeforeGrip(Error::Sheet(SheetError::LampTooHot {
            temperature: Celsius::new(48.0625)
        }))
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
    assert!(matches!(failure, GripFailure::GripSent(_)));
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
    let before = script.sent().len();
    start_page(&mut instrument, &options, &mut operator, TriggerMode::Program).unwrap();
    assert_eq!(script.sent()[before..], ["MT", "GP"]);
}

#[test]
fn a_page_start_waits_for_its_trigger() {
    // IS 1, XY x 4 (a press in front of the fourth reply), MT, GP.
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
    // GP answered 0x04 is that error; the clean-up ejects.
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
    // One failed EP, sent again 500 ms later.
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
    // Three failed EPs, then the hold ejects before it grips.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    statuses(&script, 0x01, 3);
    assert_eq!(eject_sheet(&mut instrument).unwrap_err(), Error::Sheet(SheetError::EjectFailed));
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
    // A real error: IS 2, then LP 0 and EP at once.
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
    // No red LED, lamp off and eject at once.
    let options = Options::default();
    let (script, mut instrument) = page(&options);
    instrument.events_mut().record(Event::ButtonPressed);
    let error: Error =
        check_abort(&instrument, &mut ScriptedOperator::default()).unwrap_err().into();
    let sent = script.sent().len();
    let before = script.now();
    statuses(&script, 0, 2);
    assert_eq!(abandon_page(&mut instrument, &options, error, 0), AbortSource::ButtonPress.into());
    assert_eq!(script.sent()[sent..], ["LP 00", "EP"]);
    assert_eq!(script.now(), before);
}

#[test]
fn a_page_abandoned_after_a_hold() {
    // A hold that first failed a check is reported as the hold; no IS 02, no LP 00, no EP after
    // the polls.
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
    // A button hold comes first, then a button press, then the operator.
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

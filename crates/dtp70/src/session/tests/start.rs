use crate::error::ProtocolError;
use crate::error::{AbortSource, Error};
use crate::mechanism::Sheet;
use crate::mechanism::SheetAtStart;
use crate::options::Options;
use crate::options::TriggerMode;
use crate::protocol::command::{LedState, VersionId};
use crate::protocol::command::{Mnemonic, QUERY_TIMEOUT};
use crate::protocol::status::InstrumentStatus;
use crate::session::page::start_page;
use crate::session::panel::HOLD_MAX_WAIT;
use crate::session::panel::set_led;
use crate::session::start::{
    FIRMWARE_PREFIX, INIT_ROUNDS, Identity, Model, SessionStage, close_session,
    finish_initialisation, identify, sheet_at_start, start_session,
};
use crate::test_support::{
    Script, ScriptedOperator, TestInstrument, event, light_lamp, reply, start, statuses,
};
use crate::transport::TransportError;

const FIRMWARE: &[u8] = b"X-Rite DTP70 Firmware Version: G718";
const BOOT: &[u8] = b"X-Rite DTP70 Boot Version: B101\0";
const SERIAL: &[u8] = b"002367\0";

/// A stand-in for the calibration layer's loader: one `SF`, failing softly.
fn load_scale(instrument: &mut TestInstrument) -> Result<Option<(u16, u16)>, Error> {
    let raw = instrument.soft_query(TestInstrument::scale_factors, "SF")?;
    Ok(raw.map(|raw| (raw.x, raw.y)))
}

fn identity_replies(script: &Script) {
    script.ok(FIRMWARE);
    script.ok(BOOT);
    script.ok(SERIAL);
    script.ok(&[0x20, 0x06, 0x0D, 0x83]);
}

fn model() -> Model {
    Model::for_tests("DTP70")
}

#[test]
fn a_session_start() {
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.ok(b"DTP70\0");
    assert_eq!(start_session(&mut instrument).unwrap().to_string(), "DTP70");
    assert_eq!(script.sent(), ["MN"]);
    // A model name at once gets no extra read (no timeout, no clear-halt).
    assert_eq!(script.read_timeouts(), 0);
}

#[test]
fn stale_replies_are_read_past() {
    // A 0x14 with event 4 in front, two of them, a stale 4-byte reply; MN is sent once and no
    // read times out.
    let stale: [Vec<u8>; 3] = [
        [event(0xFF, 4), reply(0x14, &[]), event(0xFF, 6)].concat(),
        [reply(0x14, &[]), event(0xFF, 6), reply(0x14, &[]), event(0xFF, 6)].concat(),
        [reply(0, &[0, 0, 0, 0]), event(0xFF, 6)].concat(),
    ];
    for bytes in stale {
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.bytes(&bytes);
        script.ok(b"DTP70\0");
        assert_eq!(start_session(&mut instrument).unwrap().to_string(), "DTP70");
        assert_eq!(script.sent(), ["MN"]);
        assert_eq!(script.read_timeouts(), 0);
        // The earlier session's events are forgotten.
        assert_eq!(*instrument.events(), crate::link::EventLog::default());
        // In step: the next command gets its own reply.
        script.ok(FIRMWARE);
        assert!(instrument.version(VersionId::Firmware).unwrap().starts_with(FIRMWARE_PREFIX));
    }
}

#[test]
fn more_than_three_stale_replies() {
    // Four stale replies: the start gives up, MN sent once.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    statuses(&script, 0x14, 4);
    script.ok(b"DTP70\0");
    assert_eq!(
        start_session(&mut instrument).unwrap_err(),
        Error::Instrument { command: Mnemonic::Mn, status: InstrumentStatus::UserAbort }
    );
    assert_eq!(script.sent(), ["MN"]);
    assert!(!instrument.is_session_dead());
}

#[test]
fn mn_answered_0x14_by_the_instrument_itself() {
    // MN answered 0x14 three times (a hold's 0x14 period): the read for a further reply finds
    // nothing (one timeout), MN is asked again every 500 ms.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.status(0x14);
    script.fail_read(TransportError::Timeout);
    statuses(&script, 0x14, 2);
    script.ok(b"DTP70\0");
    assert_eq!(start_session(&mut instrument).unwrap().to_string(), "DTP70");
    assert_eq!(script.sent(), ["MN", "MN", "MN", "MN"]);
    assert_eq!(script.read_timeouts(), 1);
    assert!(!instrument.is_session_dead());
    assert!(!instrument.events().release_wait_pending());
}

#[test]
fn mn_answered_0x14_for_good() {
    // Give up after 20 s, the session not dead.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.status(0x14);
    script.fail_read(TransportError::Timeout);
    statuses(&script, 0x14, 60);
    let before = script.now();
    assert_eq!(start_session(&mut instrument).unwrap_err(), AbortSource::ButtonStuck.into());
    let sent = script.sent().len();
    assert_eq!(sent, 41, "MN sent");
    // The clean timeout of the read for a further reply, then 20 s of polls.
    assert_eq!(script.now().saturating_sub(before), QUERY_TIMEOUT + HOLD_MAX_WAIT);
    assert_eq!(script.read_timeouts(), 1);
    assert!(!instrument.is_session_dead());
}

#[test]
fn one_answer_that_is_not_the_model() {
    // That answer, not a dead session.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.ok(b"DTP41\0");
    script.fail_read(TransportError::Timeout);
    assert_eq!(
        start_session(&mut instrument).unwrap_err(),
        Error::UnknownModel { reply: "DTP41".to_owned() }
    );
    assert!(!instrument.is_session_dead());
    assert_eq!(script.sent(), ["MN"]);
    // MN answered 0x13: that status, not a dead session.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.status(0x13);
    script.fail_read(TransportError::Timeout);
    assert_eq!(
        start_session(&mut instrument).unwrap_err(),
        Error::Instrument { command: Mnemonic::Mn, status: InstrumentStatus::FirmwareRestart }
    );
    assert!(!instrument.is_session_dead());
    assert_eq!(script.sent(), ["MN"]);
}

#[test]
fn a_partial_frame_behind_kills_the_session() {
    // The probe's timeout after part of a frame kills.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.ok(b"DTP41\0");
    script.packet(&[0x02, 0, 0, 0, 6, 0, b'D']);
    assert_eq!(
        start_session(&mut instrument).unwrap_err(),
        Error::Transport(TransportError::Timeout)
    );
    assert!(instrument.is_session_dead());
    assert_eq!(script.sent(), ["MN"]);
}

#[test]
fn no_reply_to_mn() {
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    assert_eq!(
        start_session(&mut instrument).unwrap_err(),
        Error::Transport(TransportError::Timeout)
    );
    assert!(instrument.is_session_dead());
    assert_eq!(script.sent(), ["MN"]);
}

#[test]
fn the_identity() {
    // letter-sequence.txt, 1-5: MN, VI 1, VI 0, SN 0, then the constants (SF ...).
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.ok(b"DTP70\0");
    let model = start_session(&mut instrument).unwrap();
    identity_replies(&script);
    let (identity, scale) =
        identify(&mut instrument, &Options::default(), &model, load_scale).unwrap();
    assert_eq!(script.sent(), ["MN", "VI 01", "VI 00", "SN 00", "SF"]);
    assert_eq!(
        identity,
        Identity {
            model: "DTP70".to_owned(),
            firmware_version: Some("X-Rite DTP70 Firmware Version: G718".to_owned()),
            boot_version: Some("X-Rite DTP70 Boot Version: B101".to_owned()),
            serial_number: Some("002367".to_owned()),
        }
    );
    assert_eq!(scale, Some((0x2006, 0x0D83)));
}

#[test]
fn the_identity_dates_come_from_the_version_strings() {
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.ok(b"DTP70\0");
    let model = start_session(&mut instrument).unwrap();
    identity_replies(&script);
    let (identity, _) = identify(&mut instrument, &Options::default(), &model, load_scale).unwrap();
    // "G718" is 2006-07-18 and "B101" 2001-01-01 (see `DateCode`).
    assert_eq!(
        identity.firmware_date().map(|date| date.to_string()).as_deref(),
        Some("2006-07-18")
    );
    assert_eq!(identity.boot_date().map(|date| date.to_string()).as_deref(), Some("2001-01-01"));
    let unknown =
        Identity { firmware_version: None, boot_version: Some("none".to_owned()), ..identity };
    assert_eq!((unknown.firmware_date(), unknown.boot_date()), (None, None));
}

#[test]
fn identity_queries_fail_softly() {
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    script.status(0x01);
    script.status(0x04);
    script.ok(SERIAL);
    script.ok(&[0x20, 0x06, 0x0D, 0x83]);
    let (identity, _) =
        identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap();
    assert_eq!((identity.firmware_version, identity.boot_version), (None, None));
    assert_eq!(identity.serial_number.as_deref(), Some("002367"));
    assert_eq!(script.sent(), ["VI 01", "VI 00", "SN 00", "SF"]);
    // A firmware string in other words is kept, only logged.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    script.ok(b"Firmware G718");
    script.ok(BOOT);
    script.ok(SERIAL);
    script.ok(&[0x20, 0x06, 0x0D, 0x83]);
    let (identity, _) =
        identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap();
    assert_eq!(identity.firmware_version.as_deref(), Some("Firmware G718"));
}

#[test]
fn a_query_that_kills_the_session_ends_the_identity() {
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    script.ok(FIRMWARE);
    script.fail_read(TransportError::Disconnected);
    assert_eq!(
        identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap_err(),
        Error::Transport(TransportError::Disconnected)
    );
    assert_eq!(script.sent(), ["VI 01", "VI 00"]);
}

#[test]
fn a_stale_mn_reply_caught_by_vi_01() {
    // The session start took an earlier MN's reply as its own: VI 01 gets this MN's
    // reply, and the next reply (VI 01's) is read without sending anything.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.ok(b"DTP70\0");
    script.ok(b"DTP70\0");
    let model = start_session(&mut instrument).unwrap();
    identity_replies(&script);
    let (identity, scale) =
        identify(&mut instrument, &Options::default(), &model, load_scale).unwrap();
    assert_eq!(script.sent(), ["MN", "VI 01", "VI 00", "SN 00", "SF"]);
    assert_eq!(identity.firmware_version.as_deref(), Some("X-Rite DTP70 Firmware Version: G718"));
    assert_eq!(identity.serial_number.as_deref(), Some("002367"));
    assert_eq!(scale, Some((0x2006, 0x0D83)));
}

#[test]
fn still_out_of_step_kills_the_session() {
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.ok(b"DTP70\0");
    script.ok(b"002367\0");
    assert_eq!(
        identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap_err(),
        Error::Protocol(ProtocolError::OutOfStep)
    );
    assert!(instrument.is_session_dead());
    assert_eq!(script.sent(), ["VI 01"]);
    // Nothing moves afterwards: the initialisation sends nothing.
    assert!(finish_initialisation(&mut instrument, &Options::default()).is_err());
    close_session(&mut instrument, &Options::default(), SessionStage::Started);
    assert_eq!(script.sent(), ["VI 01"]);
}

#[test]
fn a_hold_during_the_initialisation_is_waited_out_and_everything_read_again() {
    // Six replies 0x14 (four queries, two polls), then the release, then everything read again.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    statuses(&script, 0x14, 6);
    script.ok(&[]);
    identity_replies(&script);
    let (identity, scale) =
        identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap();
    assert_eq!(
        script.sent(),
        [
            "VI 01", "VI 00", "SN 00", "SF", "IS 01", "IS 01", "IS 01", "VI 01", "VI 00", "SN 00",
            "SF"
        ]
    );
    assert_eq!(identity.serial_number.as_deref(), Some("002367"));
    assert_eq!(scale, Some((0x2006, 0x0D83)));
    assert!(!instrument.events().release_wait_pending());
}

#[test]
fn a_hold_event_during_the_initialisation() {
    // The hold's event alone (no 0x14 answer) also makes everything read again; the
    // firmware's eject is recorded.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.ok(FIRMWARE);
    script.bytes(&[event(0xFF, 4), reply(0, BOOT), event(0xFF, 6)].concat());
    script.ok(SERIAL);
    script.ok(&[0x20, 0x06, 0x0D, 0x83]);
    script.ok(&[]);
    identity_replies(&script);
    identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap();
    assert_eq!(
        script.sent(),
        ["VI 01", "VI 00", "SN 00", "SF", "IS 01", "VI 01", "VI 00", "SN 00", "SF"]
    );
    assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
}

#[test]
fn a_hold_that_lasts_three_rounds() {
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    for _ in 0..INIT_ROUNDS {
        script.ok(FIRMWARE);
        script.ok(BOOT);
        script.status(0x14);
        script.ok(&[0x20, 0x06, 0x0D, 0x83]);
        script.ok(&[]);
    }
    assert_eq!(
        identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap_err(),
        AbortSource::ButtonStuck.into()
    );
    assert_eq!(script.sent().iter().filter(|command| *command == "VI 01").count(), 3);
    assert!(!instrument.is_session_dead());
}

#[test]
fn the_loaders_error_ends_the_identity() {
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    script.ok(FIRMWARE);
    script.ok(BOOT);
    script.ok(SERIAL);
    let error = Error::Calibration(crate::error::CalibrationError::ConstantNotRead {
        constant: crate::error::Constant::ScaleFactors,
    });
    let returned = error.clone();
    assert_eq!(
        identify(&mut instrument, &Options::default(), &model(), |_| Err::<(), _>(
            returned.clone()
        ))
        .unwrap_err(),
        error
    );
}

#[test]
fn the_end_of_the_initialisation() {
    // letter-sequence.txt, 60-64: EP, HS 1000, LM 1, SR 100, IS 0.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    statuses(&script, 0, 5);
    finish_initialisation(&mut instrument, &Options::default()).unwrap();
    assert_eq!(script.sent(), ["EP", "HS 03 e8", "LM 01", "SR 00 64", "IS 00"]);
    assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
    assert_eq!(instrument.led(), Some(LedState::Idle));
}

#[test]
fn the_initialisation_without_its_eject() {
    // Eject at initialisation off: the default's commands less EP, no sheet recorded, and no EP
    // at a close without a page.
    let options = Options { eject_at_init: false, ..Options::default() };
    let (script, mut instrument) = start(sheet_at_start(&options));
    statuses(&script, 0, 4);
    finish_initialisation(&mut instrument, &options).unwrap();
    assert_eq!(script.sent(), ["HS 03 e8", "LM 01", "SR 00 64", "IS 00"]);
    assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
    close_session(&mut instrument, &options, SessionStage::Initialised);
    assert_eq!(script.sent().len(), 4);
    // Closed before the initialisation: no sheet assumed, so no EP either.
    let (script, mut instrument) = start(sheet_at_start(&options));
    close_session(&mut instrument, &options, SessionStage::Started);
    assert_eq!(script.writes().len(), 0);
}

#[test]
fn a_failed_eject_at_the_initialisation_is_not_a_failure() {
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    statuses(&script, 0x01, 3);
    statuses(&script, 0, 4);
    finish_initialisation(&mut instrument, &Options::default()).unwrap();
    assert_eq!(script.sent(), ["EP", "EP", "EP", "HS 03 e8", "LM 01", "SR 00 64", "IS 00"]);
    assert_eq!(instrument.mechanism().sheet(), Sheet::EjectFailed);
    // An eject that kills the session is.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.fail_read(TransportError::Timeout);
    assert!(
        finish_initialisation(&mut instrument, &Options::default()).unwrap_err().is_session_dead()
    );
    assert_eq!(script.sent(), ["EP"]);
}

#[test]
fn a_failed_setting_fails_the_initialisation() {
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.ok(&[]);
    script.ok(&[]);
    script.status(0x04);
    assert!(matches!(
        finish_initialisation(&mut instrument, &Options::default()),
        Err(Error::Instrument { command: Mnemonic::Lm, .. })
    ));
    assert_eq!(script.sent(), ["EP", "HS 03 e8", "LM 01"]);
}

#[test]
fn a_close() {
    // Before the initialisation, a sheet perhaps left gripped: EP, no IS.
    let options = Options::default();
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.ok(&[]);
    close_session(&mut instrument, &options, SessionStage::Started);
    assert_eq!(script.sent(), ["EP"]);
    // A dead session: nothing.
    let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
    script.fail_read(TransportError::Timeout);
    assert!(instrument.model_name().is_err());
    close_session(&mut instrument, &options, SessionStage::Initialised);
    assert_eq!(script.sent(), ["MN"]);
}

/// The replies to queue for `count` `IS` commands: none with the LED off.
fn led_replies(options: &Options, count: usize) -> usize {
    if options.use_led { count } else { 0 }
}

/// Runs the start-up and returns the instrument, the script cleared of it.
fn started(options: &Options) -> (Script, TestInstrument, usize) {
    let (script, mut instrument) = start(sheet_at_start(options));
    script.ok(b"DTP70\0");
    identity_replies(&script);
    statuses(&script, 0, 4 + led_replies(options, 1));
    let model = start_session(&mut instrument).unwrap();
    identify(&mut instrument, options, &model, load_scale).unwrap();
    finish_initialisation(&mut instrument, options).unwrap();
    let sent = script.sent().len();
    (script, instrument, sent)
}

/// A page with the lamp lit, finished, the LED ready again, the session closed.
fn one_page(options: &Options) -> Vec<String> {
    let (script, mut instrument, _) = started(options);
    statuses(&script, 0, led_replies(options, 1));
    script.ok(&472_u16.to_be_bytes());
    script.ok(&[]);
    let mut operator = ScriptedOperator::default();
    start_page(&mut instrument, options, &mut operator, TriggerMode::Program).unwrap();
    light_lamp(&script, &mut instrument);
    statuses(&script, 0, 2 + led_replies(options, 2));
    crate::session::page::finish_page(&mut instrument).unwrap();
    set_led(&mut instrument, options, LedState::Ready).unwrap();
    close_session(&mut instrument, options, SessionStage::Initialised);
    script.sent()
}

#[test]
fn a_session_with_one_page() {
    // letter-sequence.txt: the start-up (1-5, 60-64), the page start (65-67), the finish
    // (193-194), and the close (324). No IS between GP and EP.
    let sent = one_page(&Options::default());
    assert_eq!(
        sent,
        [
            "MN", "VI 01", "VI 00", "SN 00", "SF", "EP", "HS 03 e8", "LM 01", "SR 00 64", "IS 00",
            "IS 01", "MT", "GP", "CS 00 01", "LP 00", "EP", "IS 00"
        ]
    );
    // The no-LED option drops every IS line and changes nothing else.
    let without_led = one_page(&Options { use_led: false, ..Options::default() });
    let expected: Vec<&String> = sent.iter().filter(|command| !command.starts_with("IS")).collect();
    assert_eq!(without_led.iter().collect::<Vec<_>>(), expected);
}

#[test]
fn a_close_after_a_page_left_held() {
    let options = Options::default();
    let (script, mut instrument, sent) = started(&options);
    statuses(&script, 0, 1);
    script.ok(&472_u16.to_be_bytes());
    script.ok(&[]);
    start_page(&mut instrument, &options, &mut ScriptedOperator::default(), TriggerMode::Program)
        .unwrap();
    light_lamp(&script, &mut instrument);
    statuses(&script, 0, 3);
    close_session(&mut instrument, &options, SessionStage::Initialised);
    assert_eq!(script.sent()[sent..], ["IS 01", "MT", "GP", "CS 00 01", "LP 00", "EP", "IS 00"]);
}

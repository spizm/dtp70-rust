//! Every fault the simulated instrument can inject, seen through the driver's
//! `Instrument` API. The faults are those the C tests inject
//! (`../dtp70/driver/test/test_dtp70.c`, `test_core.c`).

#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

use std::time::Duration;

use dtp70::protocol::command::{
    AlignmentScan, HeadMove, LedState, Location, MeasurementRecord, Mnemonic, ReadModelName,
    ReadingCount, RowScan, ScanDirection, VersionId,
};
use dtp70::sim::{
    Entry, EventPlacement, Happening, HoldTiming, Injection, Matcher, Rollers, SimulatedInstrument,
    Trigger, UserAbortPeriod,
};
use dtp70::{
    Error, HeadSpeed, Instrument, InstrumentStatus, IoError, ProtocolError, Refusal, SheetAtStart,
    TransportError, XTicks, YTicks,
};

type SimInstrument = Instrument<SimulatedInstrument, SimulatedInstrument>;

fn session(sim: &SimulatedInstrument) -> SimInstrument {
    sim.instrument(SheetAtStart::NotGripped)
}

fn gripped(sim: &SimulatedInstrument) -> SimInstrument {
    let mut instrument = session(sim);
    instrument.grip_sheet().unwrap();
    instrument.head_position().unwrap();
    assert!(instrument.set_y_ceiling(YTicks::new(2500)));
    instrument
}

fn head_move(dx: i32, dy: i32) -> HeadMove {
    HeadMove::new(XTicks::new(dx), YTicks::new(dy)).unwrap()
}

fn row(dx: i32) -> RowScan {
    RowScan::new(XTicks::new(dx), YTicks::ZERO, HeadSpeed::BASE).unwrap()
}

fn word(record: &MeasurementRecord, index: usize) -> u16 {
    u16::from_be_bytes([record[2 * index], record[2 * index + 1]])
}

fn one() -> ReadingCount {
    ReadingCount::new(1).unwrap()
}

#[test]
fn a_failed_write_reaches_nothing() {
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::next(Mnemonic::Mn), Injection::FailWrite(TransportError::Disconnected));
    let mut instrument = session(&sim);
    assert_eq!(
        instrument.model_name().unwrap_err(),
        Error::Transport(TransportError::Disconnected)
    );
    assert!(instrument.is_session_dead());
    assert_eq!(sim.state().frames_received, 0);
    assert!(matches!(
        sim.recording().entries(),
        [Entry::Unframed { error: Some(TransportError::Disconnected), .. }]
    ));
}

#[test]
fn a_short_write_kills_the_session_and_leaves_the_firmware_waiting() {
    let sim = SimulatedInstrument::new();
    let mut instrument = session(&sim);
    sim.inject(Trigger::next(Mnemonic::Xy), Injection::ShortWrite);
    let error = instrument.head_position().unwrap_err();
    assert!(matches!(
        error,
        Error::Transport(TransportError::ShortWrite { written: 7, length: 8 })
    ));
    assert!(error.is_session_dead());
    // The firmware holds 7 bytes and waits; nothing more is sent by the dead session.
    assert!(instrument.eject_sheet().is_err());
    assert_eq!(sim.state().frames_received, 0);
    assert!(!sim.state().wedged);
}

#[test]
fn a_failed_read() {
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::next(Mnemonic::Sf),
        Injection::FailRead(TransportError::Io(IoError::described("pipe"))),
    );
    let mut instrument = session(&sim);
    assert!(instrument.scale_factors().unwrap_err().is_session_dead());
}

#[test]
fn a_lost_reply_times_out_on_the_virtual_clock() {
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::next(Mnemonic::Mn), Injection::DropReply);
    let mut instrument = session(&sim);
    assert_eq!(instrument.model_name().unwrap_err(), Error::Transport(TransportError::Timeout));
    assert_eq!(sim.now(), Duration::from_secs(12));
    assert_eq!(sim.state().read_timeouts, 1);
}

#[test]
fn a_late_reply_is_stale_in_the_next_session() {
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::next(Mnemonic::Mn), Injection::DelayReply(Duration::from_secs(13)));
    let mut instrument = session(&sim);
    assert!(instrument.model_name().unwrap_err().is_session_dead());
    // The reply arrives at 13.05 s, after the 12 s timeout; a new session reads it first.
    let mut next = session(&sim);
    let stale = next.read_next_reply_if_any(ReadModelName).unwrap().unwrap();
    assert!(stale.starts_with(b"DTP70"));
    assert_eq!(next.model_name().unwrap().to_display_string(), "DTP70");
}

#[test]
fn stale_frames_from_an_earlier_session() {
    // test_dtp70.c, stale replies: a 0x14 and a data reply queued before the first command.
    let sim = SimulatedInstrument::new();
    sim.queue_frame(0xFF, 0x7F, &[4]);
    sim.queue_frame(0x02, 0x14, &[]);
    sim.queue_frame(0x02, 0x00, &[1, 2, 3, 4]);
    let mut instrument = session(&sim);
    // The first reply read is the stale 0x14, then the stale data, then MN's own.
    assert!(instrument.model_name().unwrap_err().is_user_abort());
    assert!(instrument.events().button_held());
    assert_eq!(instrument.read_next_reply(ReadModelName).unwrap().bytes(), [1, 2, 3, 4]);
    assert!(instrument.read_next_reply(ReadModelName).unwrap().starts_with(b"DTP70"));
    assert_eq!(instrument.read_next_reply_if_any(ReadModelName).unwrap(), None);
}

#[test]
fn error_statuses_with_and_without_the_effect() {
    let sim = SimulatedInstrument::new();
    // A GP that grips, then fails (test_dtp70.c, A1-07).
    sim.inject(Trigger::next(Mnemonic::Gp), Injection::Status { status: 0x04, performed: true });
    let mut instrument = session(&sim);
    assert_eq!(
        instrument.grip_sheet().unwrap_err(),
        Error::Instrument { command: Mnemonic::Gp, status: InstrumentStatus::BadParameters }
    );
    assert_eq!(sim.state().rollers, Rollers::GrippingSheet);
    // Three EPs that fail and keep the sheet in.
    sim.inject(
        Trigger::next(Mnemonic::Ep).times(3),
        Injection::Status { status: 0x01, performed: false },
    );
    for _ in 0..3 {
        assert!(matches!(
            instrument.eject_sheet(),
            Err(Error::Instrument { status: InstrumentStatus::BadCommand, .. })
        ));
        assert_eq!(sim.state().rollers, Rollers::GrippingSheet);
    }
    instrument.eject_sheet().unwrap();
    assert_eq!(sim.state().rollers, Rollers::Open);
    // An HS set answered 0x04 leaves the speed as it was.
    sim.inject(Trigger::next(Mnemonic::Hs), Injection::Status { status: 0x04, performed: false });
    assert!(instrument.set_head_speed(HeadSpeed::new(599).unwrap()).is_err());
    assert_eq!(sim.state().head_speed, 1000);
    // Every IS answered 0x01.
    sim.inject(Trigger::every(Mnemonic::Is), Injection::Status { status: 0x01, performed: false });
    assert!(instrument.set_led(LedState::Ready).is_err());
    assert!(instrument.set_led(LedState::Ready).is_err());
    sim.clear_injections();
    instrument.set_led(LedState::Ready).unwrap();
    assert!(!instrument.is_session_dead());
}

#[test]
fn another_model_and_a_frame_that_never_ends() {
    // test_dtp70.c: MN answered "DTP41", then the first bytes of a frame that never ends.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::next(Mnemonic::Mn), Injection::Payload(b"DTP41\0".to_vec()));
    sim.inject(Trigger::next(Mnemonic::Mn), Injection::AppendRaw(vec![0x02, 0x00, 0x00]));
    let mut instrument = session(&sim);
    assert_eq!(instrument.model_name().unwrap().to_display_string(), "DTP41");
    // The partial frame merges with the next reply into a header declaring 512 bytes,
    // which never come: the reply times out and the session is dead.
    let error = instrument.version(VersionId::Firmware).unwrap_err();
    assert_eq!(error, Error::Transport(TransportError::Timeout));
}

#[test]
fn a_reply_replaced_by_an_impossible_frame() {
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::next(Mnemonic::Xy),
        Injection::ReplaceReply(vec![0x02, 0x00, 0x01, 0x00, 0x11, 0x00]),
    );
    let mut instrument = session(&sim);
    assert!(instrument.head_position().unwrap_err().is_session_dead());
}

#[test]
fn a_duplicate_reply_makes_the_position_unknown() {
    // test_dtp70.c, A1-05.
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    sim.inject(Trigger::next(Mnemonic::Xy), Injection::DuplicateReply);
    instrument.head_position().unwrap();
    let sent = sim.state().frames_received;
    assert!(matches!(
        instrument.move_head_by(head_move(10, 0)),
        Err(Error::Refused(Refusal::PositionUnknown { .. }))
    ));
    assert_eq!(sim.state().frames_received, sent);
}

#[test]
fn events_in_front_of_and_behind_a_reply() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    sim.inject(Trigger::nth(Mnemonic::Xy, 2), Injection::ButtonPress(EventPlacement::BeforeReply));
    instrument.head_position().unwrap();
    assert!(!instrument.events().button_pressed());
    instrument.head_position().unwrap();
    assert!(instrument.events().button_pressed());
    // An event with no effect: token 5 behind the reply, drained before the next command.
    sim.inject(
        Trigger::next(Mnemonic::Xy),
        Injection::Event { reply_id: 0xFF, token: 5, placement: EventPlacement::AfterReply },
    );
    instrument.head_position().unwrap();
    assert!(!instrument.events().lamp_off());
    instrument.set_led(LedState::Ready).unwrap();
    assert!(instrument.events().lamp_off());
}

#[test]
fn a_press_inside_a_row_scan_does_not_stop_it() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    sim.inject(Trigger::next(Mnemonic::Ms), Injection::ButtonPress(EventPlacement::InsideStream));
    assert_eq!(instrument.scan_moving(row(600)).unwrap().len(), 62);
    assert!(instrument.events().button_pressed());
}

#[test]
fn a_hold_while_a_command_is_pending() {
    // As on the unit: silence, event 4, status 0x14, then 0x14 for the period (here two
    // commands, as test_dtp70.c's hold_n14), then 00.
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    instrument.set_led(LedState::Ready).unwrap();
    instrument.scan_stationary(one()).unwrap();
    assert!(sim.state().lamp_on);
    sim.inject(
        Trigger::next(Mnemonic::Xy),
        Injection::ButtonHold {
            timing: HoldTiming::WhilePending,
            period: UserAbortPeriod::Commands(2),
        },
    );
    let before = sim.now();
    let error = instrument.head_position().unwrap_err();
    assert!(error.is_user_abort());
    assert_eq!(sim.now().checked_sub(before), Some(Duration::from_millis(50 + 4800)));
    assert!(instrument.events().button_held());
    let state = sim.state();
    assert_eq!((state.rollers, state.lamp_on, state.led), (Rollers::Open, false, LedState::Idle));
    assert_eq!((state.x.get(), state.y.get()), (0, 0));
    assert!(instrument.set_led(LedState::Ready).unwrap_err().is_user_abort());
    // Event 5 came behind the 0x14 reply and was drained before the next command.
    assert!(instrument.events().lamp_off());
    assert!(instrument.set_led(LedState::Ready).unwrap_err().is_user_abort());
    instrument.set_led(LedState::Ready).unwrap();
    assert!(!sim.state().answering_user_abort);
    assert!(!instrument.is_session_dead());
}

#[test]
fn a_hold_during_a_grip() {
    // test_dtp70.c, A2-03: event 4, then the reply 0x14; nothing is held afterwards.
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::next(Mnemonic::Gp),
        Injection::ButtonHold {
            timing: HoldTiming::WhilePending,
            period: UserAbortPeriod::Commands(0),
        },
    );
    let mut instrument = session(&sim);
    assert!(instrument.grip_sheet().unwrap_err().is_user_abort());
    assert_eq!(sim.state().rollers, Rollers::Open);
    assert!(!instrument.mechanism().sheet().is_held());
    instrument.head_position().unwrap();
}

#[test]
fn a_hold_at_the_end_of_a_stream_is_seen_before_the_next_command() {
    // test_dtp70.c, A3-08: a hold at the end of a CS; the next MH is refused unsent.
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    sim.inject(
        Trigger::next(Mnemonic::Cs),
        Injection::ButtonHold {
            timing: HoldTiming::AfterReply,
            period: UserAbortPeriod::default(),
        },
    );
    assert_eq!(instrument.scan_stationary(one()).unwrap().len(), 2);
    let sent = sim.state().frames_received;
    assert!(matches!(
        instrument.move_head_by(head_move(10, 0)),
        Err(Error::Refused(Refusal::PositionUnknown { .. }))
    ));
    assert_eq!(sim.state().frames_received, sent);
    assert!(instrument.events().button_held());
    // The 0x14 period lasts 2.9 s of virtual time.
    assert!(instrument.head_position().unwrap_err().is_user_abort());
    instrument.sleep(Duration::from_secs(3));
    assert_eq!(instrument.head_position().unwrap().y, YTicks::ZERO);
}

#[test]
fn the_lamp_goes_off_by_itself() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    sim.inject(Trigger::next(Mnemonic::Ms), Injection::LampOff(EventPlacement::AfterReply));
    instrument.scan_moving(row(300)).unwrap();
    assert!(!sim.state().lamp_on);
    instrument.head_position().unwrap();
    assert!(instrument.events().lamp_off());
}

#[test]
fn the_paper_slips_after_a_row() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    sim.inject(Trigger::nth(Mnemonic::Ms, 2), Injection::PaperSlip { mm: 4.0 });
    instrument.scan_moving(row(300)).unwrap();
    assert!((sim.gripped_sheet().unwrap().placement().y_mm - 1.4).abs() < 1e-12);
    instrument.head_position().unwrap();
    instrument.scan_moving(row(-300)).unwrap();
    assert!((sim.gripped_sheet().unwrap().placement().y_mm - 5.4).abs() < 1e-12);
}

#[test]
fn a_row_scan_aborted_with_status_0x14() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    sim.inject(Trigger::next(Mnemonic::Ms), Injection::AbortStream);
    let error = instrument.scan_moving(row(600)).unwrap_err();
    assert!(error.is_user_abort());
    assert!(!instrument.is_session_dead());
    // The head stopped halfway (reading 30 of 61, at X 300).
    assert_eq!(instrument.head_position().unwrap().x, XTicks::new(300));
}

#[test]
fn stale_stream_frames_and_an_oversized_stream() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    sim.inject(Trigger::next(Mnemonic::Cs), Injection::StaleStreamFrames);
    assert_eq!(instrument.scan_stationary(ReadingCount::new(3).unwrap()).unwrap().len(), 4);
    sim.inject(
        Trigger::next(Mnemonic::Cs),
        Injection::OversizedStream { frames: 13, frame_bytes: 65536 },
    );
    assert!(matches!(
        instrument.scan_stationary(one()),
        Err(Error::Protocol(ProtocolError::StreamTooLong { .. }))
    ));
    assert!(!instrument.is_session_dead());
}

#[test]
fn a_hot_lamp_in_the_stream_header() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    sim.inject(Trigger::next(Matcher::MeasurementStream), Injection::HeaderTemperature(808));
    let hot = instrument.scan_stationary(one()).unwrap();
    assert_eq!(word(&hot[0], 17), 808);
    let cool = instrument.scan_stationary(one()).unwrap();
    assert_eq!(word(&cool[0], 17), 481);
}

#[test]
fn readings_skipped_over_part_of_a_row() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    // From X 0 the head passes chart x -100.8 to 50 mm; a 14 mm hole.
    let (from_mm, to_mm) = (-50.0, -36.0);
    sim.inject(
        Trigger::next(Mnemonic::Ms),
        Injection::DropReadings { from_mm, to_mm, min_head_speed: None },
    );
    let with_gap = instrument.scan_moving(row(600)).unwrap();
    // 14 mm at 2.5 mm a reading: 5 or 6 readings missing of 61.
    assert!((55..=56).contains(&(with_gap.len() - 1)), "{}", with_gap.len());
    // Only at a speed of 1000 or more: the slower scan is whole.
    sim.inject(
        Trigger::next(Mnemonic::Ms),
        Injection::DropReadings { from_mm, to_mm, min_head_speed: Some(1001) },
    );
    instrument.head_position().unwrap();
    assert_eq!(instrument.scan_moving(row(-600)).unwrap().len(), 62);
}

#[test]
fn alignment_scans_that_see_no_contrast_or_a_shifted_chart() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    instrument.move_head_by(head_move(219, 1146)).unwrap();
    sim.inject(
        Trigger::every(Matcher::AlignmentAlongFeed).times(2),
        Injection::FlatAlignmentScan(9000),
    );
    let forward = AlignmentScan::new(ScanDirection::Forward, 100).unwrap();
    let flat = instrument.scan_alignment(forward).unwrap();
    assert!(flat.iter().all(|record| record[..2] == 9000_u16.to_be_bytes()));
    // Across the feed is not matched: the next along the feed is flat again.
    instrument.head_position().unwrap();
    let right = AlignmentScan::new(ScanDirection::Right, 40).unwrap();
    assert!(
        instrument.scan_alignment(right).unwrap().iter().any(|r| r[..2] != 9000_u16.to_be_bytes())
    );
    instrument.head_position().unwrap();
    assert!(
        instrument
            .scan_alignment(forward)
            .unwrap()
            .iter()
            .all(|r| r[..2] == 9000_u16.to_be_bytes())
    );
    // A left to right scan that sees the chart 12 ticks to the right: its counts are
    // those 12 steps earlier of a scan that does not.
    // From X 150 at Y 1620 to the right, over the left bar's outer edge (X 196.5).
    instrument.head_position().unwrap();
    instrument.move_head_by(head_move(-109, 0)).unwrap();
    instrument.head_position().unwrap();
    let plain =
        instrument.scan_alignment(AlignmentScan::new(ScanDirection::Right, 100).unwrap()).unwrap();
    instrument.head_position().unwrap();
    instrument.move_head_by(head_move(-100, 0)).unwrap();
    instrument.head_position().unwrap();
    sim.inject(
        Trigger::next(Matcher::Alignment(ScanDirection::Right)),
        Injection::ShiftAlignmentScan(12),
    );
    let shifted =
        instrument.scan_alignment(AlignmentScan::new(ScanDirection::Right, 100).unwrap()).unwrap();
    let count = |record: &[u8; 6]| f64::from(u16::from_be_bytes([record[0], record[1]]));
    let contrast = plain.iter().map(count).fold(0.0_f64, f64::max)
        - plain.iter().map(count).fold(f64::MAX, f64::min);
    assert!(contrast > 10_000.0, "no edge in the scan: {contrast}");
    for step in 12..100 {
        assert!((count(&shifted[step]) - count(&plain[step - 12])).abs() < 50.0, "step {step}");
    }
}

#[test]
fn scheduled_happenings_reach_a_polling_host() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    sim.schedule(Duration::from_secs(1), Happening::ButtonPress);
    instrument.head_position().unwrap();
    assert!(!instrument.events().button_pressed());
    instrument.sleep(Duration::from_secs(1));
    instrument.head_position().unwrap();
    assert!(instrument.events().button_pressed());
    // A hold with nothing pending: the sheet goes out, and commands get 0x14 for 2.9 s.
    sim.schedule(Duration::from_secs(3), Happening::ButtonHold(UserAbortPeriod::default()));
    instrument.sleep(Duration::from_secs(2));
    assert!(instrument.head_position().unwrap_err().is_user_abort());
    assert!(instrument.events().button_held());
    assert_eq!(sim.state().rollers, Rollers::Open);
    instrument.sleep(Duration::from_secs(3));
    instrument.head_position().unwrap();
    // The lamp going off by itself while the host waits.
    instrument.scan_stationary(one()).unwrap();
    sim.schedule(sim.now() + Duration::from_millis(500), Happening::LampOff);
    instrument.sleep(Duration::from_secs(1));
    instrument.head_position().unwrap();
    assert!(instrument.events().lamp_off() && !sim.state().lamp_on);
}

#[test]
fn a_user_abort_period_at_the_session_start() {
    // test_dtp70.c, stale replies: MN answered 0x14 by the instrument itself.
    let sim = SimulatedInstrument::new();
    sim.start_user_abort_period(UserAbortPeriod::Commands(2));
    let mut instrument = session(&sim);
    assert!(instrument.model_name().unwrap_err().is_user_abort());
    assert!(instrument.model_name().unwrap_err().is_user_abort());
    assert_eq!(instrument.model_name().unwrap().to_display_string(), "DTP70");
    // Streams are answered during the period.
    sim.start_user_abort_period(UserAbortPeriod::Commands(1));
    assert_eq!(instrument.scan_stationary(one()).unwrap().len(), 2);
    assert!(instrument.move_to_location(Location::Plaque).unwrap_err().is_user_abort());
}

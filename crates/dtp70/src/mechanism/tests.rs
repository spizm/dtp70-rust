use super::*;
use crate::protocol::command::{
    AlignmentScan, Command, EjectSheet, FormError, GripSheet, HeadMove, Mnemonic, MoveHead,
    MoveToLocation, ReadHeadPosition, ReadHeadSpeed, ReadLampMode, ReadSampleRate, ReadingCount,
    Request, Reset, RowScan, ScanDirection, SetHeadSpeed, SetLampMode, SetSampleRate,
    StreamCommand, SwitchLampOff, TickOffset,
};
use crate::protocol::event::Event;

const OK: Outcome<'static> = Outcome::Answered(&[]);
const FAILED: Outcome<'static> = Outcome::Failed { user_abort: false };
const ABORTED: Outcome<'static> = Outcome::Failed { user_abort: true };

fn request(command: impl Into<Command>) -> Request {
    Request::Command(command.into())
}

fn mh(dx: i32, dy: i32) -> Request {
    request(MoveHead(HeadMove::new(TickOffset::new(XTicks::new(dx), YTicks::new(dy))).unwrap()))
}

fn ms(dx: i32, dy: i32) -> Request {
    Request::Stream(StreamCommand::Moving(
        RowScan::new(TickOffset::new(XTicks::new(dx), YTicks::new(dy)), HeadSpeed::BASE).unwrap(),
    ))
}

fn scan(direction: ScanDirection, steps: u16) -> Request {
    Request::Stream(StreamCommand::Alignment(AlignmentScan::new(direction, steps).unwrap()))
}

fn read_position(mechanism: &mut Mechanism, x: i16, y: i16) {
    let [x0, x1] = x.to_be_bytes();
    let [y0, y1] = y.to_be_bytes();
    mechanism.apply_reply(&request(ReadHeadPosition), Outcome::Answered(&[x0, x1, y0, y1]), false);
}

/// A sheet gripped at Y 274 (the floor), a chart ceiling at 2000, the head at x, y.
fn on_sheet(x: i16, y: i16) -> Mechanism {
    let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
    mechanism.apply_reply(&request(GripSheet), OK, false);
    read_position(&mut mechanism, 0, 274);
    assert!(mechanism.set_y_ceiling(YTicks::new(2000)));
    read_position(&mut mechanism, x, y);
    mechanism
}

fn refusal(mechanism: &Mechanism, request: &Request) -> Refusal {
    mechanism.check(request).unwrap_err()
}

#[test]
fn a_move_needs_a_known_position() {
    // MH 10 0 with the position unknown is refused, nothing sent.
    let mechanism = Mechanism::new(SheetAtStart::MayBeGripped);
    assert_eq!(refusal(&mechanism, &mh(10, 0)), Refusal::PositionUnknown { command: Mnemonic::Mh });
    // Checked before the reverse-feed rule.
    assert_eq!(
        refusal(&mechanism, &mh(0, -10)),
        Refusal::PositionUnknown { command: Mnemonic::Mh }
    );
    assert_eq!(
        refusal(&mechanism, &scan(ScanDirection::Backward, 10)),
        Refusal::PositionUnknown { command: Mnemonic::As }
    );
    assert!(refusal(&mechanism, &mh(10, 0)).is_position_guard());
    // Commands other than MH, MS and AS are not guarded.
    assert_eq!(mechanism.check(&request(GripSheet)), Ok(()));
    let cs = Request::Stream(StreamCommand::Stationary(ReadingCount::new(25).unwrap()));
    assert_eq!(mechanism.check(&cs), Ok(()));
}

#[test]
fn x_travel_limits() {
    let mechanism = on_sheet(0, 274);
    assert_eq!(mechanism.check(&mh(-10, 0)), Ok(()));
    assert!(matches!(refusal(&mechanism, &mh(-11, 0)), Refusal::XOutOfRange { .. }));
    assert_eq!(mechanism.check(&mh(940, 0)), Ok(()));
    assert!(matches!(refusal(&mechanism, &mh(941, 0)), Refusal::XOutOfRange { .. }));
    assert_eq!(mechanism.check(&scan(ScanDirection::Right, 240)), Ok(()));
    let at_right = on_sheet(900, 274);
    assert!(matches!(
        refusal(&at_right, &scan(ScanDirection::Right, 41)),
        Refusal::XOutOfRange { .. }
    ));
    assert_eq!(at_right.check(&scan(ScanDirection::Right, 40)), Ok(()));
    // A diagonal MH narrows the limits by a tick at each end.
    let mut mechanism = on_sheet(100, 300);
    mechanism.apply_reply(&mh(-50, 10), OK, false);
    assert_eq!(
        mechanism.position(),
        HeadPosition::Known { x: XTicks::new(50), y: YTicks::new(310), uncertainty: 1 }
    );
    assert_eq!(mechanism.check(&mh(-59, 0)), Ok(()));
    assert_eq!(
        refusal(&mechanism, &mh(-60, 0)),
        Refusal::XOutOfRange {
            command: Mnemonic::Mh,
            to: XTicks::new(-10),
            min: XTicks::new(-9),
            max: XTicks::new(939)
        }
    );
}

#[test]
fn travel_checks_before_a_move_agree_with_the_guards_after_it() {
    // The limits narrowed by the move's uncertainty.
    let mut mechanism = on_sheet(100, 300);
    mechanism.apply_reply(&mh(1, 1), OK, false);
    for x in -15..=945 {
        let x = XTicks::new(x);
        assert_eq!(mechanism.x_outside_travel_limits(x), x_outside_travel_after_move(x), "{x}");
    }
    assert!(
        !x_outside_travel_after_move(XTicks::new(-9))
            && x_outside_travel_after_move(XTicks::new(-10))
    );
    assert!(
        !x_outside_travel_after_move(XTicks::new(939))
            && x_outside_travel_after_move(XTicks::new(940))
    );
    let no_ceiling = Mechanism::new(SheetAtStart::MayBeGripped);
    assert!(!no_ceiling.y_beyond_ceiling_after_move(YTicks::new(100_000)));
    let mut mechanism = on_sheet(0, 274);
    mechanism.set_y_ceiling(YTicks::new(2800));
    assert!(!mechanism.y_beyond_ceiling_after_move(YTicks::new(2799)));
    assert!(mechanism.y_beyond_ceiling_after_move(YTicks::new(2800)));
}

#[test]
fn y_rules_and_their_order() {
    let mut mechanism = on_sheet(100, 400);
    // A reverse feed only inside a sheet read, checked before the X range.
    assert!(matches!(refusal(&mechanism, &mh(5000, -10)), Refusal::ReverseOutsideRead { .. }));
    mechanism.set_reverse_moves_allowed(true);
    // X before the Y rules.
    assert!(matches!(refusal(&mechanism, &mh(5000, -500)), Refusal::XOutOfRange { .. }));
    // Reverse-feed size before the floor: 189 ticks (20 mm) at most.
    assert_eq!(mechanism.max_reverse_feed(), YTicks::new(189));
    assert!(matches!(refusal(&mechanism, &mh(0, -190)), Refusal::ReverseTooLong { .. }));
    assert_eq!(mechanism.check(&mh(0, -126)), Ok(()));
    assert_eq!(
        refusal(&mechanism, &mh(0, -127)),
        Refusal::BelowFloor {
            command: Mnemonic::Mh,
            to: YTicks::new(273),
            floor: Some(YTicks::new(274))
        }
    );
    // The ceiling.
    assert_eq!(mechanism.check(&mh(0, 1600)), Ok(()));
    assert!(matches!(refusal(&mechanism, &mh(0, 1601)), Refusal::AboveCeiling { .. }));
    // Uncertainty narrows the floor and the ceiling.
    mechanism.apply_reply(&mh(1, 1), OK, false);
    assert!(matches!(refusal(&mechanism, &mh(0, -127)), Refusal::BelowFloor { .. }));
    assert_eq!(mechanism.check(&mh(0, -126)), Ok(()));
    assert!(matches!(refusal(&mechanism, &mh(0, 1599)), Refusal::AboveCeiling { .. }));
    assert_eq!(mechanism.check(&mh(0, 1598)), Ok(()));
}

#[test]
fn y_moves_need_a_held_sheet() {
    // No Y move without a held sheet, whatever the ceiling.
    let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
    read_position(&mut mechanism, 0, 0);
    mechanism.set_reverse_moves_allowed(true);
    assert_eq!(refusal(&mechanism, &mh(0, 10)), Refusal::NoSheet { command: Mnemonic::Mh });
    // The sheet rule comes before the reverse-feed size.
    assert_eq!(refusal(&mechanism, &mh(0, -500)), Refusal::NoSheet { command: Mnemonic::Mh });
    assert_eq!(mechanism.check(&mh(10, 0)), Ok(()));
    // A sheet held with no floor and no ceiling: every Y move is refused.
    let mut mechanism = Mechanism::new(SheetAtStart::MayBeGripped);
    read_position(&mut mechanism, 0, 274);
    mechanism.set_reverse_moves_allowed(true);
    assert_eq!(
        refusal(&mechanism, &mh(0, -1)),
        Refusal::BelowFloor { command: Mnemonic::Mh, to: YTicks::new(273), floor: None }
    );
    assert_eq!(
        refusal(&mechanism, &mh(0, 1)),
        Refusal::AboveCeiling { command: Mnemonic::Mh, to: YTicks::new(275), ceiling: None }
    );
}

#[test]
fn diagonal_row_scans() {
    let mut mechanism = on_sheet(50, 400);
    assert_eq!(mechanism.check(&ms(800, 0)), Ok(()));
    // Outside a sheet read a diagonal row is refused, after the Y rules.
    assert!(matches!(refusal(&mechanism, &ms(800, 3)), Refusal::DiagonalScan { .. }));
    assert!(matches!(refusal(&mechanism, &ms(800, -3)), Refusal::ReverseOutsideRead { .. }));
    mechanism.set_reverse_moves_allowed(true);
    let max = mechanism.max_diagonal_dy(XTicks::new(800));
    // ceil(800 x 0.25018 x tan 1 deg / 0.10556) + 2 = 36
    assert_eq!(max, YTicks::new(36));
    assert_eq!(mechanism.check(&ms(800, 36)), Ok(()));
    assert_eq!(mechanism.check(&ms(800, -36)), Ok(()));
    assert_eq!(
        refusal(&mechanism, &ms(800, 37)),
        Refusal::DiagonalScan { dy: YTicks::new(37), max }
    );
    // With SF Y raw 3150 a full-width row at 1 degree needs |dy| above 40, and the limit allows
    // it, the same in both directions.
    mechanism.set_scale(ScaleFactors::from_raw(0x2006, 3150).unwrap());
    let scale = mechanism.scale();
    let skew = (MAX_SKEW.degrees() * std::f64::consts::PI / 180.0).tan();
    let needed = (918.0 * scale.x_mm_per_tick() * skew / scale.y_mm_per_tick()).ceil();
    assert!(needed > 40.0);
    let limit = mechanism.max_diagonal_dy(XTicks::new(918));
    assert!(f64::from(limit.get()) >= needed);
    assert_eq!(mechanism.max_diagonal_dy(XTicks::new(-918)), limit);
}

#[test]
fn alignment_scans() {
    let mut mechanism = on_sheet(100, 400);
    assert_eq!(mechanism.check(&scan(ScanDirection::Forward, 400)), Ok(()));
    // A backward scan only inside a sheet read, before the Y rules.
    assert_eq!(
        refusal(&mechanism, &scan(ScanDirection::Backward, 10)),
        Refusal::BackwardScanOutsideRead
    );
    let mut no_sheet = Mechanism::new(SheetAtStart::NotGripped);
    read_position(&mut no_sheet, 100, 0);
    assert_eq!(
        refusal(&no_sheet, &scan(ScanDirection::Backward, 10)),
        Refusal::BackwardScanOutsideRead
    );
    assert_eq!(
        refusal(&no_sheet, &scan(ScanDirection::Forward, 10)),
        Refusal::NoSheet { command: Mnemonic::As }
    );
    assert_eq!(no_sheet.check(&scan(ScanDirection::Left, 110)), Ok(()));
    mechanism.set_reverse_moves_allowed(true);
    assert_eq!(mechanism.check(&scan(ScanDirection::Backward, 126)), Ok(()));
    assert!(matches!(
        refusal(&mechanism, &scan(ScanDirection::Backward, 127)),
        Refusal::BelowFloor { .. }
    ));
    assert!(matches!(
        refusal(&mechanism, &scan(ScanDirection::Backward, 190)),
        Refusal::ReverseTooLong { .. }
    ));
    let near_end = on_sheet(100, 1700);
    assert!(matches!(
        refusal(&near_end, &scan(ScanDirection::Forward, 301)),
        Refusal::AboveCeiling { .. }
    ));
}

#[test]
fn grip_eject_and_the_floor() {
    let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
    mechanism.apply_reply(&request(GripSheet), OK, false);
    assert_eq!(
        mechanism.sheet(),
        Sheet::Held(SheetBounds { floor: YFloor::Pending, ceiling: None, read: false })
    );
    assert_eq!(mechanism.position(), HeadPosition::Unknown);
    read_position(&mut mechanism, 0, 274);
    assert_eq!(mechanism.y_floor(), Some(YTicks::new(274)));
    // Only the first XY after GP sets the floor.
    read_position(&mut mechanism, 0, 500);
    assert_eq!(mechanism.y_floor(), Some(YTicks::new(274)));
    mechanism.set_y_ceiling(YTicks::new(2000));
    mechanism.mark_sheet_read();
    // A second GP keeps the ceiling, makes the floor pending, clears the read.
    mechanism.apply_reply(&request(GripSheet), OK, false);
    assert_eq!(
        mechanism.sheet(),
        Sheet::Held(SheetBounds {
            floor: YFloor::Pending,
            ceiling: Some(YTicks::new(2000)),
            read: false
        })
    );
    // A failed GP keeps a pending floor pending.
    mechanism.apply_reply(&request(GripSheet), FAILED, false);
    assert_eq!(
        mechanism.sheet(),
        Sheet::Held(SheetBounds {
            floor: YFloor::Pending,
            ceiling: Some(YTicks::new(2000)),
            read: false
        })
    );
    // A failed EP forgets the sheet's bounds but not the sheet.
    read_position(&mut mechanism, 0, 274);
    mechanism.apply_reply(&request(EjectSheet), FAILED, false);
    assert_eq!(mechanism.sheet(), Sheet::Held(SheetBounds::default()));
    assert_eq!(mechanism.position(), HeadPosition::Unknown);
    mechanism.mark_eject_failed();
    assert_eq!(mechanism.sheet(), Sheet::EjectFailed);
    assert!(!mechanism.set_y_ceiling(YTicks::new(100)));
    mechanism.apply_reply(&request(EjectSheet), FAILED, false);
    assert_eq!(mechanism.sheet(), Sheet::EjectFailed);
    // A GP failure keeps the failed eject; a GP answered clears it.
    mechanism.apply_reply(&request(GripSheet), FAILED, false);
    assert_eq!(mechanism.sheet(), Sheet::EjectFailed);
    mechanism.apply_reply(&request(GripSheet), OK, false);
    assert!(matches!(mechanism.sheet(), Sheet::Held(SheetBounds { floor: YFloor::Pending, .. })));
    mechanism.apply_reply(&request(EjectSheet), OK, false);
    assert_eq!(mechanism.sheet(), Sheet::Out);
    assert_eq!(mechanism.y_ceiling(), None);
    mechanism.mark_eject_failed();
    assert_eq!(mechanism.sheet(), Sheet::Out);
}

#[test]
fn a_failed_grip_may_have_gripped() {
    // A GP failure other than 0x14, with no hold seen, records a sheet as held.
    let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
    mechanism.apply_reply(&request(GripSheet), FAILED, false);
    assert_eq!(mechanism.sheet(), Sheet::Held(SheetBounds::default()));
    // Status 0x14, or a hold seen: the firmware ejected by itself.
    let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
    mechanism.apply_reply(&request(GripSheet), ABORTED, false);
    assert_eq!(mechanism.sheet(), Sheet::Out);
    mechanism.apply_reply(&request(GripSheet), FAILED, true);
    assert_eq!(mechanism.sheet(), Sheet::Out);
}

#[test]
fn moves_and_locations() {
    let mut mechanism = on_sheet(100, 400);
    mechanism.apply_reply(&mh(20, 0), OK, false);
    assert_eq!(
        mechanism.position(),
        HeadPosition::Known { x: XTicks::new(120), y: YTicks::new(400), uncertainty: 0 }
    );
    mechanism.apply_reply(&mh(-20, 30), OK, false);
    mechanism.apply_reply(&mh(5, 5), OK, false);
    assert_eq!(
        mechanism.position(),
        HeadPosition::Known { x: XTicks::new(105), y: YTicks::new(435), uncertainty: 2 }
    );
    read_position(&mut mechanism, 105, 436);
    assert_eq!(
        mechanism.position(),
        HeadPosition::Known { x: XTicks::new(105), y: YTicks::new(436), uncertainty: 0 }
    );
    mechanism.apply_reply(&mh(5, 0), FAILED, false);
    assert_eq!(mechanism.position(), HeadPosition::Unknown);
    // An MH answered on an unknown position leaves it unknown.
    mechanism.apply_reply(&mh(5, 0), OK, false);
    assert_eq!(mechanism.position(), HeadPosition::Unknown);
    // A short XY reply sets nothing.
    mechanism.apply_reply(&request(ReadHeadPosition), Outcome::Answered(&[0, 1]), false);
    assert_eq!(mechanism.position(), HeadPosition::Unknown);

    let plaque = request(MoveToLocation(Location::Plaque));
    read_position(&mut mechanism, 0, 400);
    mechanism.apply_reply(&plaque, OK, false);
    assert_eq!(mechanism.location(), Some(Location::Plaque));
    assert_eq!(mechanism.position(), HeadPosition::Unknown);
    let cs = Request::Stream(StreamCommand::Stationary(ReadingCount::new(25).unwrap()));
    mechanism.apply_reply(&cs, OK, false);
    read_position(&mut mechanism, 32, 400);
    assert_eq!(mechanism.location(), Some(Location::Plaque));
    mechanism.apply_reply(&ms(100, 0), OK, false);
    assert_eq!((mechanism.location(), mechanism.position()), (None, HeadPosition::Unknown));
    mechanism.apply_reply(&plaque, FAILED, false);
    assert_eq!(mechanism.location(), None);
    mechanism.apply_reply(&plaque, OK, false);
    read_position(&mut mechanism, 32, 400);
    mechanism.apply_stale_reply();
    assert_eq!((mechanism.location(), mechanism.position()), (None, HeadPosition::Unknown));
    read_position(&mut mechanism, 32, 400);
    mechanism.apply_reply(&scan(ScanDirection::Right, 10), FAILED, false);
    assert_eq!(mechanism.position(), HeadPosition::Unknown);
}

#[test]
fn tracked_settings() {
    let mut mechanism = Mechanism::new(SheetAtStart::MayBeGripped);
    assert_eq!(mechanism.settings(), TrackedSettings::default());
    mechanism.apply_reply(&request(SetHeadSpeed(HeadSpeed::BASE)), OK, false);
    mechanism.apply_reply(&request(SetSampleRate(SampleRate::PerSecond100)), OK, false);
    mechanism.apply_reply(&request(SetLampMode(LampMode::On)), OK, false);
    assert_eq!(
        mechanism.settings(),
        TrackedSettings {
            head_speed: Some(Setting::Known(HeadSpeed::BASE)),
            lamp_mode: Some(Setting::Known(LampMode::On)),
            sample_rate: Some(Setting::Known(SampleRate::PerSecond100)),
        }
    );
    // A change of LM starts a lamp epoch; setting the same value does not.
    assert!(mechanism.take_lamp_epoch_pending());
    mechanism.apply_reply(&request(SetLampMode(LampMode::On)), OK, false);
    assert!(!mechanism.lamp_epoch_pending());
    // A failed set forgets that setting.
    mechanism.apply_reply(&request(SetHeadSpeed(HeadSpeed::DEFAULT_ROW_MAX)), FAILED, false);
    assert_eq!(mechanism.settings().head_speed, None);
    // A query records the value read (exact width only).
    mechanism.apply_reply(&request(ReadHeadSpeed), Outcome::Answered(&[0x02, 0x93]), false);
    let speed_659 = Some(Setting::Known(HeadSpeed::DEFAULT_ROW_MAX));
    assert_eq!(mechanism.settings().head_speed, speed_659);
    mechanism.apply_reply(&request(ReadHeadSpeed), Outcome::Answered(&[0x02, 0x93, 0]), false);
    assert_eq!(mechanism.settings().head_speed, speed_659);
    // A value the driver never sets is kept as reported.
    mechanism.apply_reply(&request(ReadHeadSpeed), Outcome::Answered(&[0x04, 0xB0]), false);
    assert_eq!(mechanism.settings().head_speed, Some(Setting::OutOfRange(1200)));
    assert_eq!(Setting::<HeadSpeed>::reported(1200).ticks_per_second(), 1200);
    mechanism.apply_reply(&request(ReadLampMode), Outcome::Answered(&[2]), false);
    assert_eq!(mechanism.settings().lamp_mode, Some(Setting::OutOfRange(2)));
    mechanism.apply_reply(&request(ReadSampleRate), Outcome::Answered(&[0, 50]), false);
    assert_eq!(mechanism.settings().sample_rate, Some(Setting::OutOfRange(50)));
    // Status 0x14 on any command forgets all three, and so does MR.
    mechanism.apply_reply(&request(GripSheet), ABORTED, false);
    assert_eq!(mechanism.settings(), TrackedSettings::default());
    mechanism.apply_reply(&request(SetSampleRate(SampleRate::PerSecond100)), OK, false);
    mechanism.apply_reply(&request(Reset), OK, false);
    assert_eq!(mechanism.settings(), TrackedSettings::default());
}

#[test]
fn the_lamp() {
    let mut mechanism = Mechanism::new(SheetAtStart::MayBeGripped);
    let cs = StreamCommand::Stationary(ReadingCount::new(1).unwrap());
    // With the lamp mode not known, a CS may light the lamp.
    mechanism.note_stream_sent(&cs);
    assert_eq!(mechanism.lamp(), Lamp::MayBeOn);
    mechanism.apply_reply(&request(SwitchLampOff), FAILED, false);
    assert_eq!(mechanism.lamp(), Lamp::MayBeOn);
    mechanism.apply_reply(&request(SwitchLampOff), OK, false);
    assert_eq!(mechanism.lamp(), Lamp::Off);
    assert!(mechanism.take_lamp_epoch_pending());
    // LM 0: a CS reads dark, but an AS lights the lamp anyway.
    mechanism.apply_reply(&request(SetLampMode(LampMode::Off)), OK, false);
    mechanism.note_stream_sent(&cs);
    assert_eq!(mechanism.lamp(), Lamp::Off);
    let backward = AlignmentScan::new(ScanDirection::Forward, 10).unwrap();
    mechanism.note_stream_sent(&StreamCommand::Alignment(backward));
    assert_eq!(mechanism.lamp(), Lamp::MayBeOn);
    // Lamp-off events start an epoch; inside a sheet read they are counted.
    mechanism.take_lamp_epoch_pending();
    mechanism.apply_event(Event::LampOff);
    assert!(mechanism.take_lamp_epoch_pending());
    assert_eq!(mechanism.lamp_off_events_in_read(), 0);
    mechanism.set_reverse_moves_allowed(true);
    mechanism.apply_event(Event::LampOff);
    assert_eq!(mechanism.take_lamp_off_events_in_read(), 1);
    assert_eq!(mechanism.lamp_off_events_in_read(), 0);
}

#[test]
fn a_button_hold_resets_the_record() {
    // Sheet, lamp, position and Y limits reset; the MH refused.
    let mut mechanism = on_sheet(300, 600);
    mechanism.apply_reply(&request(SetHeadSpeed(HeadSpeed::BASE)), OK, false);
    mechanism.note_stream_sent(&StreamCommand::Stationary(ReadingCount::new(1).unwrap()));
    mechanism.apply_event(Event::ButtonPressed);
    assert!(mechanism.check(&mh(300, 0)).is_ok());
    mechanism.apply_event(Event::ButtonHeld);
    assert_eq!(mechanism.sheet(), Sheet::Out);
    assert_eq!(mechanism.lamp(), Lamp::Off);
    assert_eq!(mechanism.position(), HeadPosition::Unknown);
    assert_eq!((mechanism.y_floor(), mechanism.y_ceiling()), (None, None));
    assert_eq!(mechanism.settings(), TrackedSettings::default());
    assert!(matches!(refusal(&mechanism, &mh(300, 0)), Refusal::PositionUnknown { .. }));
}

#[test]
fn refusals_read_as_the_user_guide_says() {
    let text = Refusal::NoSheet { command: Mnemonic::Mh }.to_string();
    assert!(text.starts_with("A DTP70 move outside the safe range was refused (nothing sent)"));
    let form = Refusal::Form(FormError::NullMove);
    assert!(!form.is_position_guard());
    assert!(form.to_string().starts_with("Command not on the DTP70 driver's allow list"));
}

fn ml(location: Location) -> Request {
    request(MoveToLocation(location))
}

#[test]
fn the_cleaning_position_needs_an_idle_instrument() {
    let cleaning = Location::OpticsCleaning;
    let busy = |reason| Refusal::MoveWhileBusy { location: cleaning, reason };
    // At a session start a sheet may be gripped until the eject.
    let start = Mechanism::new(SheetAtStart::MayBeGripped);
    assert_eq!(refusal(&start, &ml(cleaning)), busy(Busy::SheetHeld));
    let mut idle = Mechanism::new(SheetAtStart::MayBeGripped);
    idle.apply_reply(&request(EjectSheet), OK, false);
    assert_eq!(idle.check(&ml(cleaning)), Ok(()));
    // Without a known position: ML needs none.
    assert_eq!(idle.position(), HeadPosition::Unknown);
    // An eject that failed.
    let mut failed = Mechanism::new(SheetAtStart::MayBeGripped);
    failed.mark_eject_failed();
    assert_eq!(refusal(&failed, &ml(cleaning)), busy(Busy::SheetHeld));
    // A sheet gripped.
    assert_eq!(refusal(&on_sheet(0, 274), &ml(cleaning)), busy(Busy::SheetHeld));
    // Inside a sheet read (not reachable without a sheet, refused all the same).
    let mut reading = Mechanism::new(SheetAtStart::NotGripped);
    reading.set_reverse_moves_allowed(true);
    assert_eq!(refusal(&reading, &ml(cleaning)), busy(Busy::ReadInProgress));
    // The lamp may be on, until LP 00.
    let mut lit = Mechanism::new(SheetAtStart::NotGripped);
    lit.note_stream_sent(&StreamCommand::Stationary(ReadingCount::new(1).unwrap()));
    assert_eq!(refusal(&lit, &ml(cleaning)), busy(Busy::LampMayBeOn));
    lit.apply_reply(&request(SwitchLampOff), OK, false);
    assert_eq!(lit.check(&ml(cleaning)), Ok(()));
    // Not a position guard: a read is not retried for it.
    assert!(!busy(Busy::SheetHeld).is_position_guard());
    assert_eq!(
        busy(Busy::SheetHeld).to_string(),
        "The DTP70 head was not moved to the optics cleaning position (ML 04); nothing was \
         sent: a sheet is or may be gripped (eject it first)"
    );
}

#[test]
fn after_the_cleaning_position_only_the_park_moves() {
    let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
    assert_eq!(mechanism.cleaning_position(), CleaningPosition::NotSent);
    mechanism.apply_reply(&ml(Location::OpticsCleaning), OK, false);
    assert_eq!(mechanism.cleaning_position(), CleaningPosition::MayBeThere);
    assert_eq!(mechanism.location(), Some(Location::OpticsCleaning));
    assert_eq!(mechanism.position(), HeadPosition::Unknown);
    // An XY makes the position known; the moves stay refused.
    read_position(&mut mechanism, 520, 0);
    assert!(matches!(mechanism.position(), HeadPosition::Known { .. }));
    assert_eq!(mechanism.cleaning_position(), CleaningPosition::MayBeThere);
    let at_cleaning = |command| Refusal::HeadAtCleaningPosition { command };
    for (request, mnemonic) in [
        (mh(10, 0), Mnemonic::Mh),
        (request(GripSheet), Mnemonic::Gp),
        (request(EjectSheet), Mnemonic::Ep),
        (request(Reset), Mnemonic::Mr),
        (ml(Location::Plaque), Mnemonic::Ml),
        (ml(Location::DarkReference), Mnemonic::Ml),
        (ml(Location::Backer), Mnemonic::Ml),
        (ms(100, 0), Mnemonic::Ms),
        (scan(ScanDirection::Right, 10), Mnemonic::As),
        (Request::Stream(StreamCommand::Stationary(ReadingCount::new(1).unwrap())), Mnemonic::Cs),
    ] {
        assert_eq!(refusal(&mechanism, &request), at_cleaning(mnemonic), "{request}");
        assert!(!at_cleaning(mnemonic).is_position_guard());
    }
    // Queries, settings, the lamp off, ML 04 again and ML 00 are allowed.
    for allowed in [
        request(ReadHeadPosition),
        request(SetHeadSpeed(HeadSpeed::BASE)),
        request(SwitchLampOff),
        ml(Location::OpticsCleaning),
        ml(Location::Park),
    ] {
        assert_eq!(mechanism.check(&allowed), Ok(()), "{allowed}");
    }
    // A button hold, a stale reply and a failed ML 00 leave the head where it may be.
    mechanism.apply_event(Event::ButtonHeld);
    mechanism.apply_stale_reply();
    mechanism.apply_reply(&ml(Location::Park), FAILED, false);
    assert_eq!(mechanism.cleaning_position(), CleaningPosition::MayBeThere);
    assert!(mechanism.check(&request(GripSheet)).is_err());
    // An ML 00 answered parks it: everything is allowed again.
    mechanism.apply_reply(&ml(Location::Park), OK, false);
    assert_eq!(mechanism.cleaning_position(), CleaningPosition::NotSent);
    assert_eq!(mechanism.location(), Some(Location::Park));
    assert_eq!(mechanism.check(&request(GripSheet)), Ok(()));
    assert_eq!(
        at_cleaning(Mnemonic::Gp).to_string(),
        "GP was refused (nothing sent): the DTP70 head may be at the optics cleaning \
         position - park it first (ML 00)"
    );
}

#[test]
fn a_failed_move_to_the_cleaning_position_may_have_moved() {
    let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
    mechanism.apply_reply(&ml(Location::OpticsCleaning), FAILED, false);
    assert_eq!(mechanism.cleaning_position(), CleaningPosition::MayBeThere);
    assert_eq!(mechanism.location(), None);
    assert!(mechanism.check(&request(GripSheet)).is_err());
    let mut aborted = Mechanism::new(SheetAtStart::NotGripped);
    aborted.apply_reply(&ml(Location::OpticsCleaning), ABORTED, true);
    assert_eq!(aborted.cleaning_position(), CleaningPosition::MayBeThere);
}

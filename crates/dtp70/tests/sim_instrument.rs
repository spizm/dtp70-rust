//! The simulated instrument driven through the driver's `Instrument` API: identity,
//! constants, settings, the paper and the head, the three streams, virtual time and the
//! recording. Expected values are the simulated instrument's reference configuration (the
//! defaults of `sim::Constants`, `Optics`, `Mechanics` and `Timing`, as their
//! documentation gives them) and the reference sequence `fixtures/letter-sequence.txt`.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

use std::time::Duration;

use dtp70::mechanism::Setting;
use dtp70::protocol::command::{
    AlignmentScan, HeadMove, LampMode, LedState, Location, MeasurementRecord, ReadingCount,
    RowScan, SampleRate, ScanDirection, SerialSlot, UvRatioIndex, VersionId,
};
use dtp70::sim::{AlignmentStamps, DiagonalMoves, Packets, Rollers, SimulatedInstrument, Timing};
use dtp70::{Band, Clock, HeadSpeed, Instrument, SheetAtStart, XTicks, YTicks};

type SimInstrument = Instrument<SimulatedInstrument, SimulatedInstrument>;

fn session(sim: &SimulatedInstrument) -> SimInstrument {
    sim.instrument(SheetAtStart::NotGripped)
}

/// A sheet gripped, the position read, the chart ceiling at Y 2500.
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

fn word(record: &MeasurementRecord, index: usize) -> u16 {
    u16::from_be_bytes([record[2 * index], record[2 * index + 1]])
}

fn signed_word(record: &MeasurementRecord, index: usize) -> i16 {
    i16::from_be_bytes([record[2 * index], record[2 * index + 1]])
}

fn position(instrument: &mut SimInstrument) -> (i32, i32) {
    let position = instrument.head_position().unwrap();
    (position.x.get(), position.y.get())
}

#[test]
fn identity_and_factory_constants() {
    let sim = SimulatedInstrument::new();
    let mut instrument = session(&sim);
    assert_eq!(instrument.model_name().unwrap().bytes(), b"DTP70\0");
    assert_eq!(
        instrument.version(VersionId::Firmware).unwrap().to_display_string(),
        "X-Rite DTP70 Firmware Version: G718"
    );
    assert_eq!(
        instrument.version(VersionId::Boot).unwrap().to_display_string(),
        "X-Rite DTP70 Boot Version: G718"
    );
    assert_eq!(instrument.serial_number(SerialSlot::Instrument).unwrap().to_string(), "002367");
    let scale = instrument.scale_factors().unwrap();
    assert_eq!((scale.x, scale.y), (8198, 3459));
    for band in Band::ALL {
        let nominal = u32::from(band.wavelength_nm());
        assert_eq!(instrument.channel_wavelength(band).unwrap(), nominal * 100 - 50);
        assert_eq!(instrument.lamp_compensation(band).unwrap(), 9_937_500);
        let expected = 78_450_000 + (nominal - 400) * 40_000;
        assert_eq!(instrument.plaque_reflectance(band).unwrap(), i32::try_from(expected).unwrap());
    }
    assert_eq!(instrument.uv_ratio(UvRatioIndex::Zero).unwrap(), 3_616_000);
    assert_eq!(instrument.uv_ratio(UvRatioIndex::One).unwrap(), 2_220_000);
    assert_eq!(instrument.blob_size().unwrap(), 0x500);
    let blob = instrument.read_blob(0, 0x500).unwrap();
    assert_eq!(blob[..0x100], [0; 0x100]);
    assert_eq!(blob[0x100..0x104], 10_000_000_i32.to_be_bytes());
    assert_eq!(instrument.read_blob(0x104, 4).unwrap(), [0; 4]);
    assert!((instrument.lamp_temperature().unwrap().get() - 29.5625).abs() < 1e-9);
    assert_eq!(instrument.lamp_usage().unwrap(), 4562);
    assert_eq!(instrument.alignment_divisor().unwrap(), 8);
    assert_eq!(instrument.white_baseline().unwrap(), 15961);
    // Queued temperatures come first (a lamp cooling down), then the constant.
    sim.queue_lamp_temperatures(&[784, 752]);
    let temperatures: Vec<f64> =
        (0..3).map(|_| instrument.lamp_temperature().unwrap().get()).collect();
    assert_eq!(temperatures, [49.0, 47.0, 29.5625]);
    assert!(sim.violations().is_empty(), "{:?}", sim.violations());
    assert!(!instrument.is_session_dead());
}

#[test]
fn the_recording_has_the_reference_format() {
    // The first lines of fixtures/letter-sequence.txt.
    let sim = SimulatedInstrument::new();
    let mut instrument = session(&sim);
    sim.annotate("session start (read-only queries), then the LED idle");
    instrument.model_name().unwrap();
    instrument.version(VersionId::Firmware).unwrap();
    instrument.version(VersionId::Boot).unwrap();
    instrument.serial_number(SerialSlot::Instrument).unwrap();
    instrument.scale_factors().unwrap();
    instrument.channel_wavelength(Band::ALL[0]).unwrap();
    instrument.read_blob(0, 1280).unwrap();
    instrument.lamp_usage().unwrap();
    instrument.sleep(Duration::from_millis(50));
    instrument.scan_stationary(ReadingCount::new(1).unwrap()).unwrap();
    assert_eq!(
        sim.recording().sequence_lines(),
        [
            "# session start (read-only queries), then the LED idle",
            "    1  MN",
            "    2  VI 1",
            "    3  VI 0",
            "    4  SN 0",
            "    5  SF",
            "    6  FS 400",
            "    7  GC 0 1280",
            "    8  GG 0",
            "      (wait 50 ms)",
            "    9  CS 1 *",
        ]
    );
}

#[test]
fn settings_are_kept_and_read_back() {
    let sim = SimulatedInstrument::new();
    let mut instrument = session(&sim);
    // Power-on values, read by queries on a fresh session.
    assert_eq!(instrument.head_speed().unwrap(), Setting::Known(HeadSpeed::BASE));
    assert_eq!(instrument.lamp_mode().unwrap(), Setting::Known(LampMode::On));
    assert_eq!(instrument.sample_rate().unwrap(), Setting::Known(SampleRate::PerSecond100));
    instrument.set_head_speed(HeadSpeed::new(599).unwrap()).unwrap();
    instrument.set_lamp_mode(LampMode::Off).unwrap();
    instrument.set_sample_rate(SampleRate::PerSecond100).unwrap();
    instrument.set_led(LedState::Ready).unwrap();
    let state = sim.state();
    assert_eq!(
        (state.head_speed, state.lamp_mode, state.led),
        (599, LampMode::Off, LedState::Ready)
    );
    // MR changes nothing that is seen; a new session reads the values back.
    instrument.reset().unwrap();
    let mut next = session(&sim);
    assert_eq!(next.head_speed().unwrap(), Setting::Known(HeadSpeed::new(599).unwrap()));
    assert_eq!(next.lamp_mode().unwrap(), Setting::Known(LampMode::Off));
    assert_eq!(
        sim.recording().command_texts(),
        ["HS", "LM", "SR", "HS 599", "LM 0", "IS 1", "MR", "HS", "LM"]
    );
}

#[test]
fn grip_moves_and_eject() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    assert_eq!(sim.state().rollers, Rollers::GrippingSheet);
    assert_eq!(position(&mut instrument), (0, 274));
    instrument.move_to_location(Location::Plaque).unwrap();
    assert_eq!(position(&mut instrument), (32, 274));
    assert_eq!(sim.state().location, Some(Location::Plaque));
    instrument.move_head_by(head_move(187, 1146)).unwrap();
    assert_eq!(sim.state().location, None);
    assert_eq!(position(&mut instrument), (219, 1420));
    instrument
        .with_reverse_moves(|instrument| instrument.move_head_by(head_move(0, -189)))
        .unwrap();
    assert_eq!(position(&mut instrument), (219, 1231));
    // Outside the scope reverse feeds are refused again.
    assert!(instrument.move_head_by(head_move(0, -10)).is_err());
    instrument.move_to_location(Location::DarkReference).unwrap();
    assert_eq!(position(&mut instrument), (-2, 1231));
    let extremes = sim.extremes();
    assert_eq!(extremes.longest_reverse_feed, Some(YTicks::new(189)));
    assert_eq!(extremes.max_y, Some(YTicks::new(1420)));
    assert!(sim.breaches_of_guards().is_empty(), "{:?}", sim.breaches_of_guards());
    instrument.eject_sheet().unwrap();
    assert_eq!(position(&mut instrument), (0, 0));
    assert_eq!(sim.state().rollers, Rollers::Open);
    // The feeder still offers the sheet (the last one repeats).
    instrument.grip_sheet().unwrap();
    assert_eq!(sim.state().rollers, Rollers::GrippingSheet);
    assert!(sim.violations().is_empty(), "{:?}", sim.violations());
}

#[test]
fn an_empty_feeder_grips_nothing_and_answers_as_usual() {
    let sim = SimulatedInstrument::builder().empty_feeder().build();
    let mut instrument = gripped(&sim);
    assert_eq!(sim.state().rollers, Rollers::GrippingNothing);
    assert_eq!(position(&mut instrument), (0, 274));
    assert!(sim.gripped_sheet().is_none());
}

#[test]
fn diagonal_moves_can_end_a_tick_off() {
    for (diagonal, expected) in [
        (DiagonalMoves::Exact, (100, 374)),
        (DiagonalMoves::XOneShort, (99, 374)),
        (DiagonalMoves::YOneFurther, (100, 375)),
    ] {
        let sim = SimulatedInstrument::new();
        sim.update_mechanics(|mechanics| mechanics.diagonal_moves = diagonal);
        let mut instrument = gripped(&sim);
        instrument.move_head_by(head_move(100, 100)).unwrap();
        assert_eq!(position(&mut instrument), expected);
        // Single-axis moves land exactly.
        instrument.move_head_by(head_move(10, 0)).unwrap();
        assert_eq!(position(&mut instrument), (expected.0 + 10, expected.1));
    }
}

#[test]
fn a_stationary_scan_on_the_plaque() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    instrument.move_to_location(Location::Plaque).unwrap();
    let records = instrument.scan_stationary(ReadingCount::new(25).unwrap()).unwrap();
    assert_eq!(records.len(), 26);
    // The header: the dark offsets, 0, the lamp temperature (481 = 30.06 C), the position.
    let header = &records[0];
    assert_eq!(signed_word(header, 0), -48);
    assert_eq!(signed_word(header, 10), 6);
    assert_eq!((word(header, 16), word(header, 17)), (0, 481));
    assert_eq!((signed_word(header, 18), signed_word(header, 19)), (32, 274));
    // The lamp lit at the scan's start: the first reading is the plaque's white, then the
    // lamp timer counts 2 per reading (5 ms units) and the lamp drifts down.
    let first = &records[1];
    assert_eq!(word(first, 0), 2193);
    assert_eq!(word(first, 7), 18022);
    assert_eq!((word(first, 16), word(first, 17)), (53400, 0));
    assert_eq!((signed_word(first, 18), signed_word(first, 19)), (32, 274));
    let last = &records[25];
    assert_eq!(word(last, 17), 48);
    assert!(word(last, 12) < word(first, 12));
    assert!(sim.state().lamp_on);
    // The dark reading: LM 0 puts the lamp out (event 5) and the counts are dark.
    instrument.set_lamp_mode(LampMode::Off).unwrap();
    let dark = instrument.scan_stationary(ReadingCount::new(3).unwrap()).unwrap();
    assert_eq!((word(&dark[1], 0), word(&dark[1], 15)), (150, 150));
    assert_eq!(word(&dark[1], 16), 490);
    assert!(instrument.events().lamp_off());
    assert!(!sim.state().lamp_on);
    // The dark reference with the lamp on reads 0.8 % against the plaque's 84.05 % at
    // 540 nm.
    instrument.set_lamp_mode(LampMode::On).unwrap();
    instrument.move_to_location(Location::DarkReference).unwrap();
    let reference = instrument.scan_stationary(ReadingCount::new(1).unwrap()).unwrap();
    let expected = 150.0 + 0.008 / 0.8405 * (18022.0 - 150.0);
    assert!((f64::from(word(&reference[1], 7)) - expected).abs() < 2.0);
}

#[test]
fn a_row_scan_samples_while_moving() {
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    instrument.set_head_speed(HeadSpeed::new(659).unwrap()).unwrap();
    let row = RowScan::new(XTicks::new(600), YTicks::ZERO, HeadSpeed::new(659).unwrap()).unwrap();
    let records = instrument.scan_moving(row).unwrap();
    // ceil(600 / 6.59) + 1 readings and the header.
    assert_eq!(records.len(), 93 + 1);
    assert_eq!(signed_word(&records[1], 18), 0);
    assert_eq!(signed_word(&records[2], 18), 7);
    assert_eq!(signed_word(&records[93], 18), 600);
    assert!(records[1..].iter().all(|record| signed_word(record, 19) == 274));
    assert_eq!(position(&mut instrument), (600, 274));
    // Back right to left at the base speed: 61 readings.
    instrument.set_head_speed(HeadSpeed::BASE).unwrap();
    let back = RowScan::new(XTicks::new(-600), YTicks::ZERO, HeadSpeed::BASE).unwrap();
    let records = instrument.scan_moving(back).unwrap();
    assert_eq!(records.len(), 62);
    assert_eq!(signed_word(&records[61], 18), 0);
}

#[test]
fn an_alignment_scan_over_the_left_mark() {
    // The first alignment scan of the reference read: the top edge of the left mark.
    let sim = SimulatedInstrument::new();
    let mut instrument = gripped(&sim);
    instrument.move_to_location(Location::Plaque).unwrap();
    assert_eq!(position(&mut instrument), (32, 274));
    assert_eq!(instrument.alignment_divisor().unwrap(), 8);
    instrument.move_head_by(head_move(187, 1146)).unwrap();
    let scan = AlignmentScan::new(ScanDirection::Forward, 189).unwrap();
    let records = instrument.scan_alignment(scan).unwrap();
    assert_eq!(records.len(), 189);
    let count = |record: &[u8; 6]| u16::from_be_bytes([record[0], record[1]]);
    let stamp_y = |record: &[u8; 6]| i16::from_be_bytes([record[4], record[5]]);
    assert_eq!((stamp_y(&records[0]), stamp_y(&records[188])), (0, 188 * 8));
    assert!(records.iter().all(|record| record[2..4] == [0, 0]));
    // Paper first (81.7 % against the plaque's 84.05 %: about 17 500 counts), then the
    // black bar (3 %: about 790, more at the soft edge).
    let (high, low) = (count(&records[0]), count(&records[188]));
    assert!(high > 17_000 && low < 1_000, "{high} {low}");
    let edge = records.iter().position(|record| count(record) < u16::midpoint(high, low)).unwrap();
    // The grid's top at paper 160 mm is instrument Y 161.4 mm = 1529 ticks: step 109.
    assert!((107..=111).contains(&edge), "edge at step {edge}");
    assert_eq!(position(&mut instrument), (219, 1609));
    assert!(sim.state().lamp_on);
    assert_eq!(
        sim.recording().command_texts(),
        ["GP", "XY", "ML 1", "XY", "AF", "MH 187 1146", "AS 540 189 2 0 *", "XY"]
    );
}

#[test]
fn alignment_records_can_be_stamped_as_the_unit_does() {
    let sim = SimulatedInstrument::builder().alignment_stamps(AlignmentStamps::FirstStep).build();
    let mut instrument = gripped(&sim);
    let records =
        instrument.scan_alignment(AlignmentScan::new(ScanDirection::Right, 10).unwrap()).unwrap();
    let stamp_x = |record: &[u8; 6]| i16::from_be_bytes([record[2], record[3]]);
    assert_eq!((stamp_x(&records[0]), stamp_x(&records[9])), (8, 80));
    assert_eq!(position(&mut instrument), (10, 274));
}

#[test]
fn time_is_virtual() {
    let sim = SimulatedInstrument::new();
    let mut instrument = session(&sim);
    let started = std::time::Instant::now();
    instrument.model_name().unwrap();
    // A query is answered after 50 ms of virtual time.
    assert_eq!(sim.now(), Duration::from_millis(50));
    instrument.sleep(Duration::from_secs(5));
    assert_eq!(sim.now(), Duration::from_millis(5050));
    instrument.grip_sheet().unwrap();
    assert_eq!(sim.now(), Duration::from_millis(5050 + 50 + 90));
    instrument.scan_stationary(ReadingCount::new(100).unwrap()).unwrap();
    // 50 ms, then 100 readings at 10 ms.
    assert_eq!(sim.now(), Duration::from_millis(5190 + 50 + 1000));
    assert!(started.elapsed() < Duration::from_secs(2));
    // The handle is the clock.
    let clock: &dyn Clock = &sim;
    assert_eq!(clock.now(), sim.now());
}

#[test]
fn the_unit_timing_lights_the_lamp_late() {
    let sim = SimulatedInstrument::builder().timing(Timing::unit()).build();
    let mut instrument = session(&sim);
    instrument.scan_stationary(ReadingCount::new(1).unwrap()).unwrap();
    // 5 ms, 0.3 s for the lamp, one reading.
    assert_eq!(sim.now(), Duration::from_millis(5 + 300 + 10));
}

#[test]
fn event_6_shares_the_reply_packet_unless_packets_end_at_frames() {
    use dtp70::protocol::command::ReadModelName;
    let packed = SimulatedInstrument::new();
    let mut instrument = session(&packed);
    instrument.model_name().unwrap();
    // Event 6 came with the reply; nothing more is on its way.
    assert_eq!(instrument.read_next_reply_if_any(ReadModelName).unwrap(), None);
    assert_eq!(packed.state().read_timeouts, 1);
    let aligned = SimulatedInstrument::builder().packets(Packets::FrameAligned).build();
    let mut instrument = session(&aligned);
    instrument.model_name().unwrap();
    assert_eq!(instrument.read_next_reply_if_any(ReadModelName).unwrap(), None);
    assert_eq!(aligned.state().read_timeouts, 1);
}

#[test]
fn several_sheets_in_the_feeder() {
    use dtp70::sim::{PrintedChart, Sheet};
    let first = Sheet::letter_calibration();
    let second = Sheet::a4().with_chart(PrintedChart::grid(17, 25).synthetic_patches(3));
    let sim = SimulatedInstrument::builder().feeder(vec![first.clone(), second.clone()]).build();
    let mut instrument = gripped(&sim);
    assert_eq!(sim.gripped_sheet(), Some(first));
    instrument.eject_sheet().unwrap();
    instrument.grip_sheet().unwrap();
    assert_eq!(sim.gripped_sheet(), Some(second.clone()));
    instrument.eject_sheet().unwrap();
    instrument.grip_sheet().unwrap();
    assert_eq!(sim.gripped_sheet(), Some(second));
}

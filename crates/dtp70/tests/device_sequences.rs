//! The scenarios off the happy path, compared line by line with the golden sequences of
//! `fixtures/golden-sequences.txt`: every command with its parameters, in order, and every
//! host wait. Each scenario runs in a fresh session, with the sheet placed and the faults
//! injected as the golden file's header describes.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "helpers outside #[test] functions unwrap and index too: a failing test stops at the line that failed"
)]

mod common;

use common::{SimDtp70, assert_clean, assert_patches_match, grid, letter, start};
use dtp70::geometry::Point;
use dtp70::protocol::command::Mnemonic;
use dtp70::sim::{
    DroppedReadings, EventPlacement, Injection, Matcher, Placement, PrintedChart, Rollers, Sheet,
    SimulatedInstrument, Trigger,
};
use dtp70::{
    AbortSource, AlignmentError, Angle, Chart, ChartPoint, Error, HeadSpeed, MeasurementError,
    Millimetres, NoOperator, Options, SheetReading,
};

const GOLDEN: &str = include_str!("fixtures/golden-sequences.txt");

/// The lines of the golden section `name` (`## name: ...`) without the phase markers:
/// the numbered commands and the waits, as [`dtp70::sim::Recording::sequence_lines`]
/// writes them.
fn golden(name: &str) -> Vec<&'static str> {
    let header = format!("## {name}:");
    let mut lines = GOLDEN.lines().skip_while(|line| !line.starts_with(&header));
    assert!(lines.next().is_some(), "no section {name} in golden-sequences.txt");
    lines
        .take_while(|line| !line.starts_with("## "))
        .filter(|line| !line.starts_with('#'))
        .collect()
}

/// The golden section's outcome: `ok`, or `fails: ` and why.
fn golden_result(name: &str) -> &'static str {
    let header = format!("## {name}: ");
    let line = GOLDEN.lines().find(|line| line.starts_with(&header)).unwrap();
    &line[header.len()..]
}

/// The sim's sequence lines from a mark on, step by step.
struct Steps {
    sim: SimulatedInstrument,
    from: usize,
}

impl Steps {
    /// Marks the end of the session start: what follows is compared.
    fn after_start(sim: &SimulatedInstrument) -> Self {
        Self { sim: sim.clone(), from: sim.recording().sequence_lines().len() }
    }

    /// Asserts that the lines since the last step are the golden section `name`.
    fn step(&mut self, name: &str) {
        let lines: Vec<String> = self.sim.recording().sequence_lines()[self.from..]
            .iter()
            .filter(|line| !line.starts_with('#'))
            .cloned()
            .collect();
        self.from = self.sim.recording().sequence_lines().len();
        let expected = golden(name);
        if let Some(at) = lines.iter().zip(&expected).position(|(line, wanted)| line != wanted) {
            // The lines around the first difference: the driver's (left), the golden ones.
            let context =
                |all: &[&str]| all[at.saturating_sub(8)..(at + 8).min(all.len())].join("\n");
            let sent: Vec<&str> = lines.iter().map(String::as_str).collect();
            assert_eq!(context(&sent), context(&expected), "{name}: line {at} differs");
        }
        assert_eq!(lines.len(), expected.len(), "{name}: {lines:#?}");
    }
}

/// Holds, reads and releases a sheet, each step compared with the golden `name.hold`,
/// `name.read` and `name.clear`; returns the read's result.
fn page(
    dtp70: &mut SimDtp70,
    steps: &mut Steps,
    chart: &Chart,
    name: &str,
) -> Result<SheetReading, Error> {
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    steps.step(&format!("{name}.hold"));
    let read = sheet.read(chart, &mut NoOperator);
    steps.step(&format!("{name}.read"));
    sheet.release().unwrap();
    steps.step(&format!("{name}.clear"));
    let expected_ok = golden_result(&format!("{name}.read")) == "ok";
    assert_eq!(read.is_ok(), expected_ok, "{name}: {:?}", read.as_ref().err());
    read
}

/// After a failed read and the release: the sheet out and the lamp off.
fn assert_sheet_out_lamp_off(sim: &SimulatedInstrument) {
    let state = sim.state();
    assert_eq!((state.rollers, state.lamp_on), (Rollers::Open, false));
}

/// Closes the session, compared with the golden `name.close`.
fn close(dtp70: SimDtp70, steps: &mut Steps, name: &str) {
    dtp70.close().unwrap();
    steps.step(&format!("{name}.close"));
    assert_clean(&steps.sim);
}

#[test]
fn a_row_with_an_empty_patch_is_scanned_again() {
    // The readings over column 5 (-19 to -11 mm from the centre line) are lost in every MS
    // at HS 550 or more: each row is scanned again at a lower speed (MH, HS v, MS, HS row).
    // The golden rows go at HS 599 and the rescans at HS 488, which sees column 5.
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::every(Mnemonic::Ms),
        Injection::DropReadings(DroppedReadings {
            from: Millimetres::new(-19.0),
            to: Millimetres::new(-11.0),
            min_head_speed: Some(550),
        }),
    );
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut steps = Steps::after_start(&sim);
    let reading = page(&mut dtp70, &mut steps, &chart, "rescan").unwrap();
    let info = reading.info();
    assert_eq!(info.rows_rescanned(), 6);
    assert_eq!(info.head_speed, Some(HeadSpeed::new(599).unwrap()));
    assert_eq!(info.rescan_head_speed(), Some(HeadSpeed::new(488).unwrap()));
    for (row, row_info) in info.row_info.iter().enumerate() {
        assert!(reading.get(row, 5).unwrap().readings.used >= 3, "row {row}");
        assert!(row_info.rescan.unwrap().patches_taken >= 1, "row {row}");
    }
    assert_patches_match(&reading, 0);
    close(dtp70, &mut steps, "rescan");
}

#[test]
fn a_wide_chart_shortens_the_run_up() {
    // 18 columns centred on a Letter sheet: the left to right rows' run-up would cross
    // X 940 and is shortened (3 rows), and the head stays within X 940.
    let wide = Sheet::letter_calibration().with_chart(
        PrintedChart::grid(18, 6).top_left_at(ChartPoint::new(-90.0, 160.0)).synthetic_patches(0),
    );
    let sim = SimulatedInstrument::builder().sheet(wide).build();
    let mut dtp70 = start(&sim, Options::default());
    let chart = dtp70
        .check_chart(&grid(18, 6, 108, 10.0, -90.0, 160.0), &dtp70::ChartAlignment::Bars)
        .unwrap();
    let mut steps = Steps::after_start(&sim);
    let reading = page(&mut dtp70, &mut steps, &chart, "wide").unwrap();
    assert_eq!(reading.info().runups_shortened(), 3);
    assert!(sim.extremes().max_x.unwrap().get() <= 940);
    assert_patches_match(&reading, 0);
    close(dtp70, &mut steps, "wide");
}

#[test]
fn the_lamp_off_forces_a_full_calibration() {
    // Event 5 behind the third MS's reply: a second full calibration before the next row,
    // and the patches are right.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::nth(Mnemonic::Ms, 3), Injection::LampOff(EventPlacement::AfterReply));
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut steps = Steps::after_start(&sim);
    let reading = page(&mut dtp70, &mut steps, &chart, "lamp-off").unwrap();
    let calibration = &reading.info().calibration;
    assert_eq!(calibration.full_calibrations, 2);
    assert!(calibration.lamp_off_events >= 1, "{calibration:?}");
    assert_patches_match(&reading, 0);
    close(dtp70, &mut steps, "lamp-off");
}

#[test]
fn a_read_failing_mid_page_cleans_up() {
    // The paper slips 4 mm after the second MS (the limit is 3.3 mm): the read fails at
    // the next row alignment with the LED red, the lamp off and the sheet ejected; the
    // release sets the LED ready; the next sheet is held and read as usual.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::nth(Mnemonic::Ms, 2), Injection::PaperSlip { by: Millimetres::new(4.0) });
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut steps = Steps::after_start(&sim);
    let error = page(&mut dtp70, &mut steps, &chart, "slip").unwrap_err();
    assert!(
        matches!(error, Error::Alignment(AlignmentError::RowOffsetExceeded { .. })),
        "{error:?}"
    );
    assert_eq!(golden_result("slip.read"), "fails: Maximum offset exceeded");
    assert_sheet_out_lamp_off(&sim);
    page(&mut dtp70, &mut steps, &chart, "slip-next").unwrap();
    close(dtp70, &mut steps, "slip");
}

#[test]
fn a_stream_aborted_mid_page_cleans_up() {
    // The third MS ends halfway with status 0x14: the 0x14 period is polled out with
    // IS 1, then the lamp off and the eject, no red LED; the next read restores HS 1000
    // first.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::nth(Mnemonic::Ms, 3), Injection::AbortStream);
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut steps = Steps::after_start(&sim);
    let error = page(&mut dtp70, &mut steps, &chart, "stream-abort").unwrap_err();
    assert!(error.is_user_abort(), "{error:?}");
    assert_eq!(golden_result("stream-abort.read"), "fails: Aborted by user");
    page(&mut dtp70, &mut steps, &chart, "stream-abort-next").unwrap();
    close(dtp70, &mut steps, "stream-abort");
}

#[test]
fn a_long_page_updates_the_calibration_mid_page() {
    // An A4 sheet of 17 x 25 patches of 10 mm, the grid top at 32 mm, at X 24.15 mm:
    // mid-page calibration updates as the intervals fall due, at least 2 readings a patch,
    // the first AS at the grip's Y 274 (within 2 ticks), the head below the chart's Y
    // ceiling.
    let a4 = Sheet::a4()
        .with_chart(
            PrintedChart::grid(17, 25)
                .top_left_at(ChartPoint::new(-85.0, 32.0))
                .patch_count(17 * 25)
                .synthetic_patches(0),
        )
        .placed(Placement { corner: Point::new(24.15, 1.4), rotation: Angle::ZERO });
    let sim = SimulatedInstrument::builder().sheet(a4).build();
    let mut dtp70 = start(&sim, Options::default());
    let chart = dtp70
        .check_chart(&grid(17, 25, 17 * 25, 10.0, -85.0, 32.0), &dtp70::ChartAlignment::Bars)
        .unwrap();
    let mut steps = Steps::after_start(&sim);
    let reading = page(&mut dtp70, &mut steps, &chart, "a4").unwrap();
    assert_patches_match(&reading, 0);
    assert!(reading.patches().all(|patch| patch.readings.used >= 2));
    let first_as = sim.recording().commands().find(|command| command.is(Mnemonic::As)).unwrap().y;
    assert!((274..=276).contains(&first_as.get()), "first AS at {first_as}");
    let ceiling = chart.y_ceiling(&dtp70.constants().scale.clone().unwrap());
    assert!(sim.extremes().max_y.unwrap().get() <= ceiling.get());
    let calibration = &reading.info().calibration;
    assert!(calibration.updates > 2, "{calibration:?}");
    close(dtp70, &mut steps, "a4");
}

#[test]
fn the_second_page_of_a_session() {
    // Two Letter pages in one session: the second sends no AF and no IS.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut steps = Steps::after_start(&sim);
    page(&mut dtp70, &mut steps, &chart, "first").unwrap();
    page(&mut dtp70, &mut steps, &chart, "second").unwrap();
    close(dtp70, &mut steps, "second");
}

// ---------------------------------------------------------------------------------------
// Further scenarios off the happy path

#[test]
fn a_top_edge_not_found_is_searched_for_to_the_side() {
    // No contrast in the first three scans along the feed: the left mark's top edge is
    // searched for 5 mm to either side of the bar's centre.
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::nth(Matcher::AlignmentAlongFeed, 1).times(3),
        Injection::FlatAlignmentScan(9000),
    );
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut steps = Steps::after_start(&sim);
    page(&mut dtp70, &mut steps, &chart, "edge-retry").unwrap();
    close(dtp70, &mut steps, "edge-retry");
}

#[test]
fn a_button_press_stops_the_read() {
    // Event 3 behind the second MS's reply: the read stops at the next check, the lamp
    // off and the sheet ejected, no red LED.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::nth(Mnemonic::Ms, 2), Injection::ButtonPress(EventPlacement::AfterReply));
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut steps = Steps::after_start(&sim);
    let error = page(&mut dtp70, &mut steps, &chart, "button-press").unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::ButtonPress));
    assert!(error.is_user_abort());
    assert_sheet_out_lamp_off(&sim);
    close(dtp70, &mut steps, "button-press");
}

#[test]
fn a_hot_lamp_is_cooled_down() {
    // The first stream header of the read (the calibration's first CS) reports 50.5 C;
    // MT then reads 49 C, then 47 C: the cool-down, and the read goes on.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut steps = Steps::after_start(&sim);
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    steps.step("cool-down.hold");
    sim.inject(Trigger::next(Matcher::MeasurementStream), Injection::HeaderTemperature(808));
    sim.queue_lamp_temperatures(&[784, 752]);
    let reading = sheet.read(&chart, &mut NoOperator).unwrap();
    steps.step("cool-down.read");
    assert_eq!(reading.info().calibration.cooldown_waits, 1);
    assert_patches_match(&reading, 0);
    sheet.release().unwrap();
    steps.step("cool-down.clear");
    close(dtp70, &mut steps, "cool-down");
}

#[test]
fn readings_skipped_with_rescans_off_fail_the_read() {
    // Rescans off, a 14 mm hole in the fourth MS (row 3): the read fails after the last
    // row with the LED red, the lamp off and the sheet ejected, an error that reinserting
    // the sheet may cure. The hole empties column 9 of row 3: 7 to 11 readings missing.
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::nth(Mnemonic::Ms, 4),
        Injection::DropReadings(DroppedReadings {
            from: Millimetres::new(9.0),
            to: Millimetres::new(23.0),
            min_head_speed: None,
        }),
    );
    let mut dtp70 = start(&sim, Options { rescan_rows: false, ..Options::default() });
    let chart = letter(&dtp70);
    let mut steps = Steps::after_start(&sim);
    let error = page(&mut dtp70, &mut steps, &chart, "skipped").unwrap_err();
    assert_eq!(error, Error::Measurement(MeasurementError::ReadingsSkipped));
    assert!(error.is_retryable_by_reinserting());
    let info = dtp70.last_read_info().unwrap();
    assert_eq!(info.rows_with_gaps(), 1);
    assert!((7..=11).contains(&info.row_info[3].readings_missing), "{:?}", info.row_info[3]);
    assert_sheet_out_lamp_off(&sim);
    close(dtp70, &mut steps, "skipped");
}

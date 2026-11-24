//! The scenarios of the C driver's device-free tests (`../dtp70/driver/test/test_core.c`
//! and `test_dtp70.c`) that exercise the page read and the core's public functions,
//! driven through [`Dtp70`] against the simulated instrument and its fault injection.
//! After each scenario the sim must have seen nothing the driver may not send and no move
//! beyond the guards.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::float_cmp,
    clippy::too_many_lines,
    reason = "tests"
)]

mod common;

use std::time::Duration;

use common::{
    PATCH_TOLERANCE, SimDtp70, TestOperator, assert_clean, count, find, grid, letter, letter_grid,
    patch_error, sent_count, sent_since, start,
};
use dtp70::mechanism::{Busy, CleaningPosition};
use dtp70::protocol::command::{LedState, Location, Mnemonic};
use dtp70::sim::{
    DiagonalMoves, EventPlacement, HoldTiming, Injection, Matcher, Mechanics, Optics, Placement,
    PrintedChart, Rollers, Sheet, SimulatedInstrument, Trigger, UserAbortPeriod,
};
use dtp70::spectral::HealthWarning;
use dtp70::{
    AbortSource, AlignmentError, Backer, CalibrationError, Chart, ChartError, Constant, Dtp70,
    Error, HeadSpeed, MeasurementError, NoOperator, OptionError, Options, Refusal,
    RequiredDetection, SheetError, SheetReading, Tolerance, TransportError, TriggerMode, UvIndex,
};

/// A sheet held, read and released with no operator.
fn read_and_release(dtp70: &mut SimDtp70, chart: &Chart) -> Result<SheetReading, Error> {
    dtp70.read_sheet(chart, &mut NoOperator)
}

/// After a failed read: the sheet out and the lamp off.
fn assert_cleaned_up(sim: &SimulatedInstrument) {
    let state = sim.state();
    assert_eq!((state.rollers, state.lamp_on), (Rollers::Open, false));
    assert_clean(sim);
}

/// The commands after the last `IS 02` before the end: the error clean-up.
fn assert_error_clean_up(commands: &[String]) {
    let led = commands.iter().rposition(|command| command == "IS 2").unwrap();
    assert_eq!(commands[led..], ["IS 2", "LP 0", "EP"], "{commands:?}");
}

// ---------------------------------------------------------------------------------------
// Sheets and charts

#[test]
fn a_skewed_and_offset_sheet() {
    // test_dtp70.c, test_vendor_skew: 0.5 degrees, X +1.5 mm, Y +0.7 mm: the rotation is
    // found, every row scan is diagonal (a row toward +X feeds back), and the patches are
    // read; test_diag_miss: the same with diagonal moves ending a tick off.
    for diagonal_moves in
        [DiagonalMoves::Exact, DiagonalMoves::XOneShort, DiagonalMoves::YOneFurther]
    {
        let placement = Placement { x_mm: 21.2 + 1.5, y_mm: 1.4 + 0.7, rotation_deg: 0.5 };
        let sim = SimulatedInstrument::builder()
            .sheet(Sheet::letter_calibration().placed(placement))
            .mechanics(Mechanics { diagonal_moves, ..Mechanics::default() })
            .build();
        let mut dtp70 = start(&sim, Options::default());
        let chart = letter(&dtp70);
        let reading = read_and_release(&mut dtp70, &chart).unwrap();
        let found = reading.info().chart_found.unwrap();
        assert!((found.rotation_deg - 0.5).abs() < 0.03, "{found:?}");
        let error = patch_error(&reading, 0);
        assert!(error < PATCH_TOLERANCE, "{diagonal_moves:?}: {error}");
        let rows: Vec<(i32, i32)> = sim
            .recording()
            .commands()
            .filter(|command| command.is(Mnemonic::Ms))
            .map(|command| {
                let word =
                    |at: usize| i32::from_be_bytes(command.payload[at..at + 4].try_into().unwrap());
                (word(0), word(4))
            })
            .collect();
        assert_eq!(rows.len(), 6);
        for (dx, dy) in rows {
            assert!(dy.abs() <= 20 && dx * dy < 0, "MS {dx} {dy}");
        }
        dtp70.close().unwrap();
        assert_clean(&sim);
    }
}

#[test]
fn an_a4_chart_over_two_pages() {
    // test_dtp70.c, test_chart_geometry: an A4 page as printtarg -i 70 lays it out, 17 x 25
    // patches of 10 mm with the grid top at 32 mm, then the chart's short last page: 3
    // passes, the last part filled (60 patches), its bars where the full page's are.
    let placement = Placement { x_mm: 24.15, y_mm: 1.4, rotation_deg: 0.0 };
    let page = |columns: usize, patches: usize, shift: i64| {
        Sheet::a4()
            .with_chart(
                PrintedChart::grid(columns, 25)
                    .top_left_mm(-85.0, 32.0)
                    .patch_count(patches)
                    .synthetic_patches(shift),
            )
            .placed(placement)
    };
    let sim =
        SimulatedInstrument::builder().feeder(vec![page(17, 17 * 25, 0), page(3, 60, 1)]).build();
    let mut dtp70 = start(&sim, Options::default());

    let full = dtp70.check_chart(&grid(17, 25, 17 * 25, 10.0, -85.0, 32.0)).unwrap();
    let before = sent_count(&sim);
    let reading = read_and_release(&mut dtp70, &full).unwrap();
    let page_commands = sent_since(&sim, before);
    assert!(page_commands.len() < 1200, "{}", page_commands.len());
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE, "{}", patch_error(&reading, 0));
    assert!(reading.patches().all(|patch| patch.readings.used >= 2));
    let first_as = sim.recording().commands().find(|command| command.is(Mnemonic::As)).unwrap().y;
    assert!((274..=276).contains(&first_as.get()), "first AS at {first_as}");
    let ceiling = full.y_ceiling(&dtp70.constants().scale.clone().unwrap());
    assert!(sim.extremes().max_y.unwrap().get() <= ceiling.get());
    let info = reading.info();
    assert!(info.calibration.updates > 2, "{:?}", info.calibration);

    // The short last page: padding cells have no patch.
    let last = dtp70.check_chart(&grid(3, 25, 60, 10.0, -85.0, 32.0)).unwrap();
    let reading = read_and_release(&mut dtp70, &last).unwrap();
    assert_eq!((reading.rows(), reading.cols(), reading.patch_count()), (25, 3, 60));
    assert!(patch_error(&reading, 1) < PATCH_TOLERANCE, "{}", patch_error(&reading, 1));
    assert!(reading.spectrum(9, 2).is_some() && reading.spectrum(10, 2).is_none());
    assert!(reading.is_padding(24, 2) && !reading.is_padding(24, 1));
    let found = reading.info().chart_found.unwrap();
    assert!((found.offset.x.get() - (-24.15 - 105.0)).abs() < 0.3, "{found:?}");
    assert_eq!(found.top_edge_scans, [1, 1]);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn a_chart_longer_than_a4() {
    // A sheet of 381 mm, the longest the instrument takes, with a grid of 6 x 33 patches
    // of 10 mm from 32 mm: the last row ends at 362 mm, past an A4 sheet's 297 mm, and the
    // grid bottom plus trailer is 368.5 mm. Sheets this long have not been read on the
    // unit by this driver; this is the simulated instrument only.
    let placement = Placement { x_mm: 24.15, y_mm: 1.4, rotation_deg: 0.0 };
    let sheet = Sheet::new(dtp70::sim::A4_WIDTH_MM, 381.0)
        .with_chart(PrintedChart::grid(6, 33).top_left_mm(-30.0, 32.0).synthetic_patches(0))
        .placed(placement);
    let sim = SimulatedInstrument::builder().sheet(sheet).build();
    let mut dtp70 = start(&sim, Options::default());
    let chart = dtp70.check_chart(&grid(6, 33, 6 * 33, 10.0, -30.0, 32.0)).unwrap();
    assert!(chart.bottom_with_trailer().get() > 297.0);
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    assert_eq!((reading.rows(), reading.cols()), (33, 6));
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE, "{}", patch_error(&reading, 0));
    let ceiling = chart.y_ceiling(&dtp70.constants().scale.clone().unwrap());
    let max_y = sim.extremes().max_y.unwrap();
    assert!(max_y.get() <= ceiling.get(), "{max_y} beyond {ceiling}");
    // The head went past where an A4 sheet ends (297 mm is about 2813 Y ticks).
    assert!(max_y.get() > 2813, "{max_y}");
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn the_head_speed_options() {
    // test_dtp70.c, test_vendor_paths: ExpectedReads 5 gives HS 412 and 4 to 6 readings
    // per patch; the cap at 300 gives HS 300; ExpectedReads 6 under a cap of 400, 356;
    // 20 mm patches are capped at 659 by default, faster with the cap at 1000.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    dtp70.options_mut().tolerances.set(Tolerance::ExpectedReads, 5.0).unwrap();
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    assert_eq!(reading.info().head_speed, Some(HeadSpeed::new(412).unwrap()));
    assert!(reading.patches().all(|patch| (4..=6).contains(&patch.readings.used)));
    assert!(sim.recording().command_texts().contains(&"HS 412".to_owned()));
    dtp70.options_mut().set_max_head_speed(300).unwrap();
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    assert_eq!(reading.info().head_speed, Some(HeadSpeed::new(300).unwrap()));
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    dtp70.options_mut().tolerances.set(Tolerance::ExpectedReads, 6.0).unwrap();
    dtp70.options_mut().set_max_head_speed(400).unwrap();
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    assert_eq!(reading.info().head_speed, Some(HeadSpeed::new(356).unwrap()));
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    assert_eq!(
        dtp70.options_mut().set_max_head_speed(1001),
        Err(OptionError::OutOfRange(HeadSpeed::new(1001).unwrap_err()))
    );
    dtp70.close().unwrap();
    assert_clean(&sim);

    let large = || {
        Sheet::letter_calibration()
            .with_chart(PrintedChart::grid(7, 3).pitch_mm(20.0, 20.0).synthetic_patches(0))
    };
    let sim = SimulatedInstrument::builder().sheet(large()).build();
    let mut dtp70 = start(&sim, Options::default());
    let chart = dtp70.check_chart(&grid(7, 3, 21, 20.0, -70.0, 160.0)).unwrap();
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    assert_eq!(reading.info().head_speed, Some(HeadSpeed::DEFAULT_ROW_MAX));
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    dtp70.options_mut().max_head_speed = HeadSpeed::MAX;
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    assert!(reading.info().head_speed.unwrap() > HeadSpeed::DEFAULT_ROW_MAX);
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn a_wide_chart_shortens_the_run_up() {
    // test_dtp70.c: 18 columns centred on a Letter sheet; the left to right rows' run-up
    // would cross X 940, so it is shortened (3 rows), and the head stays within 940.
    let wide = Sheet::letter_calibration()
        .with_chart(PrintedChart::grid(18, 6).top_left_mm(-90.0, 160.0).synthetic_patches(0));
    let sim = SimulatedInstrument::builder().sheet(wide).build();
    let mut dtp70 = start(&sim, Options::default());
    let chart = dtp70.check_chart(&grid(18, 6, 108, 10.0, -90.0, 160.0)).unwrap();
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    assert_eq!(reading.info().runups_shortened(), 3);
    assert!(sim.extremes().max_x.unwrap().get() <= 940);
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

// ---------------------------------------------------------------------------------------
// Readings missing, rescans and MinReads

#[test]
fn rows_with_an_empty_patch_are_scanned_again() {
    // test_dtp70.c, improvements item 8: the readings over column 5 are lost in every row
    // scan at HS 550 or more; each row is scanned again at HS 488, which sees them.
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::every(Mnemonic::Ms),
        Injection::DropReadings { from_mm: -19.0, to_mm: -11.0, min_head_speed: Some(550) },
    );
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let before = sent_count(&sim);
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    let info = reading.info();
    assert_eq!(info.rows_rescanned(), 6);
    assert_eq!(info.rescan_head_speed(), Some(HeadSpeed::new(488).unwrap()));
    assert_eq!(info.head_speed, Some(HeadSpeed::new(599).unwrap()));
    assert_eq!(count(&sent_since(&sim, before), "MS "), 12);
    for (row, row_info) in info.row_info.iter().enumerate() {
        assert!(reading.get(row, 5).unwrap().readings.used >= 3, "row {row}");
        assert!(row_info.rescan.unwrap().patches_taken >= 1);
    }
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn readings_the_instrument_skipped() {
    // test_dtp70.c, improvements: a 14 mm hole in row 3's scan empties column 9.
    let hole = || Injection::DropReadings { from_mm: 9.0, to_mm: 23.0, min_head_speed: None };

    // With rescans off: the error that says the instrument skipped readings.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::nth(Mnemonic::Ms, 4), hole());
    let options = Options { rescan_rows: false, ..Options::default() };
    let mut dtp70 = start(&sim, options);
    let chart = letter(&dtp70);
    let error = read_and_release(&mut dtp70, &chart).unwrap_err();
    assert_eq!(error, Error::Measurement(MeasurementError::ReadingsSkipped));
    assert!(error.is_retryable_by_reinserting());
    let info = dtp70.last_read_info().unwrap();
    assert_eq!(info.rows_with_gaps(), 1);
    assert!((7..=11).contains(&info.row_info[3].readings_missing), "{:?}", info.row_info[3]);
    assert_error_clean_up(&sim.recording().command_texts());
    assert_cleaned_up(&sim);

    // With rescans (the default) the row is scanned again and the read succeeds.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::nth(Mnemonic::Ms, 4), hole());
    let mut dtp70 = start(&sim, Options::default());
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    let info = reading.info();
    let rescan = info.row_info[3].rescan.unwrap();
    assert!(info.row_info[3].readings_missing >= 7);
    assert_eq!((rescan.readings_missing, info.rescans_with_gaps()), (0, 0));
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    dtp70.close().unwrap();
    assert_clean(&sim);

    // A 3.4 mm hole between two windows: found, recorded, the read goes on.
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::nth(Mnemonic::Ms, 4),
        Injection::DropReadings { from_mm: 9.0, to_mm: 12.4, min_head_speed: None },
    );
    let mut dtp70 = start(&sim, Options::default());
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    let info = reading.info();
    assert_eq!((info.rows_with_gaps(), info.rows_rescanned()), (1, 0));
    assert!(info.row_info[3].readings_missing >= 1);
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    dtp70.close().unwrap();

    // The rescan skips the same readings: counted on its own, and the read fails.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::every(Mnemonic::Ms), hole());
    let mut dtp70 = start(&sim, Options::default());
    let error = read_and_release(&mut dtp70, &chart).unwrap_err();
    assert_eq!(error, Error::Measurement(MeasurementError::ReadingsSkipped));
    let info = dtp70.last_read_info().unwrap();
    assert_eq!((info.rows_with_gaps(), info.rescans_with_gaps()), (1, 1));
    let row = info.row_info[0];
    assert!(row.readings_missing >= 7 && row.rescan.unwrap().readings_missing >= 7);
    assert_cleaned_up(&sim);
}

#[test]
fn min_reads_makes_a_short_patch_an_error() {
    // test_dtp70.c, improvements item 7: MinReads 3 and a patch left 1 or 2 readings.
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::every(Mnemonic::Ms),
        Injection::DropReadings { from_mm: -19.0, to_mm: -15.0, min_head_speed: None },
    );
    let mut options = Options::default();
    options.tolerances.set(Tolerance::MinReads, 3.0).unwrap();
    assert!(options.tolerances.set(Tolerance::MinReads, 3.5).is_err());
    let mut dtp70 = start(&sim, options);
    let chart = letter(&dtp70);
    let error = read_and_release(&mut dtp70, &chart).unwrap_err();
    assert_eq!(error, Error::Measurement(MeasurementError::TooFewReadings));
    assert_error_clean_up(&sim.recording().command_texts());
    assert_cleaned_up(&sim);
}

// ---------------------------------------------------------------------------------------
// Aborts and the button

#[test]
fn a_button_press_aborts_the_read() {
    // test_dtp70.c, test_vendor_paths: a press after row 1 aborts at the next check: two
    // rows scanned, 4 + 1 alignment scans, no red LED, lamp off and eject at once.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut operator = TestOperator::default();
    let mut sheet = dtp70.hold_sheet(&mut operator).unwrap();
    let before = sent_count(&sim);
    sim.inject(Trigger::nth(Mnemonic::Ms, 2), Injection::ButtonPress(EventPlacement::AfterReply));
    let error = sheet.read(&chart, &mut operator).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::ButtonPress));
    assert!(error.is_user_abort());
    let page = sent_since(&sim, before);
    assert_eq!((count(&page, "MS "), count(&page, "AS ")), (2, 5));
    assert_eq!(count(&page, "IS"), 0);
    assert_eq!(page[page.len() - 2..], ["LP 0", "EP"]);
    sheet.release().unwrap();
    assert_cleaned_up(&sim);

    // A press during the page alignment (after its second AS): no row is scanned.
    let mut sheet = dtp70.hold_sheet(&mut operator).unwrap();
    let before = sent_count(&sim);
    sim.inject(Trigger::nth(Mnemonic::As, 2), Injection::ButtonPress(EventPlacement::AfterReply));
    let error = sheet.read(&chart, &mut operator).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::ButtonPress));
    let page = sent_since(&sim, before);
    assert_eq!((count(&page, "AS "), count(&page, "MS "), count(&page, "IS")), (2, 0, 0));
    drop(sheet);
    assert_cleaned_up(&sim);
}

#[test]
fn the_operator_aborts_the_read() {
    // test_core.c: the operator aborts at its first question (after AF): a user abort, no
    // red LED, the sheet ejected.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut operator = TestOperator { abort_at: Some(1), ..TestOperator::default() };
    let mut sheet = dtp70.hold_sheet(&mut operator).unwrap();
    let before = sent_count(&sim);
    let error = sheet.read(&chart, &mut operator).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::Operator));
    let page = sent_since(&sim, before);
    // HS 1000 is in force from the initialisation; the lamp is off, so no LP 0.
    assert_eq!(page, ["ML 1", "XY", "AF", "EP"]);
    drop(sheet);
    // Asked between the steps of a read that goes on.
    let mut operator = TestOperator::default();
    read_and_release(&mut dtp70, &chart).unwrap();
    let mut sheet = dtp70.hold_sheet(&mut operator).unwrap();
    sheet.read(&chart, &mut operator).unwrap();
    sheet.release().unwrap();
    assert!(operator.measuring_calls > 10, "{operator:?}");
    dtp70.close().unwrap();
    assert_clean(&sim);
}

/// A hold as the unit makes it: pending, answered 0x14 after the silence, and 0x14 for
/// the next 3 commands.
fn hold() -> Injection {
    Injection::ButtonHold { timing: HoldTiming::WhilePending, period: UserAbortPeriod::Commands(3) }
}

/// After a hold from command `from` on: only `IS 1` polls, no red LED, no `LP` or `EP`.
fn assert_hold_clean_up(commands: &[String]) {
    assert!(commands.iter().all(|command| command == "IS 1"), "{commands:?}");
}

#[test]
fn a_button_hold_cancels() {
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);

    // While waiting for the trigger (test_dtp70.c, A2-05): XY polls, the 0x14 period
    // waited out with IS 1, nothing mechanical sent; the next trigger starts at once.
    dtp70.options_mut().trigger = TriggerMode::OperatorOrButton;
    let mut operator = TestOperator::default();
    let before = sent_count(&sim);
    sim.inject(Trigger::nth(Mnemonic::Xy, 2), hold());
    let error = dtp70.hold_sheet(&mut operator).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::ButtonHold));
    let waited = sent_since(&sim, before);
    assert!(waited.iter().all(|command| command == "XY" || command == "IS 1"), "{waited:?}");
    // The LED ready, two XY (the second pending through the hold, answered 0x14), then
    // IS 1 polls: three answered 0x14, the fourth OK.
    assert_eq!(waited, ["IS 1", "XY", "XY", "IS 1", "IS 1", "IS 1", "IS 1"]);
    let mut operator = TestOperator { trigger_after: Some(0), ..TestOperator::default() };
    let sheet = dtp70.hold_sheet(&mut operator).unwrap();
    assert_eq!(operator.triggered_calls, 1);
    sheet.release().unwrap();
    dtp70.options_mut().trigger = TriggerMode::Program;

    // During the grip: reported as the hold, nothing ejected by the driver.
    let before = sent_count(&sim);
    sim.inject(Trigger::next(Mnemonic::Gp), hold());
    let error = dtp70.hold_sheet(&mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::ButtonHold));
    let sent = sent_since(&sim, before);
    let grip = find(&sent, "GP").unwrap();
    assert_hold_clean_up(&sent[grip + 1..]);
    assert_cleaned_up(&sim);

    // During the page alignment (after its second AS): the XY after the scan is answered
    // 0x14; the read reports the hold, and the LED is not set red.
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let before = sent_count(&sim);
    sim.inject(Trigger::nth(Mnemonic::As, 2), hold());
    let error = sheet.read(&chart, &mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::ButtonHold));
    let page = sent_since(&sim, before);
    let scan = page.iter().rposition(|command| command.starts_with("AS ")).unwrap();
    assert_eq!(page[scan + 1], "XY");
    assert_hold_clean_up(&page[scan + 2..]);
    assert_ne!(sim.state().led, LedState::Error);
    drop(sheet);
    assert_cleaned_up(&sim);

    // During a row (the second): the stream ends, the next check sees the hold.
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let before = sent_count(&sim);
    sim.inject(Trigger::nth(Mnemonic::Ms, 2), hold());
    let error = sheet.read(&chart, &mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::ButtonHold));
    let page = sent_since(&sim, before);
    // test_dtp70.c, (g): the command after the MS (here the mid-page update's MR) is
    // answered 0x14 after the hold's silence, then IS 1 polls: 0x14, 0x14, OK.
    let row = page.iter().rposition(|command| command.starts_with("MS ")).unwrap();
    assert_eq!(page[row + 1], "MR");
    assert_hold_clean_up(&page[row + 2..]);
    assert_eq!(count(&page[row + 2..], "IS 1"), 3);
    assert!(sheet.release().is_ok());
    assert_eq!(sim.state().led, LedState::Ready);
    assert_cleaned_up(&sim);

    // During a row with the LED off: the polls are XY.
    dtp70.options_mut().use_led = false;
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let before = sent_count(&sim);
    sim.inject(Trigger::nth(Mnemonic::Ms, 2), hold());
    let error = sheet.read(&chart, &mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::ButtonHold));
    let page = sent_since(&sim, before);
    let row = page.iter().rposition(|command| command.starts_with("MS ")).unwrap();
    assert!(page[row + 2..].iter().all(|command| command == "XY"), "{page:?}");
    assert_eq!(count(&page, "IS"), 0);
    drop(sheet);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn a_button_never_released() {
    // test_dtp70.c: 0x14 for good after a hold in a row: 20 s of polls, then the
    // clean-up anyway.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let before = sent_count(&sim);
    sim.inject(
        Trigger::nth(Mnemonic::Ms, 2),
        Injection::ButtonHold {
            timing: HoldTiming::WhilePending,
            period: UserAbortPeriod::Lasting(Duration::from_secs(3600)),
        },
    );
    let error = sheet.read(&chart, &mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::ButtonStuck));
    let polls = count(&sent_since(&sim, before), "IS 1");
    assert!((30..=42).contains(&polls), "{polls}");
    drop(sheet);
    let state = sim.state();
    assert_eq!((state.rollers, state.lamp_on), (Rollers::Open, false));
    assert_clean(&sim);
}

#[test]
fn the_lamp_goes_off_in_the_read() {
    // test_dtp70.c: event 5 after row 2: a full calibration before row 3 (between the
    // third and the fourth MS), and the patches are right.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let before = sent_count(&sim);
    sim.inject(Trigger::nth(Mnemonic::Ms, 3), Injection::LampOff(EventPlacement::AfterReply));
    let reading = sheet.read(&chart, &mut NoOperator).unwrap();
    sheet.release().unwrap();
    assert_eq!(reading.info().calibration.full_calibrations, 2);
    assert!(reading.info().calibration.lamp_off_events >= 1);
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    let page = sent_since(&sim, before);
    let rows: Vec<usize> = page
        .iter()
        .enumerate()
        .filter(|(_, command)| command.starts_with("MS "))
        .map(|(index, _)| index)
        .collect();
    let dark = rows[2] + find(&page[rows[2]..], "LM 0").unwrap();
    assert!(dark < rows[3], "{page:?}");
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn a_hot_lamp() {
    // test_core.c, review fixes, and session: a lamp above 48 C at the page start refuses
    // the page before anything moves.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let before = sent_count(&sim);
    sim.queue_lamp_temperatures(&[769]);
    let error = dtp70.hold_sheet(&mut NoOperator).unwrap_err();
    assert!(matches!(error, Error::Sheet(SheetError::LampTooHot { .. })), "{error:?}");
    assert_eq!(sent_since(&sim, before), ["IS 1", "MT"]);

    // test_dtp70.c: a stream header above 50 C: the cool-down (ML 0, XY, MH 50 0, MT
    // until 48 C), then the read goes on.
    let chart = letter(&dtp70);
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let before = sent_count(&sim);
    sim.inject(Trigger::next(Matcher::MeasurementStream), Injection::HeaderTemperature(808));
    sim.queue_lamp_temperatures(&[784, 752]);
    let reading = sheet.read(&chart, &mut NoOperator).unwrap();
    sheet.release().unwrap();
    assert_eq!(reading.info().calibration.cooldown_waits, 1);
    let page = sent_since(&sim, before);
    let park = find(&page, "MH 50 0").unwrap();
    assert_eq!(page[park - 2..park + 3], ["ML 0", "XY", "MH 50 0", "MT", "MT"]);
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

// ---------------------------------------------------------------------------------------
// Ejects, refusals, the dead session

#[test]
fn eject_failures() {
    // test_core.c, review fixes: an EP answered with an error is sent again; after three
    // failures the sheet may still be gripped and the next hold, or a read, ejects first.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let failed_ep = || Injection::Status { status: 0x01, performed: false };

    let sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let before = sent_count(&sim);
    sim.inject(Trigger::next(Mnemonic::Ep), failed_ep());
    sheet.release().unwrap();
    assert_eq!(count(&sent_since(&sim, before), "EP"), 2);
    assert_eq!(sim.state().rollers, Rollers::Open);

    let sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let before = sent_count(&sim);
    sim.inject(Trigger::next(Mnemonic::Ep).times(3), failed_ep());
    assert_eq!(sheet.release().unwrap_err(), Error::Sheet(SheetError::EjectFailed));
    assert_eq!(count(&sent_since(&sim, before), "EP"), 3);
    assert_ne!(sim.state().rollers, Rollers::Open);
    let before = sent_count(&sim);
    let sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let sent = sent_since(&sim, before);
    assert!(find(&sent, "EP").unwrap() < find(&sent, "GP").unwrap(), "{sent:?}");
    sheet.release().unwrap();

    // The read does the same when the eject failed and no hold came first.
    let sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    sim.inject(Trigger::next(Mnemonic::Ep).times(3), failed_ep());
    assert!(sheet.release().is_err());
    // A hold after the failed eject ejects first, and the read goes on.
    let before = sent_count(&sim);
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let reading = sheet.read(&chart, &mut NoOperator).unwrap();
    sheet.release().unwrap();
    let sent = sent_since(&sim, before);
    assert!(find(&sent, "EP").unwrap() < find(&sent, "GP").unwrap(), "{sent:?}");
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);

    // Three failed EPs at the close: the close says so.
    let sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    std::mem::forget(sheet);
    sim.inject(Trigger::next(Mnemonic::Ep).times(3), failed_ep());
    assert_eq!(dtp70.close().unwrap_err(), Error::Sheet(SheetError::EjectFailed));
    assert_clean(&sim);
}

#[test]
fn the_optics_cleaning_position_and_back() {
    // The operator's head moves: ML 04 and ML 00, nothing else; a hold between them is
    // refused with nothing sent; after the park a read goes on as usual. The simulated
    // instrument only: ML 04 has never been sent to the unit.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let before = sent_count(&sim);
    dtp70.move_head_to_cleaning_position().unwrap();
    assert_eq!(sim.state().location, Some(Location::OpticsCleaning));
    assert!(!sim.state().lamp_on);
    assert_eq!(sent_since(&sim, before), ["ML 4"]);
    assert_eq!(dtp70.instrument().mechanism().cleaning_position(), CleaningPosition::MayBeThere);

    let before = sent_count(&sim);
    let error = dtp70.hold_sheet(&mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Refused(Refusal::HeadAtCleaningPosition { command: Mnemonic::Gp }));
    assert!(!error.is_retryable_by_reinserting());
    assert!(dtp70.read_sheet(&chart, &mut NoOperator).is_err());
    assert_eq!(sent_count(&sim), before);

    dtp70.park_head().unwrap();
    assert_eq!(sent_since(&sim, before), ["ML 0"]);
    assert_eq!(sim.state().location, Some(Location::Park));
    assert_eq!(dtp70.instrument().mechanism().cleaning_position(), CleaningPosition::NotSent);
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn the_cleaning_position_is_refused_with_a_sheet_held() {
    // Three failed EPs leave a sheet that may be gripped: neither head move is sent.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let failed_ep = || Injection::Status { status: 0x01, performed: false };
    let sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    sim.inject(Trigger::next(Mnemonic::Ep).times(3), failed_ep());
    assert!(sheet.release().is_err());
    let before = sent_count(&sim);
    assert_eq!(
        dtp70.move_head_to_cleaning_position().unwrap_err(),
        Error::Refused(Refusal::MoveWhileBusy {
            location: Location::OpticsCleaning,
            reason: Busy::SheetHeld
        })
    );
    assert_eq!(
        dtp70.park_head().unwrap_err(),
        Error::Refused(Refusal::MoveWhileBusy {
            location: Location::Park,
            reason: Busy::SheetHeld
        })
    );
    assert_eq!(sent_count(&sim), before);
    assert_ne!(sim.state().location, Some(Location::OpticsCleaning));
    // The close ejects; the session is then idle and the move is allowed.
    dtp70.close().unwrap();
    let mut dtp70 = start(&sim, Options::default());
    dtp70.move_head_to_cleaning_position().unwrap();
    dtp70.park_head().unwrap();
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn a_read_after_a_failed_read_grips_again() {
    // A failed read ejects the sheet; a read on the same guard grips it again without a
    // trigger wait (as read_xy without a held sheet), and reads.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    dtp70.options_mut().trigger = TriggerMode::OperatorOrButton;
    let mut operator = TestOperator { trigger_after: Some(0), ..TestOperator::default() };
    let mut sheet = dtp70.hold_sheet(&mut operator).unwrap();
    sim.inject(
        Trigger::nth(Matcher::AlignmentAlongFeed, 1).times(16),
        Injection::FlatAlignmentScan(9000),
    );
    let error = sheet.read(&chart, &mut operator).unwrap_err();
    assert_eq!(error, Error::Alignment(AlignmentError::NoEdge));
    assert_eq!(sim.state().led, LedState::Error);
    assert_error_clean_up(&sim.recording().command_texts());
    let before = sent_count(&sim);
    let reading = sheet.read(&chart, &mut operator).unwrap();
    let sent = sent_since(&sim, before);
    assert_eq!(sent[..3], ["IS 1", "MT", "GP"]);
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    sheet.release().unwrap();
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn a_sheet_read_already_is_refused() {
    // test_dtp70.c, A4-09: a second read of the sheet just read sends nothing.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    sheet.read(&chart, &mut NoOperator).unwrap();
    let before = sent_count(&sim);
    assert_eq!(
        sheet.read(&chart, &mut NoOperator).unwrap_err(),
        Error::Sheet(SheetError::AlreadyRead)
    );
    assert_eq!(sent_count(&sim), before);
    // The sheet stays held, with its read's diagnostics, until the release.
    assert!(sheet.device().last_read_info().unwrap().chart_found.is_some());
    sheet.release().unwrap();
    assert_eq!(sent_since(&sim, before), ["LP 0", "EP"]);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn a_sheet_dropped_without_its_release_is_ejected() {
    // The guard's drop: lamp off and eject, best-effort; the LED is left as it is.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    sheet.read(&chart, &mut NoOperator).unwrap();
    let before = sent_count(&sim);
    drop(sheet);
    assert_eq!(sent_since(&sim, before), ["LP 0", "EP"]);
    assert_cleaned_up(&sim);
    // A sheet held and dropped unread: the lamp is off, so EP alone.
    let sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let before = sent_count(&sim);
    drop(sheet);
    assert_eq!(sent_since(&sim, before), ["EP"]);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn a_chart_refused_with_a_sheet_held_ejects_it() {
    // test_core.c, chart refusals: a chart the instrument cannot read, with a sheet held:
    // the LED red, the sheet ejected; the previous read's diagnostics are kept.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let letter_chart = letter(&dtp70);
    read_and_release(&mut dtp70, &letter_chart).unwrap();
    let previous = dtp70.last_read_info().cloned();
    // Bars from -112 to 108 mm: on the sheet, but beyond X 940 at the nominal position.
    let wide = grid(20, 6, 120, 10.0, -102.0, 160.0);
    let options = Options::default();
    let unchecked = Chart::check(&wide, &options.tolerances).unwrap();
    assert!(matches!(dtp70.check_chart(&wide), Err(ChartError::OutsideHeadTravel { .. })));
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let before = sent_count(&sim);
    let error = sheet.read(&unchecked, &mut NoOperator).unwrap_err();
    assert!(matches!(error, Error::Chart(ChartError::OutsideHeadTravel { .. })), "{error:?}");
    assert_eq!(sent_since(&sim, before), ["IS 2", "EP"]);
    assert_eq!(sheet.device().last_read_info().cloned(), previous);
    sheet.release().unwrap();
    assert_eq!(sim.state().led, LedState::Ready);
    // The tolerances in force when it is read count: a window of no width.
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let before = sent_count(&sim);
    sheet.read(&letter_chart, &mut NoOperator).unwrap();
    sheet.release().unwrap();
    dtp70.options_mut().tolerances.set(Tolerance::HeadSlowdown, 5.0).unwrap();
    dtp70.options_mut().tolerances.set(Tolerance::PatchExclusion, 2.0).unwrap();
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let error = sheet.read(&letter_chart, &mut NoOperator).unwrap_err();
    assert!(matches!(error, Error::Chart(ChartError::NoPatchWindow { .. })), "{error:?}");
    drop(sheet);
    assert!(sent_count(&sim) > before);
    assert!(matches!(dtp70.check_chart(&letter_grid()), Err(ChartError::NoPatchWindow { .. })));
    // The unit grid: no geometry; nothing sent.
    let unit = grid(14, 6, 84, 1.0, -0.5, -0.5);
    assert_eq!(dtp70.check_chart(&unit), Err(ChartError::NoGeometry));
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn missing_constants_refuse_the_sheet() {
    // test_dtp70.c: SF outside 0.5 to 2 times nominal is not loaded, and the hold is
    // refused with nothing sent; test_core.c: LW all 0 likewise.
    let sim = SimulatedInstrument::new();
    sim.update_constants(|constants| constants.scale_raw = [0, 3459]);
    let mut dtp70 = start(&sim, Options::default());
    assert!(dtp70.constants().scale.is_err());
    let before = sent_count(&sim);
    let error = dtp70.hold_sheet(&mut NoOperator).unwrap_err();
    assert!(matches!(error, Error::Calibration(CalibrationError::ImplausibleScale(_))));
    assert_eq!(sent_count(&sim), before);
    // Without SF the chart is checked without check 10.
    assert!(dtp70.check_chart(&letter_grid()).is_ok());
    dtp70.close().unwrap();

    let sim = SimulatedInstrument::new();
    sim.update_constants(|constants| constants.plaque_reflectance = [0; 16]);
    let mut dtp70 = start(&sim, Options::default());
    let before = sent_count(&sim);
    assert!(matches!(
        dtp70.hold_sheet(&mut NoOperator).unwrap_err(),
        Error::Calibration(CalibrationError::ImplausiblePlaqueReflectance { .. })
    ));
    assert_eq!(sent_count(&sim), before);
    dtp70.close().unwrap();

    // SF not read at all.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::next(Mnemonic::Sf), Injection::Status { status: 0x01, performed: false });
    let mut dtp70 = start(&sim, Options::default());
    assert_eq!(
        dtp70.hold_sheet(&mut NoOperator).unwrap_err(),
        Error::Calibration(CalibrationError::ConstantNotRead { constant: Constant::ScaleFactors })
    );
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn a_dead_session_sends_nothing_more() {
    // test_core.c and test_dtp70.c: a reply lost in the read kills the session: nothing
    // more is sent, not even the clean-up; the hold, the read, the release and the close
    // are refused.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    sim.inject(Trigger::nth(Mnemonic::Xy, 5), Injection::DropReply);
    let error = sheet.read(&chart, &mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Transport(TransportError::Timeout));
    assert!(error.is_session_dead());
    let before = sent_count(&sim);
    assert!(matches!(sheet.read(&chart, &mut NoOperator), Err(Error::SessionDead(_))));
    assert!(matches!(sheet.release(), Err(Error::SessionDead(_))));
    assert!(dtp70.is_session_dead());
    assert!(matches!(dtp70.hold_sheet(&mut NoOperator), Err(Error::SessionDead(_))));
    assert!(matches!(dtp70.read_sheet(&chart, &mut NoOperator), Err(Error::SessionDead(_))));
    assert!(matches!(dtp70.close(), Err(Error::SessionDead(_))));
    assert_eq!(sent_count(&sim), before);
    assert_clean(&sim);

    // A new session after the power cycle: EP at the initialisation, then GP.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::next(Mnemonic::Mn), Injection::DropReply);
    assert_eq!(
        Dtp70::start(sim.clone(), sim.clone(), Options::default()).unwrap_err(),
        Error::Transport(TransportError::Timeout)
    );
    assert_eq!(sent_count(&sim), 1);
}

#[test]
fn a_failed_start_closes_the_session() {
    // test_core.c: MN answering another model is that answer, not a dead session, and
    // nothing else is sent.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::next(Mnemonic::Mn), Injection::Payload(b"DTP41\0".to_vec()));
    let error = Dtp70::start(sim.clone(), sim.clone(), Options::default()).unwrap_err();
    assert_eq!(error, Error::UnknownModel { reply: "DTP41".to_owned() });
    assert_eq!(sim.recording().command_texts(), ["MN"]);

    // A setting refused at the initialisation: the session is closed (the sheet the
    // initialisation's EP ejected is out, so nothing more).
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::next(Mnemonic::Lm), Injection::Status { status: 0x04, performed: false });
    let error = Dtp70::start(sim.clone(), sim.clone(), Options::default()).unwrap_err();
    assert!(matches!(error, Error::Instrument { command: Mnemonic::Lm, .. }), "{error:?}");
    let sent = sim.recording().command_texts();
    assert_eq!(sent[sent.len() - 3..], ["EP", "HS 1000", "LM 1"]);
    assert_clean(&sim);
}

// ---------------------------------------------------------------------------------------
// Options

#[test]
fn no_eject_at_the_initialisation() {
    // test_core.c, test_no_eject_at_init: the initialisation's commands without EP, no
    // EP at a close without a page, a page gripped with GP alone and ejected by the
    // release.
    let sim = SimulatedInstrument::new();
    let dtp70 = start(&sim, Options::default());
    let default_init = sim.recording().command_texts();
    dtp70.close().unwrap();

    let sim = SimulatedInstrument::new();
    let options = Options { eject_at_init: false, ..Options::default() };
    let dtp70 = start(&sim, options);
    let init = sim.recording().command_texts();
    let without_ep: Vec<String> =
        default_init.into_iter().filter(|command| command != "EP").collect();
    assert_eq!(init, without_ep);
    let before = sent_count(&sim);
    dtp70.close().unwrap();
    assert_eq!(sent_count(&sim), before);

    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, options);
    let chart = letter(&dtp70);
    let before = sent_count(&sim);
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    let page = sent_since(&sim, before);
    assert_eq!(page[..3], ["IS 1", "MT", "GP"]);
    assert_eq!(count(&page, "EP"), 1);
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    let before = sent_count(&sim);
    dtp70.close().unwrap();
    assert_eq!(count(&sent_since(&sim, before), "EP"), 0);
    assert_clean(&sim);
}

#[test]
fn no_led() {
    // test_dtp70.c, (b): with the LED off no IS is sent, and the page is otherwise the
    // default one, to the bit.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    dtp70.close().unwrap();
    let default: Vec<String> = sim
        .recording()
        .command_texts()
        .into_iter()
        .filter(|command| !command.starts_with("IS"))
        .collect();

    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options { use_led: false, ..Options::default() });
    let without = read_and_release(&mut dtp70, &chart).unwrap();
    dtp70.close().unwrap();
    assert_eq!(sim.recording().command_texts(), default);
    assert!(reading.patches().zip(without.patches()).all(|(a, b)| a.spectrum == b.spectrum));
    assert_clean(&sim);
}

#[test]
fn the_trigger_modes() {
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());

    // The program: no wait (the reference sequence).
    let before = sent_count(&sim);
    dtp70.hold_sheet(&mut NoOperator).unwrap().release().unwrap();
    assert_eq!(sent_since(&sim, before)[..3], ["IS 1", "MT", "GP"]);

    // The operator alone: asked every 250 ms, nothing sent while waiting.
    dtp70.options_mut().trigger = TriggerMode::Operator;
    let mut operator = TestOperator { trigger_after: Some(2), ..TestOperator::default() };
    let before = sent_count(&sim);
    let waited_from = sim.now();
    let sheet = dtp70.hold_sheet(&mut operator).unwrap();
    assert_eq!(sent_since(&sim, before), ["MT", "GP"]);
    assert_eq!((operator.armed_calls, operator.triggered_calls), (3, 1));
    assert!(sim.now().saturating_sub(waited_from) >= Duration::from_millis(500));
    sheet.release().unwrap();
    // An operator that cannot trigger is refused with nothing sent.
    let before = sent_count(&sim);
    assert_eq!(
        dtp70.hold_sheet(&mut NoOperator).unwrap_err(),
        Error::Option(OptionError::OperatorCannotTrigger)
    );
    assert_eq!(sent_count(&sim), before);
    // The operator gives up the wait: no MT, no GP.
    let mut giving_up = TestOperator { abort_wait: true, ..TestOperator::default() };
    assert_eq!(
        dtp70.hold_sheet(&mut giving_up).unwrap_err(),
        Error::Aborted(AbortSource::Operator)
    );
    assert_eq!(sent_count(&sim), before);

    // The operator or the button (test_dtp70.c, (c)): XY every 250 ms until a press,
    // which then does not abort the page.
    dtp70.options_mut().trigger = TriggerMode::OperatorOrButton;
    let mut operator = TestOperator::default();
    let chart = letter(&dtp70);
    sim.inject(Trigger::nth(Mnemonic::Xy, 4), Injection::ButtonPress(EventPlacement::BeforeReply));
    let before = sent_count(&sim);
    let lines_before = sim.recording().sequence_lines().len();
    let mut sheet = dtp70.hold_sheet(&mut operator).unwrap();
    assert_eq!(sent_since(&sim, before), ["XY", "XY", "XY", "XY", "MT", "GP"]);
    let waits = sim.recording().sequence_lines()[lines_before..]
        .iter()
        .filter(|line| line.trim() == "(wait 250 ms)")
        .count();
    assert_eq!(waits, 3);
    let reading = sheet.read(&chart, &mut operator).unwrap();
    sheet.release().unwrap();
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    // Or the operator's trigger, in the same mode.
    let mut operator = TestOperator { trigger_after: Some(2), ..TestOperator::default() };
    let before = sent_count(&sim);
    dtp70.hold_sheet(&mut operator).unwrap().release().unwrap();
    let sent = sent_since(&sim, before);
    assert_eq!(count(&sent, "XY"), 3);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn the_detection_required() {
    // test_dtp70.c, test_vendor_paths: the UV filter or the backer detected is not the
    // one required: the read fails after the full calibration, before any row.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    dtp70.options_mut().required =
        RequiredDetection { uv_index: Some(UvIndex::Zero), backer: None };
    let before = sent_count(&sim);
    let error = read_and_release(&mut dtp70, &chart).unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::UvFilterMismatch));
    let page = sent_since(&sim, before);
    assert_eq!(count(&page, "MS "), 0);
    assert_error_clean_up(&page);
    assert_cleaned_up(&sim);

    dtp70.options_mut().required = RequiredDetection { uv_index: Some(UvIndex::One), backer: None };
    read_and_release(&mut dtp70, &chart).unwrap();

    dtp70.options_mut().required =
        RequiredDetection { uv_index: None, backer: Some(Backer::White) };
    let error = read_and_release(&mut dtp70, &chart).unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::BackerMismatch));
    assert_cleaned_up(&sim);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn a_slipped_sheet_and_no_edge_light_the_error_led() {
    // test_dtp70.c: the paper slips 4 mm after row 1 (limit 3.3 mm): two rows scanned,
    // then IS 2, LP 0, EP; (f): no top edge, the same clean-up, and the release turns
    // the LED back to ready.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let before = sent_count(&sim);
    sim.inject(Trigger::nth(Mnemonic::Ms, 2), Injection::PaperSlip { mm: 4.0 });
    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    let error = sheet.read(&chart, &mut NoOperator).unwrap_err();
    assert!(
        matches!(error, Error::Alignment(AlignmentError::RowOffsetExceeded { .. })),
        "{error:?}"
    );
    let page = sent_since(&sim, before);
    assert_eq!(count(&page, "MS "), 2);
    assert_error_clean_up(&page);
    // The diagnostics of the failed read: the alignment found, and the row 2 offset
    // beyond its limit as in the C's read info.
    let Error::Alignment(AlignmentError::RowOffsetExceeded { offset, .. }) = error else {
        unreachable!()
    };
    let info = sheet.device().last_read_info().unwrap();
    assert_eq!(info.top_edge_scans, [1, 1]);
    assert_eq!(info.forward_offset_runout, Some(dtp70::XTicks::new(61)));
    assert_eq!(info.row_info.len(), 3);
    assert_eq!(info.row_info[2].offset_y, Some(offset));
    assert!(info.row_info[1].offset_y.is_some());
    let before = sent_count(&sim);
    sheet.release().unwrap();
    assert_eq!(sent_since(&sim, before), ["IS 1"]);
    assert_cleaned_up(&sim);

    let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
    sim.inject(Trigger::every(Matcher::AlignmentAlongFeed), Injection::FlatAlignmentScan(9000));
    let before = sent_count(&sim);
    let error = sheet.read(&chart, &mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Alignment(AlignmentError::NoEdge));
    let page = sent_since(&sim, before);
    assert_eq!(count(&page, "AS 540 189 2 0"), 8);
    assert_eq!(count(&page, "AS 540 378 2 0"), 8);
    assert_error_clean_up(&page);
    // test_dtp70.c: the read info counts the 16 scans of the left mark after "no edge".
    let info = sheet.device().last_read_info().unwrap();
    assert_eq!((info.top_edge_scans, info.chart_found), ([16, 0], None));
    assert_eq!(info.forward_offset_runout, None);
    drop(sheet);
    sim.clear_injections();
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn the_calibration_checks_in_a_read() {
    // test_dtp70.c, test_vendor_paths: the health check fails (SS so high that the 560 nm
    // white is below 65 % of it), warns (below 70 %, and the lamp life), the dark
    // reference reads 3 %, the other UV filter outcome, a white backer.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);

    sim.update_constants(|constants| constants.white_baseline = 25_000);
    let error = read_and_release(&mut dtp70, &chart).unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::LampDim));
    assert_error_clean_up(&sim.recording().command_texts());
    assert_cleaned_up(&sim);

    sim.update_constants(|constants| {
        constants.white_baseline = 20_000;
        constants.lamp_usage_seconds = 360 * 3600 + 1;
    });
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    let calibration = &reading.info().calibration;
    assert_eq!(calibration.last_warning, Some(HealthWarning::LampDim));
    assert_eq!(calibration.warnings, 3);
    sim.update_constants(|constants| constants.white_baseline = 15_961);
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    assert_eq!(reading.info().calibration.last_warning, Some(HealthWarning::LampLife));
    sim.update_constants(|constants| constants.lamp_usage_seconds = 4562);

    sim.update_optics(|optics| optics.dark_reference = 0.03);
    let error = read_and_release(&mut dtp70, &chart).unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::DarkReferenceHigh));
    assert_cleaned_up(&sim);
    sim.update_optics(|optics| optics.dark_reference = Optics::default().dark_reference);

    sim.update_constants(|constants| constants.uv_ratio[0] = 1_300_000);
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    assert_eq!(reading.info().calibration.uv_filter.unwrap().detection.index, UvIndex::Zero);
    sim.update_constants(|constants| constants.uv_ratio[0] = 3_616_000);

    sim.update_optics(|optics| optics.backer = 0.8);
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    assert_eq!(reading.info().calibration.backer.unwrap().backer, Backer::White);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn an_led_that_fails_is_not_used_again() {
    // test_dtp70.c, (h): IS answered with an error: the read goes on and no IS is sent
    // again in the session.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::next(Mnemonic::Is), Injection::Status { status: 0x01, performed: false });
    let mut dtp70 = start(&sim, Options::default());
    let chart = letter(&dtp70);
    let reading = read_and_release(&mut dtp70, &chart).unwrap();
    assert!(patch_error(&reading, 0) < PATCH_TOLERANCE);
    dtp70.close().unwrap();
    assert_eq!(sim.recording().count(Mnemonic::Is), 1);
    assert_clean(&sim);
}

/// A failed read (no edge found) on a held sheet, with the clean-up's `EP` failing
/// `failed_eps` times. Returns the session.
fn a_failed_read(sim: &SimulatedInstrument, failed_eps: u32) -> SimDtp70 {
    let dtp70 = start(sim, Options::default());
    sim.inject(
        Trigger::nth(Matcher::AlignmentAlongFeed, 1).times(16),
        Injection::FlatAlignmentScan(9000),
    );
    if failed_eps > 0 {
        sim.inject(
            Trigger::next(Mnemonic::Ep).times(failed_eps),
            Injection::Status { status: 0x01, performed: false },
        );
    }
    dtp70
}

#[test]
fn after_a_failed_read_the_drop_sends_nothing_and_the_release_finishes() {
    // test_core.c: the error exit of a read sends one clean-up (the LED red, LP 00, EP and
    // its retries); the application's clear then sends what is left (dtp70_core_clear_sheet:
    // EP again only if every EP failed, then the LED ready), and its next hold ejects again
    // before it grips if every EP failed. Dropping the guard is no clear: it sends nothing.
    for (failed_eps, release) in [(0, false), (0, true), (3, false), (3, true)] {
        let sim = SimulatedInstrument::new();
        let mut dtp70 = a_failed_read(&sim, failed_eps);
        let chart = letter(&dtp70);
        let mut sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
        let before = sent_count(&sim);
        let error = sheet.read(&chart, &mut NoOperator).unwrap_err();
        assert_eq!(error, Error::Alignment(AlignmentError::NoEdge));
        let read = sent_since(&sim, before);
        let led = read.iter().rposition(|command| command == "IS 2").unwrap();
        let clean_up: Vec<&str> = read[led..].iter().map(String::as_str).collect();
        if failed_eps == 0 {
            assert_eq!(clean_up, ["IS 2", "LP 0", "EP"]);
        } else {
            assert_eq!(clean_up, ["IS 2", "LP 0", "EP", "EP", "EP"]);
        }
        let before = sent_count(&sim);
        if release {
            let result = sheet.release();
            let sent = sent_since(&sim, before);
            if failed_eps == 0 {
                result.unwrap();
                assert_eq!(sent, ["IS 1"]);
            } else {
                result.unwrap();
                assert_eq!(sent, ["EP", "IS 1"]);
            }
        } else {
            drop(sheet);
            assert_eq!(sent_since(&sim, before), [] as [String; 0]);
        }
        // The next hold: the sheet ejected again first if it may still be gripped.
        let before = sent_count(&sim);
        let sheet = dtp70.hold_sheet(&mut NoOperator).unwrap();
        let sent = sent_since(&sim, before);
        match (failed_eps, release) {
            (0, false) => assert_eq!(sent, ["IS 1", "MT", "GP"]),
            (3, false) => assert_eq!(sent, ["EP", "IS 1", "MT", "GP"]),
            _ => assert_eq!(sent, ["MT", "GP"]),
        }
        sheet.release().unwrap();
        dtp70.close().unwrap();
        assert_clean(&sim);
    }
}

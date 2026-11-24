//! Whole sessions through [`Dtp70`] against the simulated instrument: the reference
//! sequence of the Letter calibration sheet, its reflectances and diagnostics, and a read
//! with the unit's timing and alignment stamps.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::float_cmp, reason = "tests")]

mod common;

use common::{
    PATCH_TOLERANCE, SimDtp70, assert_clean, count, letter, patch_error, sent_count, sent_since,
    start,
};
use dtp70::sim::{AlignmentStamps, Optics, Rollers, SimulatedInstrument, Timing};
use dtp70::{Backer, HeadSpeed, NoOperator, Options, SheetReading, UvIndex};

const SEQUENCE: &str = include_str!("fixtures/letter-sequence.txt");

/// The reference sequence's first page, without the header and the phase comments, as
/// [`dtp70::sim::Recording::sequence_lines`] writes it.
fn reference_first_page() -> Vec<&'static str> {
    SEQUENCE
        .lines()
        .take_while(|line| !line.contains("later pages"))
        .filter(|line| !line.starts_with('#'))
        .collect()
}

/// The reference sequence's last line: the close's `IS 0`.
fn reference_close() -> Vec<&'static str> {
    let after: Vec<&str> =
        SEQUENCE.lines().skip_while(|line| !line.contains("later pages")).skip(1).collect();
    after.into_iter().filter(|line| !line.starts_with('#')).collect()
}

/// A sheet held, read and released.
fn read_page(dtp70: &mut SimDtp70) -> SheetReading {
    let chart = letter(dtp70);
    let mut operator = NoOperator;
    let mut sheet = dtp70.hold_sheet(&mut operator).unwrap();
    let reading = sheet.read(&chart, &mut operator).unwrap();
    sheet.release().unwrap();
    reading
}

#[test]
fn the_letter_sheet_sends_the_reference_sequence() {
    // letter-sequence.txt: the session start, one page (hold, read, clear), and after a
    // second page the close, as test_core.c compares them.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let reading = read_page(&mut dtp70);
    let lines = sim.recording().sequence_lines();
    let expected = reference_first_page();
    for (number, (line, wanted)) in lines.iter().zip(&expected).enumerate() {
        assert_eq!(line, wanted, "line {number} of the first page");
    }
    assert_eq!(lines.len(), expected.len(), "{lines:#?}");

    // A second page in the same session: no AF, no IS.
    let before = sent_count(&sim);
    let second = read_page(&mut dtp70);
    let page = sent_since(&sim, before);
    assert_eq!(count(&page, "AF"), 0);
    assert_eq!(count(&page, "IS"), 0);
    assert!(patch_error(&second, 0) < PATCH_TOLERANCE);

    // The close: the LED idle, and nothing else.
    let before = sim.recording().sequence_lines().len();
    dtp70.close().unwrap();
    let lines = sim.recording().sequence_lines();
    assert_eq!(lines[before..], reference_close());
    assert_clean(&sim);
    let state = sim.state();
    assert_eq!((state.rollers, state.lamp_on), (Rollers::Open, false));
    drop(reading);
}

#[test]
fn the_letter_sheet_reads_the_charts_reflectances() {
    // test_core.c and test_dtp70.c, the Letter read: every real patch within 0.003 of the
    // synthetic chart, 2 to 4 readings per patch, HS 599, one full calibration and two
    // updates, the UV index 1 and a black backer, the alignment near the truth.
    let sim = SimulatedInstrument::new();
    let mut dtp70 = start(&sim, Options::default());
    let reading = read_page(&mut dtp70);
    assert_eq!((reading.rows(), reading.cols(), reading.patch_count()), (6, 14, 84));
    let error = patch_error(&reading, 0);
    assert!(error < PATCH_TOLERANCE, "{error}");

    let info = reading.info();
    assert_eq!(Some(info), dtp70.last_read_info());
    assert_eq!((info.rows, info.cols), (6, 14));
    assert_eq!(info.head_speed, Some(HeadSpeed::new(599).unwrap()));
    assert_eq!(info.alignment_divisor, Some(8));
    let found = info.chart_found.unwrap();
    // x from the centre line: the true offset is -(21.2 + 215.9 / 2), y -1.4.
    assert!((found.offset.x.get() + 21.2 + 215.9 / 2.0).abs() < 0.3, "{found:?}");
    assert!((found.offset.y.get() + 1.4).abs() < 0.2, "{found:?}");
    assert!(found.rotation_deg.abs() < 0.05);
    assert!(found.forward_offset.get().abs() < 0.3);
    assert_eq!(found.top_edge_scans, [1, 1]);
    assert_eq!(info.row_info.len(), 6);
    for (row, row_info) in info.row_info.iter().enumerate() {
        let start_y = row_info.scan_start_y.unwrap().get();
        assert!(start_y > 160.0 && start_y < 230.0, "row {row} starts at Y {start_y}");
        assert_eq!(row_info.offset_y.is_some(), row > 0, "row {row}");
        assert_eq!(row_info.offset_x.is_some(), row > 0 && row % 2 == 0, "row {row}");
        if let Some(offset) = row_info.offset_y {
            assert!(offset.get().abs() < 0.3, "row {row}: {offset}");
        }
        assert_eq!((row_info.readings_missing, row_info.rescan), (0, None));
        assert!(!row_info.runup_shortened);
    }
    assert_eq!((info.rows_rescanned(), info.rows_with_gaps(), info.runups_shortened()), (0, 0, 0));
    let readings = info.readings.unwrap();
    assert!(readings.min >= 2 && readings.max <= 4, "{readings:?}");
    for patch in reading.patches() {
        assert!((2..=4).contains(&patch.readings.used), "{patch:?}");
    }
    let calibration = &info.calibration;
    assert_eq!((calibration.full_calibrations, calibration.updates), (1, 2));
    let health = calibration.health.as_ref().unwrap();
    assert_eq!((health.factory_white_560, health.verdict.clone()), (15961, Ok(None)));
    let dark = calibration.dark_reference.unwrap();
    assert!(dark.max_percent > 0.6 && dark.max_percent < 1.0, "{dark:?}");
    assert_eq!(calibration.uv_filter.unwrap().detection.index, UvIndex::One);
    assert_eq!(calibration.backer.unwrap().backer, Backer::Black);
    assert_eq!(calibration.warnings, 0);
    assert!(info.duration.as_secs_f64() > 10.0 && info.duration.as_secs_f64() < 60.0);

    // Pass-major order, padding none here; the accessors agree.
    let order: Vec<(usize, usize)> =
        reading.patches().map(|patch| (patch.row, patch.col)).collect();
    assert_eq!(order[..3], [(0, 0), (1, 0), (2, 0)]);
    assert_eq!(reading.get(3, 5).unwrap().spectrum, *reading.spectrum(3, 5).unwrap());
    assert!(reading.get(6, 0).is_none() && reading.is_padding(0, 14));
    dtp70.close().unwrap();
    assert_clean(&sim);
}

#[test]
fn a_page_on_the_units_timing_and_alignment_stamps() {
    // The simulated unit with the timing measured on the unit, alignment records stamped
    // from the first step as the unit stamps them, and the unit's white backer.
    let sim = SimulatedInstrument::builder()
        .timing(Timing::unit())
        .alignment_stamps(AlignmentStamps::FirstStep)
        .optics(Optics { backer: 0.92, ..Optics::default() })
        .build();
    let mut dtp70 = start(&sim, Options::default());
    let reading = read_page(&mut dtp70);
    let error = patch_error(&reading, 0);
    assert!(error < PATCH_TOLERANCE, "{error}");
    let info = reading.info();
    let found = info.chart_found.unwrap();
    assert!((found.offset.x.get() + 21.2 + 215.9 / 2.0).abs() < 0.3, "{found:?}");
    assert!((found.offset.y.get() + 1.4).abs() < 0.2, "{found:?}");
    assert!(found.rotation_deg.abs() < 0.05, "{found:?}");
    assert!(found.forward_offset.get().abs() < 0.3, "{found:?}");
    assert_eq!(info.calibration.backer.unwrap().backer, Backer::White);
    assert_eq!(info.rows_rescanned(), 0);
    dtp70.close().unwrap();
    assert_clean(&sim);
}

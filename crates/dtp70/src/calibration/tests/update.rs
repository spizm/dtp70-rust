//! The mid-page update and its schedule.

use std::time::Duration;

use super::{AbortAt, FULL_CALIBRATION_SEQUENCE, FakeUnit, page, row_speed, start, wire_all};
use crate::calibration::{Calibration, PageCalibration, RecalibrationSchedule};
use crate::error::{CalibrationError, Error};
use crate::options::Options;
use crate::protocol::command::Location;
use crate::spectral::LampIndicator;
use crate::test_support::Script;

/// The mid-page update of `letter-sequence.txt` (lines 125 to 138): the head at the row
/// end (X 216), `MR`, the dark at ML 02, `SR 100` and the white at ML 01, `SS`, `GG 00`,
/// and the row speed again.
const UPDATE_SEQUENCE: &[&str] = &[
    "MR",
    "HS 1000",
    "XY",
    "MH -166 0",
    "ML 2",
    "CS 25",
    "XY",
    "MH 52 0",
    "ML 1",
    "SR 100",
    "CS 25",
    "SS",
    "GG 0",
    "HS 599",
];

fn calibrated() -> (Script, super::TestInstrument, PageCalibration, Calibration) {
    let (script, mut instrument) = start();
    let mut page = page(&mut instrument, &Options::default());
    FakeUnit::default().queue_full_calibration(&script);
    let calibration =
        page.calibrate_full(&mut instrument, &mut AbortAt::default(), row_speed()).unwrap();
    (script, instrument, page, calibration)
}

#[test]
fn an_update_sends_the_sequence_of_the_letter_read() {
    let (script, mut instrument, mut page, mut calibration) = calibrated();
    let sent_before = script.sent().len();
    assert_eq!(sent_before, FULL_CALIBRATION_SEQUENCE.len());
    instrument.sleep(Duration::from_secs(4)); // two rows
    let start = script.now();
    FakeUnit::default().queue_update(&script, 216, 3_000);
    let updated = page
        .update_if_due(&mut instrument, &mut AbortAt::default(), &mut calibration, row_speed())
        .unwrap();
    assert!(updated);
    assert_eq!(script.sent()[sent_before..], wire_all(UPDATE_SEQUENCE));
    // Two 50 ms waits after the MLs; the head is left at the plaque.
    assert_eq!(script.now().checked_sub(start).unwrap(), Duration::from_millis(100));
    assert_eq!(instrument.mechanism().location(), Some(Location::Plaque));
    // The first update retired one full-calibration white and added Wn.
    assert_eq!(calibration.state().whites().count(), 2);
    assert_eq!(calibration.state().lamp_model().indicator(), LampIndicator::SideSensor);
    // sheet-reading.md section 12: the next interval runs from the end of the update and
    // grew by 3 s.
    assert_eq!(calibration.schedule().last_calibration(), script.now());
    assert_eq!(calibration.schedule().interval(), Duration::from_secs(3));
    let info = page.info();
    assert_eq!((info.full_calibrations, info.updates), (1, 1));
    assert_eq!(info.health.clone().unwrap().white_560_counts, 13_510.0);
}

#[test]
fn an_update_that_is_not_due_sends_nothing() {
    // sheet-reading.md section 12: due only when more than the interval has passed. With
    // InitRecalTime 3 s, 3 s exactly is not enough.
    let (script, mut instrument) = start();
    let mut tolerances = crate::options::Tolerances::default();
    tolerances.set(crate::options::Tolerance::InitRecalTime, 3.0).unwrap();
    let mut page = page(&mut instrument, &Options { tolerances, ..Options::default() });
    FakeUnit::default().queue_full_calibration(&script);
    let mut calibration =
        page.calibrate_full(&mut instrument, &mut AbortAt::default(), row_speed()).unwrap();
    let sent = script.sent().len();
    instrument.sleep(Duration::from_secs(3));
    assert!(
        !page
            .update_if_due(&mut instrument, &mut AbortAt::default(), &mut calibration, row_speed())
            .unwrap()
    );
    assert_eq!(script.sent().len(), sent);
}

#[test]
fn the_intervals_grow_by_three_seconds_up_to_recal_time() {
    // sheet-reading.md section 12: with the defaults the intervals are 0, 3, 6, 9, 12,
    // 12, ... s.
    let mut schedule =
        RecalibrationSchedule::start(Duration::ZERO, Duration::ZERO, Duration::from_secs(12));
    let mut intervals = vec![schedule.interval().as_secs()];
    for step in 1..=6 {
        schedule.updated(Duration::from_secs(step * 20));
        intervals.push(schedule.interval().as_secs());
    }
    assert_eq!(intervals, [0, 3, 6, 9, 12, 12, 12]);
    // Strictly more than the interval since the end of the last calibration.
    assert!(!schedule.is_due(Duration::from_secs(132)));
    assert!(schedule.is_due(Duration::from_secs(132) + Duration::from_nanos(1)));
    // A RecalTime below the first interval never grows it; a step that would pass the
    // cap stops at it.
    let mut capped = RecalibrationSchedule::start(
        Duration::ZERO,
        Duration::from_secs(5),
        Duration::from_secs(4),
    );
    capped.updated(Duration::from_secs(1));
    assert_eq!(capped.interval(), Duration::from_secs(5));
    let mut capped = RecalibrationSchedule::start(
        Duration::ZERO,
        Duration::from_secs(10),
        Duration::from_secs(12),
    );
    capped.updated(Duration::from_secs(1));
    assert_eq!(capped.interval(), Duration::from_secs(12));
}

#[test]
fn the_check_follows_every_second_row_but_not_the_last() {
    // sheet-reading.md section 12: after the 2nd, 4th, ... row; not after the last.
    let checked: Vec<usize> =
        (1..=6).filter(|&rows| RecalibrationSchedule::checks_after_row(rows, 6)).collect();
    assert_eq!(checked, [2, 4]);
    let checked: Vec<usize> =
        (1..=7).filter(|&rows| RecalibrationSchedule::checks_after_row(rows, 7)).collect();
    assert_eq!(checked, [2, 4, 6]);
}

#[test]
fn a_dark_reference_above_two_percent_fails_the_update_and_keeps_the_calibration() {
    // measurement.md section 6 step 4: the check runs on the new dark with the calibration
    // in force. The white is not read; the calibration and its schedule are left as they
    // were.
    let (script, mut instrument, mut page, mut calibration) = calibrated();
    let before = calibration.clone();
    instrument.sleep(Duration::from_secs(4));
    let sent = script.sent().len();
    let unit = FakeUnit { dark_reference_percent: 100.0 / 30.0, ..FakeUnit::default() };
    unit.queue_update(&script, 216, 3_000);
    let error = page
        .update_if_due(&mut instrument, &mut AbortAt::default(), &mut calibration, row_speed())
        .unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::DarkReferenceHigh));
    assert_eq!(script.sent()[sent..], wire_all(&UPDATE_SEQUENCE[..6]));
    assert_eq!(calibration, before);
    assert_eq!(page.info().updates, 0);
}

#[test]
fn a_dim_lamp_fails_the_update() {
    let (script, mut instrument, mut page, mut calibration) = calibrated();
    instrument.sleep(Duration::from_secs(4));
    let sent = script.sent().len();
    let unit = FakeUnit { factory_white_560: 25_000, ..FakeUnit::default() };
    unit.queue_update(&script, 216, 3_000);
    let error = page
        .update_if_due(&mut instrument, &mut AbortAt::default(), &mut calibration, row_speed())
        .unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::LampDim));
    assert_eq!(script.sent()[sent..], wire_all(&UPDATE_SEQUENCE[..13]));
}

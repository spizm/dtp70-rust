//! The mid-page update and its schedule.

use std::time::Duration;

use super::{FULL_CALIBRATION_SEQUENCE, FakeUnit, page, row_speed, wire_all};
use crate::calibration::{Calibration, PageCalibration, RecalibrationSchedule};
use crate::error::{CalibrationError, Error};
use crate::mechanism::SheetAtStart;
use crate::options::Options;
use crate::protocol::command::Location;
use crate::spectral::LampIndicator;
use crate::test_support::{Script, ScriptedOperator, start};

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
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    FakeUnit::default().queue_full_calibration(&script);
    let calibration = page
        .calibrate_full(&mut instrument, &mut ScriptedOperator::default(), row_speed())
        .unwrap();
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
        .update_if_due(
            &mut instrument,
            &mut ScriptedOperator::default(),
            &mut calibration,
            row_speed(),
        )
        .unwrap();
    assert!(updated);
    assert_eq!(script.sent()[sent_before..], wire_all(UPDATE_SEQUENCE));
    // Two 50 ms waits after the MLs; the head is left at the plaque.
    assert_eq!(script.now().checked_sub(start).unwrap(), Duration::from_millis(100));
    assert_eq!(instrument.mechanism().location(), Some(Location::Plaque));
    // The first update retired one full-calibration white and added Wn.
    assert_eq!(calibration.state().whites().count(), 2);
    assert_eq!(calibration.state().lamp_model().indicator(), LampIndicator::SideSensor);
    // The next interval runs from the end of the update and grew by 3 s.
    assert_eq!(calibration.schedule().last_calibration(), script.now());
    assert_eq!(calibration.schedule().interval_s(), 3.0);
    let info = page.info();
    assert_eq!((info.full_calibrations, info.updates), (1, 1));
    assert_eq!(info.health.clone().unwrap().white_560_counts, 13_510.0);
}

#[test]
fn an_update_that_is_not_due_sends_nothing() {
    // Due only when more than the interval has passed. With InitRecalTime 3 s, 3 s
    // exactly is not enough.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut tolerances = crate::options::Tolerances::default();
    tolerances.set(crate::options::Tolerance::InitRecalTime, 3.0).unwrap();
    let mut page = page(&mut instrument, &Options { tolerances, ..Options::default() });
    FakeUnit::default().queue_full_calibration(&script);
    let mut calibration = page
        .calibrate_full(&mut instrument, &mut ScriptedOperator::default(), row_speed())
        .unwrap();
    let sent = script.sent().len();
    instrument.sleep(Duration::from_secs(3));
    assert!(
        !page
            .update_if_due(
                &mut instrument,
                &mut ScriptedOperator::default(),
                &mut calibration,
                row_speed()
            )
            .unwrap()
    );
    assert_eq!(script.sent().len(), sent);
}

#[test]
fn the_intervals_grow_by_three_seconds_up_to_recal_time() {
    // With the defaults the intervals are 0, 3, 6, 9, 12, 12, ... s.
    let mut schedule = RecalibrationSchedule::start(Duration::ZERO, 0.0, 12.0);
    let mut intervals = vec![schedule.interval_s()];
    for step in 1..=6 {
        schedule.updated(Duration::from_secs(step * 20));
        intervals.push(schedule.interval_s());
    }
    assert_eq!(intervals, [0.0, 3.0, 6.0, 9.0, 12.0, 12.0, 12.0]);
    // Strictly more than the interval since the end of the last calibration.
    assert!(!schedule.is_due(Duration::from_secs(132)));
    assert!(schedule.is_due(Duration::from_secs(132) + Duration::from_millis(1)));
    // A RecalTime below the first interval never grows it; a step that would pass the
    // cap stops at it.
    let mut capped = RecalibrationSchedule::start(Duration::ZERO, 5.0, 4.0);
    capped.updated(Duration::from_secs(1));
    assert_eq!(capped.interval_s(), 5.0);
    let mut capped = RecalibrationSchedule::start(Duration::ZERO, 10.0, 12.0);
    capped.updated(Duration::from_secs(1));
    assert_eq!(capped.interval_s(), 12.0);
}

#[test]
fn the_due_test_reads_the_host_clock_in_whole_milliseconds() {
    // The seconds since the timer's start are (now - start) / 1000.0, with the host clock
    // truncated to whole ms. A time less than a millisecond past the interval is not yet
    // more than it; one whole millisecond past is.
    let start = Duration::from_micros(10_900);
    let mut schedule = RecalibrationSchedule::start(start, 3.0, 12.0);
    let interval_end = Duration::from_millis(10) + Duration::from_secs(3);
    assert!(!schedule.is_due(interval_end));
    assert!(!schedule.is_due(interval_end + Duration::from_micros(999)));
    assert!(schedule.is_due(interval_end + Duration::from_millis(1)));
    // The update's end is truncated too: 0.9 ms after it counts as the same millisecond.
    schedule.updated(Duration::from_micros(20_000_900));
    assert_eq!(schedule.last_calibration(), Duration::from_secs(20));
    let next_end = Duration::from_secs(20) + Duration::from_secs(6);
    assert!(!schedule.is_due(next_end + Duration::from_micros(999)));
    assert!(schedule.is_due(next_end + Duration::from_millis(1)));
    // The seconds since the last calibration are the difference of the two f64 quotients,
    // to the bit.
    let schedule = RecalibrationSchedule::start(Duration::from_millis(7), 0.0, 12.0);
    let since = schedule.since_last_s(Duration::from_millis(3_107));
    assert_eq!(since.to_bits(), (3_100.0_f64 / 1000.0 - 0.0 / 1000.0).to_bits());
}

#[test]
fn the_check_follows_every_second_row_but_not_the_last() {
    // After the 2nd, 4th, ... row; not after the last.
    let checked: Vec<usize> =
        (1..=6).filter(|&rows| RecalibrationSchedule::checks_after_row(rows, 6)).collect();
    assert_eq!(checked, [2, 4]);
    let checked: Vec<usize> =
        (1..=7).filter(|&rows| RecalibrationSchedule::checks_after_row(rows, 7)).collect();
    assert_eq!(checked, [2, 4, 6]);
}

#[test]
fn a_dark_reference_above_two_percent_fails_the_update_and_keeps_the_calibration() {
    // The check runs on the new dark with the calibration in force. The white is not
    // read; the calibration and its schedule are left as they were.
    let (script, mut instrument, mut page, mut calibration) = calibrated();
    let before = calibration.clone();
    instrument.sleep(Duration::from_secs(4));
    let sent = script.sent().len();
    let unit = FakeUnit { dark_reference_percent: 100.0 / 30.0, ..FakeUnit::default() };
    unit.queue_update(&script, 216, 3_000);
    let error = page
        .update_if_due(
            &mut instrument,
            &mut ScriptedOperator::default(),
            &mut calibration,
            row_speed(),
        )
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
    let in_force = calibration.clone();
    let error = page
        .update_if_due(
            &mut instrument,
            &mut ScriptedOperator::default(),
            &mut calibration,
            row_speed(),
        )
        .unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::LampDim));
    assert_eq!(script.sent()[sent..], wire_all(&UPDATE_SEQUENCE[..13]));
    // The calibration in force is unchanged: its state, its whites and its schedule.
    assert_eq!(calibration, in_force);
}

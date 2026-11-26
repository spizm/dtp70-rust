//! The full calibration: its command sequence, its waits, what it records, each check
//! that can fail it, and an abort between its steps.

use std::time::Duration;

use super::{
    FULL_CALIBRATION_SEQUENCE, FULL_CALIBRATION_WAITS, FakeUnit, Step, page, row_speed, wire,
    wire_all,
};
use crate::error::{AbortSource, CalibrationError, Error};
use crate::mechanism::SheetAtStart;
use crate::options::{Backer, Options, RequiredDetection};
use crate::protocol::command::{Location, UvRatioIndex};
use crate::spectral::{HealthWarning, LampIndicator};
use crate::test_support::{ScriptedOperator, start};
use crate::units::Band;

#[test]
fn the_full_calibration_sends_the_sequence_of_the_letter_read() {
    // letter-sequence.txt lines 87 to 113: MR; SR 100; CS 1; the darks at ML 02; the
    // whites at ML 01; SS, GG 00; UR 00, UR 01; the backer with no move to the plaque;
    // HS 599.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    FakeUnit::default().queue_full_calibration(&script);
    let calibration = page
        .calibrate_full(&mut instrument, &mut ScriptedOperator::default(), row_speed())
        .unwrap();
    assert_eq!(script.sent(), wire_all(FULL_CALIBRATION_SEQUENCE));
    assert_eq!(script.now(), FULL_CALIBRATION_WAITS);
    assert_eq!(script.unread(), 0);
    // The head is left at the backer check location.
    assert_eq!(instrument.mechanism().location(), Some(Location::Backer));

    let info = page.info();
    assert_eq!((info.full_calibrations, info.updates), (1, 0));
    assert_eq!(info.warmup_readings, None);
    let health = info.health.clone().unwrap();
    assert_eq!((health.factory_white_560, health.lamp_usage), (15_961, Duration::from_secs(4_562)));
    // The health check judges the raw second white (W0 - 100 counts).
    assert_eq!(health.white_560_counts, 13_410.0);
    assert_eq!(health.verdict, Ok(None));
    // An R400/R700 of 0.13 is nearer the unit's UR 01: UV index 1.
    let uv = info.uv_filter.unwrap();
    assert_eq!(uv.detection.index, UvRatioIndex::One);
    assert!((uv.detection.ratio - 1_755.0 / 13_500.0).abs() < 1e-12);
    assert!((uv.references.zero - 0.361_606_9).abs() < 1e-12);
    // 16347 at ML 03 is at least half the plaque's 13410: a white backer.
    let backer = info.backer.unwrap();
    assert_eq!(
        (backer.plaque_540_counts, backer.backer_540_counts, backer.backer),
        (13_410, 16_347, Backer::White)
    );
    // A dark reference at 1 % of the white: 0.9 x 135 / 13500 = 0.9 % in the flat bands,
    // 0.9 x 18 / 1755 = 0.92 % in the 400 nm band (18 counts is 1 % of 1755, rounded).
    let dark = info.dark_reference.unwrap();
    assert!((dark.max_percent - 0.9 * 18.0 / 1_755.0 * 100.0).abs() < 1e-9, "{}", dark.max_percent);
    assert_eq!(dark.band, Band::ALL[0]);

    // The state: the dark offset is the lamp-off dark, the whites are dark subtracted, the
    // lamp model is on the side sensor.
    let state = calibration.state();
    assert_eq!(state.dark_offset().into_array(), [10.0; 16]);
    assert_eq!(state.oldest_white().counts[Band::WHITE_BASELINE], 13_500.0);
    assert_eq!(state.whites().count(), 2);
    assert_eq!(state.lamp_model().indicator(), LampIndicator::SideSensor);
    // The schedule starts at the end, after HS 599, with InitRecalTime 0.
    assert_eq!(calibration.schedule().last_calibration(), FULL_CALIBRATION_WAITS);
    assert_eq!(calibration.schedule().interval(), Duration::ZERO);
}

#[test]
fn a_lamp_lit_just_now_gets_a_warm_up() {
    // nw = (5000 - 5 t2 - max(0, 5 t1 - 1000)) / 10; t1 0 and t2 100 give 450 readings,
    // sent as CS 450 after the CS 1 at the plaque.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    let unit = FakeUnit { timer_start: 0, timer_plaque: 100, ..FakeUnit::default() };
    unit.queue_full_calibration(&script);
    page.calibrate_full(&mut instrument, &mut ScriptedOperator::default(), row_speed()).unwrap();
    let mut expected = wire_all(FULL_CALIBRATION_SEQUENCE);
    expected.insert(15, wire("CS 450"));
    assert_eq!(script.sent(), expected);
    assert_eq!(
        page.info().warmup_readings.map(crate::protocol::command::ReadingCount::get),
        Some(450)
    );
}

#[test]
fn settings_known_to_be_in_force_are_not_sent_again_but_mr_forgets_them() {
    // MR makes HS, LM and SR unknown, so SR 100, the first HS 1000, LM 0 and LM 1 are
    // always sent, whatever was set before.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    script.ok(&[]);
    script.ok(&[]);
    script.ok(&[]);
    instrument.set_head_speed(crate::units::HeadSpeed::BASE).unwrap();
    instrument.set_lamp_mode(crate::protocol::command::LampMode::On).unwrap();
    instrument.set_sample_rate(crate::protocol::command::SampleRate::PerSecond100).unwrap();
    let mut page = page(&mut instrument, &Options::default());
    FakeUnit::default().queue_full_calibration(&script);
    page.calibrate_full(&mut instrument, &mut ScriptedOperator::default(), row_speed()).unwrap();
    assert_eq!(script.sent()[3..], wire_all(FULL_CALIBRATION_SEQUENCE));
}

#[test]
fn a_dim_lamp_fails_after_the_health_queries() {
    // SS 25000, so high that the 560 nm white is under 0.65 SS.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    let unit = FakeUnit { factory_white_560: 25_000, ..FakeUnit::default() };
    unit.queue_full_calibration_until(&script, Step::Health);
    let error = page
        .calibrate_full(&mut instrument, &mut ScriptedOperator::default(), row_speed())
        .unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::LampDim));
    assert_eq!(script.sent(), wire_all(&FULL_CALIBRATION_SEQUENCE[..19]));
    let info = page.info();
    assert_eq!(info.health.clone().unwrap().verdict, Err(CalibrationError::LampDim));
    // The warning is counted before the failure is returned (a brightness failure is a
    // brightness warning too).
    assert_eq!((info.warnings, info.last_warning), (1, Some(HealthWarning::LampDim)));
    assert_eq!(info.full_calibrations, 0);
    assert_eq!(info.warmup_readings, None);
}

#[test]
fn a_low_channel_fails_the_health_check() {
    // Any white channel below 500 counts fails with SensorChannelLow.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    let mut unit = FakeUnit::default();
    unit.white_overrides.push((Band::ALL[3], 10 + 450));
    unit.queue_full_calibration_until(&script, Step::Health);
    let error = page
        .calibrate_full(&mut instrument, &mut ScriptedOperator::default(), row_speed())
        .unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::SensorChannelLow));
    assert_eq!(script.sent().len(), 19);
    assert_eq!((page.info().warnings, page.info().last_warning), (0, None));
    // With the lamp past its rated life as well, the life warning is recorded.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut worn = super::page(&mut instrument, &Options::default());
    let mut unit = FakeUnit { lamp_usage: 360 * 3_600 + 1, ..FakeUnit::default() };
    unit.white_overrides.push((Band::ALL[3], 10 + 450));
    unit.queue_full_calibration_until(&script, Step::Health);
    let error = worn
        .calibrate_full(&mut instrument, &mut ScriptedOperator::default(), row_speed())
        .unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::SensorChannelLow));
    assert_eq!(
        (worn.info().warnings, worn.info().last_warning),
        (1, Some(HealthWarning::LampLife))
    );
}

#[test]
fn a_health_warning_is_recorded_and_does_not_fail() {
    // SS 20000 and GG over 360 h: with 0.65 SS <= white < 0.70 SS the lamp dim warning
    // is recorded and the read goes on.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    let unit =
        FakeUnit { factory_white_560: 20_000, lamp_usage: 360 * 3_600 + 1, ..FakeUnit::default() };
    unit.queue_full_calibration(&script);
    page.calibrate_full(&mut instrument, &mut ScriptedOperator::default(), row_speed()).unwrap();
    let info = page.info();
    assert_eq!((info.warnings, info.last_warning), (1, Some(HealthWarning::LampDim)));
    assert_eq!(info.health.clone().unwrap().verdict, Ok(Some(HealthWarning::LampDim)));
    assert_eq!(info.full_calibrations, 1);
}

#[test]
fn a_dark_reference_at_three_percent_fails_after_the_backer() {
    // A dark reference reading 3 %: the check is the last step, so everything up to the
    // backer's CS 1 is sent, and no HS for the row.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    let unit = FakeUnit { dark_reference_percent: 100.0 / 30.0, ..FakeUnit::default() };
    unit.queue_full_calibration_until(&script, Step::Backer);
    let error = page
        .calibrate_full(&mut instrument, &mut ScriptedOperator::default(), row_speed())
        .unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::DarkReferenceHigh));
    assert_eq!(script.sent(), wire_all(&FULL_CALIBRATION_SEQUENCE[..26]));
    // 0.9 x 450 / 13500 = 3 % in the flat bands; 59 / 1755 counts read 3.03 % at 400 nm.
    let dark = page.info().dark_reference.unwrap();
    assert!((dark.max_percent - 0.9 * 59.0 / 1_755.0 * 100.0).abs() < 1e-9, "{}", dark.max_percent);
    assert_eq!(page.info().full_calibrations, 0);
}

#[test]
fn a_required_uv_filter_or_backer_not_detected_fails_after_the_row_speed() {
    // A required black backer that is not detected fails the read; the UV mismatch is
    // checked first. The calibration itself succeeded (counted) and the row speed was
    // set.
    for (required, expected) in [
        (
            RequiredDetection { uv_index: Some(UvRatioIndex::Zero), backer: Some(Backer::Black) },
            CalibrationError::UvFilterMismatch,
        ),
        (
            RequiredDetection { uv_index: Some(UvRatioIndex::One), backer: Some(Backer::Black) },
            CalibrationError::BackerMismatch,
        ),
    ] {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        let options = Options { required, ..Options::default() };
        let mut page = page(&mut instrument, &options);
        FakeUnit::default().queue_full_calibration(&script);
        let error = page
            .calibrate_full(&mut instrument, &mut ScriptedOperator::default(), row_speed())
            .unwrap_err();
        assert_eq!(error, Error::Calibration(expected));
        assert_eq!(script.sent(), wire_all(FULL_CALIBRATION_SEQUENCE));
        assert_eq!(page.info().full_calibrations, 1);
    }
    // What is detected passes.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let required =
        RequiredDetection { uv_index: Some(UvRatioIndex::One), backer: Some(Backer::White) };
    let mut page = page(&mut instrument, &Options { required, ..Options::default() });
    FakeUnit::default().queue_full_calibration(&script);
    assert!(
        page.calibrate_full(&mut instrument, &mut ScriptedOperator::default(), row_speed()).is_ok()
    );
}

#[test]
fn an_operator_abort_between_the_darks_and_the_whites_stops_the_calibration() {
    // The abort check follows the lamp-on dark. Nothing is sent after the second CS 25.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    FakeUnit::default().queue_full_calibration_until(&script, Step::DarkReads);
    let mut operator = ScriptedOperator::aborting_at(1);
    let error = page.calibrate_full(&mut instrument, &mut operator, row_speed()).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::Operator));
    assert_eq!(operator.measuring_calls, 1);
    assert_eq!(script.sent(), wire_all(&FULL_CALIBRATION_SEQUENCE[..11]));
}

#[test]
fn a_button_press_during_the_darks_aborts_at_the_check() {
    // A press (event 3) that came with the LM 1 reply aborts at the abort check, before
    // the operator is asked; nothing is sent after the lamp-on dark.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    let unit = FakeUnit { event_before_lamp_on: Some(3), ..FakeUnit::default() };
    unit.queue_full_calibration_until(&script, Step::DarkReads);
    let mut operator = ScriptedOperator::default();
    let error = page.calibrate_full(&mut instrument, &mut operator, row_speed()).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::ButtonPress));
    assert_eq!(operator.measuring_calls, 0);
    assert_eq!(script.sent(), wire_all(&FULL_CALIBRATION_SEQUENCE[..11]));
}

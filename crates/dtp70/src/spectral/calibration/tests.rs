#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::manual_midpoint,
    reason = "tests"
)]

use super::*;
use crate::spectral::constants::{ChannelWavelengths, CrossTalk, PlaqueReflectance};
use crate::spectral::test_data::{
    flat_average, flat_constants, flat_sample, identity_cross_talk_raw, nominal_wavelengths_raw,
};

fn band(index: usize) -> Band {
    Band::from_index(index).unwrap()
}

fn reflectance_in(calibration: &ScanCalibration, sample: &Sample, index: usize) -> f64 {
    calibration.reflectance(&flat_constants(), sample).get(band(index))
}

/// The two whites of `test_dtp70.c` "The lamp model passes through both whites", dark
/// subtracted 10000 and 9900 counts with the dark offset 50, side sensor 53400 and 53300.
fn c_test_calibration() -> ScanCalibration {
    ScanCalibration::from_full_calibration(
        &flat_average(50.0, 490.0, 0.0),
        &flat_average(60.0, 53_000.0, 0.0),
        &flat_average(10_050.0, 53_400.0, 0.0),
        &flat_average(9_950.0, 53_300.0, 0.0),
    )
}

#[test]
fn average_of_samples() {
    // Hand-made: counts 100 and 103 average to 101.5; side sensor and lamp time too.
    let samples = [flat_sample(100, 53_000, 10.0), flat_sample(103, 53_001, 12.0)];
    let average = ScanAverage::of_samples(&samples).unwrap();
    assert_eq!(average.counts.into_array(), [101.5; 16]);
    assert_eq!(average.side_sensor, 53_000.5);
    assert_eq!(average.lamp_time.units(), 11.0);
    // A negative count (a dark channel) averages as signed.
    let dark =
        ScanAverage::of_samples(&[flat_sample(-6, 490, 3.0), flat_sample(2, 490, 5.0)]).unwrap();
    assert_eq!(dark.counts[band(0)], -2.0);
}

#[test]
fn average_of_no_samples_is_an_error() {
    // test: dtp70_average_scan returns nonzero below two records (header plus one reading).
    assert_eq!(ScanAverage::of_samples(&[]), Err(CalibrationError::NoWhiteCalibration));
}

#[test]
fn lamp_model_through_both_whites_on_the_side_sensor() {
    // test_dtp70.c: "lamp model through B": the newest white converts to the plaque
    // reflectance 0.9 (within 1e-9).
    let calibration = c_test_calibration();
    assert_eq!(calibration.lamp_model().indicator(), LampIndicator::SideSensor);
    let newest = flat_sample(50 + 9_900, 53_300, 0.0);
    assert!((reflectance_in(&calibration, &newest, 5) - 0.9).abs() < 1e-9);
    // and the oldest through its own state
    let oldest = flat_sample(50 + 10_000, 53_400, 0.0);
    assert!((reflectance_in(&calibration, &oldest, 5) - 0.9).abs() < 1e-9);
}

fn timer_model_calibration() -> ScanCalibration {
    let mut calibration = ScanCalibration::from_full_calibration(
        &flat_average(50.0, 490.0, 0.0),
        &flat_average(60.0, 53_000.0, 0.0),
        &flat_average(10_050.0, 53_400.0, 8_000.0),
        &flat_average(9_950.0, 53_300.0, 9_000.0),
    );
    calibration.lamp = LampModel::fit(
        LampIndicator::Timer,
        calibration.whites.oldest(),
        calibration.whites.newest(),
    );
    calibration
}

#[test]
fn lamp_model_through_both_whites_on_the_timer() {
    // test_dtp70.c: "timer model through B" and "timer model through F".
    let calibration = timer_model_calibration();
    assert_eq!(calibration.lamp_model().ratio(), 9_000.0 / 8_000.0);
    let newest = flat_sample(50 + 9_900, 0, 9_000.0);
    assert!((reflectance_in(&calibration, &newest, 5) - 0.9).abs() < 1e-9);
    let oldest = flat_sample(50 + 10_000, 0, 8_000.0);
    assert!((reflectance_in(&calibration, &oldest, 5) - 0.9).abs() < 1e-9);
}

#[test]
fn no_change_between_the_whites_gives_no_lamp_correction() {
    // test_dtp70.c: "q = 1: LC 0 instead of inf".
    let oldest = flat_average(10_000.0, 53_400.0, 8_000.0);
    let newest = flat_average(9_900.0, 53_400.0, 8_000.0);
    for indicator in [LampIndicator::SideSensor, LampIndicator::Timer] {
        let model = LampModel::fit(indicator, &oldest, &newest);
        assert_eq!(model.ratio(), 1.0);
        assert_eq!(model.compensation().into_array(), [0.0; 16]);
    }
}

#[test]
fn lamp_model_guards() {
    // measurement.md section 7.2: q is 1 if F's indicator is 0; LC is 0 if F.counts is 0.
    let zero_indicator = flat_average(10_000.0, 0.0, 0.0);
    let newest = flat_average(9_900.0, 53_300.0, 9_000.0);
    let model = LampModel::fit(LampIndicator::SideSensor, &zero_indicator, &newest);
    assert_eq!(model.ratio(), 1.0);
    assert_eq!(model.compensation()[band(3)], 0.0);

    let mut oldest = flat_average(10_000.0, 53_400.0, 8_000.0);
    oldest.counts = PerBand::from_fn(|b| if b.index() == 4 { 0.0 } else { 10_000.0 });
    let model = LampModel::fit(
        LampIndicator::SideSensor,
        &oldest,
        &flat_average(9_900.0, 53_300.0, 9_000.0),
    );
    assert_eq!(model.compensation()[band(4)], 0.0);
    // Hand-computed: (1 - 9900/10000) / (1 - 53300/53400) = 0.01 / (100/53400) = 5.34
    assert!((model.compensation()[band(3)] - 5.34).abs() < 1e-9);
}

#[test]
fn dark_offset_update_with_nothing_changed_keeps_the_lamp_off_dark() {
    // measurement.md section 7.1: if nothing has changed, b1.F equals the lamp-off dark.
    let lamp_off = PerBand::new([10.0; 16]);
    let lamp_on = PerBand::new([30.0; 16]);
    let white = PerBand::new([1_010.0; 16]);
    let b0 = DarkAndWhiteMeans::from_full_calibration(&lamp_off, &lamp_on, &white);
    assert_eq!(b0.dark_reference_actual[band(0)], 20.0);
    assert_eq!(b0.white_actual[band(0)], 1_000.0);
    let b1 = b0.updated(&lamp_on, &white);
    assert_eq!(b1.dark_offset().into_array(), [10.0; 16]);
}

#[test]
fn dark_offset_update_scales_by_the_change_of_the_lamp_span() {
    // Hand-computed from measurement.md section 7.1: the span WR - BR grows from 980 to
    // 989.8 (s = 1.01); BA' = 20.2, WA' = 1010, F' = 0.5 ((30 - 20.2) + (1019.8 - 1010)) = 9.8.
    let b0 = DarkAndWhiteMeans::from_full_calibration(
        &PerBand::new([10.0; 16]),
        &PerBand::new([30.0; 16]),
        &PerBand::new([1_010.0; 16]),
    );
    let b1 = b0.updated(&PerBand::new([30.0; 16]), &PerBand::new([1_019.8; 16]));
    assert!((b1.dark_offset()[band(9)] - 9.8).abs() < 1e-9);
    assert!((b1.dark_reference_actual[band(9)] - 20.2).abs() < 1e-9);
    assert!((b1.white_actual[band(9)] - 1_010.0).abs() < 1e-9);
    assert_eq!(b1.white_raw()[band(9)], 1_019.8);
    assert_eq!(b1.dark_reference_raw()[band(9)], 30.0);
}

#[test]
fn dark_offset_update_without_a_span_uses_a_ratio_of_one() {
    // measurement.md section 7.1: s = 1 if |den| < 1e-9. Hand-computed: WR = BR = 30 in the
    // full calibration, so BA = 20 and WA = 20 stay; F' = 0.5 ((35 - 20) + (45 - 20)) = 20.
    let b0 = DarkAndWhiteMeans::from_full_calibration(
        &PerBand::new([10.0; 16]),
        &PerBand::new([30.0; 16]),
        &PerBand::new([30.0; 16]),
    );
    let b1 = b0.updated(&PerBand::new([35.0; 16]), &PerBand::new([45.0; 16]));
    assert_eq!(b1.dark_offset()[band(0)], 20.0);
}

#[test]
fn a_full_calibration_stores_dark_subtracted_whites_and_both_dark_sets() {
    // measurement.md section 5.1.
    let calibration = c_test_calibration();
    assert_eq!(calibration.full_means(), calibration.current_means());
    assert_eq!(calibration.dark_offset().into_array(), [50.0; 16]);
    assert_eq!(calibration.full_means().white_raw().into_array(), [10_050.0; 16]);
    assert_eq!(calibration.oldest_white().counts.into_array(), [10_000.0; 16]);
    assert_eq!(calibration.whites().newest().counts.into_array(), [9_900.0; 16]);
    assert_eq!(calibration.oldest_white().side_sensor, 53_400.0);
    assert_eq!(calibration.whites().count(), 2);
}

fn deque_calibration() -> ScanCalibration {
    // Lamp times of the whites in units of 5 ms: 100 and 400.
    ScanCalibration::from_full_calibration(
        &flat_average(50.0, 490.0, 0.0),
        &flat_average(60.0, 53_000.0, 0.0),
        &flat_average(10_050.0, 53_400.0, 100.0),
        &flat_average(9_950.0, 53_300.0, 400.0),
    )
}

fn update_at(calibration: &mut ScanCalibration, lamp_time: f64) {
    calibration.update(
        &flat_average(60.0, 53_000.0, lamp_time),
        &flat_average(9_950.0, 53_200.0, lamp_time),
    );
}

#[test]
fn the_first_two_updates_retire_the_full_calibration_whites() {
    // measurement.md section 6 step 2 (hand-made sequence).
    let mut calibration = deque_calibration();
    calibration.retire_full_calibration_white();
    assert_eq!(calibration.whites().count(), 1);
    assert_eq!(calibration.oldest_white().lamp_time.units(), 400.0);
    update_at(&mut calibration, 1_000.0);
    assert_eq!(calibration.whites().count(), 2);
    calibration.retire_full_calibration_white();
    assert_eq!(calibration.oldest_white().lamp_time.units(), 1_000.0);
    update_at(&mut calibration, 2_000.0);
    // The third update retires nothing.
    calibration.retire_full_calibration_white();
    assert_eq!(calibration.whites().count(), 2);
    assert_eq!(calibration.oldest_white().lamp_time.units(), 1_000.0);
}

#[test]
fn whites_older_than_thirty_seconds_are_dropped_but_two_stay() {
    // measurement.md section 6 step 6 (hand-made): 30 s = 6000 units of 5 ms.
    let mut calibration = deque_calibration();
    update_at(&mut calibration, 3_000.0); // span (3000 - 100) * 5 = 14.5 s: keep
    assert_eq!(calibration.whites().count(), 3);
    update_at(&mut calibration, 7_000.0); // 34.5 s from 100, then 33 s from 400: both go
    assert_eq!(calibration.whites().count(), 2);
    assert_eq!(calibration.oldest_white().lamp_time.units(), 3_000.0);
    update_at(&mut calibration, 20_000.0); // 3000 goes; two stay however long the span
    assert_eq!(calibration.whites().count(), 2);
    assert_eq!(calibration.oldest_white().lamp_time.units(), 7_000.0);
    assert_eq!(calibration.whites().newest().lamp_time.units(), 20_000.0);
}

#[test]
fn exactly_thirty_seconds_stays() {
    // The rule is "above 30000 ms". Hand-made: (6100 - 100) * 5 = 30000.
    let mut calibration = deque_calibration();
    update_at(&mut calibration, 6_100.0);
    assert_eq!(calibration.whites().count(), 3);
}

#[test]
fn the_deque_holds_at_most_32_whites() {
    // measurement.md section 6: if the deque is full the oldest white is dropped.
    let mut calibration = deque_calibration();
    for step in 0..40 {
        update_at(&mut calibration, 401.0 + f64::from(step));
    }
    assert_eq!(calibration.whites().count(), MAX_WHITES);
    assert_eq!(calibration.whites().newest().lamp_time.units(), 440.0);
    // 2 + 40 whites pushed, 10 dropped for room: the oldest left is the 11th pushed (the
    // first full-calibration white at 100, the second at 400, then 401 ...).
    assert_eq!(calibration.oldest_white().lamp_time.units(), 409.0);
}

#[test]
fn an_update_chooses_the_lamp_indicator_by_lamp_on_time() {
    // measurement.md section 7.2: side sensor while Wn was read less than 40 s after the
    // lamp came on (8000 units), else the timer.
    let mut calibration = deque_calibration();
    update_at(&mut calibration, 7_999.0);
    assert_eq!(calibration.lamp_model().indicator(), LampIndicator::SideSensor);
    update_at(&mut calibration, 8_000.0);
    assert_eq!(calibration.lamp_model().indicator(), LampIndicator::Timer);
}

#[test]
fn an_update_subtracts_the_new_dark_offset_from_the_new_white() {
    // Hand-computed: the full calibration (F 50, BR 60, W0 10050) then an update with the
    // same BR and a white 1 % brighter. BA = 10, WA = 10000; span 9990 -> new span
    // 10090.5 - 60 = 10030.5?? use W = 10150: span 10090/9990 = s.
    let mut calibration = deque_calibration();
    let white = flat_average(10_150.0, 53_000.0, 500.0);
    calibration.update(&flat_average(60.0, 53_000.0, 500.0), &white);
    let s = (10_150.0 - 60.0) / (10_050.0 - 60.0);
    let expected_offset = 0.5 * ((60.0 - s * 10.0) + (10_150.0 - s * 10_000.0));
    assert!((calibration.dark_offset()[band(0)] - expected_offset).abs() < 1e-9);
    let newest = calibration.whites().newest();
    assert!((newest.counts[band(0)] - (10_150.0 - expected_offset)).abs() < 1e-9);
    assert_eq!(newest.side_sensor, 53_000.0);
}

#[test]
fn a_flat_plaque_reading_returns_the_plaque() {
    // Hand-computed: with LC 0 (equal side sensors) a sample equal to the white returns
    // acw = 0.9 in every band, through the identity cross-talk and the identity resampling.
    let calibration = ScanCalibration::from_full_calibration(
        &flat_average(50.0, 490.0, 0.0),
        &flat_average(60.0, 53_000.0, 0.0),
        &flat_average(10_050.0, 53_400.0, 0.0),
        &flat_average(10_050.0, 53_400.0, 0.0),
    );
    assert_eq!(calibration.lamp_model().compensation().into_array(), [0.0; 16]);
    let spectrum = calibration.reflectance(&flat_constants(), &flat_sample(10_050, 53_400, 0.0));
    for (_, value) in spectrum.iter() {
        assert!((value - 0.9).abs() < 1e-12);
    }
    // Half the white counts above the dark offset: half the reflectance.
    let half = calibration.reflectance(&flat_constants(), &flat_sample(5_050, 53_400, 0.0));
    assert!((half.get(band(8)) - 0.45).abs() < 1e-12);
    // A sample below the dark offset is negative before resampling, which clamps at zero.
    let below = calibration.reflectance(&flat_constants(), &flat_sample(0, 53_400, 0.0));
    assert_eq!(below.get(band(8)), 0.0);
}

#[test]
fn a_white_channel_reading_zero_gives_zero() {
    // measurement.md section 9 step 3: r is 0 if the white's count is 0.
    let mut calibration = c_test_calibration();
    calibration.whites.oldest.counts = PerBand::new([0.0; 16]);
    let spectrum = calibration.reflectance(&flat_constants(), &flat_sample(9_950, 53_300, 0.0));
    assert_eq!(spectrum.into_array(), [0.0; 16]);
}

#[test]
fn a_lamp_divisor_near_zero_leaves_the_counts_alone() {
    // measurement.md section 9 step 2. Hand-made: LC 1 and a sample indicator of 0 make the
    // divisor 1 - 1 * (1 - 0) = 0, so the counts are not divided.
    let mut calibration = c_test_calibration();
    calibration.lamp.compensation = PerBand::new([1.0; 16]);
    let spectrum = calibration.reflectance(&flat_constants(), &flat_sample(5_050, 0, 0.0));
    // d = 5000, r = 5000 * 0.9 / 10000 = 0.45
    assert!((spectrum.get(band(2)) - 0.45).abs() < 1e-12);
}

#[test]
fn a_zero_reference_indicator_gives_no_lamp_correction() {
    // measurement.md section 9 step 2: the divisor is 1 if ref is 0.
    let mut calibration = c_test_calibration();
    calibration.whites.oldest.side_sensor = 0.0;
    calibration.lamp.compensation = PerBand::new([3.0; 16]);
    let spectrum = calibration.reflectance(&flat_constants(), &flat_sample(5_050, 53_300, 0.0));
    assert!((spectrum.get(band(2)) - 0.45).abs() < 1e-12);
}

#[test]
fn a_plaque_measurement_returns_the_factory_plaque_up_to_resampling_error() {
    // measurement.md section 8: "the forward chain applied to a plaque measurement returns
    // LW, up to resampling error". Hand-made constants shaped like the unit's: FS 399.5 to
    // 698.5 with the 660 nm channel at 657.3, a smooth plaque 0.78 to 0.91, and a
    // cross-talk matrix with 0.975 on the diagonal and the rest of the row spread over the
    // two neighbours.
    let mut fs = [0_u32; 16];
    for (i, slot) in fs.iter_mut().enumerate() {
        *slot = 39_950 + 2_000 * u32::try_from(i).unwrap();
    }
    fs[13] = 65_730;
    let plaque_raw: [i32; 16] =
        std::array::from_fn(|i| 78_000_000 + 8_000_000 * i32::try_from(i).unwrap() / 15);
    let mut cross_talk = [[0_i32; 16]; 16];
    for (i, row) in cross_talk.iter_mut().enumerate() {
        row[i] = 9_750_000;
        if i > 0 {
            row[i - 1] = 125_000;
        }
        if i < 15 {
            row[i + 1] = 125_000;
        }
    }
    let constants = SpectralConstants::new(
        ChannelWavelengths::from_raw(fs).unwrap(),
        PlaqueReflectance::from_raw(plaque_raw).unwrap(),
        CrossTalk::from_raw(cross_talk).unwrap(),
    )
    .unwrap();
    // A white with a channel-dependent count, read again as the sample.
    let counts: [i16; 16] = std::array::from_fn(|i| 2_000 + 1_300 * i16::try_from(i).unwrap());
    let white = ScanAverage {
        counts: PerBand::new(counts.map(f64::from)),
        side_sensor: 53_400.0,
        lamp_time: LampTime::from_units(100.0),
    };
    let calibration = ScanCalibration::from_full_calibration(
        &flat_average(0.0, 490.0, 0.0),
        &flat_average(10.0, 53_000.0, 0.0),
        &white,
        &white,
    );
    let mut sample = flat_sample(0, 53_400, 100.0);
    sample.reading.counts = PerBand::new(counts);
    let spectrum = calibration.reflectance(&constants, &sample);
    for (band, value) in spectrum.by_band() {
        let plaque = constants.plaque().fraction(band);
        assert!((value - plaque).abs() < 5e-3, "{band}: {value} against {plaque}");
    }
}

#[test]
fn the_unused_constants_helpers_agree() {
    assert_eq!(nominal_wavelengths_raw()[15], 70_000);
    assert_eq!(identity_cross_talk_raw()[15][15], 10_000_000);
}

#[test]
fn warm_up_readings_follow_the_vendor_formula() {
    // measurement.md section 5: nw = (5000 - 5 t2 - max(0, 5 t1 - 1000)) / 10 (hand-made
    // cases; the unit's first full read gave 130 with timers not recorded).
    let count = |t1, t2| warmup_reading_count(t1, t2).map(ReadingCount::get);
    assert_eq!(count(0, 0), Some(500)); // the maximum, the largest CS count
    assert_eq!(count(100, 0), Some(500)); // 5 t1 = 500 ms: inside the free first second
    assert_eq!(count(200, 0), Some(500)); // exactly 1000 ms: no credit yet
    assert_eq!(count(400, 100), Some(350)); // (5000 - 500 - 1000) / 10
    assert_eq!(count(0, 3), Some(498)); // 4985 / 10 truncates
    assert_eq!(count(0, 1000), None); // 0 readings
    assert_eq!(count(0, 1100), None); // negative
    assert_eq!(count(65_535, 0), None); // a long-lit lamp
    assert_eq!(count(0, 999), None); // 5 / 10 truncates to 0
    assert_eq!(count(0, 998), Some(1)); // 10 / 10
}

//! The checks a calibration runs: lamp health, the dark reference, the UV filter and the
//! backer.

use std::fmt;

use crate::error::CalibrationError;
use crate::options::{Backer, RequiredDetection, UvIndex};
use crate::spectral::bands::PerBand;
use crate::spectral::calibration::ScanCalibration;
use crate::spectral::constants::{SpectralConstants, UvReferences};
use crate::spectral::lamp_timer::Sample;
use crate::units::Band;

/// A 560 nm white below this fraction of the factory white fails the calibration (the
/// vendor's rule).
pub const LAMP_DIM_FAIL_FRACTION: f64 = 0.65;

/// A 560 nm white below this fraction of the factory white is a warning.
pub const LAMP_DIM_WARN_FRACTION: f64 = 0.70;

/// A white channel below this many raw counts fails the calibration.
pub const SENSOR_CHANNEL_MIN_COUNTS: f64 = 500.0;

/// Lamp usage above this many hours is a warning.
pub const LAMP_LIFE_WARN_HOURS: f64 = 360.0;

/// Divisor of the lamp usage counter `GG 00` to hours: the counter is taken to count
/// seconds (assumed, not verified).
pub const LAMP_USAGE_SECONDS_PER_HOUR: f64 = 3600.0;

/// A band of the dark reference reading above this reflectance, in percent, fails the
/// calibration.
pub const DARK_REFERENCE_MAX_PERCENT: f64 = 2.0;

/// Percent per unit fraction.
const PERCENT_PER_FRACTION: f64 = 100.0;

/// What a health check that did not fail still found worth saying.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HealthWarning {
    /// The lamp's 560 nm white is below 70 % of its factory value.
    LampDim,
    /// The lamp has been on for more than 360 hours.
    LampLife,
}

impl fmt::Display for HealthWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LampDim => f.write_str("lamp brightness below 70 % of its factory value"),
            Self::LampLife => f.write_str("lamp life near or past rating"),
        }
    }
}

/// The health check on a calibration's white:
///
/// - lamp brightness failure: `factory_white_560 * 0.65 > white[560 nm]`;
/// - sensor channel failure: any channel `500.0 > white[c]`;
/// - the warning, as [`health_warning`] finds it.
///
/// A failure is returned in place of the warning, which is found all the same (and a
/// calibration records it before it fails). Warnings never fail a calibration.
///
/// `white_raw` is the raw (not dark subtracted) white mean, `factory_white_560` the `SS`
/// reply and `lamp_usage` the `GG 00` reply.
///
/// # Errors
///
/// [`CalibrationError::LampDim`] on a brightness failure, else
/// [`CalibrationError::SensorChannelLow`] on a sensor channel failure.
pub fn check_health(
    white_raw: &PerBand<f64>,
    factory_white_560: u16,
    lamp_usage: u32,
) -> Result<Option<HealthWarning>, CalibrationError> {
    let white_560 = white_raw[Band::WHITE_BASELINE];
    let factory = f64::from(factory_white_560);
    if factory * LAMP_DIM_FAIL_FRACTION > white_560 {
        return Err(CalibrationError::LampDim);
    }
    if white_raw.values().any(|&counts| SENSOR_CHANNEL_MIN_COUNTS > counts) {
        return Err(CalibrationError::SensorChannelLow);
    }
    Ok(health_warning(white_raw, factory_white_560, lamp_usage))
}

/// The warning of the health check, whether or not the check fails:
///
/// - lamp brightness warning: `factory_white_560 * 0.70 > white[560 nm]`;
/// - lamp life warning: `lamp_usage / 3600.0 > 360.0`.
///
/// If both apply the lamp brightness one is returned. A brightness failure is always a
/// brightness warning too.
#[must_use]
pub fn health_warning(
    white_raw: &PerBand<f64>,
    factory_white_560: u16,
    lamp_usage: u32,
) -> Option<HealthWarning> {
    let white_560 = white_raw[Band::WHITE_BASELINE];
    if f64::from(factory_white_560) * LAMP_DIM_WARN_FRACTION > white_560 {
        Some(HealthWarning::LampDim)
    } else if f64::from(lamp_usage) / LAMP_USAGE_SECONDS_PER_HOUR > LAMP_LIFE_WARN_HOURS {
        Some(HealthWarning::LampLife)
    } else {
        None
    }
}

/// The dark reference check: the lamp-on dark reading, converted like any sample and
/// averaged per band, must read below 2 % in every band.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DarkReference {
    /// The largest band mean, in percent of a perfect diffuser.
    pub max_percent: f64,
    /// The band that mean is in.
    pub band: Band,
}

impl DarkReference {
    /// Converts the samples of the dark reference stream (the header excluded) with the
    /// calibration of the moment and finds the band with the largest mean, in percent.
    /// With no band above -1e9 (only NaN values) the result is band 0 at -1e9 %.
    ///
    /// # Errors
    ///
    /// [`CalibrationError::NoWhiteCalibration`] if there are no samples. Deliberately not
    /// [`CalibrationError::DarkReferenceHigh`], which the specification returns there:
    /// no reading was judged, so "reads above 2 %" would be false. The case cannot arise
    /// in a calibration (a stream without a reading is refused as too short, and the
    /// average of the same stream fails first), so nothing the instrument sees differs.
    pub fn measure(
        calibration: &ScanCalibration,
        constants: &SpectralConstants,
        samples: &[Sample],
    ) -> Result<Self, CalibrationError> {
        if samples.is_empty() {
            return Err(CalibrationError::NoWhiteCalibration);
        }
        let mut band_sum = [0.0_f64; Band::COUNT];
        for sample in samples {
            let spectrum = calibration.reflectance(constants, sample);
            for (sum, (_, value)) in band_sum.iter_mut().zip(spectrum.by_band()) {
                *sum += value;
            }
        }
        let sample_count = samples.len() as f64;
        let mut largest = Self { max_percent: -1e9, band: Band::ALL[0] };
        for (band, &sum) in Band::ALL.into_iter().zip(&band_sum) {
            let mean_percent = PERCENT_PER_FRACTION * sum / sample_count;
            if mean_percent > largest.max_percent {
                largest = Self { max_percent: mean_percent, band };
            }
        }
        Ok(largest)
    }

    /// Whether the reading passes.
    ///
    /// # Errors
    ///
    /// [`CalibrationError::DarkReferenceHigh`] if the largest band mean is above 2.0 %.
    pub fn check(self) -> Result<Self, CalibrationError> {
        if self.max_percent > DARK_REFERENCE_MAX_PERCENT {
            Err(CalibrationError::DarkReferenceHigh)
        } else {
            Ok(self)
        }
    }
}

/// The UV filter detection on a full calibration's first white. Which index means "UV
/// filter in" is assumed, not verified (`UR 01` is labelled "EX", UV excluded), so only the
/// index is reported; it has no effect on the maths.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UvDetection {
    /// The white's R400 / R700 ratio (0 if the 700 nm count is 0).
    pub ratio: f64,
    /// [`UvIndex::One`] if the ratio is nearer `UR 01` than `UR 00`, else
    /// [`UvIndex::Zero`].
    pub index: UvIndex,
}

impl UvDetection {
    /// Detects the filter from the dark-subtracted first white:
    /// `R = white[400 nm] / white[700 nm]` and `index = 1 if |UR0 - R| > |UR1 - R|`.
    #[must_use]
    pub fn of_white(white: &PerBand<f64>, references: &UvReferences) -> Self {
        let last = white[Band::ALL[Band::COUNT - 1]];
        let ratio = if last == 0.0 { 0.0 } else { white[Band::ALL[0]] / last };
        let index = if (references.zero - ratio).abs() > (references.one - ratio).abs() {
            UvIndex::One
        } else {
            UvIndex::Zero
        };
        Self { ratio, index }
    }
}

/// The backer detection: whether a white or a black backer lies under the sheet. It has no
/// effect on the maths.
///
/// `plaque_540` and `backer_540` are the raw 540 nm counts of one reading at the plaque and
/// one at the backer location. The backer is white if `backer >= plaque - backer`, that is
/// `backer >= plaque / 2`, else black.
#[must_use]
pub fn detect_backer(plaque_540: i16, backer_540: i16) -> Backer {
    let plaque = i32::from(plaque_540);
    let backer = i32::from(backer_540);
    if backer >= plaque - backer { Backer::White } else { Backer::Black }
}

/// Checks the detections against what the caller required: the UV filter first, then the
/// backer.
///
/// # Errors
///
/// [`CalibrationError::UvFilterMismatch`] or [`CalibrationError::BackerMismatch`].
pub fn verify_required(
    required: &RequiredDetection,
    uv_index: UvIndex,
    backer: Backer,
) -> Result<(), CalibrationError> {
    if required.uv_index.is_some_and(|wanted| wanted != uv_index) {
        return Err(CalibrationError::UvFilterMismatch);
    }
    if required.backer.is_some_and(|wanted| wanted != backer) {
        return Err(CalibrationError::BackerMismatch);
    }
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::manual_midpoint,
    reason = "tests"
)]
mod tests {
    use super::*;
    use crate::spectral::test_data::{flat_average, flat_constants, flat_sample};

    fn white_with_560(counts: f64) -> PerBand<f64> {
        PerBand::from_fn(|band| if band == Band::WHITE_BASELINE { counts } else { 14_000.0 })
    }

    // The health, backer and dark-reference expectations come from test_dtp70.c's mock
    // instrument tests and measurement.md section 10; the C tests drive them through whole
    // page reads, so the cases here apply the same figures to the functions.

    #[test]
    fn a_dim_lamp_fails() {
        // test_dtp70.c "Health check failure: SS so high that 560 nm < 0.65 SS": SS 25000
        // with a white of about 13500 counts at 560 nm.
        assert_eq!(
            check_health(&white_with_560(13_515.0), 25_000, 4_562),
            Err(CalibrationError::LampDim)
        );
    }

    #[test]
    fn the_brightness_limits_are_exact() {
        // measurement.md section 10.1: SS 15961 fails below 10375 counts and warns below
        // 11173 (0.65 x 15961 = 10374.65, 0.70 x 15961 = 11172.7).
        assert_eq!(
            check_health(&white_with_560(10_374.0), 15_961, 0),
            Err(CalibrationError::LampDim)
        );
        assert_eq!(
            check_health(&white_with_560(10_375.0), 15_961, 0),
            Ok(Some(HealthWarning::LampDim))
        );
        assert_eq!(
            check_health(&white_with_560(11_172.0), 15_961, 0),
            Ok(Some(HealthWarning::LampDim))
        );
        assert_eq!(check_health(&white_with_560(11_173.0), 15_961, 0), Ok(None));
        // The unit's white of 13515 to 13653 passes (the passing case, Confirmed).
        assert_eq!(check_health(&white_with_560(13_515.0), 15_961, 4_562), Ok(None));
    }

    #[test]
    fn the_failure_boundary_is_exclusive() {
        // Hand-made: SS 20000 -> 0.65 SS = 13000 exactly; a white of 13000 does not fail
        // (the rule is "SS * 0.65 > white"). SS * 0.65 is inexact in floating point, so
        // use SS 10000: 6500.0000000000009? check with the same expression.
        let factory = 10_000_u16;
        let limit = f64::from(factory) * LAMP_DIM_FAIL_FRACTION;
        assert!(check_health(&white_with_560(limit), factory, 0).is_ok());
        assert_eq!(
            check_health(&white_with_560(limit.next_down()), factory, 0),
            Err(CalibrationError::LampDim)
        );
    }

    #[test]
    fn a_warning_does_not_fail_and_lamp_dim_wins_over_lamp_life() {
        // test_dtp70.c: "SS 20000, GG > 360 h": 0.65 SS = 13000 <= white (13515..13653) <
        // 0.70 SS = 14000, GG = 360 * 3600 + 1: both warnings, 0x1D (lamp dim) recorded.
        assert_eq!(
            check_health(&white_with_560(13_515.0), 20_000, 360 * 3_600 + 1),
            Ok(Some(HealthWarning::LampDim))
        );
        // test_dtp70.c: "SS 15961, only the lamp life warning" with GG > 360 h.
        assert_eq!(
            check_health(&white_with_560(13_515.0), 15_961, 360 * 3_600 + 1),
            Ok(Some(HealthWarning::LampLife))
        );
    }

    #[test]
    fn lamp_life_is_above_360_hours_exactly() {
        // measurement.md section 10.1: GG / 3600.0 > 360.0 (GG counted 4562 on the unit).
        let white = white_with_560(13_515.0);
        assert_eq!(check_health(&white, 15_961, 360 * 3_600), Ok(None));
        assert_eq!(
            check_health(&white, 15_961, 360 * 3_600 + 1),
            Ok(Some(HealthWarning::LampLife))
        );
        assert_eq!(check_health(&white, 15_961, u32::MAX), Ok(Some(HealthWarning::LampLife)));
    }

    #[test]
    fn a_low_channel_fails_after_the_brightness_check() {
        // measurement.md section 10.1: any channel < 500.0 counts; the failure is 0x0D if
        // brightness fails, else 0x1E.
        let mut white = white_with_560(13_515.0).into_array();
        white[0] = 499.9;
        let white = PerBand::new(white);
        assert_eq!(check_health(&white, 15_961, 0), Err(CalibrationError::SensorChannelLow));
        assert_eq!(check_health(&white, 25_000, 0), Err(CalibrationError::LampDim));
        // 500.0 itself passes.
        let mut white = white.into_array();
        white[0] = 500.0;
        assert_eq!(check_health(&PerBand::new(white), 15_961, 0), Ok(None));
    }

    #[test]
    fn a_nan_white_neither_fails_nor_warns() {
        // Hand-made: NaN compares false everywhere, so nothing fails or warns.
        let white = PerBand::new([f64::NAN; 16]);
        assert_eq!(check_health(&white, 15_961, 0), Ok(None));
    }

    #[test]
    fn warnings_read_as_sentences() {
        assert_eq!(
            HealthWarning::LampDim.to_string(),
            "lamp brightness below 70 % of its factory value"
        );
        assert_eq!(HealthWarning::LampLife.to_string(), "lamp life near or past rating");
    }

    fn dark_calibration() -> ScanCalibration {
        // Dark offset 0, white 10000 counts, reference 0.9: a sample of c counts reads
        // 0.9 c / 10000 in every band.
        ScanCalibration::from_full_calibration(
            &flat_average(0.0, 490.0, 0.0),
            &flat_average(50.0, 53_000.0, 0.0),
            &flat_average(10_000.0, 53_400.0, 0.0),
            &flat_average(10_000.0, 53_400.0, 0.0),
        )
    }

    #[test]
    fn dark_reference_is_the_largest_band_mean_in_percent() {
        // Hand-computed: 100 counts read 0.9 * 100 / 10000 = 0.9 %, within the 2 % limit
        // (measurement.md section 10.2: the unit reads 0.82 %).
        let samples = [flat_sample(100, 53_400, 0.0), flat_sample(100, 53_400, 0.0)];
        let level =
            DarkReference::measure(&dark_calibration(), &flat_constants(), &samples).unwrap();
        assert!((level.max_percent - 0.9).abs() < 1e-12);
        assert_eq!(level.band, Band::ALL[0]);
        assert_eq!(level.check(), Ok(level));
    }

    #[test]
    fn dark_reference_averages_the_samples_per_band() {
        // Hand-computed: channel 5 reads 100 and 300 counts: mean 200 counts = 1.8 %;
        // the other bands read 100 counts, 0.9 %. The largest is band 5.
        let mut high = flat_sample(100, 53_400, 0.0);
        let mut counts = high.reading.counts.into_array();
        counts[5] = 300;
        high.reading.counts = PerBand::new(counts);
        let samples = [flat_sample(100, 53_400, 0.0), high];
        let level =
            DarkReference::measure(&dark_calibration(), &flat_constants(), &samples).unwrap();
        assert!((level.max_percent - 1.8).abs() < 1e-12, "{}", level.max_percent);
        assert_eq!(level.band, Band::ALL[5]);
    }

    #[test]
    fn dark_reference_above_two_percent_fails() {
        // test_dtp70.c "Dark reference reads 3 %": the mock's 0.03 reflectance fails the
        // read. 334 counts read 0.9 * 334 / 10000 = 3.006 %.
        let samples = [flat_sample(334, 53_400, 0.0)];
        let level =
            DarkReference::measure(&dark_calibration(), &flat_constants(), &samples).unwrap();
        assert!((level.max_percent - 3.006).abs() < 1e-9);
        assert_eq!(level.check(), Err(CalibrationError::DarkReferenceHigh));
    }

    #[test]
    fn dark_reference_limit_is_exclusive() {
        // Hand-made: a level of exactly 2.0 % passes, anything above fails.
        let at_limit = DarkReference { max_percent: 2.0, band: Band::ALL[3] };
        assert_eq!(at_limit.check(), Ok(at_limit));
        let above = DarkReference { max_percent: 2.0_f64.next_up(), band: Band::ALL[3] };
        assert_eq!(above.check(), Err(CalibrationError::DarkReferenceHigh));
    }

    #[test]
    fn dark_reference_without_samples_is_an_error() {
        // The C driver reports 0x1F; here it is the failed calibration read.
        assert_eq!(
            DarkReference::measure(&dark_calibration(), &flat_constants(), &[]),
            Err(CalibrationError::NoWhiteCalibration)
        );
    }

    fn white_with_ratio(ratio: f64) -> PerBand<f64> {
        PerBand::from_fn(|band| match band.index() {
            0 => 10_000.0 * ratio,
            15 => 10_000.0,
            _ => 8_000.0,
        })
    }

    #[test]
    fn uv_detection_picks_the_nearer_reference() {
        // measurement.md section 10.3: UR 0.3616 and 0.2220 (UR 00 and UR 01); the unit
        // measured 0.127 to 0.132 and detected index 1 (test_core.c: UV 1 for the mock).
        let references = UvReferences::from_raw(3_616_069, 2_219_724);
        let detection = UvDetection::of_white(&white_with_ratio(0.13), &references);
        assert!((detection.ratio - 0.13).abs() < 1e-12);
        assert_eq!(detection.index, UvIndex::One);
        // Hand-made: 0.36 is nearer UR 00.
        let detection = UvDetection::of_white(&white_with_ratio(0.36), &references);
        assert_eq!(detection.index, UvIndex::Zero);
        // Hand-made: the rule is strict, so a ratio midway between the references is index 0.
        let tie = UvReferences { zero: 0.5, one: 0.25 };
        assert_eq!(UvDetection::of_white(&white_with_ratio(0.375), &tie).index, UvIndex::Zero);
    }

    #[test]
    fn uv_detection_with_a_dark_700_nm_channel_has_ratio_zero() {
        // measurement.md section 10.3: R is 0 if the 700 nm value is 0; 0 is nearer UR 01
        // (0.2220) than UR 00 (0.3616), so the index is 1.
        let references = UvReferences::from_raw(3_616_069, 2_219_724);
        let white = PerBand::from_fn(|band| if band.index() == 15 { 0.0 } else { 9_000.0 });
        let detection = UvDetection::of_white(&white, &references);
        assert_eq!(detection.ratio, 0.0);
        assert_eq!(detection.index, UvIndex::One);
    }

    #[test]
    fn backer_is_white_from_half_the_plaque_count() {
        // measurement.md section 10.4: the unit read 17840 at the plaque and 16347 at
        // ML 03: white.
        assert_eq!(detect_backer(17_840, 16_347), Backer::White);
        // test_dtp70.c "backer 0.8" is white and "backer 0.05" black (the mock's reflectance
        // of the backer area against the plaque).
        assert_eq!(detect_backer(17_840, 800), Backer::Black);
        // Hand-made: b >= w - b, equality is white.
        assert_eq!(detect_backer(100, 50), Backer::White);
        assert_eq!(detect_backer(101, 50), Backer::Black);
        assert_eq!(detect_backer(101, 51), Backer::White);
    }

    #[test]
    fn backer_counts_at_the_extremes_do_not_overflow() {
        // Hand-made: the arithmetic is in i32 on i16 counts.
        assert_eq!(detect_backer(i16::MAX, i16::MIN), Backer::Black);
        assert_eq!(detect_backer(i16::MIN, i16::MAX), Backer::White);
        assert_eq!(detect_backer(i16::MAX, i16::MAX), Backer::White);
    }

    #[test]
    fn required_detections_are_verified_uv_first() {
        // measurement.md section 10.5: a mismatch fails with the UV error (0x48) before the
        // backer error (0x47); test_dtp70.c: "black backer required" fails the read.
        let none = RequiredDetection::default();
        assert_eq!(verify_required(&none, UvIndex::One, Backer::White), Ok(()));
        let backer_black = RequiredDetection { uv_index: None, backer: Some(Backer::Black) };
        assert_eq!(
            verify_required(&backer_black, UvIndex::One, Backer::White),
            Err(CalibrationError::BackerMismatch)
        );
        assert_eq!(verify_required(&backer_black, UvIndex::One, Backer::Black), Ok(()));
        let uv_zero = RequiredDetection { uv_index: Some(UvIndex::Zero), backer: None };
        assert_eq!(
            verify_required(&uv_zero, UvIndex::One, Backer::White),
            Err(CalibrationError::UvFilterMismatch)
        );
        let both = RequiredDetection { uv_index: Some(UvIndex::Zero), backer: Some(Backer::Black) };
        assert_eq!(
            verify_required(&both, UvIndex::One, Backer::White),
            Err(CalibrationError::UvFilterMismatch)
        );
        assert_eq!(verify_required(&both, UvIndex::Zero, Backer::Black), Ok(()));
    }
}

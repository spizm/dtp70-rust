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

/// A 560 nm white below this fraction of the factory white fails the calibration. Taken
/// as given, not varied on the instrument.
pub const LAMP_DIM_FAIL_FRACTION: f64 = 0.65;

/// A 560 nm white below this fraction of the factory white is a warning.
pub const LAMP_DIM_WARN_FRACTION: f64 = 0.70;

/// A white channel below this many raw counts fails the calibration.
pub const SENSOR_CHANNEL_MIN_COUNTS: f64 = 500.0;

/// Lamp usage above this many hours is a warning.
pub const LAMP_LIFE_WARN_HOURS: f64 = 360.0;

/// Divisor of the lamp usage counter `GG 00` to hours: the counter counts seconds of
/// lamp-on time.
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
    /// calibration of the moment and finds the band with the largest mean, in percent (the
    /// first such band if several share it).
    ///
    /// # Errors
    ///
    /// [`CalibrationError::DarkReferenceNotFinite`] if a band's mean is NaN or infinite,
    /// naming the first such band: a non-finite mean cannot be judged against the limit.
    ///
    /// [`CalibrationError::NoWhiteCalibration`] if there are no samples. Deliberately not
    /// [`CalibrationError::DarkReferenceHigh`]: no reading was judged, so "reads above
    /// 2 %" would be false. The case cannot arise in a calibration (a stream without a
    /// reading is refused as too short, and the average of the same stream fails first).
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
        let means = PerBand::new(band_sum).map(|sum| PERCENT_PER_FRACTION * sum / sample_count);
        if let Some((band, _)) = means.iter().find(|(_, mean)| !mean.is_finite()) {
            return Err(CalibrationError::DarkReferenceNotFinite { band });
        }
        // Every mean is finite, so `>` orders them. A later band replaces the largest only
        // if strictly greater, so the first band wins a tie.
        let [first, rest @ ..] = Band::ALL.map(|band| (band, means[band]));
        let (band, max_percent) =
            rest.into_iter().fold(
                first,
                |largest, candidate| {
                    if candidate.1 > largest.1 { candidate } else { largest }
                },
            );
        Ok(Self { max_percent, band })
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

/// The UV filter detection on a full calibration's first white. Index 1 is UV excluded
/// (`UR 01` is labelled "EX"), index 0 UV included. Only the index is reported; it has no
/// effect on the maths.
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
    use crate::spectral::test_data::{flat_average, flat_sample};
    use crate::test_support::flat_spectral_constants;

    fn white_with_560(counts: f64) -> PerBand<f64> {
        PerBand::from_fn(|band| if band == Band::WHITE_BASELINE { counts } else { 14_000.0 })
    }

    #[test]
    fn a_dim_lamp_fails() {
        // SS 25000, so high that a white of about 13500 counts at 560 nm is under 0.65 SS.
        assert_eq!(
            check_health(&white_with_560(13_515.0), 25_000, 4_562),
            Err(CalibrationError::LampDim)
        );
    }

    #[test]
    fn the_brightness_limits_are_exact() {
        // SS 15961 fails below 10375 counts and warns below 11173 (0.65 x 15961 =
        // 10374.65, 0.70 x 15961 = 11172.7).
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
        // The unit's white of 13515 to 13653 passes (the passing case).
        assert_eq!(check_health(&white_with_560(13_515.0), 15_961, 4_562), Ok(None));
    }

    #[test]
    fn the_failure_boundary_is_exclusive() {
        // The rule is "SS * 0.65 > white". With SS 10000 the product rounds to 6500.0
        // exactly in f64, so a white of exactly 6500 counts does not fail and the next
        // double below it does.
        let factory = 10_000_u16;
        assert!(check_health(&white_with_560(6_500.0), factory, 0).is_ok());
        assert_eq!(
            check_health(&white_with_560(6_500.0_f64.next_down()), factory, 0),
            Err(CalibrationError::LampDim)
        );
    }

    #[test]
    fn a_warning_does_not_fail_and_lamp_dim_wins_over_lamp_life() {
        // SS 20000 and GG over 360 h: 0.65 SS = 13000 <= white (13515..13653) < 0.70 SS =
        // 14000, GG = 360 * 3600 + 1: both warnings apply, and LampDim is the one given.
        assert_eq!(
            check_health(&white_with_560(13_515.0), 20_000, 360 * 3_600 + 1),
            Ok(Some(HealthWarning::LampDim))
        );
        // SS 15961 with GG over 360 h: only the lamp life warning.
        assert_eq!(
            check_health(&white_with_560(13_515.0), 15_961, 360 * 3_600 + 1),
            Ok(Some(HealthWarning::LampLife))
        );
    }

    #[test]
    fn lamp_life_is_above_360_hours_exactly() {
        // GG / 3600.0 > 360.0 (GG counted 4562 on the unit).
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
        // Any channel < 500.0 counts fails: with LampDim if the brightness fails too, else
        // with SensorChannelLow.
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
        // (the unit reads 0.82 %).
        let samples = [flat_sample(100, 53_400, 0.0), flat_sample(100, 53_400, 0.0)];
        let level =
            DarkReference::measure(&dark_calibration(), &flat_spectral_constants(), &samples)
                .unwrap();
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
            DarkReference::measure(&dark_calibration(), &flat_spectral_constants(), &samples)
                .unwrap();
        assert!((level.max_percent - 1.8).abs() < 1e-12, "{}", level.max_percent);
        assert_eq!(level.band, Band::ALL[5]);
    }

    #[test]
    fn dark_reference_above_two_percent_fails() {
        // A dark reference of about 3 % fails: 334 counts read 0.9 * 334 / 10000 =
        // 3.006 %.
        let samples = [flat_sample(334, 53_400, 0.0)];
        let level =
            DarkReference::measure(&dark_calibration(), &flat_spectral_constants(), &samples)
                .unwrap();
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
    fn a_dark_reference_that_is_not_a_number_fails() {
        // Hand-made: a lamp-off dark of NaN counts makes every band's mean NaN, which
        // must fail rather than pass the 2 % limit (NaN compares false with it).
        let calibration = ScanCalibration::from_full_calibration(
            &flat_average(f64::NAN, 490.0, 0.0),
            &flat_average(50.0, 53_000.0, 0.0),
            &flat_average(10_000.0, 53_400.0, 0.0),
            &flat_average(10_000.0, 53_400.0, 0.0),
        );
        let samples = [flat_sample(100, 53_400, 0.0)];
        assert_eq!(
            DarkReference::measure(&calibration, &flat_spectral_constants(), &samples),
            Err(CalibrationError::DarkReferenceNotFinite { band: Band::ALL[0] })
        );
    }

    #[test]
    fn dark_reference_without_samples_is_an_error() {
        // No reading to judge: the driver reports NoWhiteCalibration.
        assert_eq!(
            DarkReference::measure(&dark_calibration(), &flat_spectral_constants(), &[]),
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
        // The unit's UR 00 and UR 01 are 0.3616 and 0.2220; its white measured 0.127 to
        // 0.132, which is index 1.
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
        // R is 0 if the 700 nm value is 0; 0 is nearer UR 01
        // (0.2220) than UR 00 (0.3616), so the index is 1.
        let references = UvReferences::from_raw(3_616_069, 2_219_724);
        let white = PerBand::from_fn(|band| if band.index() == 15 { 0.0 } else { 9_000.0 });
        let detection = UvDetection::of_white(&white, &references);
        assert_eq!(detection.ratio, 0.0);
        assert_eq!(detection.index, UvIndex::One);
    }

    #[test]
    fn backer_is_white_from_half_the_plaque_count() {
        // The unit read 17840 at the plaque and 16347 at ML 03: white.
        assert_eq!(detect_backer(17_840, 16_347), Backer::White);
        // A backer area reading 0.05 of the plaque is black.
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
        // A mismatch fails with UvFilterMismatch before BackerMismatch; a required black
        // backer that is not detected fails.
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

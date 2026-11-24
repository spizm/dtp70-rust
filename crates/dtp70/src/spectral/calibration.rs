//! The calibration state and its maths, and the conversion of a sample to reflectance.
//!
//! A full calibration measures a lamp-off dark `F`, a lamp-on dark `BR` (the dark
//! reference) and two whites `W0`, `W1` on the plaque; [`ScanCalibration::from_full_calibration`]
//! turns them into the state a page reads with. A mid-page update measures a new `BR` and
//! white `Wn` and refreshes it ([`ScanCalibration::update`]). Every reading is converted
//! with [`ScanCalibration::reflectance`].
//!
//! The short names are the notation of the formulas: `F` dark offset, `BR` raw dark
//! reference, `BA` dark reference without offset, `WR` raw white, `WA` white without
//! offset, `LC` lamp coefficient, `acw` plaque reflectance in channel space, `q` lamp
//! indicator ratio.

use std::collections::VecDeque;

use crate::error::CalibrationError;
use crate::protocol::command::ReadingCount;
use crate::spectral::bands::{PerBand, Spectrum};
use crate::spectral::constants::{SpectralConstants, nominal_wavelengths};
use crate::spectral::interpolate::{self, Row};
use crate::spectral::lamp_timer::{LampTime, Sample};
use crate::units::Band;

/// A difference or divisor whose magnitude is not above this is not divided by.
const MIN_DIVISOR: f64 = 1e-9;

/// `|1 - q|` below this means the lamp indicator did not change between the whites: no lamp
/// correction.
const LAMP_RATIO_MIN_CHANGE: f64 = 1e-12;

/// Whites kept in the deque; the oldest is dropped when a new one would exceed it.
pub const MAX_WHITES: usize = 32;

/// The whites of the full calibration, retired one by each of the first updates.
const FULL_CALIBRATION_WHITES: u8 = 2;

/// An update drops the oldest whites while more than this many remain and the deque
/// spans more lamp time than [`WHITE_WINDOW_MS`].
const MIN_WHITES: usize = 2;

/// The deque keeps the whites of this much lamp time, ms.
const WHITE_WINDOW_MS: f64 = 30_000.0;

/// An update puts the lamp model on the side sensor while the newest white was read less
/// than this long after the lamp came on, ms, and on the lamp timer after.
const SIDE_SENSOR_MODEL_MS: f64 = 40_000.0;

/// The lamp on-time the warm-up tops up to, ms.
const WARMUP_TARGET_MS: i32 = 5_000;

/// Lamp on-time before the dark reads that earns no warm-up credit, ms.
const WARMUP_FREE_MS: i32 = 1_000;

/// One reading at the 100 readings/s sample rate, ms.
const READING_MS: i32 = 10;

/// Milliseconds per lamp timer unit, as an integer for the warm-up formula.
const WARMUP_MS_PER_UNIT: i32 = 5;

/// The mean of the readings of a stream (the header excluded): per channel counts, side
/// sensor and unwrapped lamp time. No dark subtraction unless noted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScanAverage {
    /// The mean counts of each channel.
    pub counts: PerBand<f64>,
    /// The mean side sensor, counts.
    pub side_sensor: f64,
    /// The mean lamp time.
    pub lamp_time: LampTime,
}

impl ScanAverage {
    /// The mean of the samples of a stream.
    ///
    /// # Errors
    ///
    /// [`CalibrationError::NoWhiteCalibration`] if there are no samples.
    pub fn of_samples(samples: &[Sample]) -> Result<Self, CalibrationError> {
        if samples.is_empty() {
            return Err(CalibrationError::NoWhiteCalibration);
        }
        let mut counts = [0.0_f64; Band::COUNT];
        let mut side_sensor = 0.0;
        let mut lamp_time = 0.0;
        for sample in samples {
            for (sum, &count) in counts.iter_mut().zip(sample.reading.counts.values()) {
                *sum += f64::from(count);
            }
            side_sensor += f64::from(sample.reading.side_sensor);
            lamp_time += sample.lamp_time.units();
        }
        let sample_count = samples.len() as f64;
        Ok(Self {
            counts: PerBand::new(counts.map(|sum| sum / sample_count)),
            side_sensor: side_sensor / sample_count,
            lamp_time: LampTime::from_units(lamp_time / sample_count),
        })
    }

    /// The average with `dark_offset` subtracted from the counts; side sensor and lamp
    /// time are unchanged.
    #[must_use]
    pub fn minus_dark(&self, dark_offset: &PerBand<f64>) -> Self {
        Self { counts: PerBand::from_fn(|band| self.counts[band] - dark_offset[band]), ..*self }
    }

    fn indicator(&self, indicator: LampIndicator) -> f64 {
        match indicator {
            LampIndicator::SideSensor => self.side_sensor,
            LampIndicator::Timer => self.lamp_time.units(),
        }
    }
}

/// What the lamp model takes as the lamp's state: the side sensor, or the lamp timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LampIndicator {
    /// The side sensor (word 16 of a reading), which follows the lamp's output.
    SideSensor,
    /// The lamp timer (word 17), time since the lamp came on.
    Timer,
}

impl LampIndicator {
    fn of_sample(self, sample: &Sample) -> f64 {
        match self {
            Self::SideSensor => f64::from(sample.reading.side_sensor),
            Self::Timer => sample.lamp_time.units(),
        }
    }
}

/// The lamp model: per channel a coefficient `LC` and an indicator of the lamp's state.
/// Refitted at every calibration from the oldest white `F` and the newest white `B`
/// (dark subtracted):
///
/// - `q = B.indicator / F.indicator` (1 if `F`'s indicator is 0);
/// - `LC[c] = (1 - B.counts[c] / F.counts[c]) / (1 - q)`, or 0 (no lamp correction) if
///   `|1 - q| < 1e-12` or `F.counts[c]` is 0.
///
/// The factory `LC` is not used.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LampModel {
    indicator: LampIndicator,
    compensation: PerBand<f64>,
    ratio: f64,
}

impl LampModel {
    /// Fits the model to the oldest and newest white of the deque.
    #[must_use]
    pub fn fit(indicator: LampIndicator, oldest: &ScanAverage, newest: &ScanAverage) -> Self {
        let oldest_indicator = oldest.indicator(indicator);
        let ratio = if oldest_indicator == 0.0 {
            1.0
        } else {
            newest.indicator(indicator) / oldest_indicator
        };
        let compensation = PerBand::from_fn(|band| {
            if (1.0 - ratio).abs() < LAMP_RATIO_MIN_CHANGE || oldest.counts[band] == 0.0 {
                0.0
            } else {
                (1.0 - newest.counts[band] / oldest.counts[band]) / (1.0 - ratio)
            }
        });
        Self { indicator, compensation, ratio }
    }

    /// What the model takes as the lamp's state.
    #[must_use]
    pub const fn indicator(&self) -> LampIndicator {
        self.indicator
    }

    /// The coefficient `LC` of each channel.
    #[must_use]
    pub const fn compensation(&self) -> &PerBand<f64> {
        &self.compensation
    }

    /// The ratio `q` of the newest white's indicator to the oldest's.
    #[must_use]
    pub const fn ratio(&self) -> f64 {
        self.ratio
    }
}

/// The dark and white means of a calibration, per channel, in counts. Two terms that
/// sound alike: the **dark offset** is what a channel reads with no light at all (the zero
/// subtracted from every reading); the **dark reference** is what it reads with the lamp
/// on at the dark reference location, about 1 % of white.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DarkAndWhiteMeans {
    /// `F`: the dark offset.
    dark_offset: PerBand<f64>,
    /// `BR`: the dark reference, lamp on, raw.
    dark_reference_raw: PerBand<f64>,
    /// `BA`: `BR - F`.
    dark_reference_actual: PerBand<f64>,
    /// `WR`: the white plaque, lamp on, raw.
    white_raw: PerBand<f64>,
    /// `WA`: `WR - F`.
    white_actual: PerBand<f64>,
}

impl DarkAndWhiteMeans {
    /// The means of a full calibration: `F` the lamp-off dark, `BR` the lamp-on dark
    /// reference, `WR` the first white (raw).
    #[must_use]
    pub fn from_full_calibration(
        lamp_off_dark: &PerBand<f64>,
        lamp_on_dark: &PerBand<f64>,
        first_white: &PerBand<f64>,
    ) -> Self {
        Self {
            dark_offset: *lamp_off_dark,
            dark_reference_raw: *lamp_on_dark,
            dark_reference_actual: PerBand::from_fn(|band| {
                lamp_on_dark[band] - lamp_off_dark[band]
            }),
            white_raw: *first_white,
            white_actual: PerBand::from_fn(|band| first_white[band] - lamp_off_dark[band]),
        }
    }

    /// The means after a mid-page update, from the full calibration's (`self`, `b0`) and
    /// the update's new raw dark reference `BR` and raw white `WR`. The dark reference and
    /// the plaque are assumed to keep the offset-free values of the full calibration,
    /// scaled by the change of the lamp's span, and the new dark offset is the mean of what
    /// the two readings imply. Per channel, `b1` being the result:
    ///
    /// - `s = (b1.WR - b1.BR) / (b0.WR - b0.BR)`, or 1 if `|b0.WR - b0.BR| <= 1e-9`;
    /// - `b1.WA = s * b0.WA`, `b1.BA = s * b0.BA`;
    /// - `b1.F = 0.5 * ((b1.BR - b1.BA) + (b1.WR - b1.WA))`, their mean.
    ///
    /// Only `b1.F` is used by the conversion.
    #[must_use]
    pub fn updated(&self, dark_reference_raw: &PerBand<f64>, white_raw: &PerBand<f64>) -> Self {
        let span_ratio = PerBand::from_fn(|band| {
            let full_span = self.white_raw[band] - self.dark_reference_raw[band];
            if full_span.abs() > MIN_DIVISOR {
                (white_raw[band] - dark_reference_raw[band]) / full_span
            } else {
                1.0
            }
        });
        let white_actual = PerBand::from_fn(|band| span_ratio[band] * self.white_actual[band]);
        let dark_reference_actual =
            PerBand::from_fn(|band| span_ratio[band] * self.dark_reference_actual[band]);
        Self {
            dark_offset: PerBand::from_fn(|band| {
                f64::midpoint(
                    dark_reference_raw[band] - dark_reference_actual[band],
                    white_raw[band] - white_actual[band],
                )
            }),
            dark_reference_raw: *dark_reference_raw,
            dark_reference_actual,
            white_raw: *white_raw,
            white_actual,
        }
    }

    /// `F`: the dark offset subtracted from every reading, counts.
    #[must_use]
    pub const fn dark_offset(&self) -> &PerBand<f64> {
        &self.dark_offset
    }

    /// `BR`: the dark reference, lamp on, raw, counts.
    #[must_use]
    pub const fn dark_reference_raw(&self) -> &PerBand<f64> {
        &self.dark_reference_raw
    }

    /// `WR`: the white plaque, lamp on, raw, counts.
    #[must_use]
    pub const fn white_raw(&self) -> &PerBand<f64> {
        &self.white_raw
    }
}

/// The white plaque means (dark subtracted), oldest first: at most 32, never empty. Every
/// reading is normalised to the oldest; the reference lamp state advances only when the
/// oldest is retired.
#[derive(Debug, Clone, PartialEq)]
pub struct WhiteDeque {
    oldest: ScanAverage,
    later: VecDeque<ScanAverage>,
    to_retire: u8,
}

impl WhiteDeque {
    fn new(first: ScanAverage, second: ScanAverage) -> Self {
        Self { oldest: first, later: VecDeque::from([second]), to_retire: FULL_CALIBRATION_WHITES }
    }

    /// The oldest white, the reference of the white scaling.
    #[must_use]
    pub const fn oldest(&self) -> &ScanAverage {
        &self.oldest
    }

    /// The newest white.
    #[must_use]
    pub fn newest(&self) -> &ScanAverage {
        self.later.back().unwrap_or(&self.oldest)
    }

    /// The number of whites, at least one.
    #[must_use]
    pub fn count(&self) -> usize {
        1 + self.later.len()
    }

    /// Drops the oldest white. Does nothing if only one remains.
    fn retire_oldest(&mut self) {
        if let Some(next) = self.later.pop_front() {
            self.oldest = next;
        }
    }

    /// Retires one of the full calibration's whites, if any are left to retire.
    fn retire_full_calibration_white(&mut self) {
        if self.to_retire > 0 {
            self.retire_oldest();
            self.to_retire -= 1;
        }
    }

    /// Appends a white, dropping the oldest first if the deque is full, then drops the
    /// oldest while more than two remain and the deque spans more than 30 s of lamp time.
    fn push_and_trim(&mut self, white: ScanAverage) {
        if self.count() >= MAX_WHITES {
            self.retire_oldest();
        }
        self.later.push_back(white);
        while self.count() > MIN_WHITES
            && self.newest().lamp_time.milliseconds_since(self.oldest.lamp_time) > WHITE_WINDOW_MS
        {
            self.retire_oldest();
        }
    }
}

/// The calibration state of a page read: what [`reflectance`](Self::reflectance) needs to
/// convert a sample.
#[derive(Debug, Clone, PartialEq)]
pub struct ScanCalibration {
    /// `b0`: from the full calibration.
    full: DarkAndWhiteMeans,
    /// `b1`: current, re-estimated by every update; its dark offset is the one subtracted.
    current: DarkAndWhiteMeans,
    whites: WhiteDeque,
    lamp: LampModel,
}

impl ScanCalibration {
    /// The state after a full calibration, from the means of its four reads, all raw:
    /// `lamp_off_dark` (`F`), `lamp_on_dark` (`BR`) and the two whites.
    ///
    /// Both dark sets take `F`, `BR` and `WR = W0`; the deque holds `[W0 - F, W1 - F]`
    /// (channels dark subtracted; side sensor and lamp time unchanged); the lamp model is
    /// on the side sensor and fitted to the two whites. The first white dark subtracted,
    /// which the UV filter detection uses, is [`oldest_white`](Self::oldest_white).
    #[must_use]
    pub fn from_full_calibration(
        lamp_off_dark: &ScanAverage,
        lamp_on_dark: &ScanAverage,
        first_white: &ScanAverage,
        second_white: &ScanAverage,
    ) -> Self {
        let means = DarkAndWhiteMeans::from_full_calibration(
            &lamp_off_dark.counts,
            &lamp_on_dark.counts,
            &first_white.counts,
        );
        let whites = WhiteDeque::new(
            first_white.minus_dark(&lamp_off_dark.counts),
            second_white.minus_dark(&lamp_off_dark.counts),
        );
        let lamp = LampModel::fit(LampIndicator::SideSensor, whites.oldest(), whites.newest());
        Self { full: means, current: means, whites, lamp }
    }

    /// The first step of a mid-page update: retires one of the full calibration's two
    /// whites, if any are left. The update's dark reference check, which comes next, uses
    /// the state as this leaves it.
    pub fn retire_full_calibration_white(&mut self) {
        self.whites.retire_full_calibration_white();
    }

    /// The rest of a mid-page update, from the new raw dark reference mean `BR` (lamp on,
    /// at the dark reference) and the new raw white mean `Wn`:
    ///
    /// 1. the dark offset is re-estimated ([`DarkAndWhiteMeans::updated`]);
    /// 2. `Wn - b1.F` joins the deque, which then drops the oldest whites beyond 32 and
    ///    while more than two remain and it spans over 30 s of lamp time;
    /// 3. the lamp model goes on the side sensor if `Wn` was read less than 40 s after the
    ///    lamp came on (`5 ms * Wn.lamp_time < 40000 ms`), else on the lamp timer, and is
    ///    refitted to the oldest and newest white.
    pub fn update(&mut self, lamp_on_dark: &ScanAverage, white: &ScanAverage) {
        self.current = self.full.updated(&lamp_on_dark.counts, &white.counts);
        self.whites.push_and_trim(white.minus_dark(self.current.dark_offset()));
        let indicator = if white.lamp_time.milliseconds() < SIDE_SENSOR_MODEL_MS {
            LampIndicator::SideSensor
        } else {
            LampIndicator::Timer
        };
        self.lamp = LampModel::fit(indicator, self.whites.oldest(), self.whites.newest());
    }

    /// The oldest white (dark subtracted): the reference every sample is normalised to.
    #[must_use]
    pub const fn oldest_white(&self) -> &ScanAverage {
        self.whites.oldest()
    }

    /// The white deque.
    #[must_use]
    pub const fn whites(&self) -> &WhiteDeque {
        &self.whites
    }

    /// The lamp model in force.
    #[must_use]
    pub const fn lamp_model(&self) -> &LampModel {
        &self.lamp
    }

    /// The dark offset subtracted from every sample (`b1.F`).
    #[must_use]
    pub const fn dark_offset(&self) -> &PerBand<f64> {
        self.current.dark_offset()
    }

    /// The dark and white means of the full calibration (`b0`).
    #[must_use]
    pub const fn full_means(&self) -> &DarkAndWhiteMeans {
        &self.full
    }

    /// The current dark and white means (`b1`).
    #[must_use]
    pub const fn current_means(&self) -> &DarkAndWhiteMeans {
        &self.current
    }

    /// The reflectance of one sample, 16 bands at 400 to 700 nm, as a fraction.
    ///
    /// With `F` the oldest white of the deque, `LC` the lamp coefficients, `dark` the
    /// current dark offset and `acw` the plaque reference in channel space, per channel c:
    ///
    /// 1. dark subtraction: `d = S[c] - dark[c]`;
    /// 2. lamp correction: `d' = d / (1 - LC[c] * (1 - s / ref))`, with `s` the sample's
    ///    side sensor or lamp time and `ref` the oldest white's (the divisor is 1 if `ref`
    ///    is 0; `d` is left as it is if the divisor's magnitude is not above 1e-9);
    /// 3. white scaling: `r[c] = d' * acw[c] / F.counts[c]` (0 if `F.counts[c]` is 0).
    ///
    /// Then per band k: `rn[k] = interpolate(FS, r, 400 + 20 k)` (actual to nominal grid,
    /// clamped at 0) and `R[k] = sum over c of CT[k][c] * rn[c]`. The lamp factor
    /// normalises every sample to the oldest white's lamp state and passes the newest white
    /// through exactly.
    #[must_use]
    pub fn reflectance(&self, constants: &SpectralConstants, sample: &Sample) -> Spectrum {
        let indicator = self.lamp.indicator();
        let sample_indicator = indicator.of_sample(sample);
        let reference_indicator = self.whites.oldest().indicator(indicator);
        let reference_white = &self.whites.oldest().counts;

        let channel_reflectance: Row = PerBand::from_fn(|band| {
            let mut counts = f64::from(sample.reading.counts[band]) - self.dark_offset()[band];
            let mut lamp_divisor = 1.0;
            if reference_indicator != 0.0 {
                lamp_divisor = 1.0
                    - self.lamp.compensation()[band]
                        * (1.0 - sample_indicator / reference_indicator);
            }
            if lamp_divisor.abs() > MIN_DIVISOR {
                counts /= lamp_divisor;
            }
            if reference_white[band] == 0.0 {
                0.0
            } else {
                counts * constants.plaque_channel_reference()[band] / reference_white[band]
            }
        })
        .into_array();

        let nominal_grid = nominal_wavelengths();
        let actual_grid = constants.wavelengths().as_array();
        let nominal_reflectance: Row = nominal_grid.map(|nominal_nm| {
            interpolate::interpolate(actual_grid, &channel_reflectance, nominal_nm)
        });

        let cross_talk = constants.cross_talk();
        Spectrum::new(Band::ALL.map(|output| {
            let mut sum = 0.0;
            for (input, &reflectance) in Band::ALL.into_iter().zip(&nominal_reflectance) {
                sum += cross_talk.coefficient(output, input) * reflectance;
            }
            sum
        }))
    }
}

/// The number of warm-up readings (`CS n`, readings discarded) before the whites: it tops
/// the lamp's on-time up to 5 s, crediting on-time before the dark reads beyond the first
/// second. With `t1` the raw lamp timer of the first `CS 1` (before the dark reads) and
/// `t2` that of the `CS 1` on the plaque, 5 ms units, in integer arithmetic (the division
/// truncates):
///
/// `n = (5000 - 5 t2 - max(0, 5 t1 - 1000)) / 10`
///
/// `None` if that is zero or negative. Never more than 500, the largest `CS` count.
#[must_use]
pub fn warmup_reading_count(timer_start: u16, timer_plaque: u16) -> Option<ReadingCount> {
    let credited_ms = (WARMUP_MS_PER_UNIT * i32::from(timer_start) - WARMUP_FREE_MS).max(0);
    let readings = (WARMUP_TARGET_MS - WARMUP_MS_PER_UNIT * i32::from(timer_plaque) - credited_ms)
        / READING_MS;
    ReadingCount::new(u16::try_from(readings).ok()?).ok()
}

#[cfg(test)]
mod tests;

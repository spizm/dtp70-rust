//! The full calibration, and the steps it shares with the mid-page update.

use log::{debug, info};

use super::location::move_to_calibration_location;
use super::{
    BackerCheck, CALIBRATION_READINGS, Calibration, HealthCheck, PageCalibration,
    RecalibrationSchedule, UvFilterCheck, WHITE_PAIR_GAP,
};
use crate::error::{Error, MeasurementError};
use crate::instrument::Instrument;
use crate::operator::Operator;
use crate::options::{Backer, UvIndex};
use crate::protocol::command::{LampMode, Location, ReadingCount, SampleRate, UvRatioIndex};
use crate::session::check_abort;
use crate::spectral::{
    DarkReference, PerBand, Reading, Sample, ScanAverage, ScanCalibration, UvDetection,
    UvReferences, check_health, detect_backer, health_warning, verify_required,
    warmup_reading_count,
};
use crate::transport::{Clock, Transport};
use crate::units::{Band, HeadSpeed};

/// A `CS 25` averaged, with its samples kept for a dark reference check.
#[derive(Debug)]
pub(super) struct AveragedReading {
    pub(super) average: ScanAverage,
    pub(super) samples: Vec<Sample>,
}

impl PageCalibration {
    /// The full calibration, then the row head speed and the start of the recalibration
    /// schedule, then the check of what the read requires the calibration to detect.
    /// **Moves the head** (to the calibration locations, where it is left: at the backer
    /// check location). Run before row 0 (after `ML 00`) and before a row when the lamp
    /// went off.
    ///
    /// In order:
    ///
    /// 1. `MR`; `SR 100`; `CS 1` (the lamp timer `t1`).
    /// 2. The darks at the dark reference: [the calibration
    ///    move](super::location::move_to_calibration_location) to `ML 02`; `LM 00`,
    ///    `CS 25` (the lamp-off dark `F`); `LM 01`, `CS 25` (the lamp-on dark `BR`, its
    ///    samples kept).
    /// 3. An abort check.
    /// 4. The whites at the plaque: the calibration move to `ML 01`; `CS 1` (`t2`); the
    ///    warm-up `CS n` if [`warmup_reading_count`] asks for one (readings discarded);
    ///    `CS 25` (`W0`); a 1 s pause; `CS 25` (`W1`).
    /// 5. The health check on the raw `W1`: `SS`, `GG 00`.
    /// 6. The calibration state ([`ScanCalibration::from_full_calibration`]).
    /// 7. The UV filter detection on `W0 - F`: `UR 00`, `UR 01`.
    /// 8. The backer detection: `CS 1` at the plaque (the head is there already: nothing
    ///    else sent), the calibration move to `ML 03`, `CS 1`.
    /// 9. The dark reference check on the `BR` samples.
    ///
    /// Then `HS row_speed` (if not in force), the recalibration schedule starts, the
    /// lamp-off events are collected (clearing the lamp-off flag), and the UV filter and
    /// the backer are checked against what the read requires.
    ///
    /// [`CalibrationInfo`](super::CalibrationInfo) records each step's result as it
    /// comes, also when a later step fails. A warning of the health check is recorded and
    /// does not fail.
    ///
    /// # Errors
    ///
    /// The first error: a command's or stream's, an abort, a health failure
    /// ([`CalibrationError::LampDim`](crate::error::CalibrationError::LampDim),
    /// [`CalibrationError::SensorChannelLow`](crate::error::CalibrationError::SensorChannelLow)),
    /// the dark reference check's
    /// ([`CalibrationError::DarkReferenceHigh`](crate::error::CalibrationError::DarkReferenceHigh),
    /// [`CalibrationError::DarkReferenceNotFinite`](crate::error::CalibrationError::DarkReferenceNotFinite)),
    /// then [`CalibrationError::UvFilterMismatch`](crate::error::CalibrationError::UvFilterMismatch)
    /// or [`CalibrationError::BackerMismatch`](crate::error::CalibrationError::BackerMismatch).
    pub(crate) fn calibrate_full<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        operator: &mut impl Operator,
        row_speed: HeadSpeed,
    ) -> Result<Calibration, Error> {
        let (state, uv_index, backer) = self.run_full_calibration(instrument, operator)?;
        instrument.set_head_speed(row_speed)?;
        let schedule = RecalibrationSchedule::start(
            instrument.now(),
            self.initial_interval_s,
            self.max_interval_s,
        );
        self.collect_lamp_off_events(instrument);
        verify_required(&self.required, uv_index, backer).inspect_err(|error| {
            debug!(
                "dtp70: {error}: detected UV {uv_index:?} and {backer:?} backer, required {:?}",
                self.required
            );
        })?;
        Ok(Calibration { state, spectral: self.spectral, schedule })
    }

    fn run_full_calibration<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        operator: &mut impl Operator,
    ) -> Result<(ScanCalibration, UvIndex, Backer), Error> {
        info!("dtp70: calibrating (full): MR; SR 100; CS 1 (t1)");
        instrument.reset()?;
        instrument.set_sample_rate(SampleRate::PerSecond100)?;
        let timer_start = self.single_reading(instrument, operator)?.lamp_timer;

        info!("dtp70: dark reference: ML 02; lamp-off and lamp-on CS 25");
        move_to_calibration_location(instrument, Location::DarkReference)?;
        instrument.set_lamp_mode(LampMode::Off)?;
        let lamp_off_dark = self.averaged_reading(instrument, operator)?.average;
        instrument.set_lamp_mode(LampMode::On)?;
        let lamp_on_dark = self.averaged_reading(instrument, operator)?;

        check_abort(instrument, operator)?;

        info!("dtp70: white: ML 01; CS 1 (t2); warm-up CS n; CS 25; 1 s; CS 25");
        move_to_calibration_location(instrument, Location::Plaque)?;
        let timer_plaque = self.single_reading(instrument, operator)?.lamp_timer;
        let warmup = warmup_reading_count(timer_start, timer_plaque);
        self.info.warmup_readings = warmup;
        debug!(
            "dtp70: lamp timer t1 {timer_start} t2 {timer_plaque} -> warm-up CS {}",
            warmup.map_or(0, ReadingCount::get)
        );
        if let Some(count) = warmup {
            self.scan_stationary(instrument, operator, count)?;
        }
        let first_white = self.averaged_reading(instrument, operator)?.average;
        instrument.sleep(WHITE_PAIR_GAP);
        let second_white = self.averaged_reading(instrument, operator)?.average;

        info!("dtp70: health check: SS?, GG 00?");
        self.check_health(instrument, &second_white.counts)?;

        let state = ScanCalibration::from_full_calibration(
            &lamp_off_dark,
            &lamp_on_dark.average,
            &first_white,
            &second_white,
        );
        log_lamp_model(&state);

        info!("dtp70: UV filter check: UR 00?, UR 01?");
        let uv_index = self.detect_uv_filter(instrument, &state.oldest_white().counts)?;

        info!("dtp70: backer check: ML 01 CS 1; ML 03 CS 1");
        let backer = self.detect_backer(instrument, operator)?;

        self.check_dark_reference(&state, &lamp_on_dark.samples)?;
        self.info.full_calibrations = self.info.full_calibrations.saturating_add(1);
        Ok((state, uv_index, backer))
    }

    /// `CS 1` at the head's position: its reading.
    pub(super) fn single_reading<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        operator: &mut impl Operator,
    ) -> Result<Reading, Error> {
        let stream = self.scan_stationary(instrument, operator, ReadingCount::new(1)?)?;
        let first =
            stream.samples.first().ok_or(MeasurementError::StreamTooShort { records: 1 })?;
        Ok(first.reading)
    }

    /// `CS 25` at the head's position, averaged (the header excluded).
    pub(super) fn averaged_reading<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        operator: &mut impl Operator,
    ) -> Result<AveragedReading, Error> {
        let count = ReadingCount::new(CALIBRATION_READINGS)?;
        let stream = self.scan_stationary(instrument, operator, count)?;
        let average = ScanAverage::of_samples(&stream.samples)?;
        Ok(AveragedReading { average, samples: stream.samples })
    }

    /// The health check: `SS` and `GG 00`, then [`check_health`] on the raw white. The
    /// result is recorded; a warning is counted and logged, whether or not the check
    /// fails, and never fails it.
    pub(super) fn check_health<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        white_raw: &PerBand<f64>,
    ) -> Result<(), Error> {
        let factory_white_560 = instrument.white_baseline()?;
        let lamp_usage = instrument.lamp_usage()?;
        let white_560_counts = white_raw[Band::WHITE_BASELINE];
        let verdict = check_health(white_raw, factory_white_560, lamp_usage);
        debug!(
            "dtp70: health check: 560 nm {white_560_counts:.0} counts, SS {factory_white_560}, \
             GG {lamp_usage} -> {verdict:?}"
        );
        if let Some(warning) = health_warning(white_raw, factory_white_560, lamp_usage) {
            self.info.warnings = self.info.warnings.saturating_add(1);
            self.info.last_warning = Some(warning);
            info!("dtp70: calibration warning: {warning}");
        }
        self.info.health = Some(HealthCheck {
            factory_white_560,
            lamp_usage,
            white_560_counts,
            verdict: verdict.clone(),
        });
        verdict.map(|_| ()).map_err(Error::from)
    }

    /// The UV filter detection on the dark-subtracted first white: `UR 00`, `UR 01`
    /// (queried again; a failure fails the calibration), then [`UvDetection::of_white`].
    fn detect_uv_filter<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        first_white: &PerBand<f64>,
    ) -> Result<UvIndex, Error> {
        let zero = instrument.uv_ratio(UvRatioIndex::Zero)?;
        let one = instrument.uv_ratio(UvRatioIndex::One)?;
        let references = UvReferences::from_raw(zero, one);
        let detection = UvDetection::of_white(first_white, &references);
        let nearer = match detection.index {
            UvIndex::Zero => "UR 00 (UV included)",
            UvIndex::One => "UR 01 (UV excluded)",
        };
        info!(
            "dtp70: UV filter detection: white R400/R700 {:.4}, nearer {nearer} (UR 00 {:.4}, \
             UR 01 {:.4})",
            detection.ratio, references.zero, references.one
        );
        self.info.uv_filter = Some(UvFilterCheck { detection, references });
        Ok(detection.index)
    }

    /// The backer detection: `CS 1` at the plaque, `CS 1` at the backer check location,
    /// their 540 nm counts compared ([`detect_backer`]). **Moves the head.**
    fn detect_backer<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        operator: &mut impl Operator,
    ) -> Result<Backer, Error> {
        move_to_calibration_location(instrument, Location::Plaque)?;
        let plaque_540_counts = self.single_reading(instrument, operator)?.counts[Band::ALIGNMENT];
        move_to_calibration_location(instrument, Location::Backer)?;
        let backer_540_counts = self.single_reading(instrument, operator)?.counts[Band::ALIGNMENT];
        let backer = detect_backer(plaque_540_counts, backer_540_counts);
        info!(
            "dtp70: backer detection: 540 nm {plaque_540_counts} at the plaque, \
             {backer_540_counts} at ML 03 -> {backer:?}"
        );
        self.info.backer = Some(BackerCheck { plaque_540_counts, backer_540_counts, backer });
        Ok(backer)
    }

    /// The dark reference check: the lamp-on dark samples (at most 25) converted with
    /// `state`, every band's mean at most 2 %. The result is recorded.
    pub(super) fn check_dark_reference(
        &mut self,
        state: &ScanCalibration,
        samples: &[Sample],
    ) -> Result<(), Error> {
        let kept = samples.get(..usize::from(CALIBRATION_READINGS)).unwrap_or(samples);
        let level = DarkReference::measure(state, &self.spectral, kept)?;
        self.info.dark_reference = Some(level);
        debug!(
            "dtp70: dark reference reads up to {:.2} % (band {} nm)",
            level.max_percent,
            level.band.wavelength_nm()
        );
        level.check()?;
        Ok(())
    }
}

/// Logs the lamp model a calibration fitted.
pub(super) fn log_lamp_model(state: &ScanCalibration) {
    let model = state.lamp_model();
    debug!(
        "dtp70: lamp model on the {:?}, q {:.6}, LC[560 nm] {:.4} ({} whites)",
        model.indicator(),
        model.ratio(),
        model.compensation()[Band::WHITE_BASELINE],
        state.whites().count()
    );
}

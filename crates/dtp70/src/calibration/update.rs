//! The mid-page update and when it is due.

use std::time::Duration;

use log::{debug, info};

use super::full::log_lamp_model;
use super::location::move_to_calibration_location;
use super::{Calibration, PageCalibration};
use crate::error::Error;
use crate::instrument::Instrument;
use crate::operator::Operator;
use crate::protocol::command::{Location, SampleRate};
use crate::spectral::ScanCalibration;
use crate::transport::{Clock, Transport};
use crate::units::HeadSpeed;

/// The recalibration interval grows by this much after every update, up to `RecalTime`,
/// seconds.
pub(crate) const RECALIBRATION_INTERVAL_STEP_S: f64 = 3.0;

/// Whether an update is due is checked after every this many rows.
pub(crate) const RECALIBRATION_CHECK_ROWS: usize = 2;

/// Milliseconds per second, for whole host milliseconds to seconds.
const MS_PER_S: f64 = 1000.0;

/// When the next mid-page update is due, on the host clock.
///
/// At the end of a full calibration the interval is `InitRecalTime` (0 s by default)
/// and its cap `RecalTime` (12 s). An update is due when more than the interval has
/// passed since the end of the last calibration; after each update the interval grows by
/// 3 s, up to the cap. With the defaults the intervals are 0, 3, 6, 9, 12, 12, ... s.
///
/// The host clock is read in whole milliseconds (truncated), and the times since the
/// full calibration are computed in seconds as differences of `f64`, so that a decision
/// near the boundary is reproducible from the clock readings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RecalibrationSchedule {
    /// The host clock at the end of the full calibration, whole ms: the timer's origin.
    timer_start_ms: u128,
    /// The host clock at the end of the last calibration, whole ms.
    last_calibration_ms: u128,
    /// The current interval, s.
    interval_s: f64,
    /// The largest interval, s.
    max_interval_s: f64,
}

/// The host clock in whole milliseconds, truncated.
fn whole_ms(now: Duration) -> u128 {
    now.as_millis()
}

impl RecalibrationSchedule {
    /// The schedule after a full calibration that ended at `now`, with the first interval
    /// and the cap in seconds.
    #[must_use]
    pub(crate) fn start(now: Duration, initial_interval_s: f64, max_interval_s: f64) -> Self {
        let now_ms = whole_ms(now);
        Self {
            timer_start_ms: now_ms,
            last_calibration_ms: now_ms,
            interval_s: initial_interval_s,
            max_interval_s,
        }
    }

    /// Seconds from the timer's origin to `time_ms`.
    fn elapsed_s(&self, time_ms: u128) -> f64 {
        time_ms.saturating_sub(self.timer_start_ms) as f64 / MS_PER_S
    }

    /// Whether the check is made after a row: when the rows scanned since the page start
    /// are a multiple of [`RECALIBRATION_CHECK_ROWS`], and never after the last row (an
    /// update there would only cost time, and its failure would fail a page fully read).
    /// With rows counted from 1, the check follows the 2nd, 4th, 6th ... row.
    #[must_use]
    pub(crate) const fn checks_after_row(rows_scanned: usize, rows: usize) -> bool {
        rows_scanned.is_multiple_of(RECALIBRATION_CHECK_ROWS) && rows_scanned < rows
    }

    /// Seconds since the end of the last calibration at `now`.
    #[must_use]
    pub(crate) fn since_last_s(&self, now: Duration) -> f64 {
        self.elapsed_s(whole_ms(now)) - self.elapsed_s(self.last_calibration_ms)
    }

    /// Whether an update is due at `now`: more than the interval since the end of the last
    /// calibration.
    #[must_use]
    pub(crate) fn is_due(&self, now: Duration) -> bool {
        self.since_last_s(now) > self.interval_s
    }

    /// The current interval, s.
    #[must_use]
    pub(crate) const fn interval_s(&self) -> f64 {
        self.interval_s
    }

    /// When the last calibration ended, on the host clock, in whole ms.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn last_calibration(&self) -> Duration {
        Duration::from_millis(u64::try_from(self.last_calibration_ms).unwrap_or(u64::MAX))
    }

    /// Records an update that ended at `now`: the next interval runs from then, and grows
    /// by [`RECALIBRATION_INTERVAL_STEP_S`] up to the cap.
    pub(crate) fn updated(&mut self, now: Duration) {
        self.last_calibration_ms = whole_ms(now);
        if self.max_interval_s > self.interval_s {
            self.interval_s += RECALIBRATION_INTERVAL_STEP_S;
            if self.interval_s > self.max_interval_s {
                self.interval_s = self.max_interval_s;
            }
        }
    }
}

impl PageCalibration {
    /// The mid-page update, if more than the schedule's interval has passed since the last
    /// calibration; then `HS row_speed` (if not in force) and the schedule moves on.
    /// Returns whether an update ran. Nothing is sent if none is due. **Moves the head**
    /// (to the dark reference and the plaque, where it is left).
    ///
    /// In order:
    ///
    /// 1. `MR`.
    /// 2. One of the full calibration's two whites is retired, if any are left.
    /// 3. The calibration move to `ML 02`; `CS 25` (the new lamp-on dark `BR`; the lamp
    ///    stays on); the dark reference check on its samples, with the dark offset and lamp
    ///    model of the calibration in force and the whites as step 2 left them.
    /// 4. The calibration move to `ML 01`; `SR 100`; `CS 25` (the new white `Wn`).
    /// 5. The health check on the raw `Wn`: `SS`, `GG 00`.
    /// 6. The state is updated ([`ScanCalibration::update`]).
    ///
    /// No lamp-off dark, no UV or backer detection. On an error the calibration in force
    /// is left as it was (the page cannot go on with it anyway).
    ///
    /// # Errors
    ///
    /// The first error: a command's or stream's, a health failure, the dark reference
    /// check's.
    pub(crate) fn update_if_due<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        operator: &mut impl Operator,
        calibration: &mut Calibration,
        row_speed: HeadSpeed,
    ) -> Result<bool, Error> {
        let now = instrument.now();
        let schedule = calibration.schedule;
        debug!(
            "dtp70: recal check: {:.2} s since the last, interval {:.1} s",
            schedule.since_last_s(now),
            schedule.interval_s()
        );
        if !schedule.is_due(now) {
            return Ok(false);
        }
        calibration.state = self.run_update(instrument, operator, &calibration.state)?;
        instrument.set_head_speed(row_speed)?;
        calibration.schedule.updated(instrument.now());
        Ok(true)
    }

    fn run_update<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        operator: &mut impl Operator,
        current: &ScanCalibration,
    ) -> Result<ScanCalibration, Error> {
        info!("dtp70: calibrating (update): MR; ML 02 CS 25; ML 01 SR 100 CS 25; SS?, GG 00?");
        instrument.reset()?;
        let mut state = current.clone();
        state.retire_full_calibration_white();

        move_to_calibration_location(instrument, Location::DarkReference)?;
        let lamp_on_dark = self.averaged_reading(instrument, operator)?;
        self.check_dark_reference(&state, &lamp_on_dark.samples)?;

        move_to_calibration_location(instrument, Location::Plaque)?;
        instrument.set_sample_rate(SampleRate::PerSecond100)?;
        let white = self.averaged_reading(instrument, operator)?.average;

        self.check_health(instrument, &white.counts)?;
        state.update(&lamp_on_dark.average, &white);
        log_lamp_model(&state);
        self.info.updates = self.info.updates.saturating_add(1);
        Ok(state)
    }
}

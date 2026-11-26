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

/// The recalibration interval grows by this much after every update, up to `RecalTime`.
const RECALIBRATION_INTERVAL_STEP: Duration = Duration::from_secs(3);

/// Whether an update is due is checked after every this many rows.
const RECALIBRATION_CHECK_ROWS: usize = 2;

/// When the next mid-page update is due, on the host clock.
///
/// At the end of a full calibration the interval is `InitRecalTime` (0 s by default)
/// and its cap `RecalTime` (12 s). An update is due when more than the interval has
/// passed since the end of the last calibration; after each update the interval grows by
/// 3 s, up to the cap. With the defaults the intervals are 0, 3, 6, 9, 12, 12, ... s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RecalibrationSchedule {
    /// The host clock at the end of the last calibration.
    last_calibration: Duration,
    /// The current interval.
    interval: Duration,
    /// The largest interval.
    max_interval: Duration,
}

impl RecalibrationSchedule {
    /// The schedule after a full calibration that ended at `now`, with the first interval
    /// and the cap.
    #[must_use]
    pub(crate) const fn start(
        now: Duration,
        initial_interval: Duration,
        max_interval: Duration,
    ) -> Self {
        Self { last_calibration: now, interval: initial_interval, max_interval }
    }

    /// Whether the check is made after a row: when the rows scanned since the page start
    /// are a multiple of [`RECALIBRATION_CHECK_ROWS`], and never after the last row (an
    /// update there would only cost time, and its failure would fail a page fully read).
    /// With rows counted from 1, the check follows the 2nd, 4th, 6th ... row.
    #[must_use]
    pub(crate) const fn checks_after_row(rows_scanned: usize, rows: usize) -> bool {
        rows_scanned.is_multiple_of(RECALIBRATION_CHECK_ROWS) && rows_scanned < rows
    }

    /// The time since the end of the last calibration at `now`.
    #[must_use]
    pub(crate) const fn since_last(&self, now: Duration) -> Duration {
        now.saturating_sub(self.last_calibration)
    }

    /// Whether an update is due at `now`: more than the interval since the end of the last
    /// calibration.
    #[must_use]
    pub(crate) fn is_due(&self, now: Duration) -> bool {
        self.since_last(now) > self.interval
    }

    /// The current interval.
    #[must_use]
    pub(crate) const fn interval(&self) -> Duration {
        self.interval
    }

    /// When the last calibration ended, on the host clock.
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn last_calibration(&self) -> Duration {
        self.last_calibration
    }

    /// Records an update that ended at `now`: the next interval runs from then, and grows
    /// by [`RECALIBRATION_INTERVAL_STEP`] up to the cap.
    pub(crate) fn updated(&mut self, now: Duration) {
        self.last_calibration = now;
        if self.max_interval > self.interval {
            self.interval =
                self.interval.saturating_add(RECALIBRATION_INTERVAL_STEP).min(self.max_interval);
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
            "recal check: {:?} since the last, interval {:?}",
            schedule.since_last(now),
            schedule.interval()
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
        info!("calibrating (update): MR; ML 02 CS 25; ML 01 SR 100 CS 25; SS?, GG 00?");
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

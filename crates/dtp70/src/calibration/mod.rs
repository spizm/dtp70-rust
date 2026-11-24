//! Calibration constants, calibration scans, full and mid-page calibration.
//!
//! - [`load_constants`] reads the per-instrument constants at start-up into a
//!   [`LoadedConstants`] report; [`LoadedConstants::usable`] gives the
//!   [`CalibrationConstants`] a page needs, or the reason a sheet hold is refused.
//! - [`PageCalibration`] is the calibration side of one page read: the lamp clock that
//!   every stationary (`CS`) and moving (`MS`) scan of the page goes through
//!   ([`PageCalibration::scan_stationary`], [`PageCalibration::scan_moving`]), the lamp
//!   cool-down, the full calibration ([`PageCalibration::calibrate_full`]) and the
//!   mid-page update ([`PageCalibration::update_if_due`]), and the record of what the
//!   calibrations found ([`CalibrationInfo`]).
//! - [`Calibration`] is the calibration in force: it converts every sample of the page to
//!   reflectance and carries the recalibration schedule ([`RecalibrationSchedule`]).
//!
//! The calibrations leave the head at their last calibration location, since the page
//! read's next step moves it anyway. `HS`, `LM` and `SR` are sent only when the
//! instrument record does not know them to be in force, and are not restored afterwards:
//! `MR`, the first command of every calibration, makes all three unknown, so the `SR 100`
//! after it, the first `HS 1000` and `LM 0`, `LM 1` are always sent.
//!
//! The lamp cool-down and the lamp timer wrap have never run on the instrument.

mod constants;
mod full;
mod info;
mod location;
mod stream;
mod update;

#[cfg(test)]
mod tests;

pub(crate) use constants::load_constants;
pub use constants::{CalibrationConstants, LoadedConstants};
pub use info::{BackerCheck, CalibrationInfo, HealthCheck, UvFilterCheck};
pub(crate) use update::RecalibrationSchedule;

use std::time::Duration;

use crate::instrument::Instrument;
use crate::options::{Options, RequiredDetection, Tolerance};
use crate::spectral::{LampTimer, Sample, ScanCalibration, SpectralConstants, Spectrum};
use crate::transport::{Clock, Transport};

/// Readings of each dark and white read of a calibration (`CS 25`).
pub(crate) const CALIBRATION_READINGS: u16 = 25;

/// Pause between the two whites of a full calibration.
pub(crate) const WHITE_PAIR_GAP: Duration = Duration::from_millis(1000);

/// The calibration side of one page read: the lamp clock of the page's `CS` and `MS`
/// streams, the conversion constants, what the read requires the calibration to detect,
/// the recalibration tolerances, and the record of what the calibrations found.
///
/// Create it at the start of a page read, once the sheet is gripped and reverse moves are
/// allowed ([`start`](Self::start)); run every `CS` and `MS` of the page through it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PageCalibration {
    spectral: SpectralConstants,
    required: RequiredDetection,
    initial_interval_s: f64,
    max_interval_s: f64,
    timer: LampTimer,
    info: CalibrationInfo,
}

impl PageCalibration {
    /// The calibration side of a new page read. The lamp timer starts a new epoch at the
    /// page's first stream and its count of unexpected restarts is cleared; a lamp-off
    /// event or lamp change recorded before is forgotten, as is the count of lamp-off
    /// events. Sends nothing.
    pub(crate) fn start<T: Transport, C: Clock>(
        instrument: &mut Instrument<T, C>,
        constants: &CalibrationConstants,
        options: &Options,
    ) -> Self {
        let mut timer = LampTimer::new();
        timer.begin_epoch();
        timer.clear_restarts();
        instrument.take_lamp_epoch_pending();
        instrument.take_lamp_off_events_in_read();
        Self {
            spectral: *constants.spectral(),
            required: options.required,
            initial_interval_s: options.tolerances.get(Tolerance::InitRecalTime),
            max_interval_s: options.tolerances.get(Tolerance::RecalTime),
            timer,
            info: CalibrationInfo::default(),
        }
    }

    /// What the calibrations of the page found so far (also after a failure).
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn info(&self) -> &CalibrationInfo {
        &self.info
    }

    /// Ends the page: the record of what the calibrations found, with the lamp-off events
    /// not yet collected added. Sends nothing.
    pub(crate) fn finish<T: Transport, C: Clock>(
        mut self,
        instrument: &mut Instrument<T, C>,
    ) -> CalibrationInfo {
        self.collect_lamp_off_events(instrument);
        self.info
    }

    /// Restarts of the lamp timer that the driver did not cause, since the page start: a
    /// row whose scan saw one fails with [`CalibrationError::LampReset`](crate::error::CalibrationError::LampReset).
    #[must_use]
    pub(crate) const fn unexpected_restarts(&self) -> u32 {
        self.timer.unexpected_restarts()
    }

    /// Whether the lamp went off (event 5) since the page start or the last full
    /// calibration: a row then starts with a full calibration if the lamp mode is on.
    #[must_use]
    #[expect(
        clippy::unused_self,
        reason = "the page's lamp-off record, kept in the instrument record where events land"
    )]
    pub(crate) fn lamp_went_off<T: Transport, C: Clock>(
        &self,
        instrument: &Instrument<T, C>,
    ) -> bool {
        instrument.mechanism().lamp_off_events_in_read() > 0
    }

    /// Adds the lamp-off events seen since they were last collected to the record, and
    /// clears the instrument record's count (the lamp-off flag).
    fn collect_lamp_off_events<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
    ) {
        let events = instrument.take_lamp_off_events_in_read();
        self.info.lamp_off_events = self.info.lamp_off_events.saturating_add(events);
    }
}

/// The calibration in force on a page: the state from the last full calibration and the
/// updates since, the conversion constants, and the recalibration schedule. Made by
/// [`PageCalibration::calibrate_full`]; refreshed by [`PageCalibration::update_if_due`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Calibration {
    state: ScanCalibration,
    spectral: SpectralConstants,
    schedule: RecalibrationSchedule,
}

impl Calibration {
    /// The reflectance of a sample, 16 bands at 400 to 700 nm, as fractions (see
    /// [`ScanCalibration::reflectance`]).
    #[must_use]
    pub(crate) fn reflectance(&self, sample: &Sample) -> Spectrum {
        self.state.reflectance(&self.spectral, sample)
    }

    /// The calibration state (dark offsets, whites, lamp model).
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn state(&self) -> &ScanCalibration {
        &self.state
    }

    /// When the next mid-page update is due.
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn schedule(&self) -> &RecalibrationSchedule {
        &self.schedule
    }
}

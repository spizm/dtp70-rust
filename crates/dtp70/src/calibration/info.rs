//! What the calibrations of a page read found.

use std::time::Duration;

use crate::error::CalibrationError;
use crate::options::Backer;
use crate::protocol::command::ReadingCount;
use crate::spectral::{DarkReference, HealthWarning, UvDetection, UvReferences};

/// What the calibrations of a page read found: kept up to date as the read goes on, so
/// after a failed read it holds what was found up to the failure. A count covers the
/// page; the checks are from its most recent calibration.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CalibrationInfo {
    /// Full calibrations that succeeded.
    pub full_calibrations: u32,
    /// Mid-page updates that succeeded.
    pub updates: u32,
    /// The last health check, at every calibration.
    pub health: Option<HealthCheck>,
    /// Calibrations whose health check warned (a warning does not fail the read).
    pub warnings: u32,
    /// The last warning.
    pub last_warning: Option<HealthWarning>,
    /// The last dark reference check, at every calibration.
    pub dark_reference: Option<DarkReference>,
    /// The last UV filter detection, at full calibrations only.
    pub uv_filter: Option<UvFilterCheck>,
    /// The last backer detection, at full calibrations only.
    pub backer: Option<BackerCheck>,
    /// The warm-up `CS` of the last full calibration; `None` if it needed none.
    pub warmup_readings: Option<ReadingCount>,
    /// Lamp cool-downs (a stream header above 50 C).
    pub cooldown_waits: u32,
    /// Lamp-off events (token 5) seen during the read.
    pub lamp_off_events: u32,
}

/// A health check: the queried factory values, the white it judged, and its verdict.
#[derive(Debug, Clone, PartialEq)]
pub struct HealthCheck {
    /// `SS`: the factory 560 nm white count.
    pub factory_white_560: u16,
    /// `GG 00`: the lamp usage counter, the lamp's on time.
    pub lamp_usage: Duration,
    /// The raw (not dark subtracted) mean 560 nm white count judged, counts.
    pub white_560_counts: f64,
    /// Passed, passed with a warning, or failed.
    pub verdict: Result<Option<HealthWarning>, CalibrationError>,
}

/// A UV filter detection and the factory ratios it compared with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UvFilterCheck {
    /// The white's R400 / R700 ratio and the index it is nearer.
    pub detection: UvDetection,
    /// `UR 00` and `UR 01`, read again for the detection.
    pub references: UvReferences,
}

/// A backer detection and the two readings it compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackerCheck {
    /// The raw 540 nm count of one reading at the plaque (`ML 01`).
    pub plaque_540_counts: i16,
    /// The raw 540 nm count of one reading at the backer check location (`ML 03`).
    pub backer_540_counts: i16,
    /// The backer detected.
    pub backer: Backer,
}

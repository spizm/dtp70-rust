//! Stream records and the maths from raw counts to reflectance.
//!
//! Everything here is pure: no transport, no clock, no instrument. The instrument returns
//! 16 channel counts, a lamp monitor and a lamp timer per reading; the host turns them
//! into reflectance. This module holds
//!
//! - [`record`]: the 40-byte `CS`/`MS` stream records, parsed ([`Reading`],
//!   [`StreamHeader`], [`MeasurementStream`]);
//! - [`lamp_timer`]: the unwrap of the 16-bit lamp timer into a monotonic [`LampTime`];
//! - [`constants`]: the factory constants the conversion needs, validated from their wire
//!   values ([`SpectralConstants`]);
//! - [`calibration`]: the calibration state and its maths ([`ScanCalibration`]: dark
//!   offsets, whites, lamp model) and the conversion of a [`Sample`] to a [`Spectrum`];
//! - [`checks`]: the health, dark-reference, UV-filter and backer evaluations;
//! - [`bands`]: [`PerBand`] and [`Spectrum`].
//!
//! Reflectance is a fraction (0 to 1) throughout; only the dark-reference check works in
//! percent. Wavelengths are nm. Channel `c` has the nominal wavelength 400 + 20 c nm and
//! the actual wavelength the constant `FS` gives. The formulas keep the operand order of
//! the golden numerics: the colour values depend on it to several decimals.

pub mod bands;
pub mod calibration;
pub mod checks;
pub mod constants;
mod interpolate;
pub mod lamp_timer;
pub mod record;

pub use bands::{PerBand, Spectrum};
pub use calibration::{
    DarkAndWhiteMeans, LampIndicator, LampModel, ScanAverage, ScanCalibration, WhiteDeque,
    warmup_reading_count,
};
pub use checks::{
    DarkReference, HealthWarning, UvDetection, check_health, detect_backer, health_warning,
    verify_required,
};
pub use constants::{
    ChannelWavelengths, CrossTalk, PlaqueReflectance, SpectralConstants, UvReferences,
};
pub use lamp_timer::{LampTime, LampTimer, Sample};
pub use record::{MeasurementStream, Reading, StreamHeader};

#[cfg(test)]
mod test_data;

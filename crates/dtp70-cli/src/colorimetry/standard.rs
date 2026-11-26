//! The X-Rite reflective calibration standards and the conversion between
//! them.
//!
//! The reflective calibration standards of X-Rite and Gretag-Macbeth
//! instruments (XRDI, GMDI, XRGA) differ by a small gain and wavelength
//! shift.
//!
//! Derived from `ArgyllCMS` `spectro/xrga.c`, Copyright 2016 Graeme W. Gill
//! (GPL version 2 or later): the conversion table and the interpolation are
//! Argyll's, here the unpolarised case of `xspec_convert_xrga()`.

use std::fmt;
use std::str::FromStr;

use thiserror::Error;

use dtp70::spectral::PerBand;

use super::{Nanometres, lagrange_cubic};

/// The wavelength at which a conversion gain is given.
const GAIN_REFERENCE: Nanometres = Nanometres::new(550.0);

/// A reflective calibration standard: `--calstd XRDI`, `XRGA` or `GMDI`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, clap::ValueEnum)]
pub enum CalibrationStandard {
    /// The historical X-Rite standard. The DTP70 is taken to measure to
    /// this one, as the other X-Rite DTP instruments do (assumed, not
    /// verified), and Argyll's default is to leave it unconverted.
    #[default]
    #[value(name = "XRDI", help = "The instrument's own, unconverted")]
    Xrdi,
    /// The current X-Rite standard.
    #[value(name = "XRGA", help = "The current X-Rite standard")]
    Xrga,
    /// The historical Gretag-Macbeth standard.
    #[value(name = "GMDI", help = "The Gretag-Macbeth standard")]
    Gmdi,
}

impl CalibrationStandard {
    /// The standard the instrument's readings are taken to be in.
    pub(crate) const INSTRUMENT: Self = Self::Xrdi;

    /// The name as a `.ti3` `DEVCALSTD` keyword holds it.
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Xrdi => "XRDI",
            Self::Gmdi => "GMDI",
            Self::Xrga => "XRGA",
        }
    }
}

impl fmt::Display for CalibrationStandard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A name that is none of XRDI, XRGA, GMDI.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown calibration standard {0:?}: use XRDI, XRGA or GMDI")]
pub struct UnknownCalibrationStandard(pub String);

impl FromStr for CalibrationStandard {
    type Err = UnknownCalibrationStandard;

    /// Parses `XRDI`, `GMDI` or `XRGA` in any case.
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        [Self::Xrdi, Self::Gmdi, Self::Xrga]
            .into_iter()
            .find(|standard| standard.as_str().eq_ignore_ascii_case(name))
            .ok_or_else(|| UnknownCalibrationStandard(name.to_owned()))
    }
}

/// One conversion, from Argyll's table.
struct Conversion {
    /// Destination gain at 550 nm.
    gain_at_550: f64,
    /// Change of the gain per nm of destination wavelength.
    gain_slope_per_nm: f64,
    /// Source wavelength minus destination wavelength.
    source_shift: Nanometres,
}

/// The unpolarised conversion from one standard to a different one.
const fn conversion(from: CalibrationStandard, to: CalibrationStandard) -> Option<Conversion> {
    use CalibrationStandard::{Gmdi, Xrdi, Xrga};
    let (gain_at_550, gain_slope_per_nm, source_shift_nm) = match (from, to) {
        (Xrdi, Gmdi) => (1.000_046, -0.000_050, -1.400_568),
        (Xrdi, Xrga) => (1.000_005, -0.000_025, -0.400_084),
        (Gmdi, Xrdi) => (1.000_046, 0.000_050, 1.400_568),
        (Gmdi, Xrga) => (1.000_015, 0.000_025, 1.000_207),
        (Xrga, Xrdi) => (1.000_005, 0.000_025, 0.400_084),
        (Xrga, Gmdi) => (1.000_015, -0.000_025, -1.000_207),
        (Xrdi, Xrdi) | (Gmdi, Gmdi) | (Xrga, Xrga) => return None,
    };
    Some(Conversion {
        gain_at_550,
        gain_slope_per_nm,
        source_shift: Nanometres::new(source_shift_nm),
    })
}

/// Converts a spectrum: each destination band is the source spectrum at the
/// shifted wavelength (cubic Lagrange, extrapolated at the ends) times a gain
/// that varies linearly with wavelength. The scale of the values does not
/// matter and the result is not clamped.
pub(super) fn convert(
    source: &PerBand<f64>,
    from: CalibrationStandard,
    to: CalibrationStandard,
) -> PerBand<f64> {
    let Some(parameters) = conversion(from, to) else {
        return *source;
    };
    PerBand::from_fn(|band| {
        let destination = Nanometres::from(band);
        let gain = parameters.gain_at_550
            + (destination - GAIN_REFERENCE).get() * parameters.gain_slope_per_nm;
        gain * lagrange_cubic(source, destination + parameters.source_shift)
    })
}

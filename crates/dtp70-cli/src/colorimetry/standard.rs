//! The X-Rite reflective calibration standards and the conversion between
//! them.
//!
//! The reflective calibration standards of X-Rite and Gretag-Macbeth
//! instruments (XRDI, GMDI, XRGA) differ by a small gain and wavelength
//! shift. The conversion values are inferred from X-Rite's own routines.
//!
//! Derived from `ArgyllCMS` `spectro/xrga.c`, Copyright 2016 Graeme W. Gill
//! (GPL version 2 or later): the conversion table and the interpolation are
//! Argyll's, here the unpolarised case of `xspec_convert_xrga()`.

use std::fmt;
use std::str::FromStr;

use thiserror::Error;

use super::{BAND_COUNT, BAND_SPACING_NM, FIRST_BAND_NM, LAST_BAND_NM, lagrange_cubic};

/// The wavelength at which a conversion gain is given, nm.
const GAIN_REFERENCE_NM: f64 = 550.0;

/// A reflective calibration standard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CalibrationStandard {
    /// The historical X-Rite standard. The DTP70 is taken to measure to
    /// this one, as the other X-Rite DTP instruments do (assumed, not
    /// verified), and Argyll's default is to leave it unconverted.
    #[default]
    Xrdi,
    /// The historical Gretag-Macbeth standard.
    Gmdi,
    /// The current X-Rite standard.
    Xrga,
}

impl CalibrationStandard {
    /// The standard the instrument's readings are taken to be in.
    pub const INSTRUMENT: Self = Self::Xrdi;

    /// The name as a `.ti3` `DEVCALSTD` keyword holds it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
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
    /// Source wavelength minus destination wavelength, nm.
    source_shift_nm: f64,
}

/// The unpolarised conversion from one standard to a different one.
const fn conversion(from: CalibrationStandard, to: CalibrationStandard) -> Option<Conversion> {
    use CalibrationStandard::{Gmdi, Xrdi, Xrga};
    let (gain_at_550_nm, gain_slope_per_nm, source_shift_nm) = match (from, to) {
        (Xrdi, Gmdi) => (1.000_046, -0.000_050, -1.400_568),
        (Xrdi, Xrga) => (1.000_005, -0.000_025, -0.400_084),
        (Gmdi, Xrdi) => (1.000_046, 0.000_050, 1.400_568),
        (Gmdi, Xrga) => (1.000_015, 0.000_025, 1.000_207),
        (Xrga, Xrdi) => (1.000_005, 0.000_025, 0.400_084),
        (Xrga, Gmdi) => (1.000_015, -0.000_025, -1.000_207),
        (Xrdi, Xrdi) | (Gmdi, Gmdi) | (Xrga, Xrga) => return None,
    };
    Some(Conversion { gain_at_550: gain_at_550_nm, gain_slope_per_nm, source_shift_nm })
}

/// Converts a spectrum: each destination band is the source spectrum at the
/// shifted wavelength (cubic Lagrange, extrapolated at the ends) times a gain
/// that varies linearly with wavelength. The scale of the values does not
/// matter and the result is not clamped.
pub(super) fn convert(
    source: &[f64; BAND_COUNT],
    from: CalibrationStandard,
    to: CalibrationStandard,
) -> [f64; BAND_COUNT] {
    let Some(parameters) = conversion(from, to) else {
        return *source;
    };
    std::array::from_fn(|band| {
        let destination_nm = FIRST_BAND_NM
            + band as f64 * (LAST_BAND_NM - FIRST_BAND_NM) / (BAND_COUNT as f64 - 1.0);
        let source_nm = destination_nm + parameters.source_shift_nm;
        let gain = parameters.gain_at_550
            + (destination_nm - GAIN_REFERENCE_NM) * parameters.gain_slope_per_nm;
        let position = (source_nm - FIRST_BAND_NM) / (LAST_BAND_NM - FIRST_BAND_NM)
            * (BAND_COUNT as f64 - 1.0);
        gain * lagrange_cubic(source, FIRST_BAND_NM, BAND_SPACING_NM, position, source_nm)
    })
}

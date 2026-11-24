//! Colour maths for the DTP70's 16-band reflectance spectra.
//!
//! The instrument measures reflectance at 16 bands from 400 nm to 700 nm in
//! 20 nm steps. This module holds that spectrum ([`Spectrum`]), the XYZ it
//! gives under D50 for the CIE 1931 2 degree observer ([`Xyz`]) and the
//! conversion between the X-Rite calibration standards
//! ([`CalibrationStandard`]).
//!
//! The XYZ computation reproduces `ArgyllCMS`' `xsp2cie` for a reflective
//! reading (D50, 2 degree observer, 1 nm integration from 360 to 830 nm,
//! Lagrange cubic resampling, negative results clamped to 0), so values
//! agree with what `chartread` writes to a `.ti3`.

mod standard;
mod tables;

pub use standard::{CalibrationStandard, UnknownCalibrationStandard};
use thiserror::Error;

/// Bands of the instrument's spectrum.
pub const BAND_COUNT: usize = 16;

/// Wavelength of the first band, nm.
pub const FIRST_BAND_NM: f64 = 400.0;

/// Wavelength of the last band, nm.
pub const LAST_BAND_NM: f64 = 700.0;

/// Spacing of the bands, nm.
pub const BAND_SPACING_NM: f64 = 20.0;

/// The wavelength of every band, nm: 400, 420, ... 700.
#[must_use]
pub fn band_wavelengths_nm() -> [f64; BAND_COUNT] {
    std::array::from_fn(|band| FIRST_BAND_NM + band as f64 * BAND_SPACING_NM)
}

/// Percent in a fraction. Spectra in files and XYZ are in percent; spectra
/// in memory are fractions.
const PERCENT_PER_FRACTION: f64 = 100.0;

/// First wavelength of the observer tables, nm. They have 1 nm steps.
const OBSERVER_FIRST_NM: f64 = 360.0;

/// First wavelength of the D50 table, nm.
const ILLUMINANT_FIRST_NM: f64 = 300.0;

/// Last wavelength of the D50 table, nm. The table has 5 nm steps.
const ILLUMINANT_LAST_NM: f64 = 830.0;

/// The D50 table is 100 at 560 nm; this divides that out.
const ILLUMINANT_NORM: f64 = 100.0;

/// A spectrum has a value that is NaN or infinite.
#[derive(Debug, Clone, Copy, PartialEq, Error)]
#[error("the spectrum is not finite at {wavelength_nm} nm")]
pub struct NotFiniteSpectrum {
    /// The wavelength of the first bad band, nm.
    pub wavelength_nm: f64,
}

/// A reflectance spectrum: 16 bands, 400 to 700 nm in 20 nm steps.
///
/// Values are reflectance as a fraction (1.0 is a perfect diffuser), always
/// finite. The values may be slightly negative or above 1 (noise, or the
/// result of a calibration standard conversion); nothing clamps them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spectrum {
    fractions: [f64; BAND_COUNT],
}

impl Spectrum {
    /// A spectrum from reflectance fractions, band 0 first.
    ///
    /// # Errors
    ///
    /// [`NotFiniteSpectrum`] if a value is NaN or infinite.
    pub fn from_fractions(fractions: [f64; BAND_COUNT]) -> Result<Self, NotFiniteSpectrum> {
        let wavelengths = band_wavelengths_nm();
        match fractions.iter().zip(wavelengths).find(|(value, _)| !value.is_finite()) {
            Some((_, wavelength)) => Err(NotFiniteSpectrum { wavelength_nm: wavelength }),
            None => Ok(Self { fractions }),
        }
    }

    /// A spectrum from reflectance in percent (100 is a perfect diffuser).
    ///
    /// # Errors
    ///
    /// [`NotFiniteSpectrum`] if a value is NaN or infinite.
    pub fn from_percent(percent: [f64; BAND_COUNT]) -> Result<Self, NotFiniteSpectrum> {
        Self::from_fractions(percent.map(|value| value / PERCENT_PER_FRACTION))
    }

    /// The reflectance fractions, band 0 (400 nm) first.
    #[must_use]
    pub fn fractions(&self) -> &[f64; BAND_COUNT] {
        &self.fractions
    }

    /// The reflectance in percent, band 0 (400 nm) first.
    #[must_use]
    pub fn percent(&self) -> [f64; BAND_COUNT] {
        self.fractions.map(|value| value * PERCENT_PER_FRACTION)
    }

    /// The same spectrum measured to another calibration standard.
    ///
    /// See [`CalibrationStandard`]. Converting a standard to itself gives
    /// the spectrum unchanged.
    #[must_use]
    pub fn convert_standard(&self, from: CalibrationStandard, to: CalibrationStandard) -> Self {
        Self { fractions: standard::convert(&self.fractions, from, to) }
    }

    /// The D50 XYZ of the spectrum, 2 degree observer, in percent (Y = 100
    /// for a perfect diffuser), with negative components set to 0 as Argyll
    /// does for a `.ti3`.
    #[must_use]
    pub fn to_xyz(&self) -> Xyz {
        self.to_xyz_unclamped().clamped()
    }

    /// The D50 XYZ of the spectrum as [`Spectrum::to_xyz`], but a negative
    /// component stays negative.
    #[must_use]
    pub fn to_xyz_unclamped(&self) -> Xyz {
        let mut weighted_sum = [0.0_f64; 3];
        let mut white_sum = 0.0;
        let observer = tables::OBSERVER_X.iter().zip(&tables::OBSERVER_Y).zip(&tables::OBSERVER_Z);
        for (index, ((x_bar, y_bar), z_bar)) in observer.enumerate() {
            let wavelength_nm = OBSERVER_FIRST_NM + index as f64;
            let illuminant = interpolate_linear(
                &tables::ILLUMINANT_D50,
                ILLUMINANT_FIRST_NM,
                ILLUMINANT_LAST_NM,
                wavelength_nm,
            ) / ILLUMINANT_NORM;
            let sample = self.at_wavelength(wavelength_nm);
            for (sum, bar) in weighted_sum.iter_mut().zip([x_bar, y_bar, z_bar]) {
                *sum += illuminant * bar * sample;
            }
            white_sum += illuminant * y_bar;
        }
        let [x, y, z] = weighted_sum.map(|sum| PERCENT_PER_FRACTION * sum / white_sum);
        Xyz { x, y, z }
    }

    /// The Lagrange cubic through the four bands around a wavelength; the
    /// wavelength is held to 400..700 nm first, so the ends keep their value.
    fn at_wavelength(&self, wavelength_nm: f64) -> f64 {
        let wavelength_nm = wavelength_nm.clamp(FIRST_BAND_NM, LAST_BAND_NM);
        let position = (wavelength_nm - FIRST_BAND_NM) / (LAST_BAND_NM - FIRST_BAND_NM)
            * (BAND_COUNT as f64 - 1.0);
        lagrange_cubic(&self.fractions, FIRST_BAND_NM, BAND_SPACING_NM, position, wavelength_nm)
    }
}

/// The whole number of bands at or below a position in band units; 0 for a
/// position below the first band.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the position is finite and made non-negative first; huge values saturate"
)]
fn band_index(position: f64) -> usize {
    position.max(0.0).floor() as usize
}

/// Linear interpolation of an evenly spaced table; a wavelength outside the
/// range takes the end value.
fn interpolate_linear(table: &[f64], first_nm: f64, last_nm: f64, wavelength_nm: f64) -> f64 {
    let wavelength_nm = wavelength_nm.clamp(first_nm, last_nm);
    let last_index = table.len().saturating_sub(1);
    let position = (wavelength_nm - first_nm) / (last_nm - first_nm) * last_index as f64;
    let base = band_index(position).min(last_index.saturating_sub(1));
    let weight = position - base as f64;
    match table.get(base..base + 2) {
        Some([a, b]) => (1.0 - weight) * a + weight * b,
        _ => table.last().copied().unwrap_or(0.0),
    }
}

/// Lagrange cubic interpolation through the four points around `position`
/// (in band units from the first value): the middle two points where there
/// are two on each side, else the first or last four, which extrapolates the
/// cubic by up to one band at the ends of the table.
///
/// `values` is an evenly spaced table starting at `first_nm` with `spacing_nm`
/// between entries; `wavelength_nm` is where to evaluate.
pub(crate) fn lagrange_cubic(
    values: &[f64],
    first_nm: f64,
    spacing_nm: f64,
    position: f64,
    wavelength_nm: f64,
) -> f64 {
    let highest_base = values.len().saturating_sub(3).max(1);
    let base = band_index(position).max(1).min(highest_base);
    let Some(&[y0, y1, y2, y3]) =
        base.checked_sub(1).and_then(|start| values.get(start..start + 4))
    else {
        return 0.0;
    };
    let x = |j: usize| first_nm + (base - 1 + j) as f64 * spacing_nm;
    let (x0, x1, x2, x3) = (x(0), x(1), x(2), x(3));
    let w = wavelength_nm;
    y0 * (w - x1) * (w - x2) * (w - x3) / ((x0 - x1) * (x0 - x2) * (x0 - x3))
        + y1 * (w - x0) * (w - x2) * (w - x3) / ((x1 - x0) * (x1 - x2) * (x1 - x3))
        + y2 * (w - x0) * (w - x1) * (w - x3) / ((x2 - x0) * (x2 - x1) * (x2 - x3))
        + y3 * (w - x0) * (w - x1) * (w - x2) / ((x3 - x0) * (x3 - x1) * (x3 - x2))
}

/// CIE XYZ tristimulus values in percent: Y is 100 for a perfect diffuser.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Xyz {
    /// X, percent.
    pub x: f64,
    /// Y, percent.
    pub y: f64,
    /// Z, percent.
    pub z: f64,
}

impl Xyz {
    /// The values as `[x, y, z]`.
    #[must_use]
    pub fn to_array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }

    /// The same colour with negative components set to 0.
    #[must_use]
    pub fn clamped(self) -> Self {
        Self { x: self.x.max(0.0), y: self.y.max(0.0), z: self.z.max(0.0) }
    }

    /// CIE L* of the colour relative to the white `Y = 100`, using
    /// `chartread`'s rule (a linear segment below Y/Yn = 0.008856).
    #[must_use]
    pub fn lightness(self) -> f64 {
        const THRESHOLD: f64 = 0.008_856;
        const SCALE: f64 = 116.0;
        const OFFSET: f64 = 16.0;
        const LINEAR_SLOPE: f64 = 903.3;
        let y = self.y / PERCENT_PER_FRACTION;
        if y > THRESHOLD { SCALE * y.cbrt() - OFFSET } else { LINEAR_SLOPE * y }
    }
}

#[cfg(test)]
mod tests;

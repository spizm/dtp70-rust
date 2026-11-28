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

mod nanometres;
mod standard;
mod tables;

use dtp70::Band;
use dtp70::spectral::PerBand;

pub(crate) use nanometres::Nanometres;
pub use standard::{CalibrationStandard, UnknownCalibrationStandard};

/// Wavelength of the first band: [`Band::FIRST_NM`] for the maths.
pub(crate) const FIRST_BAND: Nanometres = Nanometres::new(Band::FIRST_NM as f64);

/// Spacing of the bands: [`Band::STEP_NM`] for the maths.
const BAND_SPACING: Nanometres = Nanometres::new(Band::STEP_NM as f64);

/// Wavelength of the last band.
pub(crate) const LAST_BAND: Nanometres =
    Nanometres::new(FIRST_BAND.get() + BAND_SPACING.get() * (Band::COUNT - 1) as f64);

/// Percent in a fraction. Spectra in files and XYZ are in percent; spectra
/// in memory are fractions.
const PERCENT_PER_FRACTION: f64 = 100.0;

/// First wavelength of the observer tables.
const OBSERVER_FIRST: Nanometres = Nanometres::new(360.0);

/// Spacing of the observer tables.
const OBSERVER_SPACING: Nanometres = Nanometres::new(1.0);

/// First wavelength of the D50 table.
const ILLUMINANT_FIRST: Nanometres = Nanometres::new(300.0);

/// Last wavelength of the D50 table. The table has 5 nm steps.
const ILLUMINANT_LAST: Nanometres = Nanometres::new(830.0);

/// The D50 table is 100 at 560 nm; this divides that out.
const ILLUMINANT_NORM: f64 = 100.0;

/// The instrument's reflectance spectrum, as the driver gives it: 16 values
/// as fractions (1.0 is a perfect diffuser), 400 nm first.
pub use dtp70::Spectrum;

/// The colour maths on a driver [`Spectrum`].
///
/// The driver's type holds what the instrument measured and does no colour
/// science; this trait adds the conversion between calibration standards,
/// the XYZ and the percent scale the files use.
pub trait SpectrumExt {
    /// The reflectance of each band in percent.
    fn percent(&self) -> PerBand<f64>;

    /// Whether every value is finite. A spectrum from the instrument always
    /// is; a value read from a file may not be.
    fn is_finite(&self) -> bool;

    /// The same spectrum measured to another calibration standard.
    ///
    /// See [`CalibrationStandard`]. Converting a standard to itself gives
    /// the spectrum unchanged.
    #[must_use]
    fn convert_standard(&self, from: CalibrationStandard, to: CalibrationStandard) -> Spectrum;

    /// The D50 XYZ of the spectrum, 2 degree observer, in percent (Y = 100
    /// for a perfect diffuser), with negative components set to 0 as Argyll
    /// does for a `.ti3`.
    #[must_use]
    fn to_xyz(&self) -> Xyz {
        self.to_xyz_unclamped().clamped()
    }

    /// The D50 XYZ of the spectrum as [`SpectrumExt::to_xyz`], but a
    /// negative component stays negative.
    #[must_use]
    fn to_xyz_unclamped(&self) -> Xyz;
}

/// A spectrum from reflectance in percent (100 is a perfect diffuser).
#[must_use]
pub(crate) fn spectrum_from_percent(percent: PerBand<f64>) -> Spectrum {
    Spectrum::from(percent.map(|value| value / PERCENT_PER_FRACTION))
}

impl SpectrumExt for Spectrum {
    fn percent(&self) -> PerBand<f64> {
        self.fractions().map(|value| value * PERCENT_PER_FRACTION)
    }

    fn is_finite(&self) -> bool {
        self.fractions().values().all(|value| value.is_finite())
    }

    fn convert_standard(&self, from: CalibrationStandard, to: CalibrationStandard) -> Spectrum {
        Spectrum::from(standard::convert(self.fractions(), from, to))
    }

    fn to_xyz_unclamped(&self) -> Xyz {
        let mut weighted_sum = [0.0_f64; 3];
        let mut white_sum = 0.0;
        let observer = tables::OBSERVER_X.iter().zip(&tables::OBSERVER_Y).zip(&tables::OBSERVER_Z);
        for (index, ((x_bar, y_bar), z_bar)) in observer.enumerate() {
            let wavelength = OBSERVER_FIRST + OBSERVER_SPACING * index as f64;
            let illuminant = interpolate_linear(
                &tables::ILLUMINANT_D50,
                ILLUMINANT_FIRST,
                ILLUMINANT_LAST,
                wavelength,
            ) / ILLUMINANT_NORM;
            let sample = at_wavelength(self.fractions(), wavelength);
            for (sum, bar) in weighted_sum.iter_mut().zip([x_bar, y_bar, z_bar]) {
                *sum += illuminant * bar * sample;
            }
            white_sum += illuminant * y_bar;
        }
        let [x, y, z] = weighted_sum.map(|sum| PERCENT_PER_FRACTION * sum / white_sum);
        Xyz { x, y, z }
    }
}

/// The Lagrange cubic through the four bands around a wavelength; the
/// wavelength is held to 400..700 nm first, so the ends keep their value.
fn at_wavelength(fractions: &PerBand<f64>, wavelength: Nanometres) -> f64 {
    lagrange_cubic(fractions, wavelength.clamp(FIRST_BAND, LAST_BAND))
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

/// Linear interpolation of an evenly spaced table from `first` to `last`; a
/// wavelength outside the range takes the end value.
fn interpolate_linear(
    table: &[f64],
    first: Nanometres,
    last: Nanometres,
    wavelength: Nanometres,
) -> f64 {
    let wavelength = wavelength.clamp(first, last);
    let last_index = table.len().saturating_sub(1);
    let position = (wavelength - first) / (last - first) * last_index as f64;
    let base = band_index(position).min(last_index.saturating_sub(1));
    let weight = position - base as f64;
    match table.get(base..base + 2) {
        Some([a, b]) => (1.0 - weight) * a + weight * b,
        _ => table.last().copied().unwrap_or(0.0),
    }
}

/// Lagrange cubic interpolation of per-band values at a wavelength, through
/// the four bands around it: the middle two bands where there are two on each
/// side, else the first or last four, which extrapolates the cubic by up to
/// one band at the ends.
pub(crate) fn lagrange_cubic(values: &PerBand<f64>, wavelength: Nanometres) -> f64 {
    // The window whose second band is the last at or below the wavelength, held to the
    // first and last windows.
    let below = band_index((wavelength - FIRST_BAND) / BAND_SPACING);
    let [b0, b1, b2, b3, ..] = Band::ALL;
    let window = Band::ALL.array_windows().fold([b0, b1, b2, b3], |chosen, &window| {
        let [_, second, _, _] = window;
        if second.index() <= below { window } else { chosen }
    });
    let [y0, y1, y2, y3] = window.map(|band| values[band]);
    // The nodes are one band apart: in band units from the second node, the weights are
    // the Lagrange basis polynomials at -1, 0, 1 and 2.
    let [_, second, _, _] = window;
    let t = (wavelength - Nanometres::from(second)) / BAND_SPACING;
    y0 * (-t * (t - 1.0) * (t - 2.0) / 6.0)
        + y1 * ((t + 1.0) * (t - 1.0) * (t - 2.0) / 2.0)
        + y2 * (-(t + 1.0) * t * (t - 2.0) / 2.0)
        + y3 * ((t + 1.0) * t * (t - 1.0) / 6.0)
}

/// CIE XYZ tristimulus values in percent: Y is 100 for a perfect diffuser.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Xyz {
    /// X, percent.
    pub(crate) x: f64,
    /// Y, percent.
    pub y: f64,
    /// Z, percent.
    pub(crate) z: f64,
}

impl Xyz {
    /// The values as `[x, y, z]`.
    #[must_use]
    pub fn to_array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }

    /// The same colour with negative components set to 0.
    #[must_use]
    pub(crate) fn clamped(self) -> Self {
        Self { x: self.x.max(0.0), y: self.y.max(0.0), z: self.z.max(0.0) }
    }

    /// CIE L* of the colour relative to the white `Y = 100`, using
    /// `chartread`'s rule (a linear segment below Y/Yn = 0.008856).
    #[must_use]
    pub(crate) fn lightness(self) -> f64 {
        const THRESHOLD: f64 = 0.008_856;
        const SCALE: f64 = 116.0;
        const OFFSET: f64 = 16.0;
        const LINEAR_SLOPE: f64 = 903.3;
        let y = self.y / PERCENT_PER_FRACTION;
        if y > THRESHOLD { SCALE * y.cbrt() - OFFSET } else { LINEAR_SLOPE * y }
    }

    /// The green of linear sRGB from this D50 XYZ (the Bradford-adapted matrix's middle
    /// row), at least 0, in the units of the XYZ: a neutral's is its Y. An estimate of the
    /// colour's reflectance near 540 nm, the DTP70's alignment wavelength. Y itself is a
    /// poor one for saturated colours: a pink's red raises its Y but not its reflectance
    /// at 540 nm. On the i1 Scan Target 1.4, against the green channel of a linear scan
    /// (an estimate of the same thing), this is off by 0.03 of the paper (rms) where Y is
    /// off by 0.07.
    #[must_use]
    pub fn linear_srgb_green(self) -> f64 {
        (-0.978_768_4 * self.x + 1.916_141_5 * self.y + 0.033_454_0 * self.z).max(0.0)
    }
}

#[cfg(test)]
mod tests;

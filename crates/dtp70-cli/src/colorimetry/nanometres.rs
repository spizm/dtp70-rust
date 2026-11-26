//! A wavelength, or a difference of wavelengths, in nm.

use std::ops::{Add, Div, Mul, Sub};

use dtp70::Band;

/// A wavelength, or a difference of wavelengths (a spacing, a shift), in nm.
///
/// The driver names its bands ([`Band`]); this is any wavelength the colour
/// maths evaluates at, between bands or outside them.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub(crate) struct Nanometres(f64);

impl Nanometres {
    /// A wavelength of `nm` nanometres.
    #[must_use]
    pub(crate) const fn new(nm: f64) -> Self {
        Self(nm)
    }

    /// The wavelength, nm.
    #[must_use]
    pub(crate) const fn get(self) -> f64 {
        self.0
    }

    /// The wavelength held to `first..=last`.
    #[must_use]
    pub(crate) const fn clamp(self, first: Self, last: Self) -> Self {
        Self(self.0.clamp(first.0, last.0))
    }
}

impl From<Band> for Nanometres {
    /// The band's nominal centre.
    fn from(band: Band) -> Self {
        Self(f64::from(band.wavelength_nm()))
    }
}

impl Add for Nanometres {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(self.0 + other.0)
    }
}

impl Sub for Nanometres {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self(self.0 - other.0)
    }
}

impl Mul<f64> for Nanometres {
    type Output = Self;

    fn mul(self, factor: f64) -> Self {
        Self(self.0 * factor)
    }
}

/// The ratio of two wavelength differences.
impl Div for Nanometres {
    type Output = f64;

    fn div(self, other: Self) -> f64 {
        self.0 / other.0
    }
}

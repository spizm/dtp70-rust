//! Values per spectral band, and the reflectance spectrum.

use std::ops::{Index, IndexMut};

use crate::units::Band;

/// One value for each of the 16 bands (or channels, which have the same indices): counts,
/// wavelengths, coefficients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PerBand<T>([T; Band::COUNT]);

impl<T> PerBand<T> {
    /// The values of the bands 0 to 15, in order.
    #[must_use]
    pub const fn new(values: [T; Band::COUNT]) -> Self {
        Self(values)
    }

    /// The value of each band, from a function of the band.
    #[must_use]
    pub fn from_fn(function: impl FnMut(Band) -> T) -> Self {
        Self(Band::ALL.map(function))
    }

    /// The values as an array, band 0 first.
    #[must_use]
    pub const fn as_array(&self) -> &[T; Band::COUNT] {
        &self.0
    }

    /// The values as an array, band 0 first.
    #[must_use]
    pub fn into_array(self) -> [T; Band::COUNT] {
        self.0
    }

    /// The values, band 0 first.
    pub fn values(&self) -> impl ExactSizeIterator<Item = &T> {
        self.0.iter()
    }

    /// Each band with its value, band 0 first.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (Band, &T)> {
        Band::ALL.into_iter().zip(self.0.iter())
    }

    /// A function applied to every value.
    #[must_use]
    pub fn map<U>(self, function: impl FnMut(T) -> U) -> PerBand<U> {
        PerBand(self.0.map(function))
    }
}

impl<T> Index<Band> for PerBand<T> {
    type Output = T;

    #[expect(clippy::indexing_slicing, reason = "a Band is always below Band::COUNT")]
    fn index(&self, band: Band) -> &T {
        &self.0[band.index()]
    }
}

impl<T> IndexMut<Band> for PerBand<T> {
    #[expect(clippy::indexing_slicing, reason = "a Band is always below Band::COUNT")]
    fn index_mut(&mut self, band: Band) -> &mut T {
        &mut self.0[band.index()]
    }
}

impl<T> From<[T; Band::COUNT]> for PerBand<T> {
    fn from(values: [T; Band::COUNT]) -> Self {
        Self(values)
    }
}

/// A reflectance spectrum: 16 bands, 400 to 700 nm in steps of 20 nm, as fractions
/// (1.0 is a perfect diffuser). Values are not clamped: cross-talk correction can leave a
/// band slightly outside 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Spectrum(PerBand<f64>);

impl Spectrum {
    /// A spectrum from its 16 values, 400 nm first.
    #[must_use]
    pub const fn new(fractions: [f64; Band::COUNT]) -> Self {
        Self(PerBand::new(fractions))
    }

    /// The values, 400 nm first.
    #[must_use]
    pub const fn as_array(&self) -> &[f64; Band::COUNT] {
        self.0.as_array()
    }

    /// The values, 400 nm first.
    #[must_use]
    pub fn into_array(self) -> [f64; Band::COUNT] {
        self.0.into_array()
    }

    /// Each band's wavelength in nm and reflectance, 400 nm first.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (u16, f64)> {
        self.0.iter().map(|(band, value)| (band.wavelength_nm(), *value))
    }

    /// Each band and its reflectance, 400 nm first.
    pub fn by_band(&self) -> impl ExactSizeIterator<Item = (Band, f64)> {
        self.0.iter().map(|(band, value)| (band, *value))
    }
}

impl Index<Band> for Spectrum {
    type Output = f64;

    fn index(&self, band: Band) -> &f64 {
        &self.0[band]
    }
}

impl From<PerBand<f64>> for Spectrum {
    fn from(fractions: PerBand<f64>) -> Self {
        Self(fractions)
    }
}

impl From<[f64; Band::COUNT]> for Spectrum {
    fn from(fractions: [f64; Band::COUNT]) -> Self {
        Self::new(fractions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_band_indexes_and_iterates_in_band_order() {
        let values = PerBand::from_fn(|band| band.index() * 10);
        assert_eq!(values[Band::ALL[3]], 30);
        assert_eq!(values[Band::ALL[15]], 150);
        let pairs: Vec<(Band, usize)> = values.iter().map(|(band, v)| (band, *v)).collect();
        assert_eq!(pairs.len(), 16);
        assert_eq!(pairs[0], (Band::ALL[0], 0));
        assert_eq!(values.map(|v| v + 1).into_array()[1], 11);
        let mut values = values;
        values[Band::ALL[3]] = 7;
        assert_eq!(values[Band::ALL[3]], 7);
        assert_eq!(values[Band::ALL[4]], 40);
    }

    #[test]
    fn spectrum_accessors() {
        let spectrum = Spectrum::new(std::array::from_fn(|i| i as f64 / 100.0));
        assert_eq!(spectrum[Band::WHITE_BASELINE], 0.08);
        assert_eq!(spectrum[Band::ALIGNMENT], 0.07);
        let wavelengths: Vec<u16> = spectrum.iter().map(|(nm, _)| nm).collect();
        assert_eq!(wavelengths.first(), Some(&400));
        assert_eq!(wavelengths.last(), Some(&700));
        assert_eq!(wavelengths.len(), 16);
        assert_eq!(spectrum.iter().nth(5), Some((500, 0.05)));
        assert_eq!(spectrum.by_band().nth(2), Some((Band::ALL[2], 0.02)));
        assert_eq!(Spectrum::default().as_array(), &[0.0; 16]);
        assert_eq!(Spectrum::from(PerBand::new([0.5; 16])), Spectrum::new([0.5; 16]));
    }
}

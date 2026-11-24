//! The factory constants the conversion to reflectance needs, validated from their wire
//! values.
//!
//! The calibration layer reads the raw replies (`FS`, `LW`, the cross-talk matrix of the
//! `GC` blob, `UR`) and builds these with the `from_raw` constructors, which scale the
//! values and apply the plausibility checks of the driver. A value that fails a check
//! never becomes a constant, so the conversion can rely on them.

use crate::error::CalibrationError;
use crate::spectral::bands::PerBand;
use crate::spectral::interpolate::{self, Matrix, Row};
use crate::units::Band;

/// An actual channel wavelength may differ from its nominal band by this much, nm (a driver
/// rule; the unit's largest difference is 2.7 nm).
const WAVELENGTH_MAX_OFFSET_NM: f64 = 10.0;

/// Raw `FS` divisor: nm = raw / 100.
const WAVELENGTH_RAW_DIVISOR: f64 = 100.0;

/// Raw `LW` divisor: the reflectance as a fraction = raw / 1e8 (raw / 1e6 is percent).
const PLAQUE_RAW_DIVISOR: f64 = 1e8;

/// The least plaque reflectance accepted, a fraction (a driver rule: a blank or mis-scaled
/// `LW` would otherwise give tiny reflectances reported as success).
const PLAQUE_MIN: f64 = 0.5;

/// The greatest plaque reflectance accepted, a fraction (a driver rule).
const PLAQUE_MAX: f64 = 1.0;

/// Raw cross-talk entry divisor: coefficient = raw / 1e7.
const CROSS_TALK_RAW_DIVISOR: f64 = 1e7;

/// The least diagonal entry of the cross-talk matrix accepted (a driver rule: the matrix
/// is near the identity; the unit's diagonal is 0.975 to 1.04).
const CROSS_TALK_DIAGONAL_MIN: f64 = 0.5;

/// The greatest diagonal entry of the cross-talk matrix accepted (a driver rule).
const CROSS_TALK_DIAGONAL_MAX: f64 = 1.5;

/// Raw `UR` divisor: ratio = raw / 1e7.
const UV_RATIO_RAW_DIVISOR: f64 = 1e7;

/// The actual centre wavelength of each channel (`FS`), nm: within 10 nm of nominal and
/// strictly ascending, as the resampling needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelWavelengths(PerBand<f64>);

impl ChannelWavelengths {
    /// The wavelengths from the 16 raw `FS` replies (u32, nm = raw / 100), band 0 first.
    ///
    /// # Errors
    ///
    /// [`CalibrationError::ImplausibleWavelength`] for the first channel that is not
    /// within 10 nm of its nominal wavelength or not above the channel before it.
    pub fn from_raw(raw: [u32; Band::COUNT]) -> Result<Self, CalibrationError> {
        let nanometres = PerBand::new(raw).map(|raw| f64::from(raw) / WAVELENGTH_RAW_DIVISOR);
        let mut previous: Option<f64> = None;
        for (band, &nm) in nanometres.iter() {
            let nominal = f64::from(band.wavelength_nm());
            let near_nominal = (nm - nominal).abs() <= WAVELENGTH_MAX_OFFSET_NM;
            let ascending = previous.is_none_or(|previous| nm > previous);
            if !near_nominal || !ascending {
                return Err(CalibrationError::ImplausibleWavelength { band, nanometres: nm });
            }
            previous = Some(nm);
        }
        Ok(Self(nanometres))
    }

    /// The actual centre wavelength of `band`, nm.
    #[must_use]
    pub fn nanometres(&self, band: Band) -> f64 {
        self.0[band]
    }

    /// All 16, band 0 first, nm.
    #[must_use]
    pub const fn as_array(&self) -> &[f64; Band::COUNT] {
        self.0.as_array()
    }
}

/// The factory reflectance of the internal white plaque in each channel (`LW`), as
/// fractions between 0.5 and 1.0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaqueReflectance(PerBand<f64>);

impl PlaqueReflectance {
    /// The reflectances from the 16 raw `LW` replies (i32; fraction = raw / 1e8, that is
    /// percent = raw / 1e6), band 0 first.
    ///
    /// # Errors
    ///
    /// [`CalibrationError::ImplausiblePlaqueReflectance`] for the first channel outside
    /// 0.5 to 1.0.
    pub fn from_raw(raw: [i32; Band::COUNT]) -> Result<Self, CalibrationError> {
        let fractions = PerBand::new(raw).map(|raw| f64::from(raw) / PLAQUE_RAW_DIVISOR);
        for (band, &fraction) in fractions.iter() {
            if !(PLAQUE_MIN..=PLAQUE_MAX).contains(&fraction) {
                return Err(CalibrationError::ImplausiblePlaqueReflectance { band, fraction });
            }
        }
        Ok(Self(fractions))
    }

    /// The reflectance of `band`, a fraction.
    #[must_use]
    pub fn fraction(&self, band: Band) -> f64 {
        self.0[band]
    }

    /// All 16, band 0 first.
    #[must_use]
    pub const fn as_array(&self) -> &[f64; Band::COUNT] {
        self.0.as_array()
    }
}

/// The cross-talk matrix, `[output band][input band]`: output band k is the sum over c of
/// `matrix[k][c]` times the nominal-grid reflectance c. Its diagonal lies within 0.5 to
/// 1.5.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CrossTalk(PerBand<PerBand<f64>>);

impl CrossTalk {
    /// The matrix from its 256 raw entries (i32 as the `GC` blob holds them, row major;
    /// coefficient = raw / 1e7).
    ///
    /// # Errors
    ///
    /// [`CalibrationError::ImplausibleCrossTalk`] for the first row whose diagonal entry
    /// is outside 0.5 to 1.5.
    pub fn from_raw(raw: [[i32; Band::COUNT]; Band::COUNT]) -> Result<Self, CalibrationError> {
        let matrix = PerBand::new(raw)
            .map(|row| PerBand::new(row).map(|raw| f64::from(raw) / CROSS_TALK_RAW_DIVISOR));
        for (band, row) in matrix.iter() {
            let diagonal = row[band];
            if !(CROSS_TALK_DIAGONAL_MIN..=CROSS_TALK_DIAGONAL_MAX).contains(&diagonal) {
                return Err(CalibrationError::ImplausibleCrossTalk { band, value: diagonal });
            }
        }
        Ok(Self(matrix))
    }

    /// The coefficient of input band `input` in output band `output`.
    #[must_use]
    pub fn coefficient(&self, output: Band, input: Band) -> f64 {
        self.0[output][input]
    }

    /// The matrix as rows, output band first.
    pub(crate) fn matrix(&self) -> Matrix {
        self.0.into_array().map(PerBand::into_array)
    }
}

/// The factory R400/R700 ratios of the two UV filter states (`UR 00` and `UR 01`), which
/// the white's measured ratio is compared with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UvReferences {
    /// `UR 00`.
    pub zero: f64,
    /// `UR 01`.
    pub one: f64,
}

impl UvReferences {
    /// The ratios from the raw `UR 00` and `UR 01` replies (u32; ratio = raw / 1e7).
    #[must_use]
    pub fn from_raw(zero: u32, one: u32) -> Self {
        Self {
            zero: f64::from(zero) / UV_RATIO_RAW_DIVISOR,
            one: f64::from(one) / UV_RATIO_RAW_DIVISOR,
        }
    }
}

/// Everything the conversion of counts to reflectance takes from the instrument's
/// constants: the actual channel wavelengths, the plaque reflectance, the cross-talk
/// matrix, and the plaque's reflectance in channel space derived from them.
///
/// It exists only for a consistent set: the cross-talk matrix is invertible, so the plaque
/// reference could be computed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpectralConstants {
    wavelengths: ChannelWavelengths,
    plaque: PlaqueReflectance,
    cross_talk: CrossTalk,
    plaque_channel_reference: PerBand<f64>,
}

impl SpectralConstants {
    /// The constants, with the plaque reference in channel space computed:
    /// `lwch = CT^-1 . LW` on the nominal grid (400 to 700 nm by 20), then
    /// `acw[c] = interpolate(nominal grid, lwch, FS[c])`. A plaque measurement through the
    /// forward chain then gives `LW` back, up to resampling error. The direction of the
    /// resampling (from the nominal grid to `FS`) is assumed, not verified.
    ///
    /// # Errors
    ///
    /// [`CalibrationError::SingularCrossTalk`] if the matrix has a pivot below 1e-12.
    pub fn new(
        wavelengths: ChannelWavelengths,
        plaque: PlaqueReflectance,
        cross_talk: CrossTalk,
    ) -> Result<Self, CalibrationError> {
        let nominal = nominal_wavelengths();
        let plaque_in_channel_space = interpolate::solve(&cross_talk.matrix(), plaque.as_array())
            .ok_or(CalibrationError::SingularCrossTalk)?;
        let plaque_channel_reference = wavelengths
            .0
            .map(|actual| interpolate::interpolate(&nominal, &plaque_in_channel_space, actual));
        Ok(Self { wavelengths, plaque, cross_talk, plaque_channel_reference })
    }

    /// The actual channel wavelengths.
    #[must_use]
    pub const fn wavelengths(&self) -> &ChannelWavelengths {
        &self.wavelengths
    }

    /// The plaque reflectance.
    #[must_use]
    pub const fn plaque(&self) -> &PlaqueReflectance {
        &self.plaque
    }

    /// The cross-talk matrix.
    #[must_use]
    pub const fn cross_talk(&self) -> &CrossTalk {
        &self.cross_talk
    }

    /// The plaque reflectance in channel space (`acw`), a fraction per channel: the
    /// reference of the white scaling.
    #[must_use]
    pub const fn plaque_channel_reference(&self) -> &PerBand<f64> {
        &self.plaque_channel_reference
    }
}

/// The nominal band wavelengths, nm.
pub(crate) fn nominal_wavelengths() -> Row {
    Band::ALL.map(|band| f64::from(band.wavelength_nm()))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::manual_midpoint,
    reason = "tests"
)]
mod tests {
    use super::*;

    /// Raw `FS` replies of the unit's first and last channels (data-formats.md section 5:
    /// 399.50 and 698.50 nm; the 660 nm channel is 657.30) with the rest at nominal - 0.5.
    pub(crate) fn unit_like_wavelengths_raw() -> [u32; 16] {
        let mut raw: [u32; 16] = std::array::from_fn(|i| 39_950 + 2_000 * i as u32);
        raw[13] = 65_730; // the 660 nm channel (index 13) reads 657.30 nm
        raw
    }

    #[test]
    fn wavelengths_are_scaled_by_a_hundred() {
        // data-formats.md section 5: FS 0190 raw 00009c0e = 39950 -> 399.50 nm.
        let raw = unit_like_wavelengths_raw();
        let wavelengths = ChannelWavelengths::from_raw(raw).unwrap();
        assert_eq!(wavelengths.nanometres(Band::ALL[0]), 399.5);
        assert_eq!(wavelengths.nanometres(Band::ALL[13]), 657.3);
        assert_eq!(wavelengths.nanometres(Band::ALL[15]), 699.5);
    }

    #[test]
    fn wavelengths_far_from_nominal_or_not_ascending_are_refused() {
        let nominal: [u32; 16] = std::array::from_fn(|i| 40_000 + 2_000 * i as u32);
        // Hand-made: exactly 10 nm off is accepted, more is not.
        let mut raw = nominal;
        raw[4] += 1_000;
        assert!(ChannelWavelengths::from_raw(raw).is_ok());
        raw[4] += 1;
        assert!(matches!(
            ChannelWavelengths::from_raw(raw),
            Err(CalibrationError::ImplausibleWavelength { band, .. }) if band == Band::ALL[4]
        ));
        // Equal to the previous channel: not strictly ascending.
        let mut raw = nominal;
        raw[6] = raw[5];
        assert!(matches!(
            ChannelWavelengths::from_raw(raw),
            Err(CalibrationError::ImplausibleWavelength { band, .. }) if band == Band::ALL[6]
        ));
        // A blank reply (zeros) is refused at the first channel.
        assert!(matches!(
            ChannelWavelengths::from_raw([0; 16]),
            Err(CalibrationError::ImplausibleWavelength { band, .. }) if band == Band::ALL[0]
        ));
    }

    #[test]
    fn plaque_reflectance_is_raw_over_1e8() {
        // data-formats.md section 5: LW 0190 raw 04acff90 = 78,446,480 -> 0.7845.
        let mut raw = [80_000_000; 16];
        raw[0] = 78_446_480;
        let plaque = PlaqueReflectance::from_raw(raw).unwrap();
        assert!((plaque.fraction(Band::ALL[0]) - 0.784_464_8).abs() < 1e-12);
    }

    #[test]
    fn plaque_reflectance_outside_half_to_one_is_refused() {
        // Hand-made: the limits are inclusive; a percent-scaled or negative value fails.
        assert!(PlaqueReflectance::from_raw([50_000_000; 16]).is_ok());
        assert!(PlaqueReflectance::from_raw([100_000_000; 16]).is_ok());
        for bad in [49_999_999, 100_000_001, 0, -90_000_000] {
            let mut raw = [90_000_000; 16];
            raw[9] = bad;
            assert!(matches!(
                PlaqueReflectance::from_raw(raw),
                Err(CalibrationError::ImplausiblePlaqueReflectance { band, .. })
                    if band == Band::ALL[9]
            ));
        }
    }

    #[test]
    fn cross_talk_diagonal_is_checked() {
        // Hand-made: identity is 10,000,000 raw; diagonal limits 0.5 to 1.5 inclusive.
        let mut raw = [[0_i32; 16]; 16];
        for (i, row) in raw.iter_mut().enumerate() {
            row[i] = 10_000_000;
        }
        let matrix = CrossTalk::from_raw(raw).unwrap();
        assert_eq!(matrix.coefficient(Band::ALL[3], Band::ALL[3]), 1.0);
        assert_eq!(matrix.coefficient(Band::ALL[3], Band::ALL[4]), 0.0);
        raw[2][2] = 4_999_999;
        assert!(matches!(
            CrossTalk::from_raw(raw),
            Err(CalibrationError::ImplausibleCrossTalk { band, .. }) if band == Band::ALL[2]
        ));
        raw[2][2] = 15_000_000;
        assert!(CrossTalk::from_raw(raw).is_ok());
        raw[2][2] = 15_000_001;
        assert!(CrossTalk::from_raw(raw).is_err());
    }

    #[test]
    fn cross_talk_off_diagonal_entries_are_row_major() {
        // data-formats.md section 6: entry k is M[k div 16][k mod 16] / 1e7.
        let mut raw = [[0_i32; 16]; 16];
        for (i, row) in raw.iter_mut().enumerate() {
            row[i] = 10_000_000;
        }
        raw[4][5] = 123_456;
        let matrix = CrossTalk::from_raw(raw).unwrap();
        assert_eq!(matrix.coefficient(Band::ALL[4], Band::ALL[5]), 0.012_345_6);
        assert_eq!(matrix.coefficient(Band::ALL[5], Band::ALL[4]), 0.0);
    }

    #[test]
    fn uv_references_are_raw_over_1e7() {
        // data-formats.md section 5: UR 00 raw 00372d45, UR 01 raw 0021deccc.
        let references = UvReferences::from_raw(3_616_069, 2_219_724);
        assert!((references.zero - 0.361_606_9).abs() < 1e-12);
        assert!((references.one - 0.221_972_4).abs() < 1e-12);
    }

    #[test]
    fn identity_cross_talk_and_nominal_wavelengths_give_the_plaque_itself() {
        // Hand-made: with CT the identity, lwch = LW, and FS at nominal the resampling
        // returns the nodes, so acw = LW.
        let wavelengths =
            ChannelWavelengths::from_raw(std::array::from_fn(|i| 40_000 + 2_000 * i as u32))
                .unwrap();
        let plaque =
            PlaqueReflectance::from_raw(std::array::from_fn(|i| 78_000_000 + 700_000 * i as i32))
                .unwrap();
        let mut raw = [[0_i32; 16]; 16];
        for (i, row) in raw.iter_mut().enumerate() {
            row[i] = 10_000_000;
        }
        let constants =
            SpectralConstants::new(wavelengths, plaque, CrossTalk::from_raw(raw).unwrap()).unwrap();
        for band in Band::ALL {
            let acw = constants.plaque_channel_reference()[band];
            assert!((acw - plaque.fraction(band)).abs() < 1e-12, "{band}");
        }
    }

    #[test]
    fn a_singular_cross_talk_matrix_is_refused() {
        // Hand-made: two equal rows, with both diagonals plausible.
        let mut raw = [[0_i32; 16]; 16];
        for (i, row) in raw.iter_mut().enumerate() {
            row[i] = 10_000_000;
        }
        raw[1] = raw[0];
        raw[1][1] = 10_000_000;
        raw[0][1] = 10_000_000;
        raw[1][0] = 10_000_000;
        let wavelengths =
            ChannelWavelengths::from_raw(std::array::from_fn(|i| 40_000 + 2_000 * i as u32))
                .unwrap();
        let plaque = PlaqueReflectance::from_raw([80_000_000; 16]).unwrap();
        assert_eq!(
            SpectralConstants::new(wavelengths, plaque, CrossTalk::from_raw(raw).unwrap()),
            Err(CalibrationError::SingularCrossTalk)
        );
    }
}

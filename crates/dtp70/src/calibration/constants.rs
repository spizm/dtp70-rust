//! The calibration constants, read once at start-up.
//!
//! Plain queries, in this order: `SF`, `FS` x16, `LC` x16, `LW` x16, `UR 00`, `UR 01`,
//! `GC` (the protected blob's size), `GC 0 size` (the blob), `MT`, `GG 00`. Nothing moves
//! and the lamp is not lit. A query that fails with the session alive leaves its constant
//! not loaded and the loading carries on; the per-channel queries of one constant stop at
//! its first failure.
//!
//! [`LoadedConstants`] keeps, for each constant a read needs, either its validated value
//! or why it is missing; [`LoadedConstants::usable`] turns that into the
//! [`CalibrationConstants`] a page reads with, or the reason a sheet hold is refused.

use log::{debug, info};

use crate::error::{CalibrationError, Constant, Error};
use crate::instrument::Instrument;
use crate::protocol::command::UvRatioIndex;
use crate::spectral::{
    ChannelWavelengths, CrossTalk, PerBand, PlaqueReflectance, SpectralConstants, UvReferences,
};
use crate::transport::{Clock, Transport};
use crate::units::{Band, Celsius, ScaleFactors};

/// Bytes of the cross-talk matrix: 16 x 16 big-endian i32, row major, the last bytes of the
/// protected blob (offset 0x100 of the unit's 0x500-byte blob).
pub(crate) const CROSS_TALK_MATRIX_BYTES: u16 = 0x400;

/// Raw `LC` divisor: coefficient = raw / 1e7.
const LAMP_COMPENSATION_RAW_DIVISOR: f64 = 1e7;

/// What the start-up queries found: each constant a read needs as its validated value or
/// the reason it is missing, and the values that are only reported.
///
/// `LC`, `UR`, `MT` and `GG 00` are only reported: the lamp model is refitted at every
/// calibration instead of using `LC`, the full calibration queries `UR` again for the UV
/// filter detection, and the health check queries `GG 00` again.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConstants {
    /// `SF`, if read and within 0.5 to 2 times nominal on both axes.
    pub scale: Result<ScaleFactors, CalibrationError>,
    /// `FS` for all 16 channels, if read and plausible.
    pub wavelengths: Result<ChannelWavelengths, CalibrationError>,
    /// `LW` for all 16 channels, if read and plausible.
    pub plaque: Result<PlaqueReflectance, CalibrationError>,
    /// The cross-talk matrix from the protected blob, if read and plausible.
    pub cross_talk: Result<CrossTalk, CalibrationError>,
    /// The factory lamp compensation `LC` (raw / 1e7), if all 16 were read. Not used.
    pub lamp_compensation: Option<PerBand<f64>>,
    /// The factory UV ratios (`UR 00`, `UR 01`), if both were read. Not used.
    pub uv_references: Option<UvReferences>,
    /// The lamp temperature at start-up (`MT`), if read.
    pub lamp_temperature: Option<Celsius>,
    /// The lamp usage counter (`GG 00`) at start-up, if read.
    pub lamp_usage: Option<u32>,
}

impl LoadedConstants {
    /// The constants a page reads with, checked in the order a sheet hold checks them:
    /// the scale factors and the plaque reflectance, then the channel wavelengths and the
    /// cross-talk matrix, then the plaque reference computed from the three.
    ///
    /// # Errors
    ///
    /// The first missing or implausible constant's error
    /// ([`CalibrationError::ConstantNotRead`], [`CalibrationError::ImplausibleScale`],
    /// [`CalibrationError::ImplausiblePlaqueReflectance`],
    /// [`CalibrationError::ImplausibleWavelength`], [`CalibrationError::ImplausibleCrossTalk`],
    /// [`CalibrationError::BlobTooSmall`]), or [`CalibrationError::SingularCrossTalk`].
    pub fn usable(&self) -> Result<CalibrationConstants, CalibrationError> {
        let scale = self.scale.clone()?;
        let plaque = self.plaque.clone()?;
        let wavelengths = self.wavelengths.clone()?;
        let cross_talk = self.cross_talk.clone()?;
        let spectral = SpectralConstants::new(wavelengths, plaque, cross_talk)?;
        Ok(CalibrationConstants::new(scale, spectral))
    }
}

/// The constants a page read needs, all loaded and usable: the scale factors and
/// everything the conversion to reflectance takes. Exists only for a usable set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalibrationConstants {
    scale: ScaleFactors,
    spectral: SpectralConstants,
}

impl CalibrationConstants {
    /// The constants from their validated parts.
    #[must_use]
    pub const fn new(scale: ScaleFactors, spectral: SpectralConstants) -> Self {
        Self { scale, spectral }
    }

    /// The scale factors (`SF`).
    #[must_use]
    pub const fn scale(&self) -> ScaleFactors {
        self.scale
    }

    /// The conversion constants (`FS`, `LW`, the cross-talk matrix and the plaque
    /// reference).
    #[must_use]
    pub const fn spectral(&self) -> &SpectralConstants {
        &self.spectral
    }
}

/// Reads the calibration constants: `SF`, `FS` x16, `LC` x16, `LW` x16, `UR 00`, `UR 01`,
/// `GC`, `GC 0 size`, `MT`, `GG 00`, in that order. Sends queries only; nothing moves.
///
/// A query that fails with the session alive leaves its constant not loaded (logged) and
/// the loading carries on; the 16 queries of a per-channel constant stop at its first
/// failure. The blob is read only if it can hold the cross-talk matrix. Plausible scale
/// factors are also given to the instrument record, so the guards use them from now on.
///
/// This is the loader [`session::identify`](crate::session::identify) takes.
///
/// # Errors
///
/// Only the error that killed the session.
pub(crate) fn load_constants<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<LoadedConstants, Error> {
    let scale = load_scale(instrument)?;
    let wavelengths = match query_channels(instrument, "FS", Instrument::channel_wavelength)? {
        Some(raw) => ChannelWavelengths::from_raw(raw),
        None => Err(not_read(Constant::ChannelWavelengths)),
    };
    log_rejected(&wavelengths);
    let lamp_compensation = query_channels(instrument, "LC", Instrument::lamp_compensation)?
        .map(|raw| PerBand::new(raw).map(|raw| f64::from(raw) / LAMP_COMPENSATION_RAW_DIVISOR));
    let plaque = match query_channels(instrument, "LW", Instrument::plaque_reflectance)? {
        Some(raw) => PlaqueReflectance::from_raw(raw),
        None => Err(not_read(Constant::PlaqueReflectance)),
    };
    log_rejected(&plaque);
    let uv_zero = soft(instrument, |i| i.uv_ratio(UvRatioIndex::Zero), "UR 00")?;
    let uv_one = soft(instrument, |i| i.uv_ratio(UvRatioIndex::One), "UR 01")?;
    let uv_references = uv_zero.zip(uv_one).map(|(zero, one)| UvReferences::from_raw(zero, one));
    if let Some(references) = uv_references {
        debug!("dtp70: UR 00 = {}, UR 01 = {}", references.zero, references.one);
    }
    let cross_talk = load_cross_talk(instrument)?;
    log_rejected(&cross_talk);
    let lamp_temperature = soft(instrument, Instrument::lamp_temperature, "MT")?;
    if let Some(temperature) = lamp_temperature {
        info!("dtp70: lamp temperature: {temperature}");
    }
    let lamp_usage = soft(instrument, Instrument::lamp_usage, "GG 00")?;
    if let Some(usage) = lamp_usage {
        info!("dtp70: lamp usage counter: {usage}");
    }
    let constants = LoadedConstants {
        scale,
        wavelengths,
        plaque,
        cross_talk,
        lamp_compensation,
        uv_references,
        lamp_temperature,
        lamp_usage,
    };
    debug!(
        "dtp70: calibration constants loaded: SF {} FS {} LC {} LW {} UR {} CT {}",
        constants.scale.is_ok(),
        constants.wavelengths.is_ok(),
        constants.lamp_compensation.is_some(),
        constants.plaque.is_ok(),
        constants.uv_references.is_some(),
        constants.cross_talk.is_ok()
    );
    Ok(constants)
}

/// `SF`, validated; plausible values become the instrument record's scale.
fn load_scale<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<Result<ScaleFactors, CalibrationError>, Error> {
    let Some(raw) = soft(instrument, Instrument::scale_factors, "SF")? else {
        return Ok(Err(not_read(Constant::ScaleFactors)));
    };
    let scale = ScaleFactors::from_raw(raw.x, raw.y).map_err(CalibrationError::from);
    match &scale {
        Ok(scale) => {
            debug!("dtp70: SF mm/tick X {} Y {}", scale.x_mm_per_tick(), scale.y_mm_per_tick());
            instrument.set_scale_factors(*scale);
        }
        Err(error) => debug!("dtp70: {error}: not loaded"),
    }
    Ok(scale)
}

/// The cross-talk matrix: `GC` for the blob's size, then `GC 0 size` for the whole blob
/// in one reply if it can hold the matrix, which is its last 0x400 bytes.
fn load_cross_talk<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<Result<CrossTalk, CalibrationError>, Error> {
    let Some(size) = soft(instrument, Instrument::blob_size, "GC size")? else {
        return Ok(Err(not_read(Constant::CrossTalk)));
    };
    debug!("dtp70: GC blob size {size}");
    if size < CROSS_TALK_MATRIX_BYTES {
        return Ok(Err(CalibrationError::BlobTooSmall { size }));
    }
    let Some(blob) = soft(instrument, |i| i.read_blob(0, size), "GC read")? else {
        return Ok(Err(not_read(Constant::CrossTalk)));
    };
    let start = blob.len().saturating_sub(usize::from(CROSS_TALK_MATRIX_BYTES));
    let matrix = blob.get(start..).unwrap_or_default();
    let mut entries = matrix.as_chunks::<4>().0.iter().map(|bytes| i32::from_be_bytes(*bytes));
    let raw: [[i32; Band::COUNT]; Band::COUNT] =
        std::array::from_fn(|_| std::array::from_fn(|_| entries.next().unwrap_or_default()));
    Ok(CrossTalk::from_raw(raw))
}

/// One per-channel query for each band, 400 nm first, each failing softly; stops at the
/// first failure. `None` unless all 16 were read.
fn query_channels<T: Transport, C: Clock, V>(
    instrument: &mut Instrument<T, C>,
    mnemonic: &str,
    mut query: impl FnMut(&mut Instrument<T, C>, Band) -> Result<V, Error>,
) -> Result<Option<[V; Band::COUNT]>, Error> {
    let mut values = Vec::with_capacity(Band::COUNT);
    for band in Band::ALL {
        let what = format!("{mnemonic} {}", band.wavelength_nm());
        match soft(instrument, |i| query(i, band), &what)? {
            Some(value) => values.push(value),
            None => return Ok(None),
        }
    }
    Ok(<[V; Band::COUNT]>::try_from(values).ok())
}

/// An optional query: its value, or `None` if it failed with the session alive (logged).
fn soft<T: Transport, C: Clock, V>(
    instrument: &mut Instrument<T, C>,
    query: impl FnOnce(&mut Instrument<T, C>) -> Result<V, Error>,
    what: &str,
) -> Result<Option<V>, Error> {
    match query(instrument) {
        Ok(value) => Ok(Some(value)),
        Err(error) => {
            if let Some(death) = instrument.link().death() {
                return Err(death.clone().into());
            }
            debug!("dtp70: {what} failed ({error}), not loaded");
            Ok(None)
        }
    }
}

const fn not_read(constant: Constant) -> CalibrationError {
    CalibrationError::ConstantNotRead { constant }
}

/// Logs a constant that was read but found implausible.
fn log_rejected<V>(constant: &Result<V, CalibrationError>) {
    if let Err(error) = constant
        && !matches!(error, CalibrationError::ConstantNotRead { .. })
    {
        debug!("dtp70: {error}: not loaded");
    }
}

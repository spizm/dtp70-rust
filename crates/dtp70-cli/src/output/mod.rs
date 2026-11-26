//! The measurement result and how it is written.
//!
//! A read produces a [`PatchReading`] (spectrum and XYZ) for each patch of
//! each sheet; a [`Measurement`] collects them against the chart's patches.
//! [`OutputFormat`] chooses how the result is written:
//!
//! | Format | What it is |
//! |---|---|
//! | [`OutputFormat::Ti3`] | The CGATS file `chartread` writes, which `colprof` and other Argyll tools read. See [`ti3`] |
//! | [`OutputFormat::Json`] | One JSON document with the chart metadata, the calibration standard, the wavelengths and every patch. See `json` |
//! | [`OutputFormat::Csv`] | One table, a row per patch, with the `.ti3`'s column names. See `csv_text` |
//!
//! All three hold the same values: patches in the chart's order, those that
//! were read, padding patches (`SAMPLE_ID` 0) left out. Spectra and XYZ are
//! in percent; the `.ti3` rounds them to 6 significant digits, JSON and CSV
//! keep every digit.
//!
//! A read that stops before every sheet is in hand writes the sheets that
//! are complete to the partial file ([`partial`]), from which a later run
//! resumes.

pub(crate) mod csv_text;
pub(crate) mod json;
pub mod partial;
pub mod ti3;
mod timestamp;

use std::fmt;
use std::str::FromStr;

use dtp70::spectral::PerBand;
use thiserror::Error;

pub use self::timestamp::{InvalidTimestamp, Timestamp};
use crate::cgats::NotFinite;
use crate::chart::{Chart, Patch, TARGET_INSTRUMENT};
use crate::colorimetry::{CalibrationStandard, Spectrum, SpectrumExt, Xyz};

/// The default `ORIGINATOR` of a result written by this program.
pub(crate) const ORIGINATOR: &str = "dtp70";

/// What was measured at one patch: the spectrum and the XYZ computed from it,
/// both in the calibration standard of the [`Measurement`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PatchReading {
    /// The 16-band reflectance spectrum.
    pub spectrum: Spectrum,
    /// Its D50 XYZ in percent (Y = 100 for a perfect diffuser).
    pub xyz: Xyz,
}

impl PatchReading {
    /// The reading for a patch from the reflectance the instrument measured.
    ///
    /// The instrument is taken to measure to XRDI
    /// (`CalibrationStandard::INSTRUMENT`); the spectrum is converted to
    /// `standard` if that is another, and the XYZ is computed from the
    /// converted spectrum.
    #[must_use]
    pub fn from_instrument(reflectance: &Spectrum, standard: CalibrationStandard) -> Self {
        let spectrum = reflectance.convert_standard(CalibrationStandard::INSTRUMENT, standard);
        Self { spectrum, xyz: spectrum.to_xyz() }
    }
}

/// A reading or a sheet that does not belong to the chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum RecordError {
    /// The chart has no such patch.
    #[error("the chart has no patch {patch} (it has {patch_count})")]
    NoSuchPatch {
        /// The 0-based patch index asked for.
        patch: usize,
        /// Patches in the chart.
        patch_count: usize,
    },
    /// The chart has no such sheet.
    #[error("the chart has no sheet {sheet} (it has {sheet_count})")]
    NoSuchSheet {
        /// The 0-based sheet asked for.
        sheet: usize,
        /// Sheets in the chart.
        sheet_count: usize,
    },
    /// The number of readings is not the number of patches on the sheet.
    #[error("sheet {sheet} has {expected} patches but {found} readings were given")]
    WrongReadingCount {
        /// The 0-based sheet.
        sheet: usize,
        /// Patches on the sheet.
        expected: usize,
        /// Readings given.
        found: usize,
    },
}

/// The readings of a chart, as far as they are in hand.
///
/// A measurement is made for one chart and one calibration standard; a
/// reading is stored under the patch's index in the chart. Sheets are
/// recorded whole, so a measurement from a read holds complete sheets only;
/// one loaded from a partial file is trimmed to complete sheets as well.
#[derive(Debug, Clone, PartialEq)]
pub struct Measurement {
    standard: CalibrationStandard,
    readings: Vec<Option<PatchReading>>,
}

impl Measurement {
    /// An empty measurement of a chart, in a calibration standard.
    #[must_use]
    pub fn new(chart: &Chart, standard: CalibrationStandard) -> Self {
        Self { standard, readings: vec![None; chart.patches().len()] }
    }

    /// The calibration standard the spectra and XYZ are in.
    #[must_use]
    pub(crate) fn standard(&self) -> CalibrationStandard {
        self.standard
    }

    /// The reading of a patch, by its index in the chart, if it has one.
    #[must_use]
    pub fn reading(&self, patch: usize) -> Option<&PatchReading> {
        self.readings.get(patch)?.as_ref()
    }

    /// How many patches have a reading.
    #[must_use]
    pub fn read_count(&self) -> usize {
        self.readings.iter().flatten().count()
    }

    /// Stores the reading of one patch, by its index in the chart.
    ///
    /// # Errors
    ///
    /// [`RecordError::NoSuchPatch`] for an index the chart does not have.
    pub fn insert(&mut self, patch: usize, reading: PatchReading) -> Result<(), RecordError> {
        let patch_count = self.readings.len();
        match self.readings.get_mut(patch) {
            Some(slot) => {
                *slot = Some(reading);
                Ok(())
            }
            None => Err(RecordError::NoSuchPatch { patch, patch_count }),
        }
    }

    /// Stores the readings of a whole sheet, in the sheet's cell order (patch
    /// `i` is row `i % steps`, column `i / steps`), replacing any readings
    /// the sheet had.
    ///
    /// # Errors
    ///
    /// [`RecordError::NoSuchSheet`] or [`RecordError::WrongReadingCount`];
    /// nothing is stored then.
    pub fn record_sheet(
        &mut self,
        chart: &Chart,
        sheet: usize,
        readings: impl IntoIterator<Item = PatchReading>,
    ) -> Result<(), RecordError> {
        if sheet >= chart.sheets().len() {
            return Err(RecordError::NoSuchSheet { sheet, sheet_count: chart.sheets().len() });
        }
        let indexes = chart.sheet_patch_indexes(sheet);
        let readings: Vec<PatchReading> = readings.into_iter().collect();
        if readings.len() != indexes.len() {
            return Err(RecordError::WrongReadingCount {
                sheet,
                expected: indexes.len(),
                found: readings.len(),
            });
        }
        for (&patch, reading) in indexes.iter().zip(readings) {
            self.insert(patch, reading)?;
        }
        Ok(())
    }

    /// Whether every patch of a sheet has a reading. A padding patch
    /// (`SAMPLE_ID` 0) is not written to files, so it need not have one.
    #[must_use]
    pub fn is_sheet_complete(&self, chart: &Chart, sheet: usize) -> bool {
        chart.sheets().get(sheet).is_some()
            && chart.sheet_patch_indexes(sheet).iter().all(|&patch| {
                self.reading(patch).is_some()
                    || chart.patches().get(patch).is_some_and(Patch::is_padding)
            })
    }

    /// Whether every sheet of the chart is complete.
    #[must_use]
    pub fn is_complete(&self, chart: &Chart) -> bool {
        (0..chart.sheets().len()).all(|sheet| self.is_sheet_complete(chart, sheet))
    }

    /// The 0-based numbers of the complete sheets.
    pub(crate) fn complete_sheets<'a>(
        &'a self,
        chart: &'a Chart,
    ) -> impl Iterator<Item = usize> + 'a {
        (0..chart.sheets().len()).filter(|&sheet| self.is_sheet_complete(chart, sheet))
    }

    /// Drops the readings of sheets that are not complete.
    pub(crate) fn retain_complete_sheets(&mut self, chart: &Chart) {
        let incomplete: Vec<usize> = (0..chart.sheets().len())
            .filter(|&sheet| !self.is_sheet_complete(chart, sheet))
            .flat_map(|sheet| chart.sheet_patch_indexes(sheet).iter().copied())
            .collect();
        for patch in incomplete {
            if let Some(slot) = self.readings.get_mut(patch) {
                *slot = None;
            }
        }
    }

    /// The patches that are written to a file, with their readings: in the
    /// chart's order, those that were read, padding patches left out.
    pub(crate) fn written_patches<'a>(
        &'a self,
        chart: &'a Chart,
    ) -> impl Iterator<Item = (&'a Patch, &'a PatchReading)> {
        chart.patches().iter().zip(&self.readings).filter_map(|(patch, reading)| {
            reading.as_ref().filter(|_| !patch.is_padding()).map(|reading| (patch, reading))
        })
    }

    /// Checks that the measurement can be written for a chart: it was made
    /// for a chart with the same number of patches, and every value is finite
    /// (JSON would turn a NaN into `null` without a word).
    pub(crate) fn check_writable(&self, chart: &Chart) -> Result<(), OutputError> {
        if self.readings.len() != chart.patches().len() {
            return Err(OutputError::ChartMismatch);
        }
        let finite = self.readings.iter().flatten().all(|reading| {
            reading.xyz.to_array().iter().all(|v| v.is_finite()) && reading.spectrum.is_finite()
        });
        if finite { Ok(()) } else { Err(NotFinite.into()) }
    }
}

/// Who wrote a result, when, and for which instrument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    /// `ORIGINATOR` of a `.ti3`; `ORIGINATOR` by default.
    pub originator: String,
    /// `TARGET_INSTRUMENT`; `TARGET_INSTRUMENT` by default.
    pub instrument: String,
    /// `CREATED`: when the file is written.
    pub created: Timestamp,
}

impl Provenance {
    /// This program and the DTP70, created at the given time.
    #[must_use]
    pub fn new(created: Timestamp) -> Self {
        Self {
            originator: ORIGINATOR.to_owned(),
            instrument: TARGET_INSTRUMENT.to_owned(),
            created,
        }
    }
}

/// A result cannot be written.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum OutputError {
    /// The measurement was made for another chart.
    #[error("the measurement was made for a chart with a different number of patches")]
    ChartMismatch,
    /// A value is NaN or infinite.
    #[error("a measured value is not finite: {0}")]
    NotFinite(#[from] NotFinite),
    /// A name from the chart cannot be put in a `.ti3`.
    #[error("the chart cannot be written to a .ti3: {0}")]
    Name(#[from] crate::cgats::NameError),
    /// JSON serialisation failed.
    #[error("cannot write JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// CSV serialisation failed.
    #[error("cannot write CSV: {0}")]
    Csv(#[from] csv::Error),
}

/// How a result is written: `--format ti3`, `json` or `csv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, clap::ValueEnum)]
pub enum OutputFormat {
    /// The CGATS `.ti3` of `chartread` ([`ti3`]).
    #[default]
    #[value(help = "The CGATS file `chartread` writes, which `colprof` reads")]
    Ti3,
    /// One JSON document (`json`).
    #[value(help = "One JSON document")]
    Json,
    /// One CSV table (`csv_text`).
    #[value(help = "One CSV table")]
    Csv,
}

impl OutputFormat {
    /// The usual file name extension, without the dot.
    #[must_use]
    pub(crate) const fn extension(self) -> &'static str {
        match self {
            Self::Ti3 => "ti3",
            Self::Json => "json",
            Self::Csv => "csv",
        }
    }

    /// Writes the result of a read in this format.
    ///
    /// # Errors
    ///
    /// [`OutputError`]: the measurement is not of this chart, or a value is
    /// not finite.
    pub fn render(
        self,
        chart: &Chart,
        measurement: &Measurement,
        provenance: &Provenance,
    ) -> Result<String, OutputError> {
        match self {
            Self::Ti3 => ti3::render(chart, measurement, provenance),
            Self::Json => json::render(chart, measurement, provenance),
            Self::Csv => csv_text::render(chart, measurement),
        }
    }
}

impl fmt::Display for OutputFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.extension())
    }
}

/// A format name that is none of ti3, json, csv.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown output format {0:?}: use ti3, json or csv")]
pub struct UnknownOutputFormat(pub(crate) String);

impl FromStr for OutputFormat {
    type Err = UnknownOutputFormat;

    /// Parses `ti3`, `json` or `csv` in any case.
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        [Self::Ti3, Self::Json, Self::Csv]
            .into_iter()
            .find(|format| format.extension().eq_ignore_ascii_case(name))
            .ok_or_else(|| UnknownOutputFormat(name.to_owned()))
    }
}

/// The spectral field names, `SPEC_400` to `SPEC_700`: the wavelength of
/// each band in nm, at least three digits.
pub(crate) fn spectral_field_names() -> PerBand<String> {
    PerBand::from_fn(|band| format!("SPEC_{:03}", band.wavelength_nm()))
}

/// The fields of a result in order, which are the `.ti3`'s fields and the
/// CSV's columns: `SAMPLE_ID`, `SAMPLE_LOC`, the chart's device fields,
/// `XYZ_X`, `XYZ_Y`, `XYZ_Z` and the spectral fields.
pub(crate) fn result_fields(chart: &Chart) -> Vec<String> {
    ["SAMPLE_ID", "SAMPLE_LOC"]
        .into_iter()
        .map(str::to_owned)
        .chain(chart.device_fields().iter().cloned())
        .chain(["XYZ_X", "XYZ_Y", "XYZ_Z"].into_iter().map(str::to_owned))
        .chain(spectral_field_names().into_array())
        .collect()
}

#[cfg(test)]
mod tests;

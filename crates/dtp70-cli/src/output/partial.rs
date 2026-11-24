//! The partial file: the sheets of a read that stopped, and resuming from it.
//!
//! A read that ends before the chart is complete (the user gave up, a sheet
//! was skipped, or the read started at a later sheet) writes the patches of
//! the **complete sheets** in hand to `OUTPUT.partial` ([`files::partial_path`]),
//! a `.ti3` of the same form that holds only those patches. A later run
//! reads it back with [`resume`]: its patches are matched to the chart by
//! `SAMPLE_LOC` (and `SAMPLE_ID`, which must agree), a sheet counts only if
//! all its patches are there, and the other sheets are read again. The
//! values taken from the file are its 6 significant digits.
//!
//! [`files::partial_path`]: crate::files::partial_path

use std::borrow::Cow;
use std::collections::HashMap;

use thiserror::Error;

use super::{Measurement, OutputError, PatchReading, Provenance, spectral_field_names, ti3};
use crate::cgats::{Cell, Document, ParseError};
use crate::chart::Chart;
use crate::colorimetry::{
    BAND_COUNT, CalibrationStandard, SpectrumExt, Xyz, spectrum_from_percent,
};

/// The text of the partial file: the `.ti3` of the complete sheets of a
/// measurement. Readings of a part-filled sheet are left out.
///
/// # Errors
///
/// As [`ti3::render`].
pub fn render(
    chart: &Chart,
    measurement: &Measurement,
    provenance: &Provenance,
) -> Result<String, OutputError> {
    let mut complete = measurement.clone();
    complete.retain_complete_sheets(chart);
    ti3::render(chart, &complete, provenance)
}

/// A partial file that cannot be used to resume.
#[derive(Debug, Clone, PartialEq, Error)]
#[non_exhaustive]
pub enum PartialError {
    /// The file is not CGATS.
    #[error("not readable: {0}")]
    Syntax(#[from] ParseError),
    /// The file is not a `.ti3` with `SAMPLE_ID` and `SAMPLE_LOC`.
    #[error("it is not a .ti3 file with SAMPLE_ID and SAMPLE_LOC")]
    NotTi3,
    /// The XYZ or the spectral fields are missing.
    #[error("it lacks the XYZ or the 400..700 nm spectral fields ({field})")]
    MissingField {
        /// The first missing field.
        field: String,
    },
    /// A value that should be a number is not.
    #[error("patch {id} '{location}': the value of {field} is not a number")]
    NotANumber {
        /// The patch's `SAMPLE_ID`.
        id: String,
        /// Its `SAMPLE_LOC`.
        location: String,
        /// The field.
        field: String,
    },
    /// The file holds another calibration standard than this run writes.
    #[error(
        "it holds calibration standard {found}, this run writes {expected}: give the same calibration standard"
    )]
    WrongStandard {
        /// `DEVCALSTD` of the file, or `(none)`.
        found: String,
        /// The standard of this run.
        expected: CalibrationStandard,
    },
    /// A patch of the file is not in the chart.
    #[error("patch {id} '{location}' is not in the chart: the partial file is of another chart")]
    UnknownPatch {
        /// The patch's `SAMPLE_ID`.
        id: String,
        /// Its `SAMPLE_LOC`.
        location: String,
    },
}

/// What [`resume`] took from a partial file.
#[derive(Debug, Clone, PartialEq)]
pub struct Resumed {
    /// The readings of the complete sheets.
    pub measurement: Measurement,
    /// Complete sheets taken from the file.
    pub sheets_kept: usize,
    /// Sheets in the chart.
    pub sheets_total: usize,
}

/// Takes the readings of a partial file for a chart.
///
/// The file must be a `.ti3` of this chart with the XYZ and the 16 spectral
/// fields and the calibration standard of this run. Patches are matched to
/// the chart by `SAMPLE_LOC`; their `SAMPLE_ID` must agree. Only sheets that
/// are complete in the file are kept.
///
/// # Errors
///
/// [`PartialError`] says why the file does not fit.
pub fn resume(
    chart: &Chart,
    text: &str,
    standard: CalibrationStandard,
) -> Result<Resumed, PartialError> {
    let document = Document::parse(text)?;
    let table = document
        .first_table()
        .filter(|_| document.identifier == ti3::IDENTIFIER)
        .ok_or(PartialError::NotTi3)?;
    let location_field = table.field_index("SAMPLE_LOC").ok_or(PartialError::NotTi3)?;
    let id_field = table.field_index("SAMPLE_ID").ok_or(PartialError::NotTi3)?;
    let find = |name: &str| {
        table.field_index(name).ok_or_else(|| PartialError::MissingField { field: name.to_owned() })
    };
    let xyz_fields = [find("XYZ_X")?, find("XYZ_Y")?, find("XYZ_Z")?];
    let spectrum_fields =
        spectral_field_names().iter().map(|name| find(name)).collect::<Result<Vec<_>, _>>()?;
    let found = table.keyword("DEVCALSTD");
    if found.and_then(|name| name.parse::<CalibrationStandard>().ok()) != Some(standard) {
        return Err(PartialError::WrongStandard {
            found: found.unwrap_or("(none)").to_owned(),
            expected: standard,
        });
    }

    let mut by_location: HashMap<&str, usize> = HashMap::new();
    for (index, patch) in chart.patches().iter().enumerate() {
        by_location.entry(patch.location.as_str()).or_insert(index);
    }
    let mut measurement = Measurement::new(chart, standard);
    for row in table.rows() {
        let text_of =
            |field: usize| row.get(field).and_then(Cell::as_text).map_or_default(Cow::into_owned);
        let (id, location) = (text_of(id_field), text_of(location_field));
        let patch_index = by_location
            .get(location.as_str())
            .copied()
            .filter(|&index| chart.patches().get(index).is_some_and(|p| p.id == id))
            .ok_or_else(|| PartialError::UnknownPatch {
                id: id.clone(),
                location: location.clone(),
            })?;
        let number = |field: usize| {
            row.get(field).and_then(Cell::as_number).ok_or_else(|| PartialError::NotANumber {
                id: id.clone(),
                location: location.clone(),
                field: table.fields().get(field).cloned().unwrap_or_default(),
            })
        };
        let [x, y, z] = xyz_fields.map(number);
        let xyz = Xyz { x: x?, y: y?, z: z? };
        let percent = spectrum_fields.iter().map(|&f| number(f)).collect::<Result<Vec<_>, _>>()?;
        let spectrum = <[f64; BAND_COUNT]>::try_from(percent)
            .ok()
            .map(spectrum_from_percent)
            .filter(SpectrumExt::is_finite)
            .ok_or_else(|| PartialError::NotANumber {
                id: id.clone(),
                location: location.clone(),
                field: "the spectrum".to_owned(),
            })?;
        // The index came from this chart, so it exists.
        let _ = measurement.insert(patch_index, PatchReading { spectrum, xyz });
    }
    measurement.retain_complete_sheets(chart);
    let sheets_kept = measurement.complete_sheets(chart).count();
    Ok(Resumed { measurement, sheets_kept, sheets_total: chart.sheets().len() })
}

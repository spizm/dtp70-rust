//! The partial file: the sheets of a read that stopped, and resuming from it.
//!
//! A read that ends before the chart is complete (the user gave up, a sheet
//! was skipped, or the read started at a later sheet) writes the patches of
//! the **complete sheets** in hand to `OUTPUT.partial` ([`files::partial_path`]),
//! a `.ti3` of the same form that holds only those patches, with one keyword
//! more: [`FINGERPRINT_KEYWORD`], the chart's [`fingerprint`]. A later run
//! reads it back with [`resume`], which refuses a file that is not of the
//! chart as it is now:
//!
//! - the fingerprint, where the file has one, must be the chart's;
//! - `COLOR_REP` must be the chart's with `_XYZ` added, and the device
//!   fields the chart's, in its order;
//! - every patch is matched to the chart by `SAMPLE_LOC`, its `SAMPLE_ID`
//!   must agree, and its device values must be the chart's as the file
//!   writes them (6 significant digits).
//!
//! The last two checks also cover a partial file without the fingerprint,
//! such as a `.ti3` from another program. A sheet counts only if all its patches are
//! there; the other sheets are read again. The values taken from the file are
//! its 6 significant digits.
//!
//! [`files::partial_path`]: crate::files::partial_path

use std::borrow::Cow;
use std::collections::HashMap;

use thiserror::Error;

use super::{Measurement, OutputError, PatchReading, Provenance, spectral_field_names, ti3};
use crate::cgats::{self, Cell, Document, Keyword, ParseError};
use crate::chart::{Chart, is_device_field};
use crate::colorimetry::{
    BAND_COUNT, CalibrationStandard, SpectrumExt, Xyz, spectrum_from_percent,
};

/// The keyword of a partial file that holds the [`fingerprint`] of the chart
/// it was written for.
pub const FINGERPRINT_KEYWORD: &str = "DTP70_CHART_FINGERPRINT";

/// The start of every fingerprint: the version of what is hashed, so that a
/// later change of the recipe is told apart from a changed chart.
const FINGERPRINT_VERSION: &str = "v1";

/// What the fingerprint writes for a number that has no 6-digit form (not
/// finite). A chart's numbers are finite, so this is never written.
const NOT_FINITE: &str = "?";

/// 64-bit FNV-1a: a small, stable hash, enough to tell one chart from an
/// edited one by accident (it is not meant to resist a forger).
struct Fnv1a(u64);

impl Fnv1a {
    /// The FNV-1a 64-bit offset basis.
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    /// The FNV-1a 64-bit prime.
    const PRIME: u64 = 0x0100_0000_01b3;

    fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(Self::PRIME);
        }
    }

    /// A count, as 8 little-endian bytes, the same on every platform.
    fn count(&mut self, count: usize) {
        self.bytes(&u64::try_from(count).unwrap_or(u64::MAX).to_le_bytes());
    }

    /// A text, its length first, so that no two lists of texts hash alike by
    /// moving a boundary.
    fn text(&mut self, text: &str) {
        self.count(text.len());
        self.bytes(text.as_bytes());
    }

    /// A number as a file writes it: 6 significant digits.
    fn number(&mut self, value: f64) {
        self.text(&cgats::format_real(value).unwrap_or_else(|_| NOT_FINITE.to_owned()));
    }
}

/// The fingerprint of a chart: `v1:` and 16 hexadecimal digits of a 64-bit
/// FNV-1a hash of what decides which reading belongs to which patch.
///
/// Hashed, in this order: `COLOR_REP`; the device field names; the steps per
/// pass, the passes of each sheet and the grid (origin, pass and step
/// increments, mm, 6 significant digits); every patch in the `.ti2`'s order
/// with its `SAMPLE_ID`, `SAMPLE_LOC` and device values (6 significant
/// digits, as a `.ti3` writes them); and the reading order. The expected XYZ
/// and the other keywords are not part of it. Texts are hashed with their
/// length, counts as 8 little-endian bytes.
#[must_use]
pub fn fingerprint(chart: &Chart) -> String {
    let mut hash = Fnv1a::new();
    hash.text(chart.color_rep());
    hash.count(chart.device_fields().len());
    for field in chart.device_fields() {
        hash.text(field);
    }
    hash.count(chart.steps());
    hash.count(chart.sheets().len());
    for sheet in chart.sheets() {
        hash.count(sheet.pass_count);
    }
    if let Some(sheet) = chart.sheets().first() {
        let grid = &sheet.grid;
        for value in [
            grid.origin_x_mm,
            grid.origin_y_mm,
            grid.pass_increment_x_mm,
            grid.pass_increment_y_mm,
            grid.step_increment_x_mm,
            grid.step_increment_y_mm,
        ] {
            hash.number(value);
        }
    }
    hash.count(chart.patches().len());
    for patch in chart.patches() {
        hash.text(&patch.id);
        hash.text(&patch.location);
        for &value in &patch.device_values {
            hash.number(value);
        }
    }
    hash.count(chart.reading_order().len());
    for &index in chart.reading_order() {
        hash.count(index);
    }
    format!("{FINGERPRINT_VERSION}:{:016x}", hash.0)
}

/// The text of the partial file: the `.ti3` of the complete sheets of a
/// measurement, with the chart's [`fingerprint`] after the other keywords.
/// Readings of a part-filled sheet are left out.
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
    let mut document = ti3::to_document(chart, &complete, provenance)?;
    if let Some(table) = document.tables.first_mut() {
        table.push_keyword(Keyword {
            name: FINGERPRINT_KEYWORD.to_owned(),
            value: fingerprint(chart),
        })?;
    }
    Ok(document.to_text()?)
}

/// What to do about a partial file that is not of the chart as it is now.
const START_AGAIN: &str = "the .ti2 has changed since the partial file was written, or the file \
     is of another chart: to read the chart from the start, run without --resume and with \
     --discard-partial";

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
    /// The file's chart fingerprint is not the chart's.
    #[error(
        "it was written for a chart with fingerprint {found}, not this one's {expected}: {START_AGAIN}"
    )]
    OtherChart {
        /// The file's [`FINGERPRINT_KEYWORD`].
        found: String,
        /// The chart's [`fingerprint`].
        expected: String,
    },
    /// The file's `COLOR_REP` is not the chart's with `_XYZ` added.
    #[error("its COLOR_REP is {found}, the chart's gives {expected}: {START_AGAIN}")]
    ColorRep {
        /// The file's `COLOR_REP`, or `(none)`.
        found: String,
        /// What it should be.
        expected: String,
    },
    /// The file's device fields are not the chart's.
    #[error(
        "its device fields are [{}], the chart's are [{}]: {START_AGAIN}",
        .found.join(" "), .expected.join(" ")
    )]
    DeviceFields {
        /// The file's, in its order.
        found: Vec<String>,
        /// The chart's, in its order.
        expected: Vec<String>,
    },
    /// A patch of the file is not in the chart.
    #[error("patch {id} '{location}' is not in the chart: {START_AGAIN}")]
    UnknownPatch {
        /// The patch's `SAMPLE_ID`.
        id: String,
        /// Its `SAMPLE_LOC`.
        location: String,
    },
    /// A patch's device value is not the chart's.
    #[error(
        "patch {id} '{location}' has {field} {found} in the partial file but {expected} in the chart: {START_AGAIN}"
    )]
    DeviceValue {
        /// The patch's `SAMPLE_ID`.
        id: String,
        /// Its `SAMPLE_LOC`.
        location: String,
        /// The device field.
        field: String,
        /// The file's value, as the file writes it.
        found: String,
        /// The chart's, as the file would write it.
        expected: String,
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

/// The name of a field of a `.ti3` that holds a device value.
fn is_device_field_of_ti3(name: &str) -> bool {
    is_device_field(name) && !name.starts_with("SPEC_")
}

/// A number in the form a `.ti3` writes it, for comparing and for messages.
fn as_written(value: f64) -> String {
    cgats::format_real(value).unwrap_or_else(|_| NOT_FINITE.to_owned())
}

/// Takes the readings of a partial file for a chart.
///
/// The file must be a `.ti3` of this chart (see the module documentation for
/// what is compared) with the XYZ and the 16 spectral fields and the
/// calibration standard of this run. Only sheets that are complete in the
/// file are kept.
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
    if let Some(found) = table.keyword(FINGERPRINT_KEYWORD) {
        let expected = fingerprint(chart);
        if found != expected {
            return Err(PartialError::OtherChart { found: found.to_owned(), expected });
        }
    }
    let expected_color_rep = format!("{}_XYZ", chart.color_rep());
    if table.keyword("COLOR_REP") != Some(expected_color_rep.as_str()) {
        return Err(PartialError::ColorRep {
            found: table.keyword("COLOR_REP").unwrap_or("(none)").to_owned(),
            expected: expected_color_rep,
        });
    }
    let device_fields: Vec<(usize, &String)> = table
        .fields()
        .iter()
        .enumerate()
        .filter(|(_, name)| is_device_field_of_ti3(name))
        .collect();
    if !device_fields.iter().map(|(_, name)| *name).eq(chart.device_fields()) {
        return Err(PartialError::DeviceFields {
            found: device_fields.iter().map(|(_, name)| (*name).clone()).collect(),
            expected: chart.device_fields().to_vec(),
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
        let (patch_index, patch) = by_location
            .get(location.as_str())
            .and_then(|&index| chart.patches().get(index).map(|patch| (index, patch)))
            .filter(|(_, patch)| patch.id == id)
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
        for (&(field, name), &expected) in device_fields.iter().zip(&patch.device_values) {
            let (found, expected) = (as_written(number(field)?), as_written(expected));
            if found != expected {
                return Err(PartialError::DeviceValue {
                    id,
                    location,
                    field: name.clone(),
                    found,
                    expected,
                });
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The published FNV-1a 64-bit test vectors (the FNV authors' list).
    #[test]
    fn fnv1a_matches_the_reference_vectors() {
        let hash = |bytes: &[u8]| {
            let mut hash = Fnv1a::new();
            hash.bytes(bytes);
            hash.0
        };
        assert_eq!(hash(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(hash(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(hash(b"foobar"), 0x8594_4171_f739_67e8);
    }
}

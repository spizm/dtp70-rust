//! The `.ti3` file: what `chartread` writes for a chart, byte for byte.
//!
//! The identifier is `CTI3`; the keywords are `DESCRIPTOR`, `ORIGINATOR`,
//! `CREATED`, `DEVICE_CLASS "OUTPUT"`, the chart's `SINGLE_DIM_STEPS`,
//! `COMP_GREY_STEPS`, `MULTI_DIM_STEPS`, `FULL_SPREAD_PATCHES` and ink limits
//! (those it has), `COLOR_REP` with `_XYZ` added, `TARGET_INSTRUMENT`,
//! `DEVCALSTD`, `SPECTRAL_BANDS "16"`, `SPECTRAL_START_NM "400.000000"` and
//! `SPECTRAL_END_NM "700.000000"`. The fields are `SAMPLE_ID`, `SAMPLE_LOC`,
//! the chart's device fields, `XYZ_X`, `XYZ_Y`, `XYZ_Z` and `SPEC_400` to
//! `SPEC_700`. The rows are the patches that were read, in the chart's
//! order, with Argyll's 6 significant digit number format.

use super::{Measurement, OutputError, Provenance, spectral_field_names};
use crate::cgats::{Cell, Document, Keyword, Table};
use crate::chart::Chart;
use crate::colorimetry::{BAND_COUNT, FIRST_BAND_NM, LAST_BAND_NM, SpectrumExt};

/// The identifier line of a `.ti3`.
pub const IDENTIFIER: &str = "CTI3";

/// The `DESCRIPTOR` of a `.ti3`.
const DESCRIPTOR: &str = "Argyll Calibration Target chart information 3";

/// The `DEVICE_CLASS` of a `.ti3` made from a printed chart.
const DEVICE_CLASS: &str = "OUTPUT";

/// Adds `name value` to a keyword list.
fn keyword(name: &str, value: impl Into<String>) -> Keyword {
    Keyword { name: name.to_owned(), value: value.into() }
}

/// The `.ti3` as a CGATS document.
///
/// # Errors
///
/// [`OutputError::ChartMismatch`] if the measurement is of another chart;
/// [`OutputError::Name`] if a field name of the chart cannot be written.
pub fn to_document(
    chart: &Chart,
    measurement: &Measurement,
    provenance: &Provenance,
) -> Result<Document, OutputError> {
    measurement.check_writable(chart)?;
    let mut keywords = vec![
        keyword("DESCRIPTOR", DESCRIPTOR),
        keyword("ORIGINATOR", provenance.originator.as_str()),
        keyword("CREATED", provenance.created.to_string()),
        keyword("DEVICE_CLASS", DEVICE_CLASS),
    ];
    keywords.extend(chart.carried_keywords().iter().cloned());
    keywords.push(keyword("COLOR_REP", format!("{}_XYZ", chart.color_rep())));
    keywords.push(keyword("TARGET_INSTRUMENT", provenance.instrument.as_str()));
    keywords.push(keyword("DEVCALSTD", measurement.standard().as_str()));
    keywords.push(keyword("SPECTRAL_BANDS", BAND_COUNT.to_string()));
    keywords.push(keyword("SPECTRAL_START_NM", format!("{FIRST_BAND_NM:.6}")));
    keywords.push(keyword("SPECTRAL_END_NM", format!("{LAST_BAND_NM:.6}")));

    let fields: Vec<String> = ["SAMPLE_ID", "SAMPLE_LOC"]
        .into_iter()
        .map(str::to_owned)
        .chain(chart.device_fields().iter().cloned())
        .chain(["XYZ_X", "XYZ_Y", "XYZ_Z"].into_iter().map(str::to_owned))
        .chain(spectral_field_names())
        .collect();
    let mut table = Table::new(keywords, fields)?;
    for (patch, reading) in measurement.written_patches(chart) {
        let row = [Cell::Text(patch.id.clone()), Cell::Quoted(patch.location.clone())]
            .into_iter()
            .chain(patch.device_values.iter().map(|&value| Cell::Real(value)))
            .chain(reading.xyz.to_array().map(Cell::Real))
            .chain(reading.spectrum.percent().map(Cell::Real))
            .collect();
        // The row has one cell per field by construction.
        let _ = table.push_row(row);
    }
    Ok(Document { identifier: IDENTIFIER.to_owned(), tables: vec![table] })
}

/// The text of the `.ti3`.
///
/// # Errors
///
/// As [`to_document`], and [`OutputError::NotFinite`] for a NaN or infinite
/// value in a reading.
pub fn render(
    chart: &Chart,
    measurement: &Measurement,
    provenance: &Provenance,
) -> Result<String, OutputError> {
    Ok(to_document(chart, measurement, provenance)?.to_text()?)
}

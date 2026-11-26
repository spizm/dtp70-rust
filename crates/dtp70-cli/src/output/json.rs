//! The result as JSON.
//!
//! One document, pretty printed, UTF-8, ending in a newline:
//!
//! ```json
//! {
//!   "schema": "dtp70-measurement",
//!   "schema_version": 1,
//!   "originator": "dtp70",
//!   "instrument": "X-Rite DTP70",
//!   "created": "2026-11-20T18:56:29+01:00",
//!   "calibration_standard": "XRDI",
//!   "units": { "xyz": "...", "spectrum": "..." },
//!   "chart": {
//!     "color_rep": "iRGB",
//!     "device_fields": ["RGB_R", "RGB_G", "RGB_B"],
//!     "patch_count": 400,
//!     "sheet_count": 2,
//!     "steps_per_pass": 22,
//!     "keywords": [{ "name": "SINGLE_DIM_STEPS", "value": "11" }]
//!   },
//!   "spectral": { "band_count": 16, "wavelengths_nm": [400.0, 420.0, "..."] },
//!   "patches": [
//!     {
//!       "id": "1",
//!       "location": "L2",
//!       "device": { "RGB_R": 100.0, "RGB_G": 100.0, "RGB_B": 100.0 },
//!       "xyz": { "x": 75.38, "y": 77.89, "z": 66.79 },
//!       "spectrum": [49.67, 68.04, "..."]
//!     }
//!   ]
//! }
//! ```
//!
//! - `schema` and `schema_version` identify the document; the version
//!   changes when a field is removed or changes meaning.
//! - `created` is the local time of the machine with its offset from UTC
//!   (ISO 8601; `+00:00` where the time zone cannot be found). The `.ti3`'s
//!   `CREATED` is the same wall-clock time, without the offset.
//! - `chart.keywords` lists the chart's keywords a `.ti3` carries over
//!   (`SINGLE_DIM_STEPS`, ink limits, ...), as `{ "name", "value" }` objects
//!   in the order the `.ti3` writes them, values as text; absent keywords are
//!   left out. A list, not an object, so that the order is kept and a name
//!   could appear twice; the `.ti3`, as `chartread`, carries the first value
//!   of a keyword the chart repeats, and so does this list.
//! - `chart.patch_count` counts the chart's patches without the padding
//!   patches (`SAMPLE_ID` 0), which are not written: it is the length of
//!   `patches`, as the result is written only when every sheet is read.
//! - `spectral.wavelengths_nm` is the wavelength of each element of every
//!   patch's `spectrum`, which is reflectance in percent, in the calibration
//!   standard named by `calibration_standard`.
//! - `xyz` is D50, CIE 1931 2 degree observer, in percent with Y = 100 for a
//!   perfect diffuser, negative values clamped to 0.
//! - `device` maps each device field of the chart to the patch's value, in
//!   the chart's units (percent for `RGB_` and `CMYK_`), in the chart's
//!   field order.
//! - Patches are in the chart's order, padding patches left out. Numbers are
//!   not rounded.

use dtp70::Band;
use serde::Serialize;
use serde::ser::{SerializeMap, Serializer};

use super::{Measurement, OutputError, Provenance};
use crate::chart::Chart;
use crate::colorimetry::{Nanometres, SpectrumExt};

/// Value of `schema`.
pub(crate) const SCHEMA: &str = "dtp70-measurement";

/// Value of `schema_version`.
pub(crate) const SCHEMA_VERSION: u32 = 1;

/// What `xyz` is, for a reader of the file.
const XYZ_UNIT: &str = "percent, D50, CIE 1931 2 degree observer, Y = 100 for a perfect diffuser";

/// What `spectrum` is, for a reader of the file.
const SPECTRUM_UNIT: &str = "percent reflectance";

#[derive(Serialize)]
struct Document<'a> {
    schema: &'static str,
    schema_version: u32,
    originator: &'a str,
    instrument: &'a str,
    created: String,
    calibration_standard: &'static str,
    units: Units,
    chart: ChartInfo<'a>,
    spectral: Spectral,
    patches: Vec<PatchInfo<'a>>,
}

#[derive(Serialize)]
struct Units {
    xyz: &'static str,
    spectrum: &'static str,
}

#[derive(Serialize)]
struct ChartInfo<'a> {
    color_rep: &'a str,
    device_fields: &'a [String],
    patch_count: usize,
    sheet_count: usize,
    steps_per_pass: usize,
    keywords: Vec<KeywordInfo<'a>>,
}

#[derive(Serialize)]
struct KeywordInfo<'a> {
    name: &'a str,
    value: &'a str,
}

#[derive(Serialize)]
struct Spectral {
    band_count: usize,
    wavelengths_nm: [f64; Band::COUNT],
}

#[derive(Serialize)]
struct PatchInfo<'a> {
    id: &'a str,
    location: &'a str,
    device: Device<'a>,
    xyz: XyzInfo,
    spectrum: [f64; Band::COUNT],
}

#[derive(Serialize)]
struct XyzInfo {
    x: f64,
    y: f64,
    z: f64,
}

/// Device values as a JSON object in the chart's field order.
struct Device<'a> {
    fields: &'a [String],
    values: &'a [f64],
}

impl Serialize for Device<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.fields.len()))?;
        for (field, value) in self.fields.iter().zip(self.values) {
            map.serialize_entry(field, value)?;
        }
        map.end()
    }
}

/// The result as JSON text (see the module documentation for the schema).
///
/// # Errors
///
/// [`OutputError::ChartMismatch`] if the measurement is of another chart;
/// [`OutputError::Json`] for a value JSON cannot hold (NaN, infinity).
pub(crate) fn render(
    chart: &Chart,
    measurement: &Measurement,
    provenance: &Provenance,
) -> Result<String, OutputError> {
    measurement.check_writable(chart)?;
    let patches = measurement
        .written_patches(chart)
        .map(|(patch, reading)| PatchInfo {
            id: &patch.id,
            location: &patch.location,
            device: Device { fields: chart.device_fields(), values: &patch.device_values },
            xyz: XyzInfo { x: reading.xyz.x, y: reading.xyz.y, z: reading.xyz.z },
            spectrum: reading.spectrum.percent().into_array(),
        })
        .collect();
    let document = Document {
        schema: SCHEMA,
        schema_version: SCHEMA_VERSION,
        originator: &provenance.originator,
        instrument: &provenance.instrument,
        created: provenance.created.to_iso8601(),
        calibration_standard: measurement.standard().as_str(),
        units: Units { xyz: XYZ_UNIT, spectrum: SPECTRUM_UNIT },
        chart: ChartInfo {
            color_rep: chart.color_rep(),
            device_fields: chart.device_fields(),
            patch_count: chart.patches().iter().filter(|patch| !patch.is_padding()).count(),
            sheet_count: chart.sheets().len(),
            steps_per_pass: chart.steps(),
            keywords: chart
                .carried_keywords()
                .iter()
                .map(|k| KeywordInfo { name: &k.name, value: &k.value })
                .collect(),
        },
        spectral: Spectral {
            band_count: Band::COUNT,
            wavelengths_nm: Band::ALL.map(|band| Nanometres::from(band).get()),
        },
        patches,
    };
    let mut text = serde_json::to_string_pretty(&document)?;
    text.push('\n');
    Ok(text)
}

//! The result as CSV.
//!
//! One header row and a row per patch, comma separated, `\n` line ends,
//! fields quoted only when they must be. The columns are the `.ti3`'s:
//!
//! ```text
//! SAMPLE_ID,SAMPLE_LOC,RGB_R,RGB_G,RGB_B,XYZ_X,XYZ_Y,XYZ_Z,SPEC_400,SPEC_420,...,SPEC_700
//! ```
//!
//! `SAMPLE_ID` and `SAMPLE_LOC` identify the patch, then come the chart's
//! device fields in the chart's order, XYZ in percent (D50, 2 degree
//! observer, Y = 100 for a perfect diffuser) and the 16 reflectance values in
//! percent, 400 to 700 nm in 20 nm steps, in the calibration standard the
//! caller chose. The rows are the patches that were read, in the chart's
//! order, padding patches left out. Numbers are not rounded. CSV has no
//! place for the file's metadata (calibration standard, time); use JSON or
//! `.ti3` when that is needed.

use super::{Measurement, OutputError, result_fields};
use crate::chart::Chart;
use crate::colorimetry::SpectrumExt;

/// The result as CSV text.
///
/// # Errors
///
/// [`OutputError::ChartMismatch`] if the measurement is of another chart;
/// [`OutputError::Csv`] if the text cannot be produced.
pub(crate) fn render(chart: &Chart, measurement: &Measurement) -> Result<String, OutputError> {
    measurement.check_writable(chart)?;
    let mut writer =
        csv::WriterBuilder::new().terminator(csv::Terminator::Any(b'\n')).from_writer(vec![]);
    writer.write_record(result_fields(chart))?;
    for (patch, reading) in measurement.written_patches(chart) {
        let numbers = patch
            .device_values
            .iter()
            .copied()
            .chain(reading.xyz.to_array())
            .chain(reading.spectrum.percent().into_array())
            .map(|value| value.to_string());
        writer
            .write_record([patch.id.clone(), patch.location.clone()].into_iter().chain(numbers))?;
    }
    let bytes = writer.into_inner().map_err(|e| csv::Error::from(e.into_error()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

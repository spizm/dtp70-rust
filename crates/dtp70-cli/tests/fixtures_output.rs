//! The result writers against the `.ti3` files Argyll's `chartread` wrote.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

mod common;

use common::FIXTURES;
use dtp70_cli::cgats::Document;
use dtp70_cli::chart::Chart;
use dtp70_cli::colorimetry::{CalibrationStandard, Spectrum, SpectrumExt};
use dtp70_cli::output::{Measurement, OutputFormat, PatchReading, Provenance, partial, ti3};

/// `ORIGINATOR` of the files chartread wrote.
const CHARTREAD: &str = "Argyll chartread";

/// The readings in a chartread `.ti3`, taken the way a resume takes them.
fn reference_measurement(chart: &Chart, ti3_text: &str) -> Measurement {
    let resumed = partial::resume(chart, ti3_text, CalibrationStandard::Xrdi).unwrap();
    assert_eq!(resumed.sheets_kept, resumed.sheets_total);
    resumed.measurement
}

fn chartread_provenance(fixture: &common::Fixture) -> Provenance {
    Provenance { originator: CHARTREAD.to_owned(), ..Provenance::new(fixture.timestamp()) }
}

/// The `.ti3` writer reproduces chartread's file byte for byte from the same
/// chart and the same readings: keywords, field order, the 6 significant
/// digit number format, the padding of the identifier.
#[test]
fn ti3_is_byte_for_byte_chartreads() {
    for fixture in &FIXTURES {
        let chart = Chart::parse(&fixture.ti2()).unwrap();
        let reference = fixture.ti3();
        let measurement = reference_measurement(&chart, &reference);
        assert!(measurement.is_complete(&chart));
        let text = ti3::render(&chart, &measurement, &chartread_provenance(fixture)).unwrap();
        assert_eq!(text, reference, "{}.ti3", fixture.name);
        // The same through the format enum.
        let again =
            OutputFormat::Ti3.render(&chart, &measurement, &chartread_provenance(fixture)).unwrap();
        assert_eq!(again, reference);
    }
}

/// XYZ computed here from the file's spectra agrees with the XYZ Argyll wrote
/// to the file: the C project's limit is 1e-4 (percent units).
#[test]
fn xyz_agrees_with_argyll_on_real_reads() {
    const LIMIT: f64 = 1.0e-4;
    for fixture in &FIXTURES {
        let chart = Chart::parse(&fixture.ti2()).unwrap();
        let measurement = reference_measurement(&chart, &fixture.ti3());
        let mut worst = 0.0_f64;
        for index in 0..chart.patches().len() {
            let reading = measurement.reading(index).unwrap();
            let ours = reading.spectrum.to_xyz().to_array();
            for (a, b) in ours.iter().zip(reading.xyz.to_array()) {
                worst = worst.max((a - b).abs());
            }
        }
        assert!(worst <= LIMIT, "{}: XYZ differs by {worst:e}", fixture.name);
    }
}

fn converted(
    chart: &Chart,
    measurement: &Measurement,
    standard: CalibrationStandard,
) -> Measurement {
    let mut out = Measurement::new(chart, standard);
    for index in 0..chart.patches().len() {
        let reflectance = measurement.reading(index).unwrap().spectrum;
        out.insert(index, PatchReading::from_instrument(&reflectance, standard)).unwrap();
    }
    out
}

#[test]
fn another_calibration_standard_is_named_and_converted() {
    let fixture = &FIXTURES[0];
    let chart = Chart::parse(&fixture.ti2()).unwrap();
    let xrdi = reference_measurement(&chart, &fixture.ti3());
    let xrga = converted(&chart, &xrdi, CalibrationStandard::Xrga);
    let text = ti3::render(&chart, &xrga, &chartread_provenance(fixture)).unwrap();
    let document = Document::parse(&text).unwrap();
    assert_eq!(document.first_table().unwrap().keyword("DEVCALSTD"), Some("XRGA"));
    // The spectrum differs a little from the XRDI one, and the XYZ follows it.
    let before = xrdi.reading(0).unwrap();
    let after = xrga.reading(0).unwrap();
    assert_ne!(before.spectrum, after.spectrum);
    assert_eq!(after.xyz, after.spectrum.to_xyz());
    for (a, b) in before.spectrum.percent().iter().zip(after.spectrum.percent()) {
        assert!((a - b).abs() < 1.0, "{a} {b}");
    }
    // It resumes only as XRGA.
    assert!(partial::resume(&chart, &text, CalibrationStandard::Xrga).is_ok());
    assert!(matches!(
        partial::resume(&chart, &text, CalibrationStandard::Xrdi),
        Err(partial::PartialError::WrongStandard { .. })
    ));
}

#[test]
fn json_holds_the_same_data() {
    let fixture = &FIXTURES[0];
    let chart = Chart::parse(&fixture.ti2()).unwrap();
    let reference = fixture.ti3();
    let measurement = reference_measurement(&chart, &reference);
    let text =
        OutputFormat::Json.render(&chart, &measurement, &chartread_provenance(fixture)).unwrap();
    assert!(text.ends_with("}\n"));
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["schema"], "dtp70-measurement");
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["created"], "2026-11-20T18:42:08+00:00");
    assert_eq!(json["calibration_standard"], "XRDI");
    assert_eq!(json["instrument"], "X-Rite DTP70");
    assert_eq!(json["chart"]["color_rep"], "iRGB");
    assert_eq!(json["chart"]["patch_count"], 84);
    assert_eq!(json["chart"]["sheet_count"], 1);
    assert_eq!(json["chart"]["device_fields"], serde_json::json!(["RGB_R", "RGB_G", "RGB_B"]));
    assert_eq!(json["spectral"]["band_count"], 16);
    let wavelengths = json["spectral"]["wavelengths_nm"].as_array().unwrap();
    assert_eq!(wavelengths.len(), 16);
    assert_eq!((wavelengths[0].as_f64(), wavelengths[15].as_f64()), (Some(400.0), Some(700.0)));
    let patches = json["patches"].as_array().unwrap();
    assert_eq!(patches.len(), 84);
    // The first row of the chartread file: id, location, device values, XYZ, spectrum.
    let table = Document::parse(&reference).unwrap();
    let table = table.first_table().unwrap();
    let first = &patches[0];
    assert_eq!(first["id"], "1");
    assert_eq!(first["location"], "A1");
    assert_eq!(first["device"]["RGB_R"], 100.0);
    let file_value =
        |name: &str| table.cell(0, table.field_index(name).unwrap()).unwrap().as_number().unwrap();
    for (key, name) in [("x", "XYZ_X"), ("y", "XYZ_Y"), ("z", "XYZ_Z")] {
        assert_eq!(first["xyz"][key].as_f64().unwrap(), file_value(name));
    }
    let spectrum = first["spectrum"].as_array().unwrap();
    assert_eq!(spectrum.len(), 16);
    for (band, name) in ["SPEC_400", "SPEC_420", "SPEC_700"].into_iter().zip([0, 1, 15]) {
        let _ = (band, name);
    }
    for (index, value) in spectrum.iter().enumerate() {
        let name = format!("SPEC_{}", 400 + 20 * index);
        let expected = file_value(&name);
        assert!((value.as_f64().unwrap() - expected).abs() < 1e-9, "{name}");
    }
}

/// The keywords a `.ti3` carries, in its order, as a list of name and value.
#[test]
fn json_lists_the_carried_keywords_in_the_ti3s_order() {
    for fixture in &FIXTURES {
        let chart = Chart::parse(&fixture.ti2()).unwrap();
        let measurement = reference_measurement(&chart, &fixture.ti3());
        let text = OutputFormat::Json
            .render(&chart, &measurement, &chartread_provenance(fixture))
            .unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        let listed: Vec<(String, String)> = json["chart"]["keywords"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| {
                (k["name"].as_str().unwrap().to_owned(), k["value"].as_str().unwrap().to_owned())
            })
            .collect();
        let carried: Vec<(String, String)> =
            chart.carried_keywords().iter().map(|k| (k.name.clone(), k.value.clone())).collect();
        assert_eq!(listed, carried, "{}", fixture.name);
        // In the order of the .ti3.
        let document = Document::parse(&fixture.ti3()).unwrap();
        let in_ti3: Vec<&str> = document
            .first_table()
            .unwrap()
            .keywords()
            .iter()
            .map(|k| k.name.as_str())
            .filter(|name| listed.iter().any(|(listed, _)| listed == name))
            .collect();
        let names: Vec<&str> = listed.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, in_ti3, "{}", fixture.name);
        // The patch count is that of the patches written.
        assert_eq!(
            json["chart"]["patch_count"].as_u64().unwrap(),
            u64::try_from(json["patches"].as_array().unwrap().len()).unwrap()
        );
    }
}

#[test]
fn csv_holds_the_same_data() {
    let fixture = &FIXTURES[2];
    let chart = Chart::parse(&fixture.ti2()).unwrap();
    let reference = fixture.ti3();
    let measurement = reference_measurement(&chart, &reference);
    let text =
        OutputFormat::Csv.render(&chart, &measurement, &chartread_provenance(fixture)).unwrap();
    let mut reader = csv::Reader::from_reader(text.as_bytes());
    let header: Vec<String> = reader.headers().unwrap().iter().map(str::to_owned).collect();
    let document = Document::parse(&reference).unwrap();
    let table = document.first_table().unwrap();
    assert_eq!(header, table.fields());
    let records: Vec<csv::StringRecord> = reader.records().map(Result::unwrap).collect();
    assert_eq!(records.len(), 400);
    for (record, row) in records.iter().zip(table.rows()) {
        assert_eq!(record.len(), header.len());
        assert_eq!(&record[0], row[0].as_text().unwrap());
        assert_eq!(&record[1], row[1].as_text().unwrap());
        for (field, cell) in record.iter().zip(row).skip(2) {
            let got: f64 = field.parse().unwrap();
            let want = cell.as_number().unwrap();
            assert!((got - want).abs() <= 1e-9 * want.abs().max(1.0), "{got} {want}");
        }
    }
}

#[test]
fn partial_file_keeps_complete_sheets_only() {
    let fixture = &FIXTURES[2]; // test400: sheets of 352 and 48 patches
    let chart = Chart::parse(&fixture.ti2()).unwrap();
    let full = reference_measurement(&chart, &fixture.ti3());
    let provenance = chartread_provenance(fixture);

    // Sheet 1 in hand, and one patch of sheet 2: the part sheet is not written.
    let mut stopped = Measurement::new(&chart, CalibrationStandard::Xrdi);
    for &patch in chart.sheet_patch_indexes(0) {
        stopped.insert(patch, *full.reading(patch).unwrap()).unwrap();
    }
    let stray = chart.sheet_patch_indexes(1)[0];
    stopped.insert(stray, *full.reading(stray).unwrap()).unwrap();
    assert!(!stopped.is_sheet_complete(&chart, 1));
    let text = partial::render(&chart, &stopped, &provenance).unwrap();
    assert_eq!(Document::parse(&text).unwrap().first_table().unwrap().rows().len(), 352);

    let resumed = partial::resume(&chart, &text, CalibrationStandard::Xrdi).unwrap();
    assert_eq!((resumed.sheets_kept, resumed.sheets_total), (1, 2));
    assert_eq!(resumed.measurement.read_count(), 352);
    assert!(resumed.measurement.is_sheet_complete(&chart, 0));
    assert!(!resumed.measurement.is_complete(&chart));

    // Reading the other sheet completes the chart, and the result is chartread's file.
    let mut measurement = resumed.measurement;
    let sheet2: Vec<PatchReading> =
        chart.sheet_patch_indexes(1).iter().map(|&p| *full.reading(p).unwrap()).collect();
    measurement.record_sheet(&chart, 1, sheet2).unwrap();
    assert!(measurement.is_complete(&chart));
    assert_eq!(ti3::render(&chart, &measurement, &provenance).unwrap(), fixture.ti3());
}

#[test]
fn a_partial_file_that_does_not_fit_is_refused_with_a_reason() {
    let fixture = &FIXTURES[2];
    let chart = Chart::parse(&fixture.ti2()).unwrap();
    let ti3_text = fixture.ti3();
    let xrdi = CalibrationStandard::Xrdi;
    let error = |text: &str| partial::resume(&chart, text, xrdi).unwrap_err();

    // Not a .ti3.
    assert_eq!(error(&fixture.ti2()), partial::PartialError::NotTi3);
    // Not CGATS at all.
    assert!(error("CTI3\nKEY").to_string().contains("line 2"));
    // A patch of another chart.
    let other = ti3_text.replacen("\"L2\"", "\"Z99\"", 1);
    assert!(
        matches!(error(&other), partial::PartialError::UnknownPatch { ref location, .. } if location == "Z99")
    );
    // A known location with another id.
    let wrong_id = ti3_text.replacen("1 \"L2\"", "7777 \"L2\"", 1);
    assert!(matches!(error(&wrong_id), partial::PartialError::UnknownPatch { .. }));
    // No standard, or no spectra.
    let no_standard = ti3_text.replacen("DEVCALSTD \"XRDI\"\n", "", 1);
    assert!(
        matches!(error(&no_standard), partial::PartialError::WrongStandard { ref found, .. } if found == "(none)")
    );
    let no_band = ti3_text.replacen("SPEC_700 ", "", 1);
    assert!(matches!(error(&no_band), partial::PartialError::Syntax(_)));
    let renamed = ti3_text.replacen("SPEC_700 ", "OTHER_700 ", 1);
    assert!(
        matches!(error(&renamed), partial::PartialError::MissingField { ref field } if field == "SPEC_700")
    );
}

#[test]
fn a_measurement_of_another_chart_is_refused() {
    let chart = Chart::parse(&FIXTURES[0].ti2()).unwrap();
    let other = Chart::parse(&FIXTURES[1].ti2()).unwrap();
    let measurement = Measurement::new(&other, CalibrationStandard::Xrdi);
    let provenance = Provenance::new(FIXTURES[0].timestamp());
    for format in [OutputFormat::Ti3, OutputFormat::Json, OutputFormat::Csv] {
        assert!(format.render(&chart, &measurement, &provenance).is_err(), "{format}");
    }
}

#[test]
fn an_empty_measurement_writes_an_empty_table() {
    let chart = Chart::parse(&FIXTURES[1].ti2()).unwrap();
    let measurement = Measurement::new(&chart, CalibrationStandard::Gmdi);
    let text =
        ti3::render(&chart, &measurement, &Provenance::new(FIXTURES[1].timestamp())).unwrap();
    assert!(text.contains("NUMBER_OF_SETS 0\n"));
    assert!(text.contains("ORIGINATOR \"dtp70\"\n"));
    assert!(text.contains("DEVCALSTD \"GMDI\"\n"));
    assert!(Document::parse(&text).is_ok());
    // A flat spectrum, for completeness: reading from the instrument's units.
    let flat = Spectrum::new([0.5; 16]);
    assert!(
        (PatchReading::from_instrument(&flat, CalibrationStandard::Xrdi).xyz.y - 50.0).abs() < 1e-9
    );
}

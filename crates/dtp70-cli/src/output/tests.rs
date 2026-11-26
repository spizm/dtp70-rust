//! Unit tests of the measurement store and the output formats on small charts.

use dtp70::Band;

use super::*;
use crate::cgats::Document;

/// Four patches on two sheets of one pass of two steps; patch 3 (id 0) is
/// padding.
const CHART: &str = "CTI2\nCOLOR_REP \"RGB\"\nSTEPS_IN_PASS \"2\"\nPASSES_IN_STRIPS2 \"1,1\"\n\
    XY_ORIGIN \"0 0\"\nXY_PASS_INCREMENT \"10 0\"\nXY_STEP_INCREMENT \"0 10\"\n\
    NUMBER_OF_FIELDS 3\nBEGIN_DATA_FORMAT\nSAMPLE_ID SAMPLE_LOC RGB_R\nEND_DATA_FORMAT\n\
    BEGIN_DATA\n1 \"A1\" 0\n2 \"A2\" 50\n3 \"B1\" 100\n0 \"B2\" 100\nEND_DATA\n";

fn provenance() -> Provenance {
    Provenance::new(Timestamp::new(2026, 11, 20, 18, 56, 29).unwrap())
}

fn reading(level: f64) -> PatchReading {
    let spectrum = Spectrum::from(PerBand::new([level; Band::COUNT]));
    PatchReading::from_instrument(&spectrum, CalibrationStandard::Xrdi)
}

fn full(chart: &Chart) -> Measurement {
    let mut measurement = Measurement::new(chart, CalibrationStandard::Xrdi);
    measurement.record_sheet(chart, 0, [reading(0.1), reading(0.2)]).unwrap();
    measurement.record_sheet(chart, 1, [reading(0.3), reading(0.4)]).unwrap();
    measurement
}

#[test]
fn sheets_are_recorded_whole() {
    let chart = Chart::parse(CHART).unwrap();
    let mut measurement = Measurement::new(&chart, CalibrationStandard::Xrga);
    assert_eq!(measurement.standard(), CalibrationStandard::Xrga);
    assert!(!measurement.is_sheet_complete(&chart, 0));
    assert_eq!(
        measurement.record_sheet(&chart, 0, [reading(0.1)]),
        Err(RecordError::WrongReadingCount { sheet: 0, expected: 2, found: 1 })
    );
    assert_eq!(
        measurement.record_sheet(&chart, 5, []),
        Err(RecordError::NoSuchSheet { sheet: 5, sheet_count: 2 })
    );
    assert_eq!(
        measurement.insert(9, reading(0.1)),
        Err(RecordError::NoSuchPatch { patch: 9, patch_count: 4 })
    );
    assert_eq!(measurement.read_count(), 0);
    measurement.record_sheet(&chart, 0, [reading(0.1), reading(0.2)]).unwrap();
    assert_eq!(measurement.complete_sheets(&chart).collect::<Vec<_>>(), [0]);
    assert!(!measurement.is_complete(&chart));
    // Patches go to the sheet in cell order: the first reading is A1.
    assert_eq!(measurement.reading(0), Some(&reading(0.1)));
    assert_eq!(measurement.reading(1), Some(&reading(0.2)));
}

#[test]
fn a_padding_patch_need_not_be_read_and_is_not_written() {
    let chart = Chart::parse(CHART).unwrap();
    assert!(chart.patches()[3].is_padding());
    let mut measurement = Measurement::new(&chart, CalibrationStandard::Xrdi);
    measurement.insert(2, reading(0.3)).unwrap();
    // Sheet 2 holds B1 and the padding patch B2: complete without the latter.
    assert!(measurement.is_sheet_complete(&chart, 1));
    measurement.insert(3, reading(0.4)).unwrap();
    measurement.record_sheet(&chart, 0, [reading(0.1), reading(0.2)]).unwrap();
    let text = ti3::render(&chart, &measurement, &provenance()).unwrap();
    let document = Document::parse(&text).unwrap();
    assert_eq!(document.first_table().unwrap().rows().len(), 3);
    assert!(!text.contains("\"B2\""));
}

#[test]
fn retaining_complete_sheets_drops_the_rest() {
    let chart = Chart::parse(CHART).unwrap();
    let mut measurement = Measurement::new(&chart, CalibrationStandard::Xrdi);
    measurement.insert(0, reading(0.1)).unwrap();
    measurement.insert(2, reading(0.3)).unwrap();
    measurement.retain_complete_sheets(&chart);
    assert_eq!(measurement.read_count(), 1);
    assert!(measurement.reading(0).is_none());
    assert!(measurement.reading(2).is_some());
}

#[test]
fn ti3_layout() {
    let chart = Chart::parse(CHART).unwrap();
    let text = ti3::render(&chart, &full(&chart), &provenance()).unwrap();
    let expected_head = "CTI3   \n\n\
        DESCRIPTOR \"Argyll Calibration Target chart information 3\"\n\
        ORIGINATOR \"dtp70\"\n\
        CREATED \"Fri Nov 20 18:56:29 2026\"\n\
        DEVICE_CLASS \"OUTPUT\"\n\
        COLOR_REP \"RGB_XYZ\"\n\
        TARGET_INSTRUMENT \"X-Rite DTP70\"\n\
        DEVCALSTD \"XRDI\"\n\
        SPECTRAL_BANDS \"16\"\n\
        SPECTRAL_START_NM \"400.000000\"\n\
        SPECTRAL_END_NM \"700.000000\"\n\n\
        NUMBER_OF_FIELDS 22\nBEGIN_DATA_FORMAT\n\
        SAMPLE_ID SAMPLE_LOC RGB_R XYZ_X XYZ_Y XYZ_Z SPEC_400 SPEC_420 SPEC_440 SPEC_460 \
        SPEC_480 SPEC_500 SPEC_520 SPEC_540 SPEC_560 SPEC_580 SPEC_600 SPEC_620 SPEC_640 \
        SPEC_660 SPEC_680 SPEC_700 \nEND_DATA_FORMAT\n\nNUMBER_OF_SETS 3\nBEGIN_DATA\n";
    assert!(text.starts_with(expected_head), "{text}");
    // A flat 10 % spectrum: Y is 10 and the spectrum is 10.00000 in every band.
    let first_row = text[expected_head.len()..].lines().next().unwrap();
    assert!(first_row.starts_with("1 \"A1\" 0.00000 "), "{first_row}");
    assert!(first_row.contains(" 10.00000 10.00000 "), "{first_row}");
    assert!(text.ends_with("END_DATA\n"));
}

#[test]
fn json_and_csv_of_a_small_chart() {
    let chart = Chart::parse(CHART).unwrap();
    let measurement = full(&chart);
    let json: serde_json::Value =
        serde_json::from_str(&json::render(&chart, &measurement, &provenance()).unwrap()).unwrap();
    assert_eq!(json["patches"].as_array().unwrap().len(), 3);
    assert_eq!(json["patches"][1]["device"]["RGB_R"], 50.0);
    assert_eq!(json["chart"]["sheet_count"], 2);
    assert_eq!(json["chart"]["patch_count"], 3, "the padding patch is not counted");
    assert_eq!(json["chart"]["keywords"], serde_json::json!([]));
    assert_eq!(json["created"], "2026-11-20T18:56:29+00:00");
    assert!((json["patches"][0]["xyz"]["y"].as_f64().unwrap() - 10.0).abs() < 1e-9);

    let csv = csv_text::render(&chart, &measurement).unwrap();
    let mut lines = csv.lines();
    let header = lines.next().unwrap();
    assert!(header.starts_with("SAMPLE_ID,SAMPLE_LOC,RGB_R,XYZ_X,XYZ_Y,XYZ_Z,SPEC_400,SPEC_420,"));
    assert!(header.ends_with(",SPEC_680,SPEC_700"));
    assert_eq!(lines.count(), 3);
}

#[test]
fn csv_quotes_what_it_must() {
    let text = CHART.replace("\"A1\"", "\"A,\"\"1\"");
    let chart = Chart::parse(&text).unwrap();
    let csv = csv_text::render(&chart, &full(&chart)).unwrap();
    assert!(csv.lines().nth(1).unwrap().starts_with("1,\"A,\"\"1\",0,"), "{csv}");
}

#[test]
fn unusual_text_survives_the_ti3() {
    let text = CHART.replace("\"A1\"", "\"A \"\"1\"");
    let chart = Chart::parse(&text).unwrap();
    let written = ti3::render(&chart, &full(&chart), &provenance()).unwrap();
    let document = Document::parse(&written).unwrap();
    let table = document.first_table().unwrap();
    assert_eq!(table.rows()[0][1].as_text().unwrap(), "A \"1");
}

#[test]
fn non_finite_readings_are_refused() {
    let chart = Chart::parse(CHART).unwrap();
    let mut measurement = full(&chart);
    let mut bad = reading(0.5);
    bad.xyz.x = f64::NAN;
    measurement.insert(0, bad).unwrap();
    assert!(matches!(
        ti3::render(&chart, &measurement, &provenance()),
        Err(OutputError::NotFinite(_))
    ));
    assert!(json::render(&chart, &measurement, &provenance()).is_err());
}

#[test]
fn format_names() {
    assert_eq!("ti3".parse(), Ok(OutputFormat::Ti3));
    assert_eq!("JSON".parse(), Ok(OutputFormat::Json));
    assert_eq!("Csv".parse(), Ok(OutputFormat::Csv));
    let error = "xml".parse::<OutputFormat>().unwrap_err();
    assert_eq!(error.to_string(), "unknown output format \"xml\": use ti3, json or csv");
    assert_eq!(OutputFormat::Json.to_string(), "json");
    assert_eq!(OutputFormat::default(), OutputFormat::Ti3);
    let [first, .., last] = spectral_field_names().into_array();
    assert_eq!((first.as_str(), last.as_str()), ("SPEC_400", "SPEC_700"));
}

#[test]
fn resume_of_a_chart_with_a_padding_patch() {
    let chart = Chart::parse(CHART).unwrap();
    let text = partial::render(&chart, &full(&chart), &provenance()).unwrap();
    let resumed = partial::resume(&chart, &text, CalibrationStandard::Xrdi).unwrap();
    // Both sheets are complete although the padding patch is not in the file.
    assert_eq!((resumed.sheets_kept, chart.sheets().len()), (2, 2));
    assert!(resumed.measurement.is_complete(&chart));
}

/// The partial file of [`CHART`] with both sheets, without its fingerprint
/// line, as a `.ti3` from another program would be.
fn partial_without_fingerprint(chart: &Chart) -> String {
    let text = partial::render(chart, &full(chart), &provenance()).unwrap();
    let kept: Vec<&str> =
        text.lines().filter(|line| !line.starts_with(partial::FINGERPRINT_KEYWORD)).collect();
    assert_eq!(kept.len() + 1, text.lines().count(), "one fingerprint line");
    kept.join("\n") + "\n"
}

#[test]
fn the_fingerprint_follows_the_patch_table_and_the_layout() {
    let chart = Chart::parse(CHART).unwrap();
    let print = partial::fingerprint(&chart);
    assert!(print.starts_with("v1:") && print.len() == 19, "{print}");
    // Stable: a change of the recipe is a visible, reviewed act.
    assert_eq!(print, "v1:ec40c44c43f9eb51");
    let changed = |from: &str, to: &str| {
        let text = CHART.replace(from, to);
        assert_ne!(text, CHART, "{from}");
        partial::fingerprint(&Chart::parse(&text).unwrap())
    };
    for (from, to) in [
        ("1 \"A1\" 0", "1 \"A1\" 1"),                     // a device value
        ("2 \"A2\"", "5 \"A2\""),                         // an id
        ("\"B1\" 100\n0 \"B2\"", "\"B2\" 100\n0 \"B1\""), // locations swapped
        ("SAMPLE_LOC RGB_R", "SAMPLE_LOC RGB_G"),         // a device field
        ("COLOR_REP \"RGB\"", "COLOR_REP \"iRGB\""),
        ("XY_ORIGIN \"0 0\"", "XY_ORIGIN \"0 1\""),
        ("PASSES_IN_STRIPS2 \"1,1\"", "PASSES_IN_STRIPS2 \"2\""),
    ] {
        assert_ne!(changed(from, to), print, "{from} -> {to}");
    }
    // What a .ti3 does not write is not part of it.
    assert_eq!(changed("CTI2\n", "CTI2\nDESCRIPTOR \"another\"\n"), print);
}

#[test]
fn the_partial_file_carries_the_fingerprint() {
    let chart = Chart::parse(CHART).unwrap();
    let text = partial::render(&chart, &full(&chart), &provenance()).unwrap();
    let document = Document::parse(&text).unwrap();
    let table = document.first_table().unwrap();
    assert_eq!(table.keywords().last().unwrap().name, partial::FINGERPRINT_KEYWORD);
    assert_eq!(
        table.keyword(partial::FINGERPRINT_KEYWORD),
        Some(partial::fingerprint(&chart).as_str())
    );
    // The result file does not.
    let result = ti3::render(&chart, &full(&chart), &provenance()).unwrap();
    assert!(!result.contains(partial::FINGERPRINT_KEYWORD));
}

#[test]
fn a_partial_file_of_another_chart_is_refused() {
    let chart = Chart::parse(CHART).unwrap();
    let text = partial::render(&chart, &full(&chart), &provenance()).unwrap();
    let edited = Chart::parse(&CHART.replace("2 \"A2\" 50", "2 \"A2\" 60")).unwrap();
    let error = partial::resume(&edited, &text, CalibrationStandard::Xrdi).unwrap_err();
    assert!(matches!(error, partial::PartialError::OtherChart { .. }), "{error:?}");
    assert!(error.to_string().contains("--discard-partial"), "{error}");
}

#[test]
fn a_partial_file_without_fingerprint_is_checked_patch_by_patch() {
    let chart = Chart::parse(CHART).unwrap();
    let text = partial_without_fingerprint(&chart);
    let resumed = partial::resume(&chart, &text, CalibrationStandard::Xrdi).unwrap();
    assert_eq!(resumed.sheets_kept, 2, "it fits the chart it was written for");

    // A device value differs beyond the file's 6 digits.
    let edited = Chart::parse(&CHART.replace("2 \"A2\" 50", "2 \"A2\" 50.001")).unwrap();
    let error = partial::resume(&edited, &text, CalibrationStandard::Xrdi).unwrap_err();
    assert_eq!(
        error,
        partial::PartialError::DeviceValue {
            id: "2".into(),
            location: "A2".into(),
            field: "RGB_R".into(),
            found: "50.00000".into(),
            expected: "50.00100".into(),
        }
    );
    // Within them, it is the same value.
    let same = Chart::parse(&CHART.replace("2 \"A2\" 50", "2 \"A2\" 50.000001")).unwrap();
    assert!(partial::resume(&same, &text, CalibrationStandard::Xrdi).is_ok());

    // Another COLOR_REP.
    let other = Chart::parse(&CHART.replace("COLOR_REP \"RGB\"", "COLOR_REP \"iRGB\"")).unwrap();
    let error = partial::resume(&other, &text, CalibrationStandard::Xrdi).unwrap_err();
    assert!(
        matches!(&error, partial::PartialError::ColorRep { found, expected } if found == "RGB_XYZ" && expected == "iRGB_XYZ"),
        "{error:?}"
    );

    // Other device fields.
    let other = Chart::parse(&CHART.replace("SAMPLE_LOC RGB_R", "SAMPLE_LOC RGB_G")).unwrap();
    let error = partial::resume(&other, &text, CalibrationStandard::Xrdi).unwrap_err();
    assert_eq!(
        error,
        partial::PartialError::DeviceFields {
            found: vec!["RGB_R".into()],
            expected: vec!["RGB_G".into()]
        }
    );
    assert!(error.to_string().contains("[RGB_R]"), "{error}");

    // A patch the chart does not have at that location.
    let other = Chart::parse(&CHART.replace("2 \"A2\"", "7 \"A2\"")).unwrap();
    let error = partial::resume(&other, &text, CalibrationStandard::Xrdi).unwrap_err();
    assert!(matches!(error, partial::PartialError::UnknownPatch { .. }), "{error:?}");
}

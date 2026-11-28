//! Tests of `dtp70 target` on a file laid out as `ArgyllCMS`'s
//! `ref/i1_RGB_Scan_1.4.ti2` is (its keywords, `KEYWORD` lines and tabs), with
//! synthetic patch values.

use std::fmt::Write as _;

use dtp70::Tolerances;

use super::*;
use crate::chart::Chart;

/// The synthetic Y of a location: dark on the R row and on the even rows of
/// number 1 counted from R (the rows the X check is made before), one of nine
/// levels elsewhere, so that every row boundary has an edge.
fn synthetic_y(letter: usize, number: usize) -> f64 {
    // Rows from the leading edge, R first; columns from number 1.
    let (row, col) = (17 - letter, number - 1);
    let mut k = (row * 7 + col * 11 + (row * col) % 5) % 9;
    if row == 0 || (col == 0 && row.is_multiple_of(2)) {
        k %= 4;
    }
    (0.03 + 0.1 * k as f64) * 90.0
}

/// The text of an i1 `.ti2`, `rows` patches of it.
fn i1_text(rows: usize) -> String {
    let mut text = String::from(
        "CTI2\t\t\t\t\t\t\t\n\t\t\t\t\t\t\t\n\
         DESCRIPTOR \"Argyll Calibration Target chart information 2 for Eye-One Scan Target 1.4\"\n\
         ORIGINATOR \"Argyll printtarg\"         \t\n\
         CREATED \"Wed Sep 12 00:02:26 2007\"      \t\n\
         KEYWORD \"TARGET_INSTRUMENT\"          \t\n\
         TARGET_INSTRUMENT \"GretagMacbeth i1 Pro\"\t\n\
         KEYWORD \"COLOR_REP\"          \t\nCOLOR_REP \"RGB\"          \t\n\
         KEYWORD \"STEPS_IN_PASS\"          \t\nSTEPS_IN_PASS \"18\"          \t\n\
         KEYWORD \"PASSES_IN_STRIPS2\"          \t\nPASSES_IN_STRIPS2 \"16\"          \t\n\
         KEYWORD \"STRIP_INDEX_PATTERN\"          \t\n\
         STRIP_INDEX_PATTERN \"0-9,@-9,@-9;1-999\"\t\n\
         KEYWORD \"PATCH_INDEX_PATTERN\"          \t\n\
         PATCH_INDEX_PATTERN \"A-Z, A-Z\"\t\n\
         KEYWORD \"INDEX_ORDER\"          \t\nINDEX_ORDER \"PATCH_THEN_STRIP\"          \t\n\
         KEYWORD \"SAMPLE_LOC\"          \t\n\
         NUMBER_OF_FIELDS 8          \t\nBEGIN_DATA_FORMAT           \t\n\
         SAMPLE_ID SAMPLE_LOC RGB_R RGB_G RGB_B XYZ_X XYZ_Y XYZ_Z    \t\n\
         END_DATA_FORMAT           \t\n\t\n",
    );
    writeln!(text, "NUMBER_OF_SETS\t{rows}\t\t\t\t\t\t\nBEGIN_DATA\t\t\t\t\t\t\t").unwrap();
    for index in 0..rows {
        let (letter, number) = (index / 16, index % 16 + 1);
        let name = format!("{}{number}", char::from(b'A' + u8::try_from(letter).unwrap()));
        let y = synthetic_y(letter, number);
        writeln!(text, "{}\t\"{name}\"  \t50\t50\t50\t{y}\t{y}\t{y}", index + 1).unwrap();
    }
    text.push_str("END_DATA\t\t\t\t\t\t\t\n");
    text
}

fn source(rows: usize) -> Document {
    Document::parse(&i1_text(rows)).unwrap()
}

#[test]
fn the_i1_chart_reads_r_end_first() {
    let document = TargetKind::I1Scan14.chart(&source(288), Mounting::RECOMMENDED).unwrap();
    let table = document.first_table().unwrap();
    assert_eq!(table.keyword("TARGET_INSTRUMENT"), Some("X-Rite DTP70"));
    assert_eq!(table.keyword("DTP70_ALIGNMENT"), Some("PATCHES"));
    // A1's centre: number 1 at the left of a centred grid, A the 18th row of 34 points.
    assert_eq!(table.keyword("XY_ORIGIN"), Some("-71.437500 249.902778"));
    assert_eq!(table.keyword("XY_STEP_INCREMENT"), Some("0.000000 -11.994444"));
    assert_eq!(table.rows().len(), 288);

    // Read back as `dtp70 read` reads it: R1 is the cell at the leading edge's left.
    let chart = Chart::parse(&document.to_text().unwrap()).unwrap();
    assert!(chart.warnings().is_empty(), "{:?}", chart.warnings());
    let sheet = &chart.sheets()[0];
    assert!((sheet.grid.origin.x.get() - (-76.2 + 9.525 / 2.0)).abs() < 1e-6);
    assert!((sheet.grid.origin.y.get() - (40.0 + 34.0 * 25.4 / 72.0 / 2.0)).abs() < 1e-5);
    let first: Vec<&str> =
        chart.sheet_patches(0).take(3).map(|patch| patch.location.as_str()).collect();
    assert_eq!(first, ["R1", "Q1", "P1"]);
    let checked = sheet.check(&Tolerances::default()).unwrap();
    assert!(!checked.has_bars());
    assert!((checked.top_left().y.get() - 40.0).abs() < 1e-5);

    // Mounted elsewhere.
    let mounting =
        Mounting { grid_top: Millimetres::new(45.0), grid_left: Millimetres::new(-68.2) };
    let moved = TargetKind::I1Scan14.chart(&source(288), mounting).unwrap();
    let chart = Chart::parse(&moved.to_text().unwrap()).unwrap();
    let grid = chart.sheets()[0].grid;
    assert!((grid.origin.x.get() - (-68.2 + 9.525 / 2.0)).abs() < 1e-6, "{grid:?}");
    assert!((grid.origin.y.get() - (45.0 + 34.0 * 25.4 / 72.0 / 2.0)).abs() < 1e-5, "{grid:?}");
}

#[test]
fn the_recommended_mounting_centres_the_grid() {
    let width = i1::PASSES as f64 * i1::PITCH_X;
    assert!((Mounting::RECOMMENDED.grid_left.get() + width / 2.0).abs() < 1e-9);
}

#[test]
fn another_file_is_refused_with_the_reason() {
    let reason =
        |document: &Document| match TargetKind::I1Scan14.chart(document, Mounting::RECOMMENDED) {
            Err(TargetError::NotTheTarget { reason, .. }) => reason,
            Ok(_) => panic!("accepted"),
        };
    assert_eq!(reason(&source(287)), "it has 287 patches, not one at each of A1 to R16");
    let text = i1_text(288).replace("STEPS_IN_PASS \"18\"", "STEPS_IN_PASS \"16\"");
    assert_eq!(
        reason(&Document::parse(&text).unwrap()),
        "STEPS_IN_PASS is Some(\"16\"), not \"18\""
    );
    let text = i1_text(288).replace("\"B2\"", "\"B1\"");
    assert_eq!(reason(&Document::parse(&text).unwrap()), "it has two patches at 'B1'");
    let text = i1_text(288).replace("\"C3\"", "\"S3\"");
    assert_eq!(reason(&Document::parse(&text).unwrap()), "it has a patch at 'S3'");
    let text = i1_text(288).replacen("CTI2", "CTI3", 1);
    assert_eq!(reason(&Document::parse(&text).unwrap()), "it starts with CTI3, not CTI2");
}

#[test]
fn the_mounting_must_leave_the_leader() {
    // The chart is made; the driver's check refuses a grid top under 30.5 mm.
    let mounting = Mounting { grid_top: Millimetres::new(25.0), ..Mounting::RECOMMENDED };
    let document = TargetKind::I1Scan14.chart(&source(288), mounting).unwrap();
    let chart = Chart::parse(&document.to_text().unwrap()).unwrap();
    assert!(matches!(
        chart.sheets()[0].check(&Tolerances::default()),
        Err(dtp70::ChartError::LeaderTooShort { .. })
    ));
}

//! Tests of `dtp70 target` on a file laid out as `ArgyllCMS`'s
//! `ref/i1_RGB_Scan_1.4.ti2` is, with synthetic values ([`synthetic_i1_ti2`]).

use dtp70::Tolerances;

use super::*;
use crate::chart::Chart;

fn source(rows: usize) -> Document {
    Document::parse(&synthetic_i1_ti2(rows)).unwrap()
}

#[test]
fn the_i1_chart_reads_r_end_first() {
    let document = TargetKind::I1Scan14
        .chart(&source(288), TargetKind::I1Scan14.recommended_mounting())
        .unwrap();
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
    let width = I1_SCAN_1_4.passes as f64 * I1_SCAN_1_4.pitch_x;
    assert!(
        (TargetKind::I1Scan14.recommended_mounting().grid_left.get() + width / 2.0).abs() < 1e-9
    );
}

#[test]
fn another_file_is_refused_with_the_reason() {
    let reason = |document: &Document| match TargetKind::I1Scan14
        .chart(document, TargetKind::I1Scan14.recommended_mounting())
    {
        Err(TargetError::NotTheTarget { reason, .. }) => reason,
        Ok(_) => panic!("accepted"),
    };
    assert_eq!(reason(&source(287)), "it has 287 patches, not one at each of its 288 locations");
    let text = synthetic_i1_ti2(288).replace("STEPS_IN_PASS \"18\"", "STEPS_IN_PASS \"16\"");
    assert_eq!(
        reason(&Document::parse(&text).unwrap()),
        "STEPS_IN_PASS is Some(\"16\"), not \"18\""
    );
    let text = synthetic_i1_ti2(288).replace("\"B2\"", "\"B1\"");
    assert_eq!(reason(&Document::parse(&text).unwrap()), "it has two patches at 'B1'");
    let text = synthetic_i1_ti2(288).replace("\"C3\"", "\"S3\"");
    assert_eq!(reason(&Document::parse(&text).unwrap()), "it has a patch at 'S3'");
    let text = synthetic_i1_ti2(288).replacen("CTI2", "CTI3", 1);
    assert_eq!(reason(&Document::parse(&text).unwrap()), "it starts with CTI3, not CTI2");
}

#[test]
fn the_mounting_must_leave_the_leader() {
    // The chart is made; the driver's check refuses a grid top under 30.5 mm.
    let mounting = Mounting {
        grid_top: Millimetres::new(25.0),
        ..TargetKind::I1Scan14.recommended_mounting()
    };
    let document = TargetKind::I1Scan14.chart(&source(288), mounting).unwrap();
    let chart = Chart::parse(&document.to_text().unwrap()).unwrap();
    assert!(matches!(
        chart.sheets()[0].check(&Tolerances::default()),
        Err(dtp70::ChartError::LeaderTooShort { .. })
    ));
}

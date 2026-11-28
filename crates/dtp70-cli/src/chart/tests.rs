//! Tests of the chart layout: small charts, their reading order and sheets,
//! and the charts that are refused.

use std::fmt::Write as _;

use super::*;

/// Five patches, 2 steps per pass, sheets of 2 and 1 passes, locations shuffled.
const SMALL_CHART: &str = "CTI2\n\
    COLOR_REP \"RGB\"\n\
    STEPS_IN_PASS \"2\"\nPASSES_IN_STRIPS2 \"2,1\"\nRANDOM_START \"1\"\n\
    XY_ORIGIN \"-65 165\"\nXY_PASS_INCREMENT \"10 0\"\nXY_STEP_INCREMENT \"0 10\"\n\
    NUMBER_OF_FIELDS 2\nBEGIN_DATA_FORMAT\nSAMPLE_ID SAMPLE_LOC\nEND_DATA_FORMAT\n\
    NUMBER_OF_SETS 5\nBEGIN_DATA\n1 \"C1\"\n2 \"A2\"\n3 \"B1\"\n4 \"A1\"\n5 \"B2\"\nEND_DATA\n";

/// `PATCH_THEN_STRIP` with two-letter passes.
const STEP_FIRST_CHART: &str = "CTI2\n\
    COLOR_REP \"RGB\"\n\
    STEPS_IN_PASS \"1\"\nPASSES_IN_STRIPS2 \"3\"\nINDEX_ORDER \"PATCH_THEN_STRIP\"\n\
    XY_ORIGIN \"-65 165\"\nXY_PASS_INCREMENT \"10 0\"\nXY_STEP_INCREMENT \"0 10\"\n\
    NUMBER_OF_FIELDS 2\nBEGIN_DATA_FORMAT\nSAMPLE_ID SAMPLE_LOC\nEND_DATA_FORMAT\n\
    NUMBER_OF_SETS 3\nBEGIN_DATA\n1 \"1AA\"\n2 \"1Z\"\n3 \"1AB\"\nEND_DATA\n";

#[test]
fn small_chart_is_sorted_and_split_into_sheets() {
    let chart = Chart::parse(SMALL_CHART).unwrap();
    // A1 A2 B1 B2 C1
    assert_eq!(chart.reading_order(), [3, 1, 2, 4, 0]);
    assert!(chart.is_sorted_by_location());
    let sheets = chart.sheets();
    assert_eq!(sheets.len(), 2);
    assert_eq!((sheets[0].pass_count, sheets[0].patch_count), (2, 4));
    assert_eq!(
        (sheets[1].pass_count, sheets[1].patch_count, sheets[1].first_patch, sheets[1].first_pass),
        (1, 1, 4, 2)
    );
    // The last sheet's grid keeps the left position of the others.
    assert_eq!(
        sheets[1].grid,
        ChartGrid {
            passes: 1,
            steps: 2,
            patch_count: 1,
            origin: ChartPoint::new(-65.0, 165.0),
            pass_increment: ChartOffset::new(10.0, 0.0),
            pass_offset: ChartOffset::new(0.0, 0.0),
            step_increment: ChartOffset::new(0.0, 10.0),
        }
    );
    let locations: Vec<&str> = chart.sheet_patches(0).map(|p| p.location.as_str()).collect();
    assert_eq!(locations, ["A1", "A2", "B1", "B2"]);
    assert_eq!(chart.sheet_patch_indexes(1), [0]);
    assert_eq!(chart.sheet_patch_indexes(2), [] as [usize; 0]);
    // Patch 3 of the first sheet is the cell of step (row) 1, pass (column) 1.
    let grid = dtp70::Chart::check(&sheets[0].grid, &dtp70::Tolerances::default()).unwrap().grid();
    assert_eq!(grid.patch_cells().nth(3), Some((1, 1)));
    assert_eq!(chart.color_rep(), "RGB");
    assert_eq!(chart.device_fields(), [] as [String; 0]);
    assert!(!chart.has_expected_xyz());
}

#[test]
fn step_first_order() {
    let chart = Chart::parse(STEP_FIRST_CHART).unwrap();
    // Z before AA before AB.
    assert_eq!(chart.reading_order(), [1, 0, 2]);
}

/// Replaces the first `from` in the small chart with `to`.
fn broken(from: &str, to: &str) -> ChartError {
    assert!(SMALL_CHART.contains(from), "{from}");
    Chart::parse(&SMALL_CHART.replacen(from, to, 1)).expect_err("should be refused")
}

#[test]
fn refusals_say_what_is_wrong() {
    let cases: [(&str, &str, &str); 8] = [
        ("XY_ORIGIN \"-65 165\"\n", "", "no XY_ORIGIN keyword"),
        ("XY_STEP_INCREMENT \"0 10\"\n", "XY_STEP_INCREMENT \"0\"\n", "malformed value"),
        ("PASSES_IN_STRIPS2 \"2,1\"", "PASSES_IN_STRIPS2 \"2,2\"", "need 3"),
        ("STEPS_IN_PASS \"2\"", "STEPS_IN_PASS \"0\"", "STEPS_IN_PASS"),
        ("\"C1\"", "\"C9X\"", "bad location field value"),
        ("\"C1\"", "\"A1\"", "the same location"),
        ("COLOR_REP \"RGB\"\n", "", "COLOR_REP"),
        ("PASSES_IN_STRIPS2 \"2,1\"", "PASSES_IN_STRIPS2 \"2,x\"", "not a list of numbers"),
    ];
    for (from, to, message) in cases {
        let error = broken(from, to).to_string();
        assert!(error.contains(message), "{error:?} should contain {message:?}");
    }
}

#[test]
fn unspellable_location_without_random_start_keeps_file_order() {
    let text = SMALL_CHART.replace("RANDOM_START \"1\"\n", "").replace("\"C1\"", "\"C9X\"");
    let chart = Chart::parse(&text).unwrap();
    assert_eq!(chart.reading_order(), [0, 1, 2, 3, 4]);
    assert!(!chart.is_sorted_by_location());
}

#[test]
fn passes_in_strips_is_preferred_and_is_base_62() {
    let text = SMALL_CHART.replace("PASSES_IN_STRIPS2 \"2,1\"", "PASSES_IN_STRIPS \"21\"");
    let chart = Chart::parse(&text).unwrap();
    assert_eq!(chart.sheets().iter().map(|s| s.pass_count).collect::<Vec<_>>(), [2, 1]);
    let text = SMALL_CHART.replace("PASSES_IN_STRIPS2 \"2,1\"", "PASSES_IN_STRIPS \"20\"");
    assert!(matches!(
        Chart::parse(&text),
        Err(ChartError::BadPassCount { sheet: 2, keyword: "PASSES_IN_STRIPS" })
    ));
    // The strips keyword wins over the other.
    let both = SMALL_CHART.replace(
        "PASSES_IN_STRIPS2 \"2,1\"",
        "PASSES_IN_STRIPS2 \"1,1,1\"\nPASSES_IN_STRIPS \"21\"",
    );
    assert_eq!(Chart::parse(&both).unwrap().sheets().len(), 2);
}

#[test]
fn warnings() {
    let text = SMALL_CHART.replace("COLOR_REP", "TARGET_INSTRUMENT \"X-Rite DTP41\"\nCOLOR_REP");
    let chart = Chart::parse(&text).unwrap();
    assert_eq!(
        chart.warnings(),
        [ChartWarning::OtherInstrument { target_instrument: "X-Rite DTP41".into() }]
    );
    let dtp70 = SMALL_CHART.replace("COLOR_REP", "TARGET_INSTRUMENT \"X-Rite DTP70\"\nCOLOR_REP");
    assert_eq!(Chart::parse(&dtp70).unwrap().warnings(), []);
    let two_tables = format!(
        "{SMALL_CHART}CTI2\nNUMBER_OF_FIELDS 1\nBEGIN_DATA_FORMAT\nX\nEND_DATA_FORMAT\nBEGIN_DATA\n1\nEND_DATA\n"
    );
    assert_eq!(
        Chart::parse(&two_tables).unwrap().warnings(),
        [ChartWarning::ExtraTables { table_count: 2 }]
    );
    assert!(ChartWarning::ExtraTables { table_count: 2 }.to_string().contains("2 tables"));
}

#[test]
fn text_in_a_numeric_field_is_refused_with_the_patch() {
    let text = "CTI2\nCOLOR_REP \"RGB\"\nSTEPS_IN_PASS \"1\"\nPASSES_IN_STRIPS2 \"1\"\n\
        XY_ORIGIN \"0 0\"\nXY_PASS_INCREMENT \"10 0\"\nXY_STEP_INCREMENT \"0 10\"\n\
        NUMBER_OF_FIELDS 3\nBEGIN_DATA_FORMAT\nSAMPLE_ID SAMPLE_LOC RGB_R\nEND_DATA_FORMAT\n\
        BEGIN_DATA\n1 \"A1\" red\nEND_DATA\n";
    assert_eq!(Chart::parse(text), Err(ChartError::NotANumber { patch: 1, field: "RGB_R".into() }));
}

#[test]
fn syntax_errors_carry_line_numbers() {
    let error = Chart::parse("CTI2\nKEY\n").unwrap_err();
    assert!(error.to_string().contains("line 2"), "{error}");
    assert_eq!(Chart::parse("CTI2\nA \"1\"\n"), Err(ChartError::NoPatches));
}

#[test]
fn carried_keywords_keep_chartreads_order() {
    let text = SMALL_CHART
        .replace("RANDOM_START", "TOTAL_INK_LIMIT \"300\"\nSINGLE_DIM_STEPS \"11\"\nRANDOM_START");
    let chart = Chart::parse(&text).unwrap();
    let names: Vec<&str> = chart.carried_keywords().iter().map(|k| k.name.as_str()).collect();
    assert_eq!(names, ["SINGLE_DIM_STEPS", "TOTAL_INK_LIMIT"]);
}

/// A chart of 24 patches on 2 sheets of 12 with a varying expected Y, for the
/// wrong-sheet check.
fn checkable_chart() -> Chart {
    let mut text = String::from(
        "CTI2\nCOLOR_REP \"RGB\"\nSTEPS_IN_PASS \"12\"\nPASSES_IN_STRIPS2 \"1,1\"\n\
         XY_ORIGIN \"0 0\"\nXY_PASS_INCREMENT \"10 0\"\nXY_STEP_INCREMENT \"0 10\"\n\
         NUMBER_OF_FIELDS 5\nBEGIN_DATA_FORMAT\nSAMPLE_ID SAMPLE_LOC XYZ_X XYZ_Y XYZ_Z\n\
         END_DATA_FORMAT\nBEGIN_DATA\n",
    );
    for pass in ['A', 'B'] {
        for step in 1..=12_u32 {
            // Page A ramps up, page B has its own scattered pattern.
            let y = if pass == 'A' {
                f64::from(step) * 8.0
            } else {
                f64::from((step * 5) % 12) * 8.0 + 3.0
            };
            let id = if pass == 'A' { step } else { step + 12 };
            writeln!(text, "{id} \"{pass}{step}\" {y} {y} {y}").unwrap();
        }
    }
    text.push_str("END_DATA\n");
    Chart::parse(&text).unwrap()
}

fn expected_xyz(chart: &Chart, sheet: usize) -> Vec<Xyz> {
    chart.sheet_patches(sheet).map(|p| p.expected_xyz.unwrap()).collect()
}

#[test]
fn the_right_sheet_passes_the_check() {
    let chart = checkable_chart();
    assert!(chart.has_expected_xyz());
    assert!(chart.check_sheet(0, &expected_xyz(&chart, 0), |_| None).is_clear());
    assert!(chart.check_sheet(1, &expected_xyz(&chart, 1), |_| None).is_clear());
}

#[test]
fn a_sheet_fed_in_the_wrong_place_is_recognised() {
    let chart = checkable_chart();
    // Page 1's content read as sheet 0.
    let check = chart.check_sheet(0, &expected_xyz(&chart, 1), |_| None);
    let other = check.other_page.expect("page 2 should be recognised");
    assert_eq!(other.page, 1);
    assert!(other.best_correlation > 0.99 && other.own_correlation < 0.9, "{other:?}");
    assert!(check.repeated_sheet.is_none());
}

#[test]
fn a_sheet_fed_twice_is_recognised() {
    let chart = checkable_chart();
    // Sheet 1 reads like sheet 0, which is in hand.
    let sheet0 = expected_xyz(&chart, 0);
    let earlier: Vec<Option<Xyz>> = (0..24)
        .map(|i| {
            chart
                .sheet_patch_indexes(0)
                .contains(&i)
                .then(|| sheet0[chart.sheet_patch_indexes(0).iter().position(|&p| p == i).unwrap()])
        })
        .collect();
    let check = chart.check_sheet(1, &sheet0, |patch| earlier[patch]);
    let repeated = check.repeated_sheet.expect("the repeat should be recognised");
    assert_eq!(repeated.sheet, 0);
    assert!(repeated.mean_delta_l < 1e-9);
}

#[test]
fn nothing_is_checked_without_expected_xyz_or_with_one_sheet() {
    let chart = Chart::parse(SMALL_CHART).unwrap();
    assert!(chart.check_sheet(0, &[], |_| None).is_clear());
    let one_sheet = Chart::parse(&SMALL_CHART.replace("2,1", "3")).unwrap();
    assert!(one_sheet.check_sheet(0, &[], |_| None).is_clear());
    assert!(checkable_chart().check_sheet(9, &[], |_| None).is_clear());
}

/// A chart of `passes` x `steps` patches on one sheet, the passes lettered
/// and the steps numbered, each patch's Y from `y(pass, step)`, with
/// `keywords` added (XY_ keywords included).
fn chart_with(
    passes: usize,
    steps: usize,
    keywords: &str,
    y: impl Fn(usize, usize) -> f64,
) -> String {
    let mut text = format!(
        "CTI2\nCOLOR_REP \"RGB\"\nSTEPS_IN_PASS \"{steps}\"\nPASSES_IN_STRIPS2 \"{passes}\"\n\
         {keywords}NUMBER_OF_FIELDS 5\nBEGIN_DATA_FORMAT\nSAMPLE_ID SAMPLE_LOC XYZ_X XYZ_Y XYZ_Z\n\
         END_DATA_FORMAT\nBEGIN_DATA\n"
    );
    for pass in 0..passes {
        for step in 0..steps {
            let letter = char::from(b'A' + u8::try_from(pass).unwrap());
            let y = y(pass, step);
            writeln!(text, "{} \"{letter}{}\" {y} {y} {y}", pass * steps + step + 1, step + 1)
                .unwrap();
        }
    }
    text.push_str("END_DATA\n");
    text
}

/// Barless keywords: the steps run toward the leading edge.
const REVERSED_STEPS: &str = "XY_ORIGIN \"-15 70\"\nXY_PASS_INCREMENT \"10 0\"\n\
    XY_STEP_INCREMENT \"0 -10\"\nDTP70_ALIGNMENT \"PATCHES\"\nDTP70_LEFT_MARGIN \"20\"\n";

#[test]
fn negative_increments_put_the_cells_in_sheet_order() {
    // Steps 1..4 from the bottom up: step 4 is row 0. XY_ORIGIN is A1's centre.
    let chart = Chart::parse(&chart_with(3, 4, REVERSED_STEPS, |_, _| 45.0)).unwrap();
    let sheet = &chart.sheets()[0];
    assert_eq!(sheet.grid.origin, ChartPoint::new(-15.0, 40.0));
    assert_eq!(sheet.grid.step_increment, ChartOffset::new(0.0, 10.0));
    let cells: Vec<&str> = chart.sheet_patches(0).map(|p| p.location.as_str()).collect();
    assert_eq!(cells[..5], ["A4", "A3", "A2", "A1", "B4"]);
    // The passes right to left as well: C is column 0, its origin moved by two passes.
    let both = REVERSED_STEPS.replace("\"10 0\"", "\"-10 0\"");
    let chart = Chart::parse(&chart_with(3, 4, &both, |_, _| 45.0)).unwrap();
    let sheet = &chart.sheets()[0];
    assert_eq!(sheet.grid.origin, ChartPoint::new(-35.0, 40.0));
    assert_eq!(sheet.grid.pass_increment, ChartOffset::new(10.0, 0.0));
    let cells: Vec<&str> = chart.sheet_patches(0).map(|p| p.location.as_str()).collect();
    assert_eq!(cells[..5], ["C4", "C3", "C2", "C1", "B4"]);
    // A chart with bars and positive increments is as it was: no layout.
    let bars = REVERSED_STEPS
        .replace("\"0 -10\"", "\"0 10\"")
        .replace("DTP70_ALIGNMENT \"PATCHES\"\n", "");
    let chart = Chart::parse(&chart_with(3, 4, &bars, |_, _| 45.0)).unwrap();
    assert!(chart.sheets()[0].layout.is_none());
    assert_eq!(chart.sheet_patches(0).next().unwrap().location, "A1");
}

#[test]
fn a_barless_chart_gives_the_driver_its_levels() {
    // Each patch's green_of over the default paper Y of 90; APPROX_WHITE_POINT sets the
    // paper. The chart's patches have X = Y = Z.
    let y = |pass: usize, step: usize| if pass == 1 && step == 0 { 72.0 } else { 9.0 };
    let grey = |v: f64| green_of(Xyz { x: v, y: v, z: v });
    let levels = |paper: f64| -> Vec<Option<f64>> {
        // B1 is the cell of row 3 (step 1 from the bottom), column 1.
        (0..12).map(|cell| Some(grey(if cell == 4 + 3 { 72.0 } else { 9.0 }) / paper)).collect()
    };
    let margins = vec![dtp70::Millimetres::new(20.0); 4];
    let chart = Chart::parse(&chart_with(3, 4, REVERSED_STEPS, y)).unwrap();
    let layout = chart.sheets()[0].layout.clone().unwrap();
    assert_eq!(layout, PatchLayout::new(levels(90.0), margins.clone()));
    let white = REVERSED_STEPS.to_owned() + "APPROX_WHITE_POINT \"86 80 70\"\n";
    let chart = Chart::parse(&chart_with(3, 4, &white, y)).unwrap();
    let layout = chart.sheets()[0].layout.clone().unwrap();
    assert_eq!(layout, PatchLayout::new(levels(80.0), margins));
    // One margin per row, from the leading edge.
    let per_row = REVERSED_STEPS.replace("\"20\"", "\"20 20 4.5 0\"");
    let chart = Chart::parse(&chart_with(3, 4, &per_row, y)).unwrap();
    assert!(chart.sheets()[0].layout.is_some());
}

#[test]
fn the_green_of_xyz_estimates_540_nm() {
    // D50 white keeps its Y; a pink (the i1 target's G1, nominal XYZ 41.01 28.98 32.18)
    // has far less green than Y; a saturated red none at all.
    let white = green_of(Xyz { x: 96.42, y: 100.0, z: 82.49 });
    assert!((white - 100.0).abs() < 0.1, "{white}");
    let pink = green_of(Xyz { x: 41.01, y: 28.98, z: 32.18 });
    assert!((pink - 16.47).abs() < 0.01, "{pink}");
    assert_eq!(green_of(Xyz { x: 40.0, y: 20.0, z: 2.0 }), 0.0);
}

#[test]
fn barless_and_reversed_charts_are_refused_with_the_keyword() {
    let parse = |keywords: &str| Chart::parse(&chart_with(3, 4, keywords, |_, _| 9.0));
    assert_eq!(
        parse(&REVERSED_STEPS.replace("PATCHES", "MARKS")),
        Err(ChartError::BadAlignment { value: "MARKS".into() })
    );
    assert_eq!(
        parse(&REVERSED_STEPS.replace("DTP70_LEFT_MARGIN \"20\"\n", "")),
        Err(ChartError::NoLeftMargin)
    );
    for margin in ["20 20", "-1", "a"] {
        assert_eq!(
            parse(&REVERSED_STEPS.replace("\"20\"", &format!("\"{margin}\""))),
            Err(ChartError::BadLeftMargin { value: margin.into(), rows: 4 })
        );
    }
    let no_xyz = chart_with(3, 4, REVERSED_STEPS, |_, _| 9.0)
        .replace("SAMPLE_LOC XYZ_X XYZ_Y XYZ_Z", "SAMPLE_LOC RGB_R RGB_G RGB_B");
    assert_eq!(Chart::parse(&no_xyz), Err(ChartError::PatchesNeedXyz));
    // 11 patches of 3 passes x 4 steps: the last pass is part filled.
    let mut part = chart_with(3, 4, REVERSED_STEPS, |_, _| 9.0);
    part = part.replace("12 \"C4\" 9 9 9\n", "");
    assert_eq!(Chart::parse(&part), Err(ChartError::ReversedPartSheet { sheet: 1 }));
}

#[test]
fn a_sheet_read_a_row_off_is_recognised() {
    // One sheet of 4 passes x 6 steps, every Y different.
    let y = |pass: usize, step: usize| ((pass * 6 + step) * 7 % 24) as f64 * 3.5 + 2.0;
    let keywords = "XY_ORIGIN \"0 50\"\nXY_PASS_INCREMENT \"10 0\"\nXY_STEP_INCREMENT \"0 10\"\n";
    let chart = Chart::parse(&chart_with(4, 6, keywords, y)).unwrap();
    let expected = expected_xyz(&chart, 0);
    let check = chart.check_sheet(0, &expected, |_| None);
    assert_eq!(check.shifted, None);
    // Each cell read with the patch one row further on: the readings fit the
    // expected values one row toward the trailing edge.
    let shifted: Vec<Xyz> = (0..24)
        .map(|cell| if cell % 6 == 5 { expected[cell] } else { expected[cell + 1] })
        .collect();
    let check = chart.check_sheet(0, &shifted, |_| None);
    let found = check.shifted.unwrap();
    assert_eq!((found.rows, found.columns), (1, 0));
    assert!(found.shifted_correlation > 0.99 && found.own_correlation < 0.5, "{found:?}");
    // Only a warning: the sheet's check is still clear.
    assert!(check.is_clear());
    assert!(found.to_string().starts_with(
        "the readings fit the chart's expected lightness one row toward the trailing edge"
    ));
    // A column to the right.
    let shifted: Vec<Xyz> =
        (0..24).map(|cell| if cell >= 18 { expected[cell] } else { expected[cell + 6] }).collect();
    let found = chart.check_sheet(0, &shifted, |_| None).shifted.unwrap();
    assert_eq!((found.rows, found.columns), (0, 1));
}

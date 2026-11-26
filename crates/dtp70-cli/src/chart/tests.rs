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

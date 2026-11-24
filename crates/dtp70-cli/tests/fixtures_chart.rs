//! The chart layout against the charts printed for the instrument.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

mod common;

use common::FIXTURES;
use dtp70_cli::chart::{Chart, SheetGrid};

#[test]
fn sheets_follow_the_passes_keyword() {
    for fixture in &FIXTURES {
        let chart = Chart::parse(&fixture.ti2()).unwrap();
        assert_eq!(chart.patches().len(), fixture.patches, "{}", fixture.name);
        assert_eq!(chart.steps(), fixture.steps);
        let sheets: Vec<usize> = chart.sheets().iter().map(|s| s.pass_count).collect();
        assert_eq!(sheets, fixture.passes, "{}", fixture.name);
        // The patches of the sheets add up to the chart's, in reading order.
        let total: usize = chart.sheets().iter().map(|s| s.patch_count).sum();
        assert_eq!(total, fixture.patches);
        let mut seen = chart.reading_order().to_vec();
        seen.sort_unstable();
        assert_eq!(seen, (0..fixture.patches).collect::<Vec<_>>(), "a permutation of the patches");
        assert!(chart.is_sorted_by_location(), "{}", fixture.name);
        assert!(chart.warnings().is_empty(), "{}: {:?}", fixture.name, chart.warnings());
    }
}

#[test]
fn the_calibration_sheet_is_one_sheet_in_location_order() {
    let chart = Chart::parse(&common::read("calsheet.ti2")).unwrap();
    assert_eq!(chart.sheets().len(), 1);
    assert_eq!(
        chart.sheets()[0].grid,
        SheetGrid {
            passes: 14,
            steps: 6,
            patch_count: 84,
            origin_x_mm: -65.0,
            origin_y_mm: 165.0,
            pass_increment_x_mm: 10.0,
            pass_increment_y_mm: 0.0,
            step_increment_x_mm: 0.0,
            step_increment_y_mm: 10.0,
        }
    );
    // Pass A step 1 first, then A2 ... A6, then B1.
    let locations: Vec<&str> =
        chart.sheet_patches(0).take(8).map(|p| p.location.as_str()).collect();
    assert_eq!(locations, ["A1", "A2", "A3", "A4", "A5", "A6", "B1", "B2"]);
    assert_eq!(chart.color_rep(), "iRGB");
    assert_eq!(chart.device_fields(), ["RGB_R", "RGB_G", "RGB_B"]);
    assert!(chart.has_expected_xyz());
    // The white patch of the file.
    let first = &chart.patches()[0];
    assert_eq!((first.id.as_str(), first.location.as_str()), ("1", "A1"));
    assert_eq!(first.device_values, [100.0, 100.0, 100.0]);
}

#[test]
fn the_two_sheet_chart_has_a_short_last_sheet() {
    // The 20 mm and 10 mm charts of the C project: 16 + 3 passes of 22, 400 patches.
    let chart = Chart::parse(&common::read("test400.ti2")).unwrap();
    let [first, second] = chart.sheets() else { panic!("two sheets expected") };
    assert_eq!((first.patch_count, first.first_patch, first.first_pass), (352, 0, 0));
    assert_eq!((second.patch_count, second.first_patch, second.first_pass), (48, 352, 16));
    assert_eq!((second.grid.passes, second.grid.steps, second.grid.patch_count), (3, 22, 48));
    // One origin serves both sheets.
    assert_eq!(first.grid.origin_x_mm, -81.475);
    assert_eq!(second.grid.origin_x_mm, -81.475);
    assert_eq!(second.grid.origin_y_mm, 47.7);
    // Reading order is pass major: the sheet's cell i is pass i / 22, step i % 22.
    let order = chart.reading_order();
    assert_eq!(chart.sheet_patch_indexes(0), &order[..352]);
    assert_eq!(chart.sheet_patch_indexes(1), &order[352..]);
    let keys = |sheet: usize| -> Vec<&str> {
        chart.sheet_patches(sheet).map(|p| p.location.as_str()).collect()
    };
    assert_eq!(keys(0)[0], "A1");
    assert_eq!(keys(0)[22], "B1");
    assert_eq!(keys(1)[0], "Q1");
}

#[test]
fn a_cmyk_chart_has_four_device_fields() {
    let chart = Chart::parse(&common::read("ramps.ti2")).unwrap();
    assert_eq!(chart.color_rep(), "CMYK");
    assert_eq!(chart.device_fields(), ["CMYK_C", "CMYK_M", "CMYK_Y", "CMYK_K"]);
    assert_eq!(chart.patches()[1].device_values, [2.0, 0.0, 0.0, 0.0]);
}

#[test]
fn keywords_a_ti3_carries_over() {
    let chart = Chart::parse(&common::read("xerox-c600-rgb.ti2")).unwrap();
    let carried: Vec<(&str, &str)> =
        chart.carried_keywords().iter().map(|k| (k.name.as_str(), k.value.as_str())).collect();
    assert_eq!(carried, [("SINGLE_DIM_STEPS", "11"), ("COMP_GREY_STEPS", "21")]);
}

#[test]
fn files_are_read_from_disk() {
    let text = dtp70_cli::files::read_text(&common::path("val77.ti2")).unwrap();
    assert_eq!(Chart::parse(&text).unwrap().patches().len(), 77);
}

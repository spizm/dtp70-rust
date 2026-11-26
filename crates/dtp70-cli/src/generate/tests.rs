//! The chart maker end to end, on made-up patch sets.

use std::fmt::Write as _;

use dtp70::Tolerances;

use super::layout::{DEFAULT_MARGIN, Paper};
use super::patches::PatchSet;
use super::*;

/// A patch set of `count` RGB patches, each with its own colour.
fn rgb_set(count: usize) -> PatchSet {
    let mut text = String::from(
        "CTI1   \n\nORIGINATOR \"Argyll targen\"\nAPPROX_WHITE_POINT \"95.106486 100.000000 \
         108.844025\"\nCOLOR_REP \"iRGB\"\n\nNUMBER_OF_FIELDS 7\nBEGIN_DATA_FORMAT\nSAMPLE_ID \
         RGB_R RGB_G RGB_B XYZ_X XYZ_Y XYZ_Z \nEND_DATA_FORMAT\n\n",
    );
    writeln!(text, "NUMBER_OF_SETS {count}\nBEGIN_DATA").unwrap();
    for patch in 0..count {
        let level = 100.0 * patch as f64 / count as f64;
        writeln!(
            text,
            "{} {level:.4} {:.4} 50.0000 {level:.4} {level:.4} {level:.4} ",
            patch + 1,
            100.0 - level
        )
        .unwrap();
    }
    text.push_str("END_DATA\n");
    PatchSet::parse(&text).unwrap()
}

fn created() -> Timestamp {
    Timestamp::new(2026, 11, 25, 9, 30, 0).unwrap()
}

fn letter() -> PageLayout {
    PageLayout::new(Paper::LETTER, Millimetres::new(10.0), DEFAULT_MARGIN).unwrap()
}

fn make(count: usize, layout: &PageLayout, order: PatchOrder) -> GeneratedChart {
    generate(&rgb_set(count), layout, order, "test", created()).unwrap()
}

/// The value of a keyword of the `.ti2`.
fn keyword_of<'a>(ti2: &'a str, name: &str) -> Option<&'a str> {
    ti2.lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(" \""))
        .and_then(|value| value.strip_suffix('"'))
}

#[test]
fn the_ti2_has_the_keywords_of_the_letter_layout() {
    // 400 patches on Letter. The geometry is the Letter layout read on the instrument
    // (the fixture xerox-c600-rgb.ti2); the other keywords are the ones printtarg wrote
    // into the fixture test400.ti2.
    let made = make(400, &letter(), PatchOrder::Random { seed: 214 });
    for (name, value) in [
        ("DESCRIPTOR", "Argyll Calibration Target chart information 2"),
        ("ORIGINATOR", "dtp70"),
        ("CREATED", "Wed Nov 25 09:30:00 2026"),
        ("TARGET_INSTRUMENT", "X-Rite DTP70"),
        ("APPROX_WHITE_POINT", "95.106486 100.000000 108.844025"),
        ("COLOR_REP", "iRGB"),
        ("PAPER_SIZE", "215.9x279.4"),
        ("RANDOM_START", "214"),
        ("XY_ORIGIN", "-82.950000 47.700000"),
        ("XY_PASS_INCREMENT", "10.000000 0.000000"),
        ("XY_STEP_INCREMENT", "0.000000 10.000000"),
        ("XY_SHEET_SIZE", "215.900000 279.400000"),
        ("STEPS_IN_PASS", "22"),
        ("PASSES_IN_STRIPS2", "17,2"),
        ("STRIP_INDEX_PATTERN", "A-Z, A-Z"),
        ("PATCH_INDEX_PATTERN", "0-9,@-9,@-9;1-999"),
        ("INDEX_ORDER", "STRIP_THEN_PATCH"),
    ] {
        assert_eq!(keyword_of(&made.ti2, name), Some(value), "{name}");
    }
    assert!(made.ti2.starts_with("CTI2   \n\n"));
    assert!(made.ti2.contains("\nSAMPLE_ID SAMPLE_LOC RGB_R RGB_G RGB_B XYZ_X XYZ_Y XYZ_Z \n"));
    assert!(made.ti2.contains("\nNUMBER_OF_SETS 400\n"));

    // The patches stay in the .ti1's order with their values; the places are shuffled.
    let patches = made.chart.patches();
    assert_eq!(patches.len(), 400);
    assert_eq!(patches[0].id, "1");
    assert_eq!(patches[399].id, "400");
    assert_eq!(patches[100].device_values, [25.0, 75.0, 50.0]);
    assert!(made.chart.is_sorted_by_location());
    assert_ne!(made.chart.reading_order(), (0..400).collect::<Vec<_>>());

    // Two sheets: 17 passes of 22, then 2 passes holding the last 26 patches.
    let sheets = made.chart.sheets();
    assert_eq!(sheets.len(), 2);
    assert_eq!((sheets[0].pass_count, sheets[0].patch_count), (17, 374));
    assert_eq!((sheets[1].pass_count, sheets[1].patch_count, sheets[1].first_pass), (2, 26, 17));
}

#[test]
fn the_same_seed_makes_the_same_chart_and_another_seed_another() {
    let first = make(400, &letter(), PatchOrder::Random { seed: 7 });
    assert_eq!(first, make(400, &letter(), PatchOrder::Random { seed: 7 }));
    let other = make(400, &letter(), PatchOrder::Random { seed: 8 });
    assert_ne!(first.chart.reading_order(), other.chart.reading_order());
    // Every patch has one place.
    let mut places = first.chart.reading_order().to_vec();
    places.sort_unstable();
    assert_eq!(places, (0..400).collect::<Vec<_>>());
}

#[test]
fn in_the_order_of_the_ti1_the_first_patch_is_a1() {
    let made = make(30, &letter(), PatchOrder::AsListed);
    assert_eq!(keyword_of(&made.ti2, "RANDOM_START"), None);
    let locations: Vec<&str> = made.chart.patches().iter().map(|p| p.location.as_str()).collect();
    assert_eq!(locations[..3], ["A1", "A2", "A3"]);
    assert_eq!(locations[21..24], ["A22", "B1", "B2"]);
    assert_eq!(keyword_of(&made.ti2, "PASSES_IN_STRIPS2"), Some("2"));
    assert_eq!(made.chart.reading_order(), (0..30).collect::<Vec<_>>());
}

#[test]
fn every_paper_and_patch_size_gives_a_chart_the_driver_accepts() {
    for paper in [Paper::A4, Paper::A5, Paper::LETTER, Paper::LEGAL] {
        for patch_mm in [6.0, 8.5, 10.0, 20.0] {
            let layout =
                PageLayout::new(paper, Millimetres::new(patch_mm), DEFAULT_MARGIN).unwrap();
            // A part-filled last pass on a second sheet.
            let count = (layout.passes() + 1) * layout.steps() + 3;
            let made = make(count, &layout, PatchOrder::Random { seed: 1 });
            assert_eq!(made.chart.sheets().len(), 2, "{paper} {patch_mm}");
            for sheet in made.chart.sheets() {
                let checked = dtp70::Chart::check(&sheet.grid, &Tolerances::default());
                let chart = checked.unwrap_or_else(|error| panic!("{paper} {patch_mm}: {error}"));
                // The paper reaches past the trailer the driver counts on.
                assert!(chart.bottom_with_trailer() <= paper.length);
            }
        }
    }
}

#[test]
fn pass_names_are_spelled_as_the_pattern_reads_them() {
    assert_eq!(pass_name(0).as_deref(), Some("A"));
    assert_eq!(pass_name(25).as_deref(), Some("Z"));
    assert_eq!(pass_name(26).as_deref(), Some("AA"));
    assert_eq!(pass_name(27).as_deref(), Some("AB"));
    assert_eq!(pass_name(MAX_PASSES - 1).as_deref(), Some("ZZ"));
    assert_eq!(pass_name(MAX_PASSES), None);
    // A chart of more than 26 passes reads back in the order it was laid out in
    // (generate checks that): A5 with 6 mm patches has 19 passes a sheet.
    let layout = PageLayout::new(Paper::A5, Millimetres::new(6.0), DEFAULT_MARGIN).unwrap();
    let made = make(layout.steps() * 40, &layout, PatchOrder::AsListed);
    let last = made.chart.patches().last().unwrap();
    assert_eq!(last.location, format!("AN{}", layout.steps()));
}

#[test]
fn too_many_patches_for_the_pass_names_are_refused() {
    let layout = PageLayout::new(Paper::A5, Millimetres::new(20.0), DEFAULT_MARGIN).unwrap();
    let count = layout.steps() * MAX_PASSES;
    assert!(generate(&rgb_set(count), &layout, PatchOrder::AsListed, "t", created()).is_ok());
    let error =
        generate(&rgb_set(count + 1), &layout, PatchOrder::AsListed, "t", created()).unwrap_err();
    assert_eq!(
        error,
        GenerateError::TooManyPasses(TooManyPasses {
            patches: count + 1,
            passes: MAX_PASSES + 1,
            steps: layout.steps()
        })
    );
}

/// The content streams of a PDF, one per page.
fn page_streams(pdf: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(pdf).into_owned();
    text.split("stream\n")
        .skip(1)
        .step_by(2)
        .map(|rest| rest.trim_end_matches("end").to_owned())
        .collect()
}

#[test]
fn the_pages_hold_the_patches_the_bars_and_the_labels() {
    // The Letter layout read on the instrument (the fixture xerox-c600-rgb.ti2: 17
    // passes of 10 mm, XY_ORIGIN -82.95 47.7) puts the bars at -97.95 .. -87.95 and
    // 82.05 .. 92.05 mm from the centre line and the grid top at 42.7 mm.
    let made = make(400, &letter(), PatchOrder::AsListed);
    let pages = page_streams(&made.pdf);
    assert_eq!(pages.len(), 2);
    let rectangles = |page: &str| page.matches(" re\nf").count();
    // 374 patches and 11 black segments in each of the two bars; then 26 patches.
    assert_eq!(rectangles(&pages[0]), 374 + 22);
    assert_eq!(rectangles(&pages[1]), 26 + 22);

    // Points from the left and the bottom edge of a 215.9 x 279.4 mm page, as the
    // file writes them.
    let pt = |mm: f64| pdf::Points::from_mm(Millimetres::new(mm)).get().to_string();
    let side = pt(10.0);
    let first_row_y = pt(279.4 - 42.7 - 10.0);
    let left_bar = format!("{} {first_row_y} {side} {side} re\nf", pt(107.95 - 97.95));
    let right_bar = format!("{} {first_row_y} {side} {side} re\nf", pt(107.95 + 82.05));
    assert!(pages[0].contains(&left_bar), "{left_bar}");
    assert!(pages[0].contains(&right_bar));
    // The first patch (RGB 0, 100, 50) is beside the left bar.
    let first_patch =
        format!("0 1 0.5 rg\n{} {first_row_y} {side} {side} re\nf", pt(107.95 - 87.95));
    assert!(pages[0].starts_with(&first_patch), "{}", &pages[0][..120]);
    // The second sheet keeps the left bar and has its right bar after pass 2.
    assert!(pages[1].contains(&left_bar));
    let short_right_bar = format!("{} {first_row_y} {side} {side} re\nf", pt(107.95 - 67.95));
    assert!(pages[1].contains(&short_right_bar));
    assert!(!pages[1].contains(&right_bar));
    // The bars are black beside rows 0, 2, ..., 20 and paper beside the last row.
    let last_row_y = pt(279.4 - 42.7 - 220.0);
    assert!(!pages[0].contains(&format!("{} {last_row_y} {side}", pt(107.95 - 97.95))));

    // Nothing is drawn in the leader: no rectangle or text starts above the grid.
    let grid_top = (279.4 - 42.7) * 72.0 / 25.4;
    for page in &pages {
        for line in page.lines().filter(|line| line.ends_with(" re")) {
            let numbers: Vec<f64> =
                line.split(' ').take(4).map(|number| number.parse().unwrap()).collect();
            assert!(numbers[1] + numbers[3] <= grid_top + 0.002, "{line}");
        }
    }
    // The labels: the pass letters and the page label.
    assert!(pages[0].contains("(A) Tj") && pages[0].contains("(Q) Tj"));
    assert!(pages[1].contains("(R) Tj") && pages[1].contains("(S) Tj"));
    assert!(!pages[1].contains("(A) Tj"));
    assert!(pages[0].contains("(test 1/2 - print at 100%, feed this side up, top edge first"));
    assert!(pages[1].contains("(test 2/2 - "));
}

#[test]
fn cmyk_patches_are_printed_as_they_are_with_bars_in_black_ink() {
    let text = "CTI1\nCOLOR_REP \"CMYK\"\nTOTAL_INK_LIMIT \"300.0\"\nNUMBER_OF_FIELDS 5\n\
                BEGIN_DATA_FORMAT\nSAMPLE_ID CMYK_C CMYK_M CMYK_Y CMYK_K\nEND_DATA_FORMAT\n\
                NUMBER_OF_SETS 2\nBEGIN_DATA\n1 10 20 30 40\n2 0 0 0 0\nEND_DATA\n";
    let set = PatchSet::parse(text).unwrap();
    let made = generate(&set, &letter(), PatchOrder::AsListed, "cmyk", created()).unwrap();
    assert_eq!(keyword_of(&made.ti2, "TOTAL_INK_LIMIT"), Some("300.0"));
    assert!(made.ti2.contains("\nSAMPLE_ID SAMPLE_LOC CMYK_C CMYK_M CMYK_Y CMYK_K \n"));
    assert!(!made.chart.has_expected_xyz());
    let pages = page_streams(&made.pdf);
    assert!(pages[0].starts_with("0.1 0.2 0.3 0.4 k\n"));
    assert!(pages[0].contains("0 0 0 1 k\n"));
    assert!(!pages[0].contains(" rg\n"));
}

#[test]
fn a_long_label_is_cut_to_the_paper() {
    let tail = label_tail(PatchOrder::Random { seed: 9 }, created());
    let label =
        |room_mm| page_label("name", 1, 3, &tail, label_capacity(Millimetres::new(room_mm)));
    assert_eq!(
        label(1000.0),
        "name 1/3 - print at 100%, feed this side up, top edge first - random start 9 - Wed Nov \
         25 09:30:00 2026"
    );
    // 1.8 mm a character: 36 mm take 20.
    assert_eq!(label(36.0), "name 1/3 - print at ");
    assert_eq!(label(0.0), "");
    assert_eq!(label_tail(PatchOrder::AsListed, created()), " - Wed Nov 25 09:30:00 2026");
}

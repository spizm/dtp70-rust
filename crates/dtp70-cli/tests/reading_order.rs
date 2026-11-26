//! Which patch is read where, checked against a truth that owes nothing to
//! the crate's own ordering code.
//!
//! The truth is the `.ti2` convention alone: a patch's `SAMPLE_LOC` names
//! its pass (the letter: `A` is the first pass of the chart) and its step
//! (the number: 1 is the top row); the sheets take the passes in turn, as
//! many as `PASSES_IN_STRIPS2` lists for each; a last pass may be part
//! filled; `INDEX_ORDER` says whether the pass (`STRIP_THEN_PATCH`, `A1`) or
//! the step (`PATCH_THEN_STRIP`, `1A`) is written first. The simulated
//! pages are printed from that truth, each patch with its own grey, the rows
//! of the `.ti2` are scrambled, and the result is checked patch by patch by
//! `SAMPLE_ID`.

mod common;

use std::collections::HashMap;
use std::fmt::Write as _;

use common::flow::{Work, feeder, run_command};
use dtp70::sim::{PrintedChart, Sheet};
use dtp70::{ChartPoint, Millimetres};
use dtp70_cli::cgats::Document;
use dtp70_cli::console::{Key, ScriptedConsole};

/// Steps (rows) in every pass.
const STEPS: usize = 6;

/// Passes on each sheet: the last sheet is short.
const PASSES: [usize; 3] = [5, 5, 2];

/// Patches in the chart: the last pass holds 4 of its 6 steps.
const PATCHES: usize = 70;

/// Positions (in the chart's cell order) of the padding patches, `SAMPLE_ID` 0.
const PADDING: [usize; 2] = [17, 63];

/// The chart's grid, as in `common::flow::chart_text`: 10 mm patches, the
/// first patch's centre at x -65, y 165 mm.
const ORIGIN_MM: (f64, f64) = (-65.0, 165.0);
const PITCH_MM: f64 = 10.0;

/// How a patch's location is written.
#[derive(Clone, Copy, Debug)]
enum IndexOrder {
    /// `A1`: pass letter, then step number.
    StripThenPatch,
    /// `1A`: step number, then pass letter.
    PatchThenStrip,
}

impl IndexOrder {
    fn keyword(self) -> &'static str {
        match self {
            Self::StripThenPatch => "STRIP_THEN_PATCH",
            Self::PatchThenStrip => "PATCH_THEN_STRIP",
        }
    }

    /// The location of the cell at `pass` (of the chart) and `step`, both from 0.
    #[expect(
        clippy::unwrap_used,
        reason = "a test helper: a failure stops the test where it happens"
    )]
    fn location(self, pass: usize, step: usize) -> String {
        let letter = char::from(b'A' + u8::try_from(pass).unwrap());
        match self {
            Self::StripThenPatch => format!("{letter}{}", step + 1),
            Self::PatchThenStrip => format!("{}{letter}", step + 1),
        }
    }
}

/// Where a patch is printed: the page and, on it, the pass (column) and step
/// (row), all from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Place {
    page: usize,
    pass: usize,
    step: usize,
}

/// The place of a location, from the location and the chart's keywords only.
#[expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test helper: a failure stops the test where it happens"
)]
fn place_of(location: &str, order: IndexOrder) -> Place {
    let letters: String = location.chars().filter(char::is_ascii_uppercase).collect();
    let digits: String = location.chars().filter(char::is_ascii_digit).collect();
    let expected = match order {
        IndexOrder::StripThenPatch => format!("{letters}{digits}"),
        IndexOrder::PatchThenStrip => format!("{digits}{letters}"),
    };
    assert_eq!(location, expected, "a location of {order:?}");
    let [letter] = letters.as_bytes() else { panic!("one pass letter in {location}") };
    let chart_pass = usize::from(letter - b'A');
    let step = digits.parse::<usize>().unwrap() - 1;
    let mut first_pass = 0;
    for (page, &passes) in PASSES.iter().enumerate() {
        if chart_pass < first_pass + passes {
            return Place { page, pass: chart_pass - first_pass, step };
        }
        first_pass += passes;
    }
    panic!("{location} is beyond the chart's passes");
}

/// The grey (reflectance, a fraction) of the patch in cell `cell` of the
/// chart: a different one for every cell.
fn grey(cell: usize) -> f64 {
    0.05 + 0.85 * ((cell * 37) % PATCHES) as f64 / PATCHES as f64
}

/// One row of the `.ti2`.
struct Row {
    id: String,
    location: String,
    grey: f64,
}

/// The rows of the chart in its cell order: cell `i` is step `i % STEPS` of
/// pass `i / STEPS` of the chart.
fn rows(order: IndexOrder) -> Vec<Row> {
    (0..PATCHES)
        .map(|cell| Row {
            id: if PADDING.contains(&cell) { "0".to_owned() } else { (cell + 1).to_string() },
            location: order.location(cell / STEPS, cell % STEPS),
            grey: grey(cell),
        })
        .collect()
}

/// The `.ti2`, its rows in a scrambled order so that the file's order tells
/// nothing.
#[expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a test helper: a failure stops the test where it happens"
)]
fn chart_text(order: IndexOrder, rows: &[Row]) -> String {
    let passes: Vec<String> = PASSES.iter().map(ToString::to_string).collect();
    let mut text = format!(
        "CTI2\n\nDESCRIPTOR \"reading order\"\nTARGET_INSTRUMENT \"X-Rite DTP70\"\n\
         COLOR_REP \"iRGB\"\nXY_ORIGIN \"{:.6} {:.6}\"\nXY_PASS_INCREMENT \"{PITCH_MM:.6} 0.000000\"\n\
         XY_STEP_INCREMENT \"0.000000 {PITCH_MM:.6}\"\nSTEPS_IN_PASS \"{STEPS}\"\n\
         PASSES_IN_STRIPS2 \"{}\"\nSTRIP_INDEX_PATTERN \"A-Z, A-Z\"\n\
         PATCH_INDEX_PATTERN \"0-9,@-9,@-9;1-999\"\nINDEX_ORDER \"{}\"\n\n\
         NUMBER_OF_FIELDS 8\nBEGIN_DATA_FORMAT\nSAMPLE_ID SAMPLE_LOC RGB_R RGB_G RGB_B XYZ_X XYZ_Y XYZ_Z\n\
         END_DATA_FORMAT\n\nNUMBER_OF_SETS {PATCHES}\nBEGIN_DATA\n",
        ORIGIN_MM.0,
        ORIGIN_MM.1,
        passes.join(","),
        order.keyword()
    );
    // 29 is prime to 70: every row once, in no useful order.
    for scrambled in (0..PATCHES).map(|i| (i * 29) % PATCHES) {
        let row = &rows[scrambled];
        let y = row.grey * 100.0;
        writeln!(
            text,
            "{} \"{}\" {y:.4} {y:.4} {y:.4} {:.5} {y:.4} {:.4}",
            row.id,
            row.location,
            y * 0.9642,
            y * 0.8249
        )
        .unwrap();
    }
    text.push_str("END_DATA\n");
    text
}

/// The sheets the simulated instrument holds: each page printed from the
/// truth, a patch's grey where [`place_of`] puts it, plain paper elsewhere.
fn printed_pages(order: IndexOrder, rows: &[Row]) -> Vec<Sheet> {
    let by_place: HashMap<Place, f64> =
        rows.iter().map(|row| (place_of(&row.location, order), row.grey)).collect();
    let mut first_cell = 0;
    PASSES
        .iter()
        .enumerate()
        .map(|(page, &passes)| {
            let real = (passes * STEPS).min(PATCHES - first_cell);
            first_cell += real;
            let cells = by_place.clone();
            let chart = PrintedChart::grid(passes, STEPS)
                .pitch(Millimetres::new(PITCH_MM), Millimetres::new(PITCH_MM))
                .top_left_at(ChartPoint::new(
                    ORIGIN_MM.0 - PITCH_MM / 2.0,
                    ORIGIN_MM.1 - PITCH_MM / 2.0,
                ))
                .patch_count(real)
                .patches_from_fn(move |step, pass| {
                    [cells.get(&Place { page, pass, step }).copied().unwrap_or(0.9); 16].into()
                });
            Sheet::letter().with_chart(chart)
        })
        .collect()
}

/// Reads the chart against pages printed from the truth and checks every
/// patch of the result by its `SAMPLE_ID`.
#[expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test helper: a failure stops the test where it happens"
)]
fn read_and_check(order: IndexOrder) {
    let rows = rows(order);
    let text = chart_text(order, &rows);
    let work = Work::new();
    let chart_path = work.write("chart.ti2", &text);
    let output = work.arg("chart.ti3");
    let keys = ScriptedConsole::new().start(Key::Enter).start(Key::Enter).start(Key::Enter);
    let run =
        run_command(&["read", &chart_path, &output], feeder(printed_pages(order, &rows)), keys);
    run.result.as_ref().unwrap_or_else(|error| panic!("{order:?}: {error}\n{}", run.said()));
    assert!(!run.said().contains("looks like page"), "{order:?}: {}", run.said());

    let document = Document::parse(&work.read("chart.ti3")).unwrap();
    let table = document.first_table().unwrap();
    let field = |name: &str| table.field_index(name).unwrap();
    let (id_field, location_field, spec_field) =
        (field("SAMPLE_ID"), field("SAMPLE_LOC"), field("SPEC_400"));
    let truth: HashMap<&str, &Row> = rows.iter().map(|row| (row.id.as_str(), row)).collect();
    assert_eq!(table.rows().len(), PATCHES - PADDING.len(), "{order:?}: padding is left out");
    for cells in table.rows() {
        let id = cells[id_field].as_text().unwrap().into_owned();
        assert_ne!(id, "0", "{order:?}: a padding patch was written");
        let row = truth[id.as_str()];
        assert_eq!(cells[location_field].as_text().unwrap(), row.location.as_str());
        for band in 0..16 {
            let percent = cells[spec_field + band].as_number().unwrap();
            assert!(
                (percent - row.grey * 100.0).abs() < 0.5,
                "{order:?}: patch {id} at {} ({:?}) reads {percent}, printed {}",
                row.location,
                place_of(&row.location, order),
                row.grey * 100.0
            );
        }
    }
}

#[test]
fn the_truth_follows_the_chart_format_document() {
    // A1 is the top left of page 1; F3 the third row of the first pass of page 2;
    // K4 the fourth row of the first pass of page 3; 4L the last patch of the chart.
    let order = IndexOrder::StripThenPatch;
    assert_eq!(place_of("A1", order), Place { page: 0, pass: 0, step: 0 });
    assert_eq!(place_of("E6", order), Place { page: 0, pass: 4, step: 5 });
    assert_eq!(place_of("F3", order), Place { page: 1, pass: 0, step: 2 });
    assert_eq!(place_of("K4", order), Place { page: 2, pass: 0, step: 3 });
    assert_eq!(place_of("4L", IndexOrder::PatchThenStrip), Place { page: 2, pass: 1, step: 3 });
}

#[test]
fn every_patch_is_read_where_its_location_says_strip_then_patch() {
    read_and_check(IndexOrder::StripThenPatch);
}

#[test]
fn every_patch_is_read_where_its_location_says_patch_then_strip() {
    read_and_check(IndexOrder::PatchThenStrip);
}

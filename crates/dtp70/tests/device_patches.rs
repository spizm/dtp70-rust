//! Reading a chart printed without alignment bars against the simulated instrument: a
//! target of the i1 Scan Target's geometry (16 x 18 patches of 9.525 x 11.994 mm, labels
//! right of the grid and below it, a title left of its last rows) mounted on a Letter
//! carrier sheet, its patch levels synthetic.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::cast_precision_loss,
    reason = "helpers outside #[test] functions unwrap, index and cast small, known values too"
)]

mod common;

use common::{PATCH_TOLERANCE, assert_clean, count, sent_count, sent_since, start};
use dtp70::geometry::Point;
use dtp70::protocol::command::Mnemonic;
use dtp70::sim::{
    Injection, Placement, PrintedArea, PrintedChart, Reflectance, Sheet, SimulatedInstrument,
    Trigger,
};
use dtp70::{
    Angle, Band, ChartError, ChartGrid, ChartOffset, ChartPoint, Millimetres, NoOperator, Options,
    PatchLayout, SheetReading,
};

/// Columns (passes) and rows (steps).
const COLS: usize = 16;
const ROWS: usize = 18;
/// The pitch across and along the feed, mm: 27 and 34 points.
const PITCH_X: f64 = 9.525;
const PITCH_Y: f64 = 11.994;
/// The grid's top-left corner on the carrier, mm: centred, its top 40 mm from the
/// carrier's leading edge.
const LEFT: f64 = -76.2;
const TOP: f64 = 40.0;
/// The target's paper, every band.
const TARGET_PAPER: f64 = 0.85;
/// The ink of the labels and the title, every band.
const INK: f64 = 0.05;

/// The level of a cell near 540 nm relative to the target's paper: one of nine levels
/// from 0.03 to 0.83 in a fixed scrambled order, of four dark ones on row 0 and in the
/// first column of even rows.
fn level(row: usize, col: usize) -> f64 {
    let mut k = (row * 7 + col * 11 + (row * col) % 5) % 9;
    if row == 0 || (col == 0 && row.is_multiple_of(2)) {
        k %= 4;
    }
    0.03 + 0.1 * k as f64
}

/// The printed spectrum of a cell: its level times the target's paper, tilted across the
/// bands as the synthetic patches are.
fn printed(row: usize, col: usize) -> Reflectance {
    let level = level(row, col);
    Reflectance::from_fn(|band| level * TARGET_PAPER * (0.9 + 0.2 * band.index() as f64 / 15.0))
}

fn flat(value: f64) -> Reflectance {
    Reflectance::from_fn(|_| value)
}

fn area(left: f64, top: f64, width: f64, height: f64, reflectance: f64) -> PrintedArea {
    PrintedArea {
        top_left: ChartPoint::new(left, top),
        size: ChartOffset::new(width, height),
        reflectance: flat(reflectance),
    }
}

/// The target on a Letter carrier placed by `placement`: its paper 193.2 x 264.6 mm with
/// the grid 28.4 mm from its left edge and 22.05 mm from its leading edge; a letter label
/// 3.5 mm right of the grid on every row; a number label 15.6 mm below the grid under
/// every column; title strokes from 5 to 13 mm left of the grid beside the last seven
/// rows.
fn mounted_target(placement: Placement) -> Sheet {
    let carrier = Sheet::letter().placed(placement).with_area(area(
        LEFT - 28.4,
        TOP - 22.05,
        193.2,
        264.6,
        TARGET_PAPER,
    ));
    printed_target(carrier, LEFT, TOP)
}

/// The target fed on its own: its paper 193.2 x 264.6 mm, centred in the feeder, the grid
/// 22.05 mm from its leading edge and 28.4 mm from its left edge (8 mm right of the
/// centre line).
fn bare_target() -> Sheet {
    let reference = Placement::default().corner;
    // A Letter sheet's left edge at the reference placement, moved in by half the
    // difference in width: the same centre line.
    let corner = Point::from_xy(reference.x + Millimetres::new((215.9 - 193.2) / 2.0), reference.y);
    let paper = Sheet::new(Millimetres::new(193.2), Millimetres::new(264.6))
        .with_paper(flat(TARGET_PAPER))
        .placed(Placement { corner, rotation: Angle::ZERO });
    printed_target(paper, BARE_LEFT, BARE_TOP)
}

/// The grid's top-left corner of the bare target, mm.
const BARE_LEFT: f64 = 28.4 - 193.2 / 2.0;
const BARE_TOP: f64 = 22.05;

/// The target's grid, labels and title printed on `sheet` with the grid's top-left
/// corner at (`left`, `top`).
fn printed_target(sheet: Sheet, left: f64, top: f64) -> Sheet {
    let right = left + PITCH_X * COLS as f64;
    let bottom = top + PITCH_Y * ROWS as f64;
    let chart = PrintedChart::grid(COLS, ROWS)
        .without_bars()
        .pitch(ChartOffset::new(PITCH_X, PITCH_Y))
        .top_left_at(ChartPoint::new(left, top))
        .patches_from_fn(printed);
    let mut sheet = sheet.with_chart(chart);
    for row in 0..ROWS {
        let centre = top + PITCH_Y * (row as f64 + 0.5);
        sheet = sheet.with_area(area(right + 3.5, centre - 2.0, 3.0, 4.0, INK));
    }
    for col in 0..COLS {
        let centre = left + PITCH_X * (col as f64 + 0.5);
        sheet = sheet.with_area(area(centre - 1.5, bottom + 15.6, 3.0, 2.6, INK));
    }
    let mut y = top + PITCH_Y * 11.0;
    while y < bottom {
        sheet = sheet.with_area(area(left - 13.0, y, 8.0, 1.5, INK));
        y += 3.0;
    }
    sheet
}

/// The grid as a `.ti2`'s `XY_` keywords give it.
fn grid() -> ChartGrid {
    grid_at(LEFT, TOP)
}

/// The grid with its top-left corner at (`left`, `top`).
fn grid_at(left: f64, top: f64) -> ChartGrid {
    ChartGrid {
        passes: COLS,
        steps: ROWS,
        patch_count: COLS * ROWS,
        origin: ChartPoint::new(left + PITCH_X / 2.0, top + PITCH_Y / 2.0),
        pass_increment: ChartOffset::new(PITCH_X, 0.0),
        pass_offset: ChartOffset::new(0.0, 0.0),
        step_increment: ChartOffset::new(0.0, PITCH_Y),
    }
}

/// The layout the caller knows: every cell's level, 25 mm of clear paper left of the
/// first eleven rows and 4.5 mm beside the title.
fn layout() -> PatchLayout {
    let levels = (0..COLS).flat_map(|col| (0..ROWS).map(move |row| Some(level(row, col))));
    let margins = (0..ROWS).map(|row| Millimetres::new(if row < 11 { 25.0 } else { 4.5 }));
    PatchLayout::new(levels.collect(), margins.collect())
}

/// One sheet held, read and released on `sim`.
fn read(sim: &SimulatedInstrument) -> SheetReading {
    read_with(sim, &grid(), &layout())
}

/// One sheet held, read with `grid` and `layout` and released on `sim`.
fn read_with(sim: &SimulatedInstrument, grid: &ChartGrid, layout: &PatchLayout) -> SheetReading {
    let mut dtp70 = start(sim, Options::default());
    let chart = dtp70.check_patch_chart(grid, layout).unwrap();
    assert!(!chart.has_bars());
    let mut operator = NoOperator;
    let mut sheet = dtp70.hold_sheet(&mut operator).unwrap();
    let reading = sheet.read(&chart, &mut operator).unwrap();
    sheet.release().unwrap();
    dtp70.close().unwrap();
    reading
}

/// The largest difference of a band of a patch from what is printed.
fn largest_error(reading: &SheetReading) -> f64 {
    assert_eq!(reading.patches().len(), COLS * ROWS);
    reading
        .patches()
        .flat_map(|patch| {
            let truth = printed(patch.row, patch.col);
            Band::ALL.map(|band| (patch.spectrum[band] - truth[band]).abs())
        })
        .fold(0.0, f64::max)
}

#[test]
fn a_mounted_target_reads_without_bars() {
    let sim = SimulatedInstrument::builder().sheet(mounted_target(Placement::default())).build();
    let before = sent_count(&sim);
    let reading = read(&sim);
    let error = largest_error(&reading);
    assert!(error < PATCH_TOLERANCE, "largest patch error {error}");
    assert_clean(&sim);

    // The alignment scans: two top edges at the first probes, the forward-offset pair,
    // a Y check before each of the 17 later rows and an X check before the eight even
    // ones (the first cell of each is dark, the margin wide enough).
    let commands = sent_since(&sim, before);
    assert_eq!(count(&commands, "AS"), 2 + 2 + 17 + 8, "{commands:#?}");
    let info = reading.info();
    assert_eq!(info.top_edge_scans, [1, 1]);
    let found = info.chart_found.unwrap();
    assert!(found.rotation.degrees().abs() < 0.01, "{found:?}");
    for (row, offsets) in info.row_info.iter().enumerate().skip(1) {
        let y = offsets.offset_y.unwrap();
        assert!(y.get().abs() < 0.3, "row {row}: {offsets:?}");
        assert_eq!(offsets.offset_x.is_some(), row.is_multiple_of(2), "row {row}");
    }
}

#[test]
fn a_target_mounted_askew_and_off_centre_reads() {
    // 3 mm right, 2.5 mm nearer the leading edge, turned 0.5 degrees.
    let corner = Placement::default().corner;
    let placement = Placement {
        corner: Point::from_xy(corner.x + Millimetres::new(3.0), corner.y - Millimetres::new(2.5)),
        rotation: Angle::from_degrees(0.5),
    };
    let sim = SimulatedInstrument::builder().sheet(mounted_target(placement)).build();
    let reading = read(&sim);
    let error = largest_error(&reading);
    assert!(error < PATCH_TOLERANCE, "largest patch error {error}");
    let found = reading.info().chart_found.unwrap();
    assert!((found.rotation.degrees().abs() - 0.5).abs() < 0.02, "{found:?}");
    assert_clean(&sim);
}

#[test]
fn a_slip_is_corrected_on_a_patch_boundary() {
    // The paper slips 1.5 mm after the third row's scan: the Y check before row 3
    // measures it and the rows after it read true.
    let sim = SimulatedInstrument::builder().sheet(mounted_target(Placement::default())).build();
    sim.inject(Trigger::nth(Mnemonic::Ms, 3), Injection::PaperSlip { by: Millimetres::new(1.5) });
    let reading = read(&sim);
    let error = largest_error(&reading);
    assert!(error < PATCH_TOLERANCE, "largest patch error {error}");
    let offset = reading.info().row_info[3].offset_y.unwrap();
    assert!((offset.get() + 1.5).abs() < 0.2, "{offset:?}");
}

#[test]
fn the_bar_layout_finds_no_marks_on_it() {
    // Read as a chart with bars, the mounted target fails its page alignment: the
    // bars' outer edge lies on plain paper.
    let sim = SimulatedInstrument::builder().sheet(mounted_target(Placement::default())).build();
    let mut dtp70 = start(&sim, Options::default());
    let chart = dtp70.check_chart(&grid()).unwrap();
    let mut operator = NoOperator;
    let mut sheet = dtp70.hold_sheet(&mut operator).unwrap();
    assert!(sheet.read(&chart, &mut operator).is_err());
}

#[test]
fn a_layout_without_edges_is_refused_before_anything_is_sent() {
    let sim = SimulatedInstrument::builder().sheet(mounted_target(Placement::default())).build();
    let dtp70 = start(&sim, Options::default());
    let before = sent_count(&sim);
    // Every cell at the same level: no patch of row 0 has a lighter one below it.
    let flat = PatchLayout::new(vec![Some(0.1); COLS * ROWS], vec![Millimetres::new(25.0); ROWS]);
    assert_eq!(
        dtp70.check_patch_chart(&grid(), &flat).unwrap_err(),
        ChartError::NoTopEdgePatch { side: dtp70::ChartSide::Left, max_level: 0.4 }
    );
    assert_eq!(sent_count(&sim), before);
}

#[test]
fn a_bare_target_is_refused_for_its_leader() {
    // The target fed without a carrier: 22.05 mm of paper ahead of the grid, less than
    // the 30.5 mm leader. After GP the head looks no nearer the leading edge than
    // Y 274 ticks, about 29 mm, so its first row's top edge could not be scanned.
    let sim = SimulatedInstrument::builder().sheet(bare_target()).build();
    let dtp70 = start(&sim, Options::default());
    assert!(matches!(
        dtp70.check_patch_chart(&grid_at(BARE_LEFT, BARE_TOP), &layout()),
        Err(ChartError::LeaderTooShort { .. })
    ));
}

#[test]
fn a_top_edge_scan_that_starts_in_the_grid_finds_no_edge() {
    // The bare target read as if its grid were 12 mm further on: the top-edge windows,
    // raised to where GP left the sheet, start inside its first row, and the read stops
    // rather than take an edge between two rows.
    let sim = SimulatedInstrument::builder().sheet(bare_target()).build();
    let mut dtp70 = start(&sim, Options::default());
    let chart = dtp70.check_patch_chart(&grid_at(BARE_LEFT, BARE_TOP + 12.0), &layout()).unwrap();
    let mut operator = NoOperator;
    let mut sheet = dtp70.hold_sheet(&mut operator).unwrap();
    let error = sheet.read(&chart, &mut operator).unwrap_err();
    assert!(matches!(error, dtp70::Error::Alignment(dtp70::AlignmentError::NoEdge)), "{error:?}");
}

#[test]
fn a_probe_over_a_darker_row_is_never_used() {
    // A 4 x 3 chart of 10 mm patches 22 mm from the leading edge of a bare sheet, read as
    // if 12 mm further on: the top-edge windows start inside row 0. Row 0 is 0.3 all
    // across; below it columns 0 and 3 are darker (0.02), columns 1 and 2 lighter (0.8).
    // A probe on column 0 would start on 0.3, fall to 0.02 at the boundary between rows 0
    // and 1, and read the chart a row off; the plan probes columns 1 and 2 only, whose
    // scans find no edge, and the read stops.
    let level = |row: usize, col: usize| match (row, col) {
        (1, 0 | 3) => 0.02,
        (1, _) => 0.8,
        // Rows 0 and 2.
        _ => 0.3,
    };
    let (left, top) = (-20.0, 22.0);
    let chart = PrintedChart::grid(4, 3)
        .without_bars()
        .pitch(ChartOffset::new(10.0, 10.0))
        .top_left_at(ChartPoint::new(left, top))
        .patches_from_fn(|row, col| flat(level(row, col) * TARGET_PAPER));
    let reference = Placement::default().corner;
    let sheet = Sheet::new(Millimetres::new(150.0), Millimetres::new(200.0))
        .with_paper(flat(TARGET_PAPER))
        .with_chart(chart)
        .placed(Placement {
            corner: Point::from_xy(
                reference.x + Millimetres::new((215.9 - 150.0) / 2.0),
                reference.y,
            ),
            rotation: Angle::ZERO,
        });
    let sim = SimulatedInstrument::builder().sheet(sheet).build();
    let mut dtp70 = start(&sim, Options::default());
    let grid = ChartGrid {
        passes: 4,
        steps: 3,
        patch_count: 12,
        origin: ChartPoint::new(left + 5.0, top + 12.0 + 5.0),
        pass_increment: ChartOffset::new(10.0, 0.0),
        pass_offset: ChartOffset::new(0.0, 0.0),
        step_increment: ChartOffset::new(0.0, 10.0),
    };
    let layout = PatchLayout::new(
        (0..4).flat_map(|col| (0..3).map(move |row| Some(level(row, col)))).collect(),
        vec![Millimetres::new(25.0); 3],
    );
    let chart = dtp70.check_patch_chart(&grid, &layout).unwrap();
    let mut operator = NoOperator;
    let mut held = dtp70.hold_sheet(&mut operator).unwrap();
    let error = held.read(&chart, &mut operator).unwrap_err();
    assert!(matches!(error, dtp70::Error::Alignment(dtp70::AlignmentError::NoEdge)), "{error:?}");
    drop(held);
    // It stops in the page alignment, the chart not found: not later, a row off.
    let info = dtp70.last_read_info().unwrap();
    assert_eq!(info.chart_found, None, "{info:?}");
    assert_eq!(info.row_info, []);
    assert_clean(&sim);
}

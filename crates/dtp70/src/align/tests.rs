//! The alignment against the simulated instrument: the command sequence of the Letter
//! page, the fit on a rotated sheet, the failures, and the windows refused with nothing
//! sent. One check of an alignment scan's end runs against a scripted reply instead: the
//! simulated instrument always stops a scan where it was sent.

use super::edge::{EdgeKind, decode_records};
use super::mapping::SubTickPosition;
use super::page::{AlignmentProgress, ChartLocation, ChartSearch, TopEdgeSearch};
use super::row::{RowCheck, correct_row_offset};
use super::scan::{AxisLength, ScanRecords, alignment_scan, records_fit_scan};
use super::window::{
    EdgeScan, EdgeWindow, MIN_SCAN_Y, WindowPlan, WindowScan, plan_window, scan_edge_window,
};
use super::*;
use crate::chart::{Chart, ChartAlignment, ChartGrid, ChartOffset, ChartPoint, PLAQUE_TO_CENTRE};
use crate::error::{AbortSource, AlignmentAxis, AlignmentError, CalibrationError, Error};
use crate::geometry::Point;
use crate::instrument::Instrument;
use crate::mechanism::{Refusal, SheetAtStart};
use crate::operator::{NoOperator, Operator};
use crate::options::Tolerances;
use crate::protocol::command::{
    AlignmentScan, HeadMove, Location, Mnemonic, Position, ScanDirection, TickOffset,
};
use crate::sim::{
    DiagonalMoves, Injection, Matcher, Mechanics, Placement, PrintedChart, Sheet,
    SimulatedInstrument, Trigger,
};
use crate::test_support::{Script, ScriptedOperator, event, frame, letter_grid, unit_scale};
use crate::units::{Angle, Millimetres, XSubTicks, XTicks, YSubTicks, YTicks};

type SimInstrument = Instrument<SimulatedInstrument, SimulatedInstrument>;

/// The Letter calibration sheet placed at carriage (`x_mm`, `y_mm`), rotated.
fn letter_sheet(x_mm: f64, y_mm: f64, rotation_deg: f64) -> Sheet {
    Sheet::letter_calibration().placed(Placement {
        corner: Point::new(x_mm, y_mm),
        rotation: Angle::from_degrees(rotation_deg),
    })
}

/// A page as the read prepares it: the sheet gripped, the scale and the chart's Y
/// ceiling set, reverse moves allowed.
fn page(sim: &SimulatedInstrument, grid: &ChartGrid) -> (SimInstrument, Chart) {
    let chart = Chart::check_for_instrument(
        grid,
        &ChartAlignment::Bars,
        &Tolerances::default(),
        &unit_scale(),
    )
    .unwrap();
    let mut instrument = sim.instrument(SheetAtStart::NotGripped);
    instrument.set_scale_factors(unit_scale());
    instrument.grip_sheet().unwrap();
    assert!(instrument.set_y_ceiling(chart.y_ceiling(&unit_scale())));
    instrument.mechanism_mut_for_tests().set_reverse_moves_allowed(true);
    (instrument, chart)
}

/// The nominal origin, `AF`, and the page alignment.
fn locate(
    instrument: &mut SimInstrument,
    chart: &Chart,
    operator: &mut impl Operator,
) -> Result<ChartLocation, Error> {
    search(instrument, chart, operator).location
}

/// [`locate`], with what the alignment recorded.
fn search(
    instrument: &mut SimInstrument,
    chart: &Chart,
    operator: &mut impl Operator,
) -> ChartSearch {
    let nominal = nominal_mapping(instrument, unit_scale()).unwrap();
    let divisor = read_alignment_divisor(instrument).unwrap();
    locate_chart(instrument, operator, chart, nominal, divisor, &Tolerances::default())
}

/// The commands the sim received, as the reference sequence writes them.
fn sent(sim: &SimulatedInstrument) -> Vec<String> {
    sim.recording().command_texts()
}

/// The alignment scans the sim received.
fn scans(sim: &SimulatedInstrument) -> Vec<String> {
    sent(sim).into_iter().filter(|command| command.starts_with("AS")).collect()
}

/// Lines `from` to `to` of `letter-sequence.txt`, as sent.
fn letter_sequence(from: usize, to: usize) -> Vec<String> {
    let text = include_str!("../../tests/fixtures/letter-sequence.txt");
    text.lines()
        .filter_map(|line| {
            let (number, command) = line.trim_start().split_once("  ")?;
            let number: usize = number.parse().ok()?;
            (from..=to).contains(&number).then(|| command.to_owned())
        })
        .collect()
}

fn divisor() -> AlignmentDivisor {
    AlignmentDivisor::new(8).unwrap()
}

/// Moves the head by `dx` ticks across: where a row scan would have left it.
fn move_head_to_x(instrument: &mut SimInstrument, x: i32) {
    let here = instrument.head_position().unwrap();
    let head_move =
        HeadMove::new(TickOffset::new(XTicks::new(x - here.x.get()), YTicks::ZERO)).unwrap();
    instrument.move_head_by(head_move).unwrap();
}

/// The true mapping offset of a placed sheet: the chart point at instrument (0, 0), x
/// from the sheet's centre line, for a sheet rotated about the grid's centre.
fn true_offset(placement: Placement, sheet_width_mm: f64, chart_left_mm: f64) -> (f64, f64) {
    let (sin, cos) = placement.rotation.radians().sin_cos();
    // The rotation's centre: the grid's centre, mm from the sheet's left and top edges.
    let centre_x = sheet_width_mm / 2.0 + chart_left_mm + 14.0 * 10.0 / 2.0;
    let centre_y = 160.0 + 6.0 * 10.0 / 2.0;
    let (ox, oy) = (placement.corner.x.get() + centre_x, placement.corner.y.get() + centre_y);
    (centre_x - (cos * ox - sin * oy) - sheet_width_mm / 2.0, centre_y - (sin * ox + cos * oy))
}

#[test]
fn the_letter_page_sends_the_letter_sequence() {
    // letter-sequence.txt, lines 67-84: the grip, the nominal origin, AF and the page
    // alignment of the calibration sheet at carriage X offset 21.2 mm, Y 1.4 mm.
    let sim = SimulatedInstrument::new();
    let (mut instrument, chart) = page(&sim, &letter_grid());
    let search = search(&mut instrument, &chart, &mut NoOperator);
    let location = search.location.unwrap();
    assert_eq!(sent(&sim), letter_sequence(67, 84));

    // With the sheet at carriage X 21.2 mm, Y 1.4 mm the true dX is -(21.2 + 215.9 / 2),
    // dY -1.4.
    let mapping = location.mapping;
    assert!((mapping.offset().x.get() + 21.2 + 215.9 / 2.0).abs() < 0.3, "{mapping:?}");
    assert!((mapping.offset().y.get() + 1.4).abs() < 0.2, "{mapping:?}");
    assert!(mapping.rotation().degrees().abs() < 0.05);
    assert!(location.forward_offset.get().abs() < 0.3);
    assert_eq!(search.progress.top_edge_scans, [1, 1]);
    assert_eq!(search.progress.forward_offset_runout, Some(RUNUP));

    // The alignment before row 1 (lines 117-121) from where row 0 ended (MS 721 0 from
    // X 154), and the move to row 1's start (122-123).
    move_head_to_x(&mut instrument, 875);
    let mut mapping = location.mapping;
    let before = sent(&sim).len();
    let alignment = align_before_row(
        &mut instrument,
        &mut mapping,
        divisor(),
        &chart,
        1,
        ChartPoint::new(75.0, 165.0),
        Millimetres::new(170.0),
    );
    alignment.result.unwrap();
    let offsets = alignment.offsets;
    assert_eq!(offsets.x, None);
    assert!(offsets.y.unwrap().get().abs() < 0.5);
    move_to_chart_point(&mut instrument, &mapping, ChartPoint::new(75.0, 175.0)).unwrap();
    assert_eq!(sent(&sim)[before..], letter_sequence(117, 123));

    // Row 1 runs right to left (MS -599 0), then the mid-page update leaves the head at
    // the plaque (ML 01): the alignment before row 2, with the X check (lines 139-146).
    instrument.move_to_location(Location::Plaque).unwrap();
    let before = sent(&sim).len();
    let alignment = align_before_row(
        &mut instrument,
        &mut mapping,
        divisor(),
        &chart,
        2,
        ChartPoint::new(-75.0, 175.0),
        Millimetres::new(180.0),
    );
    alignment.result.unwrap();
    let offsets = alignment.offsets;
    assert!(offsets.y.is_some());
    assert!(offsets.x.is_some_and(|x| x.get().abs() < 0.5));
    assert_eq!(sent(&sim)[before..], letter_sequence(139, 146));
    assert!(sim.violations().is_empty() && sim.breaches_of_guards().is_empty());
}

#[test]
fn a_rotated_sheet() {
    // 0.5 degrees, X +1.5 mm, Y +0.7 mm; also with a diagonal MH that ends one X tick
    // short.
    for diagonal_moves in [DiagonalMoves::Exact, DiagonalMoves::XOneShort] {
        let placement = Placement {
            corner: Point::new(21.2 + 1.5, 1.4 + 0.7),
            rotation: Angle::from_degrees(0.5),
        };
        let sim = SimulatedInstrument::builder()
            .sheet(Sheet::letter_calibration().placed(placement))
            .mechanics(Mechanics { diagonal_moves, ..Mechanics::default() })
            .build();
        let (mut instrument, chart) = page(&sim, &letter_grid());
        let location = locate(&mut instrument, &chart, &mut NoOperator).unwrap();
        let (true_x, true_y) = true_offset(placement, 215.9, -70.0);
        let mapping = location.mapping;
        assert!((mapping.rotation().degrees() - 0.5).abs() < 0.03, "{mapping:?}");
        assert!((mapping.offset().x.get() - true_x).abs() < 0.3, "{mapping:?} {true_x}");
        assert!((mapping.offset().y.get() - true_y).abs() < 0.2, "{mapping:?} {true_y}");
        // A row toward +X then needs a feed back: dy = -dx sin(dA).
        let row = mapping.chart_offset_to_instrument(ChartOffset::new(150.0, 0.0)).unwrap();
        assert!(row.x.get() > 0 && row.y.get() < 0 && row.y.get() >= -20);
    }
}

#[test]
fn a_sheet_rotated_beyond_the_limit_is_refused() {
    // 1.5 degrees: found, fitted, and refused before the outer edge is scanned.
    let sim = SimulatedInstrument::builder().sheet(letter_sheet(21.2, 1.4, 1.5)).build();
    let (mut instrument, chart) = page(&sim, &letter_grid());
    let error = locate(&mut instrument, &chart, &mut NoOperator).unwrap_err();
    let Error::Alignment(AlignmentError::SkewTooLarge { rotation, limit }) = error else {
        panic!("{error:?}");
    };
    assert!((rotation.degrees() - 1.5).abs() < 0.05);
    assert_eq!(limit.degrees(), 1.0);
    assert!(error.is_retryable_by_reinserting());
    assert_eq!(scans(&sim).len(), 2);
    assert!(error.to_string().starts_with("Alignment failed: the sheet is rotated 1.5"));
}

#[test]
fn the_search_tries_further_probes() {
    // No top edge at the first 3 positions of the left mark: 4 + 1 scans, at chart x -75,
    // -70, -80, -65 mm from y 150 mm.
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::every(Matcher::AlignmentAlongFeed).times(3),
        Injection::FlatAlignmentScan(9000),
    );
    let (mut instrument, chart) = page(&sim, &letter_grid());
    let search = search(&mut instrument, &chart, &mut NoOperator);
    assert!(search.location.is_ok());
    assert_eq!(search.progress.top_edge_scans, [4, 1]);
    let nominal = ChartMapping::nominal(XTicks::new(32), unit_scale());
    let starts: Vec<(i32, i32)> = sim
        .recording()
        .commands()
        .filter(|command| command.is(Mnemonic::As))
        .map(|command| (command.x.get(), command.y.get()))
        .collect();
    for (start, x) in starts.iter().zip([-75.0, -70.0, -80.0, -65.0]) {
        let expected = nominal.to_instrument(ChartPoint::new(x, 150.0)).unwrap();
        assert_eq!(*start, (expected.x.get(), expected.y.get()), "{x}");
    }
}

#[test]
fn no_top_edge_anywhere() {
    // 8 + 8 scans, the second 8 with a 40 mm window (reverse feeds split into 20 mm
    // moves), then "no edge".
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::every(Matcher::AlignmentAlongFeed), Injection::FlatAlignmentScan(9000));
    let (mut instrument, chart) = page(&sim, &letter_grid());
    let search = search(&mut instrument, &chart, &mut NoOperator);
    assert_eq!(search.location.unwrap_err(), Error::Alignment(AlignmentError::NoEdge));
    // After "no edge" the progress counts the 16 scans of the left mark.
    assert_eq!(
        search.progress,
        AlignmentProgress { top_edge_scans: [16, 0], ..Default::default() }
    );
    let scans = scans(&sim);
    assert_eq!(scans.iter().filter(|command| *command == "AS 540 189 2 0 *").count(), 8);
    assert_eq!(scans.iter().filter(|command| *command == "AS 540 378 2 0 *").count(), 8);
    assert_eq!(scans.len(), 16);
    assert!(sim.extremes().longest_reverse_feed.is_some_and(|feed| feed.get() <= 189));
    assert_eq!(sim.breaches_of_guards(), Vec::<String>::new());
}

#[test]
fn an_abort_is_noticed_between_probes() {
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::every(Matcher::AlignmentAlongFeed), Injection::FlatAlignmentScan(9000));
    let (mut instrument, chart) = page(&sim, &letter_grid());
    let error = locate(&mut instrument, &chart, &mut ScriptedOperator::aborting_at(1)).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::Operator));
    assert_eq!(scans(&sim).len(), 1);
}

#[test]
fn an_implausible_forward_offset_fails() {
    // The left to right scan sees the chart 3 mm to the right.
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::every(Matcher::Alignment(ScanDirection::Right)),
        Injection::ShiftAlignmentScan(XTicks::new(12)),
    );
    let (mut instrument, chart) = page(&sim, &letter_grid());
    let error = locate(&mut instrument, &chart, &mut NoOperator).unwrap_err();
    assert!(
        matches!(
            error,
            Error::Alignment(AlignmentError::ForwardOffsetImplausible { offset })
                if offset.get() > 2.0
        ),
        "{error:?}"
    );
}

#[test]
fn no_outer_edge_is_a_mark_not_found() {
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::every(Matcher::Alignment(ScanDirection::Left)),
        Injection::FlatAlignmentScan(9000),
    );
    let (mut instrument, chart) = page(&sim, &letter_grid());
    let error = locate(&mut instrument, &chart, &mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Alignment(AlignmentError::MarkNotFound));
    // The right to left scan of the pair found nothing; the left to right one is not
    // sent.
    let sent = sent(&sim);
    assert_eq!(sent[sent.len() - 2..], ["AS 540 201 1 0 *", "XY"]);
}

#[test]
fn the_run_out_is_shortened_at_the_x_limit() {
    // On a 225 mm sheet, the left bar's edge 110 mm left of the centre line, the sheet
    // 8 mm left of nominal.
    let placement = Placement { corner: Point::new(8.65, 1.4), rotation: Angle::ZERO };
    let sheet = Sheet::new(Millimetres::new(225.0), Millimetres::new(279.4))
        .with_chart(PrintedChart::letter_calibration().top_left_at(ChartPoint::new(-100.0, 160.0)))
        .placed(placement);
    let sim = SimulatedInstrument::builder().sheet(sheet).build();
    let mut grid = letter_grid();
    grid.origin.x = Millimetres::new(12.5 - 112.5 + 5.0);
    let (mut instrument, chart) = page(&sim, &grid);
    let search = search(&mut instrument, &chart, &mut NoOperator);
    let location = search.location.unwrap();
    let runout = search.progress.forward_offset_runout.unwrap();
    assert!(runout < RUNUP, "{runout:?}");
    assert!(location.forward_offset.get().abs() < 1.0);
    assert!(sim.extremes().min_x.is_some_and(|x| x.get() >= -10));
    let (true_x, _) = true_offset(placement, 225.0, -100.0);
    assert!((location.mapping.offset().x.get() - true_x).abs() < 0.3);
}

#[test]
fn the_alignment_divisor_and_the_scan_checks() {
    // AF 0 fails the read, and the error is not one a re-insert fixes.
    let sim = SimulatedInstrument::new();
    sim.update_constants(|constants| constants.alignment_divisor = 0);
    let (mut instrument, _) = page(&sim, &letter_grid());
    let error = read_alignment_divisor(&mut instrument).unwrap_err();
    assert_eq!(error, Error::Alignment(AlignmentError::NoAlignmentDivisor));
    assert!(!error.is_retryable_by_reinserting());

    // Every count dark: the lamp did not light.
    let sim = SimulatedInstrument::new();
    sim.inject(Trigger::every(Mnemonic::As), Injection::FlatAlignmentScan(100));
    let (mut instrument, chart) = page(&sim, &letter_grid());
    let error = locate(&mut instrument, &chart, &mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::LampReset));
}

/// An alignment scan of 10 steps right from X 100, Y 500, after which `XY` answers X
/// `stop`: scripted, as the simulated instrument always stops where it was sent.
fn scan_stopping_at(stop: i16) -> Result<ScanRecords, Error> {
    let script = Script::new();
    let mut instrument = script.instrument(SheetAtStart::NotGripped);
    let position = |x: i16, y: i16| [x.to_be_bytes(), y.to_be_bytes()].concat();
    script.ok(&position(100, 500));
    instrument.head_position().unwrap();
    let mut stream = event(0x06, 1);
    for step in 0..10_i16 {
        let record = [1000_i16.to_be_bytes(), (step * 8).to_be_bytes(), 0_i16.to_be_bytes()];
        stream.extend(frame(0x06, 0, &record.concat()));
    }
    stream.extend(event(0x06, 2));
    stream.extend(event(0xFF, 6));
    script.bytes(&stream);
    script.ok(&position(stop, 500));
    alignment_scan(&mut instrument, divisor(), AlignmentScan::new(ScanDirection::Right, 10)?)
}

#[test]
fn the_head_must_stop_where_the_scan_ends() {
    // 3 ticks beyond the scan's end: the AS semantics assumed are wrong.
    assert_eq!(
        scan_stopping_at(113).unwrap_err(),
        Error::Alignment(AlignmentError::PositionMismatch)
    );
    // 2 ticks are tolerated.
    assert!(scan_stopping_at(112).is_ok());
    assert!(scan_stopping_at(110).is_ok());
}

#[test]
fn records_must_fit_the_scan() {
    // Records sent with positions in 1/AF tick, AF 8.
    let records = |positions: [(i16, i16); 2]| {
        let records = positions.map(|(x, y)| {
            let ([x0, x1], [y0, y1]) = (x.to_be_bytes(), y.to_be_bytes());
            [0x03, 0xE8, x0, x1, y0, y1]
        });
        decode_records(&records, divisor())
    };
    let at = |x: i32, y: i32| Position { x: XTicks::new(x), y: YTicks::new(y) };
    let (start, stop) = (at(600, 360), at(600, 549));
    // First at the start, last at the stop (record 188 of 189 steps of 8).
    assert!(records_fit_scan(&records([(0, 8), (0, 1512)]), start, stop));
    // Record units of whole ticks would put the last record far beyond the stop.
    assert!(!records_fit_scan(&records([(0, 1), (0, 189)]), start, stop));
    assert!(records_fit_scan(&[], at(0, 0), at(0, 0)));
}

#[test]
fn a_slipped_sheet_exceeds_the_row_offset() {
    // The paper slips 4 mm after row 0 (limit 3.3 mm).
    let sim = SimulatedInstrument::new();
    let (mut instrument, chart) = page(&sim, &letter_grid());
    let location = locate(&mut instrument, &chart, &mut NoOperator).unwrap();
    move_head_to_x(&mut instrument, 875);
    assert!(sim.update_gripped_sheet(|sheet| sheet.slip(Millimetres::new(4.0))));
    let mut mapping = location.mapping;
    let alignment = align_before_row(
        &mut instrument,
        &mut mapping,
        divisor(),
        &chart,
        1,
        ChartPoint::new(75.0, 165.0),
        Millimetres::new(170.0),
    );
    // The offset beyond the limit is kept for the read's diagnostics.
    let measured = alignment.offsets.y.unwrap();
    assert_eq!(alignment.offsets.x, None);
    let error = alignment.result.unwrap_err();
    let Error::Alignment(AlignmentError::RowOffsetExceeded { axis, offset, limit }) = error else {
        panic!("{error:?}");
    };
    assert_eq!(axis, AlignmentAxis::Y);
    assert!(offset.get() < -3.3 && (limit.get() - 3.3).abs() < 1e-12);
    assert_eq!(measured, offset);
    assert_eq!(mapping, location.mapping);
    assert!(error.to_string().starts_with("Maximum offset exceeded"));
}

#[test]
fn a_zero_length_check_is_refused_by_the_allow_list() {
    let sim = SimulatedInstrument::new();
    let (mut instrument, _) = page(&sim, &letter_grid());
    let mut mapping = nominal_mapping(&mut instrument, unit_scale()).unwrap();
    let before = sent(&sim).len();
    let error = correct_row_offset(
        &mut instrument,
        &mut mapping,
        divisor(),
        RowCheck::Y { length: Millimetres::new(0.05), expected_y: Millimetres::new(170.0) },
    )
    .unwrap_err();
    assert!(matches!(error, Error::Refused(Refusal::Form(_))), "{error:?}");
    assert_eq!(sent(&sim)[before..], ["XY"]);
}

/// A sheet gripped and the head at (x, y): the guards' floor where `GP` leaves the
/// sheet, 274 unless `floor`.
fn held_at(x: i32, y: i32, floor: Option<i32>) -> (SimulatedInstrument, SimInstrument) {
    let grip_y = floor.map_or(Mechanics::default().grip_y, YTicks::new);
    let sim = SimulatedInstrument::builder()
        .mechanics(Mechanics { grip_y, ..Mechanics::default() })
        .build();
    let mut instrument = sim.instrument(SheetAtStart::NotGripped);
    instrument.set_scale_factors(unit_scale());
    instrument.grip_sheet().unwrap();
    instrument.head_position().unwrap();
    assert!(instrument.set_y_ceiling(YTicks::new(2000)));
    instrument.mechanism_mut_for_tests().set_reverse_moves_allowed(true);
    let head_move = HeadMove::new(TickOffset::new(XTicks::new(x), YTicks::new(y - grip_y.get())));
    if let Ok(head_move) = head_move {
        instrument.move_head_by(head_move).unwrap();
    }
    assert_eq!(
        instrument.head_position().unwrap(),
        Position { x: XTicks::new(x), y: YTicks::new(y) }
    );
    (sim, instrument)
}

#[test]
fn windows_outside_the_limits_send_nothing() {
    // An edge window beyond the limits is refused before anything is sent, and a search
    // of only such windows fails with the refusal.
    let (sim, mut instrument) = held_at(100, 500, None);
    let mapping = ChartMapping::new(ChartPoint::new(-130.0, 0.0), Angle::ZERO, unit_scale());
    let before = sent(&sim).len();
    let vertical = |x: f64, y: f64| EdgeWindow {
        centre: ChartPoint::new(x, y),
        length: AxisLength::Y(Millimetres::new(20.0)),
        scan: EdgeScan::Single(EdgeKind::Any),
    };
    // X 944 ticks.
    let outcome = scan_edge_window(&mut instrument, divisor(), &mapping, vertical(106.0, 100.0));
    let Ok(WindowScan::OutsideLimits(AlignmentError::EdgeWindowOutsideLimits { high_x, .. })) =
        outcome
    else {
        panic!("{outcome:?}");
    };
    assert_eq!(high_x, XTicks::new(943));
    // Past the Y ceiling.
    let outcome = scan_edge_window(&mut instrument, divisor(), &mapping, vertical(0.0, 280.0));
    assert!(matches!(outcome, Ok(WindowScan::OutsideLimits(_))), "{outcome:?}");
    // A search whose every probe lies past X 939.
    let mut search = TopEdgeSearch {
        divisor: divisor(),
        mapping: &mapping,
        top_y: Millimetres::new(100.0),
        window: Millimetres::new(20.0),
        kind: EdgeKind::Any,
    };
    let probes = crate::chart::marks::bar_probes(Millimetres::new(140.0), Millimetres::new(5.0));
    let (result, scans) = search.search(&mut instrument, &mut NoOperator, &probes);
    let error = result.unwrap_err();
    assert!(matches!(error, Error::Alignment(AlignmentError::EdgeWindowOutsideLimits { .. })));
    assert!(error.to_string().starts_with(
        "A DTP70 move outside the safe range was refused (nothing sent): an edge scan over X"
    ));
    assert!(error.is_retryable_by_reinserting());
    assert_eq!(scans, 0);
    assert_eq!(search.window, Millimetres::new(80.0));
    assert_eq!(sent(&sim).len(), before);
}

#[test]
fn a_window_raised_past_its_end_sends_nothing() {
    // A top to bottom window 38..42 mm under a floor at about 77 mm.
    let (sim, mut instrument) = held_at(400, 1000, Some(1000));
    assert_eq!(instrument.mechanism().y_floor(), Some(YTicks::new(1000)));
    let mapping =
        ChartMapping::new(ChartPoint::new(-100.0, -28.0), Angle::from_degrees(0.5), unit_scale());
    let before = sent(&sim).len();
    let window = EdgeWindow {
        centre: ChartPoint::new(0.0, 40.0),
        length: AxisLength::Y(Millimetres::new(4.0)),
        scan: EdgeScan::Single(EdgeKind::Any),
    };
    assert_eq!(plan_window(&mapping, instrument.mechanism(), window), WindowPlan::NoEdge);
    let outcome = scan_edge_window(&mut instrument, divisor(), &mapping, window).unwrap();
    assert_eq!(outcome, WindowScan::NoEdge);
    assert_eq!(sent(&sim).len(), before);
}

#[test]
fn window_plans() {
    let (_, instrument) = held_at(100, 400, None);
    let mechanism = instrument.mechanism();
    let nominal = ChartMapping::nominal(XTicks::new(32), unit_scale());
    // The Letter top-edge window of the left mark: 189 steps forward from (-75, 150).
    let top = EdgeWindow {
        centre: ChartPoint::new(-75.0, 160.0),
        length: AxisLength::Y(Millimetres::new(20.0)),
        scan: EdgeScan::Single(EdgeKind::Any),
    };
    assert_eq!(
        plan_window(&nominal, mechanism, top),
        WindowPlan::Scan {
            start: ChartPoint::new(-75.0, 150.0),
            direction: ScanDirection::Forward,
            steps: 189,
            forward_offset_pair: false,
        }
    );
    // A window starting above 25.4 mm is raised to it; above the grip, to the grip.
    let high = EdgeWindow { centre: ChartPoint::new(0.0, 20.0), ..top };
    let WindowPlan::Scan { start, steps, .. } = plan_window(&nominal, mechanism, high) else {
        panic!();
    };
    let floor_y = nominal.chart_y_at_instrument_y(Millimetres::new(0.0), YSubTicks::new(275.0));
    assert!((start.y - floor_y).abs().get() < 1e-12 && floor_y > MIN_SCAN_Y);
    let floor_y = floor_y.get();
    assert_eq!(
        steps,
        u16::try_from(((30.0 - floor_y) / unit_scale().y_mm_per_tick()) as i32).unwrap()
    );
    // The outer edge of the left mark: the pair, 79 ticks right to left from -70 mm.
    let outer = EdgeWindow {
        centre: ChartPoint::new(-80.0, 165.0),
        length: AxisLength::X(Millimetres::new(-20.0)),
        scan: EdgeScan::ForwardOffsetPair,
    };
    assert_eq!(
        plan_window(&nominal, mechanism, outer),
        WindowPlan::Scan {
            start: ChartPoint::new(-70.0, 165.0),
            direction: ScanDirection::Left,
            steps: 79,
            forward_offset_pair: true,
        }
    );
    // The pair's limit counts its run-ups: 118 steps + 122 fit 240, 119 do not.
    let wide = |dx_mm: f64| EdgeWindow { length: AxisLength::X(Millimetres::new(dx_mm)), ..outer };
    assert!(matches!(plan_window(&nominal, mechanism, wide(-29.6)), WindowPlan::Scan { .. }));
    assert_eq!(plan_window(&nominal, mechanism, wide(-29.8)), WindowPlan::NoEdge);
    // As one scan the same window fits.
    let single = EdgeWindow { scan: EdgeScan::Single(EdgeKind::Any), ..wide(-29.8) };
    assert!(matches!(plan_window(&nominal, mechanism, single), WindowPlan::Scan { .. }));
    // An empty window.
    let empty = EdgeWindow { length: AxisLength::X(Millimetres::new(0.1)), ..single };
    assert_eq!(plan_window(&nominal, mechanism, empty), WindowPlan::NoEdge);
    // The pair's run-up on the right counts: a window starting at 939 - 61 ticks fits,
    // one tick further right does not.
    let right_of = |x_ticks: f64| {
        let x_mm = x_ticks * unit_scale().x_mm_per_tick() - nominal_offset();
        EdgeWindow { centre: ChartPoint::new(x_mm - 10.0 + 0.001, 165.0), ..outer }
    };
    assert!(matches!(plan_window(&nominal, mechanism, right_of(878.0)), WindowPlan::Scan { .. }));
    assert!(matches!(
        plan_window(&nominal, mechanism, right_of(879.0)),
        WindowPlan::OutsideLimits(_)
    ));
}

/// The nominal centre line, instrument mm.
fn nominal_offset() -> f64 {
    32.0 * unit_scale().x_mm_per_tick() + PLAQUE_TO_CENTRE.get()
}

#[test]
fn long_reverse_feeds_are_split() {
    let (sim, mut instrument) = held_at(100, 1500, None);
    let nominal = ChartMapping::nominal(XTicks::new(32), unit_scale());
    let target = ChartPoint::new(0.0, 100.0);
    let ticks = nominal.to_instrument(target).unwrap();
    let before = sent(&sim).len();
    move_to_chart_point(&mut instrument, &nominal, target).unwrap();
    let dx = ticks.x.get() - 100;
    let rest = ticks.y.get() - 1500 + 2 * 189;
    assert_eq!(
        sent(&sim)[before..],
        ["XY".to_owned(), format!("MH {dx} -189"), "MH 0 -189".to_owned(), format!("MH 0 {rest}")]
    );
    assert_eq!(sim.breaches_of_guards(), Vec::<String>::new());
    // No move is sent when none is needed.
    let before = sent(&sim).len();
    let here = nominal.to_chart(SubTickPosition {
        x: XSubTicks::new(f64::from(ticks.x.get()) + 0.5),
        y: YSubTicks::new(f64::from(ticks.y.get()) + 0.5),
    });
    move_to_chart_point(&mut instrument, &nominal, here).unwrap();
    assert_eq!(sent(&sim)[before..], ["XY"]);
}

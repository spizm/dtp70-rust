//! The alignment against the mock sheet: the command sequence of the Letter page, the
//! fit on a rotated sheet, the failures, and the windows refused with nothing sent.

use super::mock::{Mock, MockClock, MockTransport, SF_RAW};
use super::*;
use crate::chart::{ChartGrid, PLAQUE_TO_CENTRE_MM};
use crate::error::AbortSource;
use crate::operator::{Measuring, NoOperator};
use crate::units::ScaleFactors;

type MockInstrument = Instrument<MockTransport, MockClock>;

fn scale() -> ScaleFactors {
    ScaleFactors::from_raw(SF_RAW.0, SF_RAW.1).unwrap()
}

/// The Letter calibration sheet's grid, `XY_ORIGIN "-65 165"`, as chartread passes it.
fn letter_grid() -> ChartGrid {
    ChartGrid {
        passes: 14,
        steps: 6,
        patch_count: 84,
        origin: ChartPoint::new(-65.0, 165.0),
        pass_increment: ChartPoint::new(10.0, 0.0),
        pass_offset: ChartPoint::new(0.0, 0.0),
        step_increment: ChartPoint::new(0.0, 10.0),
    }
}

/// A page as the read prepares it: the sheet gripped, the scale and the chart's Y
/// ceiling set, reverse moves allowed.
fn page(mock: &Mock, grid: &ChartGrid) -> (MockInstrument, Chart) {
    let chart = Chart::check_for_instrument(grid, &Tolerances::default(), &scale()).unwrap();
    let mut instrument = mock.instrument();
    instrument.set_scale_factors(scale());
    instrument.grip_sheet().unwrap();
    assert!(instrument.set_y_ceiling(chart.y_ceiling(&scale())));
    instrument.allow_reverse_moves(true);
    (instrument, chart)
}

/// The nominal origin, `AF`, and the page alignment.
fn locate(
    instrument: &mut MockInstrument,
    chart: &Chart,
    operator: &mut impl Operator,
) -> Result<ChartLocation, Error> {
    let nominal = nominal_mapping(instrument, scale())?;
    let divisor = read_alignment_divisor(instrument)?;
    locate_chart(instrument, operator, chart, nominal, divisor, &Tolerances::default())
}

/// Lines `from` to `to` of `letter-sequence.txt`, as sent (the stream mark dropped).
fn letter_sequence(from: usize, to: usize) -> Vec<String> {
    let text = include_str!("../../tests/fixtures/letter-sequence.txt");
    text.lines()
        .filter_map(|line| {
            let (number, command) = line.trim_start().split_once("  ")?;
            let number: usize = number.parse().ok()?;
            (from..=to).contains(&number).then(|| command.trim_end_matches(" *").to_owned())
        })
        .collect()
}

fn divisor() -> AlignmentDivisor {
    AlignmentDivisor::new(8).unwrap()
}

#[test]
fn the_letter_page_sends_the_sequence_of_the_c_driver() {
    // letter-sequence.txt, lines 67-84: the grip, the nominal origin, AF and the page
    // alignment of the calibration sheet at carriage X offset 21.2 mm, Y 1.4 mm.
    let mock = Mock::letter(21.2, 1.4);
    let (mut instrument, chart) = page(&mock, &letter_grid());
    let location = locate(&mut instrument, &chart, &mut NoOperator).unwrap();
    assert_eq!(mock.sent(), letter_sequence(67, 84));

    // test_dtp70.c, the Letter read: the true dX is -(21.2 + 215.9 / 2), dY -1.4.
    let mapping = location.mapping;
    assert!((mapping.offset().x.get() + 21.2 + 215.9 / 2.0).abs() < 0.3, "{mapping:?}");
    assert!((mapping.offset().y.get() + 1.4).abs() < 0.2, "{mapping:?}");
    assert!(mapping.rotation_deg().abs() < 0.05);
    assert!(location.forward_offset.offset.get().abs() < 0.3);
    assert_eq!(location.forward_offset.runout, XTicks::new(RUNUP_TICKS));
    assert_eq!(location.top_edge_scans, [1, 1]);

    // The alignment before row 1 (lines 117-121) from where row 0 ended (MS 721 0 from
    // X 154), and the move to row 1's start (122-123).
    mock.0.borrow_mut().x = 875;
    let mut mapping = location.mapping;
    let sent = mock.sent().len();
    let offsets = align_before_row(
        &mut instrument,
        &mut mapping,
        divisor(),
        &chart,
        1,
        ChartPoint::new(75.0, 165.0),
        Millimetres(170.0),
    )
    .unwrap();
    assert_eq!(offsets.x, None);
    assert!(offsets.y.get().abs() < 0.5);
    move_to_chart_point(&mut instrument, &mapping, ChartPoint::new(75.0, 175.0)).unwrap();
    assert_eq!(mock.sent()[sent..], letter_sequence(117, 123));

    // Row 1 runs right to left (MS -599 0), then the mid-page update leaves the head at
    // the plaque (ML 01): the alignment before row 2, with the X check (lines 139-146).
    mock.0.borrow_mut().x = 32;
    let sent = mock.sent().len();
    let offsets = align_before_row(
        &mut instrument,
        &mut mapping,
        divisor(),
        &chart,
        2,
        ChartPoint::new(-75.0, 175.0),
        Millimetres(180.0),
    )
    .unwrap();
    assert!(offsets.x.is_some_and(|x| x.get().abs() < 0.5));
    assert_eq!(mock.sent()[sent..], letter_sequence(139, 146));
}

#[test]
fn a_rotated_sheet() {
    // test_dtp70.c, test_vendor_skew: 0.5 degrees, X +1.5 mm, Y +0.7 mm.
    for diag_miss_x in [false, true] {
        let mock = Mock::letter(21.2, 1.4);
        mock.0.borrow_mut().place(21.2 + 1.5, 1.4 + 0.7, 0.5);
        // test_dtp70.c, test_diag_miss: a diagonal MH ends one X tick short.
        mock.0.borrow_mut().diag_miss_x = diag_miss_x;
        let (mut instrument, chart) = page(&mock, &letter_grid());
        let location = locate(&mut instrument, &chart, &mut NoOperator).unwrap();
        let (true_x, true_y) = mock.0.borrow().true_offset();
        let mapping = location.mapping;
        assert!((mapping.rotation_deg() - 0.5).abs() < 0.03, "{mapping:?}");
        assert!((mapping.offset().x.get() - true_x).abs() < 0.3, "{mapping:?} {true_x}");
        assert!((mapping.offset().y.get() - true_y).abs() < 0.2, "{mapping:?} {true_y}");
        // A row toward +X then needs a feed back: dy = -dx sin(dA).
        let (dx, dy) = mapping.chart_offset_to_instrument(Millimetres(150.0), Millimetres(0.0));
        assert!(dx.get() > 0 && dy.get() < 0 && dy.get() >= -20);
    }
}

#[test]
fn a_sheet_rotated_beyond_the_limit_is_refused() {
    // 1.5 degrees: found, fitted, and refused before the outer edge is scanned.
    let mock = Mock::letter(21.2, 1.4);
    mock.0.borrow_mut().place(21.2, 1.4, 1.5);
    let (mut instrument, chart) = page(&mock, &letter_grid());
    let error = locate(&mut instrument, &chart, &mut NoOperator).unwrap_err();
    let Error::Alignment(AlignmentError::SkewTooLarge { rotation_deg }) = error else {
        panic!("{error:?}");
    };
    assert!((rotation_deg - 1.5).abs() < 0.05);
    assert!(error.is_retryable_by_reinserting());
    assert_eq!(mock.sent().iter().filter(|command| command.starts_with("AS")).count(), 2);
    assert!(error.to_string().starts_with("Alignment failed: the sheet is rotated 1.5"));
}

#[test]
fn the_search_tries_further_probes() {
    // test_dtp70.c, test_vendor_paths: no top edge at the first 3 positions of the left
    // mark: 4 + 1 scans, at chart x -75, -70, -80, -65 mm from y 150 mm.
    let mock = Mock::letter(21.2, 1.4);
    mock.0.borrow_mut().as_blank = 3;
    let (mut instrument, chart) = page(&mock, &letter_grid());
    let location = locate(&mut instrument, &chart, &mut NoOperator).unwrap();
    assert_eq!(location.top_edge_scans, [4, 1]);
    let nominal = ChartMapping::nominal(XTicks::new(32), scale());
    let starts = mock.0.borrow().as_starts.clone();
    for (start, x) in starts.iter().zip([-75.0, -70.0, -80.0, -65.0]) {
        let expected = nominal.chart_to_instrument(ChartPoint::new(x, 150.0));
        assert_eq!(*start, (expected.x.get(), expected.y.get()), "{x}");
    }
}

#[test]
fn no_top_edge_anywhere() {
    // test_dtp70.c, test_vendor_paths: 8 + 8 scans, the second 8 with a 40 mm window
    // (reverse feeds split into 20 mm moves), then "no edge".
    let mock = Mock::letter(21.2, 1.4);
    mock.0.borrow_mut().as_blank = 1000;
    let (mut instrument, chart) = page(&mock, &letter_grid());
    let error = locate(&mut instrument, &chart, &mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Alignment(AlignmentError::NoEdge));
    let sent = mock.sent();
    assert_eq!(sent.iter().filter(|command| *command == "AS 540 189 2 0").count(), 8);
    assert_eq!(sent.iter().filter(|command| *command == "AS 540 378 2 0").count(), 8);
    assert_eq!(sent.iter().filter(|command| command.starts_with("AS")).count(), 16);
    assert!(mock.0.borrow().max_back <= 189);
}

/// An operator that aborts at the first question.
struct Aborting;

impl Operator for Aborting {
    fn measuring(&mut self) -> Measuring {
        Measuring::Abort
    }
}

#[test]
fn an_abort_is_noticed_between_probes() {
    let mock = Mock::letter(21.2, 1.4);
    mock.0.borrow_mut().as_blank = 1000;
    let (mut instrument, chart) = page(&mock, &letter_grid());
    let error = locate(&mut instrument, &chart, &mut Aborting).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::Operator));
    assert_eq!(mock.sent().iter().filter(|command| command.starts_with("AS")).count(), 1);
}

#[test]
fn an_implausible_forward_offset_fails() {
    // test_dtp70.c, A3-02: the left to right scan sees the chart 3 mm to the right.
    let mock = Mock::letter(21.2, 1.4);
    mock.0.borrow_mut().lr_shift_ticks = 12;
    let (mut instrument, chart) = page(&mock, &letter_grid());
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
    let mock = Mock::letter(21.2, 1.4);
    mock.0.borrow_mut().blank_horizontal = true;
    let (mut instrument, chart) = page(&mock, &letter_grid());
    let error = locate(&mut instrument, &chart, &mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Alignment(AlignmentError::MarkNotFound));
    // The right to left scan of the pair found nothing; the left to right one is not
    // sent.
    assert_eq!(mock.sent().last().map(String::as_str), Some("XY"));
    assert!(mock.sent().iter().rev().nth(1).is_some_and(|command| command == "AS 540 201 1 0"));
}

#[test]
fn the_run_out_is_shortened_at_the_x_limit() {
    // test_dtp70.c, A3-01: on a 225 mm sheet, the left bar's edge 110 mm left of the
    // centre line, the sheet 8 mm left of nominal.
    let mock = Mock::letter(8.65, 1.4);
    {
        let mut state = mock.0.borrow_mut();
        state.sheet_w = 225.0;
        state.chart.left_x = 12.5;
        state.place(8.65, 1.4, 0.0);
    }
    let mut grid = letter_grid();
    grid.origin.x = Millimetres(12.5 - 112.5 + 5.0);
    let (mut instrument, chart) = page(&mock, &grid);
    let location = locate(&mut instrument, &chart, &mut NoOperator).unwrap();
    assert!(location.forward_offset.runout.get() < RUNUP_TICKS, "{location:?}");
    assert!(location.forward_offset.offset.get().abs() < 1.0);
    assert!(mock.0.borrow().min_x >= -10);
    let (true_x, _) = mock.0.borrow().true_offset();
    assert!((location.mapping.offset().x.get() - true_x).abs() < 0.3);
}

#[test]
fn the_alignment_divisor_and_the_scan_checks() {
    // AF 0 fails the read, and the error is not one a re-insert fixes.
    let mock = Mock::letter(21.2, 1.4);
    mock.0.borrow_mut().af = 0;
    let (mut instrument, _) = page(&mock, &letter_grid());
    let error = read_alignment_divisor(&mut instrument).unwrap_err();
    assert_eq!(error, Error::Alignment(AlignmentError::NoAlignmentDivisor));
    assert!(!error.is_retryable_by_reinserting());

    // Every count dark: the lamp did not light.
    let mock = Mock::letter(21.2, 1.4);
    mock.0.borrow_mut().lm = 0;
    let (mut instrument, chart) = page(&mock, &letter_grid());
    let error = locate(&mut instrument, &chart, &mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::LampReset));

    // The head stopped 3 ticks beyond the scan's end.
    let mock = Mock::letter(21.2, 1.4);
    mock.0.borrow_mut().as_overrun = 3;
    let (mut instrument, chart) = page(&mock, &letter_grid());
    let error = locate(&mut instrument, &chart, &mut NoOperator).unwrap_err();
    assert_eq!(error, Error::Alignment(AlignmentError::PositionMismatch));
    // 2 ticks are tolerated.
    let mock = Mock::letter(21.2, 1.4);
    mock.0.borrow_mut().as_overrun = 2;
    let (mut instrument, chart) = page(&mock, &letter_grid());
    assert!(locate(&mut instrument, &chart, &mut NoOperator).is_ok());
}

#[test]
fn records_must_fit_the_scan() {
    let divisor = divisor();
    let sample = |x: i16, y: i16| AlignmentSample { counts: 1000, x, y };
    // First at the start, last at the stop (record 188 of 189 steps of 8).
    assert!(records_fit_scan(&[sample(0, 8), sample(0, 1512)], divisor, (600, 360), (600, 549)));
    // Record units of whole ticks would put the last record far beyond the stop.
    assert!(!records_fit_scan(&[sample(0, 1), sample(0, 189)], divisor, (600, 360), (600, 549)));
    assert!(records_fit_scan(&[], divisor, (0, 0), (0, 0)));
}

#[test]
fn a_slipped_sheet_exceeds_the_row_offset() {
    // test_dtp70.c, test_vendor_paths: the paper slips 4 mm after row 0 (limit 3.3 mm).
    let mock = Mock::letter(21.2, 1.4);
    let (mut instrument, chart) = page(&mock, &letter_grid());
    let location = locate(&mut instrument, &chart, &mut NoOperator).unwrap();
    {
        let mut state = mock.0.borrow_mut();
        state.x = 875;
        state.yo += 4.0;
    }
    let mut mapping = location.mapping;
    let error = align_before_row(
        &mut instrument,
        &mut mapping,
        divisor(),
        &chart,
        1,
        ChartPoint::new(75.0, 165.0),
        Millimetres(170.0),
    )
    .unwrap_err();
    let Error::Alignment(AlignmentError::RowOffsetExceeded { axis, offset, limit }) = error else {
        panic!("{error:?}");
    };
    assert_eq!(axis, AlignmentAxis::Y);
    assert!(offset.get() < -3.3 && (limit.get() - 3.3).abs() < 1e-12);
    assert_eq!(mapping, location.mapping);
    assert!(error.to_string().starts_with("Maximum offset exceeded"));
}

#[test]
fn a_zero_length_check_is_refused_by_the_allow_list() {
    let mock = Mock::letter(21.2, 1.4);
    let (mut instrument, _) = page(&mock, &letter_grid());
    let mut mapping = nominal_mapping(&mut instrument, scale()).unwrap();
    let sent = mock.sent().len();
    let error = correct_row_offset(
        &mut instrument,
        &mut mapping,
        divisor(),
        RowCheck::Y { length: Millimetres(0.05), expected_y: Millimetres(170.0) },
    )
    .unwrap_err();
    assert!(matches!(error, Error::Refused(Refusal::Form(_))), "{error:?}");
    assert_eq!(mock.sent()[sent..], ["XY"]);
}

/// A sheet gripped and the head at (x, y): the guards' floor at 274 unless `floor`.
fn held_at(x: i32, y: i32, floor: Option<i32>) -> (Mock, MockInstrument) {
    let mock = Mock::letter(21.2, 1.4);
    let mut instrument = mock.instrument();
    instrument.set_scale_factors(scale());
    instrument.grip_sheet().unwrap();
    if let Some(floor) = floor {
        mock.0.borrow_mut().y = floor;
    }
    instrument.head_position().unwrap();
    {
        let mut state = mock.0.borrow_mut();
        state.x = x;
        state.y = y;
    }
    instrument.head_position().unwrap();
    assert!(instrument.set_y_ceiling(YTicks::new(2000)));
    instrument.allow_reverse_moves(true);
    (mock, instrument)
}

#[test]
fn windows_outside_the_limits_send_nothing() {
    // test_dtp70.c, A3-05: an edge window beyond the limits is refused before anything is
    // sent, and a search of only such windows fails with the refusal.
    let (mock, mut instrument) = held_at(100, 500, None);
    let mapping = ChartMapping::new(ChartPoint::new(-130.0, 0.0), 0.0, scale());
    let sent = mock.sent().len();
    let vertical = |x: f64, y: f64| EdgeWindow {
        centre: ChartPoint::new(x, y),
        dx_mm: 0.0,
        dy_mm: 20.0,
        forward_offset_pair: false,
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
    let mut window_mm = 20.0;
    let (result, scans) = search_top_edge(
        &mut instrument,
        &mut NoOperator,
        divisor(),
        &mapping,
        Millimetres(140.0),
        Millimetres(100.0),
        Millimetres(5.0),
        &mut window_mm,
    );
    let error = result.unwrap_err();
    assert!(matches!(error, Error::Alignment(AlignmentError::EdgeWindowOutsideLimits { .. })));
    assert!(error.to_string().starts_with(
        "A DTP70 move outside the safe range was refused (nothing sent): an edge scan over X"
    ));
    assert!(error.is_retryable_by_reinserting());
    assert_eq!(scans, 0);
    assert_eq!(window_mm, 80.0);
    assert_eq!(mock.sent().len(), sent);
}

#[test]
fn a_window_raised_past_its_end_sends_nothing() {
    // test_dtp70.c, A3-06: a top to bottom window 38..42 mm under a floor at about 77 mm.
    let (mock, mut instrument) = held_at(400, 1000, Some(1000));
    assert_eq!(instrument.mechanism().y_floor(), Some(YTicks::new(1000)));
    let mapping = ChartMapping::new(ChartPoint::new(-100.0, -28.0), 0.5_f64.to_radians(), scale());
    let sent = mock.sent().len();
    let window = EdgeWindow {
        centre: ChartPoint::new(0.0, 40.0),
        dx_mm: 0.0,
        dy_mm: 4.0,
        forward_offset_pair: false,
    };
    assert_eq!(plan_window(&mapping, instrument.mechanism(), window), WindowPlan::NoEdge);
    let outcome = scan_edge_window(&mut instrument, divisor(), &mapping, window).unwrap();
    assert_eq!(outcome, WindowScan::NoEdge);
    assert_eq!(mock.sent().len(), sent);
}

#[test]
fn window_plans() {
    let (_, instrument) = held_at(100, 400, None);
    let mechanism = instrument.mechanism();
    let nominal = ChartMapping::nominal(XTicks::new(32), scale());
    // The Letter top-edge window of the left mark: 189 steps forward from (-75, 150).
    let top = EdgeWindow {
        centre: ChartPoint::new(-75.0, 160.0),
        dx_mm: 0.0,
        dy_mm: 20.0,
        forward_offset_pair: false,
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
    let floor_y = nominal.chart_y_at_instrument_y(Millimetres(0.0), 275.0).get();
    assert!((start.y.get() - floor_y).abs() < 1e-12 && floor_y > MIN_SCAN_Y_MM);
    assert_eq!(steps, u16::try_from(((30.0 - floor_y) / scale().y_mm_per_tick()) as i32).unwrap());
    // The outer edge of the left mark: the pair, 79 ticks right to left from -70 mm.
    let outer = EdgeWindow {
        centre: ChartPoint::new(-80.0, 165.0),
        dx_mm: -20.0,
        dy_mm: 0.0,
        forward_offset_pair: true,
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
    let wide = |dx_mm: f64| EdgeWindow { dx_mm, ..outer };
    assert!(matches!(plan_window(&nominal, mechanism, wide(-29.6)), WindowPlan::Scan { .. }));
    assert_eq!(plan_window(&nominal, mechanism, wide(-29.8)), WindowPlan::NoEdge);
    // As one scan the same window fits.
    let single = EdgeWindow { forward_offset_pair: false, ..wide(-29.8) };
    assert!(matches!(plan_window(&nominal, mechanism, single), WindowPlan::Scan { .. }));
    // An empty window.
    let empty = EdgeWindow { dx_mm: 0.1, ..single };
    assert_eq!(plan_window(&nominal, mechanism, empty), WindowPlan::NoEdge);
    // The pair's run-up on the right counts: a window starting at 939 - 61 ticks fits,
    // one tick further right does not.
    let right_of = |x_ticks: f64| {
        let x_mm = x_ticks * scale().x_mm_per_tick() - nominal_offset();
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
    32.0 * scale().x_mm_per_tick() + PLAQUE_TO_CENTRE_MM
}

#[test]
fn long_reverse_feeds_are_split() {
    let (mock, mut instrument) = held_at(100, 1500, None);
    let nominal = ChartMapping::nominal(XTicks::new(32), scale());
    let target = ChartPoint::new(0.0, 100.0);
    let ticks = nominal.chart_to_instrument(target);
    let sent = mock.sent().len();
    move_to_chart_point(&mut instrument, &nominal, target).unwrap();
    let dx = ticks.x.get() - 100;
    let rest = ticks.y.get() - 1500 + 2 * 189;
    assert_eq!(
        mock.sent()[sent..],
        ["XY".to_owned(), format!("MH {dx} -189"), "MH 0 -189".to_owned(), format!("MH 0 {rest}")]
    );
    // No move is sent when none is needed.
    let sent = mock.sent().len();
    let here = nominal.instrument_to_chart(InstrumentPoint {
        x_ticks: f64::from(ticks.x.get()) + 0.5,
        y_ticks: f64::from(ticks.y.get()) + 0.5,
    });
    move_to_chart_point(&mut instrument, &nominal, here).unwrap();
    assert_eq!(mock.sent()[sent..], ["XY"]);
}

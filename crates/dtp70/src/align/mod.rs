//! Finding the chart on the sheet: alignment scans, edges, the coordinate mapping.
//!
//! The page read uses this module in this order, once per page:
//!
//! 1. [`nominal_mapping`]: `ML 01` and `XY`; the chart is taken to sit where a centred
//!    sheet puts it.
//! 2. [`read_alignment_divisor`]: `AF`, once per session (the caller keeps the value).
//! 3. [`locate_chart`]: the page alignment. The top edges of the two marks (the first,
//!    black segments of the bars) give the rotation and translation; the left mark's
//!    outer edge, scanned both ways, gives the X origin and the forward offset.
//!
//! and before each row from row 1 on, [`align_before_row`]: the Y offset from a bar
//! segment boundary, and on even rows the X offset from the left bar's outer edge. Rows
//! and patches are placed with the [`ChartMapping`] and [`move_to_chart_point`].
//!
//! Every edge is found with one alignment scan (`AS 540 n dir 0`: one 540 nm reading
//! per tick while the head or the paper moves) and the edge rule of [`find_edge`] on the
//! raw counts, so none of this needs a calibration. Commands sent from here: `XY` (a
//! query), `ML 01` (moves the head), `AF` (a query), and `MH` and `AS`, which move the
//! head and feed the paper both ways; `AS` lights the lamp. Nothing here changes a
//! setting.
//!
//! Before anything is sent for an edge window of the page alignment, its start and end
//! are mapped to ticks, and a window that would take the head outside X -9 to 939 (the
//! travel limits narrowed by the tick the move to its start may leave) or past the Y
//! ceiling is refused with nothing sent. These are the guards' own limits after that
//! move, so a window that passes is not refused by the guards.

mod edge;
mod mapping;
#[cfg(all(test, feature = "sim"))]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::cast_possible_truncation,
    reason = "tests"
)]
mod tests;

pub(crate) use edge::{AlignmentDivisor, AlignmentSample, EdgeKind, decode_records, find_edge};
pub(crate) use mapping::{ChartMapping, InstrumentPoint, NotFiniteTicks};

use log::{debug, info};

use crate::chart::{APERTURE_MM, Chart, ChartPoint};
use crate::error::{AlignmentAxis, AlignmentError, CalibrationError, Error};
use crate::instrument::Instrument;
use crate::mechanism::{
    HeadPosition, MOVE_UNCERTAINTY_TICKS, Mechanism, Refusal, X_MAX, X_MIN,
    x_outside_travel_after_move,
};
use crate::operator::Operator;
use crate::options::Tolerances;
use crate::protocol::command::{AlignmentScan, HeadMove, Location, Mnemonic, ScanDirection};
use crate::session::check_abort;
use crate::transport::{Clock, Transport};
use crate::units::{Millimetres, ScaleFactors, XTicks, YTicks};

/// Ticks of run-up the instrument needs to reach speed: a left to right row starts this
/// far before its first bar centre, and the forward-offset scans drop this many records
/// at each end.
pub(crate) const RUNUP_TICKS: i32 = 61;

/// Largest plausible forward offset, either sign, mm (about 0.8 mm on the unit). More
/// means one of the two scans took another crossing. A driver rule.
pub(crate) const MAX_FORWARD_OFFSET_MM: f64 = 2.0;

/// Lowest chart y an edge scan starts at, mm.
pub(crate) const MIN_SCAN_Y_MM: f64 = 25.4;

/// After an `AS`, the head must have stopped this close to the scan's end, ticks.
pub(crate) const END_TOLERANCE_TICKS: u32 = 2;

/// Some record of an `AS` must reach this, counts; else the lamp is taken to be off.
pub(crate) const DARK_MAX_COUNTS: i32 = 300;

/// The first and last records of an `AS` must lie this close to the scan's start and
/// end, ticks: a check of the record units assumed.
pub(crate) const POSITION_TOLERANCE_TICKS: f64 = 3.0;

/// The X positions the top-edge search tries per pass, in probe steps from the mark's
/// centre.
const TOP_EDGE_PROBE_MULTIPLES: [f64; 8] = [0.0, 1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 4.0];

/// Passes of the top-edge search (the 20 mm window, then 40 mm); the window is doubled
/// after each. On an empty feeder the 16 scans take about 14 s from the grip to the `EP`.
const TOP_EDGE_SEARCH_PASSES: usize = 2;

/// Lowest head X a move to a chart point may aim for: one tick inside the travel.
fn x_min_after_move() -> i32 {
    X_MIN.get() + i32::try_from(MOVE_UNCERTAINTY_TICKS).unwrap_or(0)
}

/// Highest head X a move to a chart point may aim for: one tick inside the travel.
fn x_max_after_move() -> i32 {
    X_MAX.get() - i32::try_from(MOVE_UNCERTAINTY_TICKS).unwrap_or(0)
}

/// Ticks from a wide integer, saturating: a value beyond the `i32` range is refused by
/// the move guards' magnitude limit.
fn saturate(ticks: i64) -> i32 {
    i32::try_from(ticks).unwrap_or(if ticks < 0 { i32::MIN } else { i32::MAX })
}

// ---------------------------------------------------------------------------------------
// Before the alignment

/// The nominal mapping of the page: `ML 01` moves the head to the white plaque, `XY`
/// reads its X, and the chart is taken to sit where a centred sheet puts it (the centre
/// line 122 mm right of the plaque, the leading edge at Y 0, no rotation). **Moves the
/// head** (X only). `scale` is the instrument's `SF`.
///
/// # Errors
///
/// The `ML` or `XY` error.
pub(crate) fn nominal_mapping<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    scale: ScaleFactors,
) -> Result<ChartMapping, Error> {
    instrument.move_to_location(Location::Plaque)?;
    let plaque = instrument.head_position()?;
    let mapping = ChartMapping::nominal(plaque.x, scale);
    debug!("dtp70: plaque X {}, nominal dX {:.3} mm", plaque.x.get(), mapping.offset().x.get());
    Ok(mapping)
}

/// `AF`: the divisor of alignment-scan record positions. A query; read once per session
/// (the caller keeps it).
///
/// # Errors
///
/// [`AlignmentError::NoAlignmentDivisor`] for an `AF` of 0; the query's error.
pub(crate) fn read_alignment_divisor<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<AlignmentDivisor, Error> {
    let divisor = instrument.alignment_divisor()?;
    debug!("dtp70: AF {divisor}");
    AlignmentDivisor::new(divisor).ok_or_else(|| AlignmentError::NoAlignmentDivisor.into())
}

// ---------------------------------------------------------------------------------------
// One alignment scan

/// The records of one alignment scan, and where it started.
#[derive(Debug, Clone, PartialEq)]
struct ScanRecords {
    samples: Vec<crate::align::AlignmentSample>,
    start_x: i32,
    start_y: i32,
}

/// Whether the first record lies near the scan's start and the last near where the
/// head stopped, which confirms the record units assumed: 1/`AF` tick from the start.
fn records_fit_scan(
    samples: &[AlignmentSample],
    divisor: AlignmentDivisor,
    start: (i32, i32),
    stop: (i32, i32),
) -> bool {
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        return true;
    };
    let near = |start_ticks: i32, record: i16, expected: i32| {
        (divisor.to_ticks(start_ticks, f64::from(record)) - f64::from(expected)).abs()
            <= POSITION_TOLERANCE_TICKS
    };
    near(start.0, first.x, start.0)
        && near(start.1, first.y, start.1)
        && near(start.0, last.x, stop.0)
        && near(start.1, last.y, stop.1)
}

/// `AS 540 n dir 0` from the current position, which must be known, then `XY`. **Moves
/// the head** (right, left) **or the paper** (forward, backward) by n ticks and lights
/// the lamp. Checks that the head stopped where the scan should take it, that the lamp
/// was on and that the records fit the scan. The scan start is taken from where the head
/// stopped: after a diagonal `MH` it can be a tick from the position recorded.
fn alignment_scan<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    divisor: AlignmentDivisor,
    scan: AlignmentScan,
) -> Result<ScanRecords, Error> {
    let HeadPosition::Known { x, y, .. } = instrument.mechanism().position() else {
        return Err(Refusal::PositionUnknown { command: Mnemonic::As }.into());
    };
    let records = instrument.scan_alignment(scan)?;
    let samples = decode_records(&records);
    if samples.len() != usize::from(scan.steps()) {
        debug!(
            "dtp70: AS n {} dir {} returned {} records",
            scan.steps(),
            scan.direction().byte(),
            samples.len()
        );
    }
    let max_counts = samples.iter().map(|sample| i32::from(sample.counts)).max();
    debug!(
        "dtp70: AS n {} dir {} from {} {}: {} records, max count {max_counts:?}",
        scan.steps(),
        scan.direction().byte(),
        x.get(),
        y.get(),
        samples.len()
    );

    let (travel_x, travel_y) = (scan.dx().get(), scan.dy().get());
    let expected = (x.get().saturating_add(travel_x), y.get().saturating_add(travel_y));
    let stop = instrument.head_position()?;
    let stop = (stop.x.get(), stop.y.get());
    if stop.0.abs_diff(expected.0) > END_TOLERANCE_TICKS
        || stop.1.abs_diff(expected.1) > END_TOLERANCE_TICKS
    {
        debug!(
            "dtp70: head at {} {} after AS, expected {} {}: the AS semantics assumed are wrong",
            stop.0, stop.1, expected.0, expected.1
        );
        return Err(AlignmentError::PositionMismatch.into());
    }

    let start = (stop.0.saturating_sub(travel_x), stop.1.saturating_sub(travel_y));
    if max_counts.is_some_and(|max| max < DARK_MAX_COUNTS) {
        debug!("dtp70: every AS count below {DARK_MAX_COUNTS}: lamp off during AS?");
        return Err(CalibrationError::LampReset.into());
    }
    if !records_fit_scan(&samples, divisor, start, stop) {
        debug!(
            "dtp70: AS record positions don't fit the scan {} {} .. {} {}: the record units \
             assumed are wrong",
            start.0, start.1, stop.0, stop.1
        );
        return Err(AlignmentError::PositionMismatch.into());
    }
    Ok(ScanRecords { samples, start_x: start.0, start_y: start.1 })
}

/// One alignment scan, then the edge rule on its records with `trim_start` dropped at
/// the start and `trim_end` at the end (a scan of no more records than that has no
/// edge). The edge in ticks, not truncated; `None` if there is none. Moves as
/// [`alignment_scan`].
fn scan_for_edge<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    divisor: AlignmentDivisor,
    scan: AlignmentScan,
    trim_start: usize,
    trim_end: usize,
    kind: EdgeKind,
) -> Result<Option<InstrumentPoint>, Error> {
    let records = alignment_scan(instrument, divisor, scan)?;
    let kept = records.samples.len().checked_sub(trim_start.saturating_add(trim_end));
    let edge = kept
        .filter(|&kept| kept > 0)
        .and_then(|kept| records.samples.get(trim_start..trim_start + kept))
        .and_then(|samples| find_edge(samples, kind));
    Ok(edge.map(|edge| InstrumentPoint {
        x_ticks: divisor.to_ticks(records.start_x, edge.x),
        y_ticks: divisor.to_ticks(records.start_y, edge.y),
    }))
}

/// The direction and step count of a scan over a window with one component zero; X takes
/// precedence. `None` for an empty window.
fn scan_direction(dx: XTicks, dy: YTicks) -> Option<(ScanDirection, u32)> {
    let steps = dx.unsigned_abs().max(dy.unsigned_abs());
    let direction = if dx.is_positive() {
        ScanDirection::Right
    } else if dx.is_negative() {
        ScanDirection::Left
    } else if dy.is_positive() {
        ScanDirection::Forward
    } else if dy.is_negative() {
        ScanDirection::Backward
    } else {
        return None;
    };
    Some((direction, steps))
}

/// The head's travel per step of a scan in `direction`: (X, Y) ticks.
const fn step_of(direction: ScanDirection) -> (i32, i32) {
    match direction {
        ScanDirection::Right => (1, 0),
        ScanDirection::Left => (-1, 0),
        ScanDirection::Forward => (0, 1),
        ScanDirection::Backward => (0, -1),
    }
}

// ---------------------------------------------------------------------------------------
// Moves

/// One `MH` by (dx, dy), saturated to the `i32` range.
fn move_head<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    dx: i64,
    dy: i64,
) -> Result<(), Error> {
    let head_move = HeadMove::new(XTicks::new(saturate(dx)), YTicks::new(saturate(dy)))?;
    instrument.move_head_by(head_move)
}

/// `XY`, then one `MH` by the difference to the chart point (plus `extra_x` ticks),
/// converted with `mapping` and truncated. A reverse feed longer than the guards allow
/// in one move is split, the first move carrying the X part; a move of 0, 0 is not sent.
fn move_to_chart_point_plus_x<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    mapping: &ChartMapping,
    point: ChartPoint,
    extra_x: i32,
) -> Result<(), Error> {
    let max_reverse = i64::from(instrument.mechanism().max_reverse_feed().get());
    let head = instrument.head_position()?;
    let target = mapping.chart_to_instrument(point)?;
    let mut dx = i64::from(target.x.get()) + i64::from(extra_x) - i64::from(head.x.get());
    let mut dy = i64::from(target.y.get()) - i64::from(head.y.get());
    while dy < -max_reverse {
        debug!("dtp70: reverse feed of {} ticks split, moving {max_reverse} first", -dy);
        move_head(instrument, dx, -max_reverse)?;
        dx = 0;
        dy += max_reverse;
    }
    if dx == 0 && dy == 0 {
        return Ok(());
    }
    move_head(instrument, dx, dy)
}

/// Moves the head and the paper to a chart point: `XY`, then one `MH` by the difference,
/// converted with `mapping` and truncated to ticks. **Moves the head and the paper**,
/// forward or back (a reverse feed of more than 20 mm is split into several moves); no
/// move is sent if none is needed. Every move is guarded (X travel, Y floor and
/// ceiling).
///
/// # Errors
///
/// The `XY` or `MH` error, including a guard's [`Error::Refused`] (nothing sent).
pub(crate) fn move_to_chart_point<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    mapping: &ChartMapping,
    point: ChartPoint,
) -> Result<(), Error> {
    move_to_chart_point_plus_x(instrument, mapping, point, 0)
}

// ---------------------------------------------------------------------------------------
// Edge windows of the page alignment

/// The start y of an edge scan: `y - dy/2`, raised to [`MIN_SCAN_Y_MM`] and to the Y
/// floor plus one tick (where `GP` left the sheet), converted to chart y at the scan's
/// start x.
fn edge_scan_start_y(
    mapping: &ChartMapping,
    floor: Option<YTicks>,
    x: Millimetres,
    y_mm: f64,
    dy_mm: f64,
) -> f64 {
    let mut start_y_mm = (y_mm - dy_mm / 2.0).max(MIN_SCAN_Y_MM);
    if let Some(floor) = floor
        && floor.get() >= 0
    {
        let floor_y_mm =
            mapping.chart_y_at_instrument_y(x, f64::from(floor.get().saturating_add(1))).get();
        if start_y_mm < floor_y_mm {
            debug!(
                "dtp70: edge scan start y {start_y_mm:.2} raised to {floor_y_mm:.2} mm (GP position)"
            );
            start_y_mm = floor_y_mm;
        }
    }
    start_y_mm
}

/// An edge window: centred on a chart point, along one axis.
#[derive(Debug, Clone, Copy, PartialEq)]
struct EdgeWindow {
    centre: ChartPoint,
    /// Width, mm; negative: scanned right to left.
    dx_mm: f64,
    /// Height, mm; positive: scanned top to bottom.
    dy_mm: f64,
    /// Whether a right to left window is scanned as the forward-offset pair.
    forward_offset_pair: bool,
}

/// What an edge window comes to before anything is sent.
#[derive(Debug, Clone, PartialEq)]
enum WindowPlan {
    /// Move to `start` (plus the pair's run-up) and scan.
    Scan { start: ChartPoint, direction: ScanDirection, steps: u16, forward_offset_pair: bool },
    /// Not scanned, and counted as no edge: the window is empty, a top to bottom window
    /// raised to or past its end, or longer than an `AS` may be.
    NoEdge,
    /// Not scanned: the head would leave its travel or pass the Y ceiling.
    OutsideLimits(AlignmentError),
}

/// Maps an edge window to the scan that covers it, deciding before anything is sent
/// whether it may be scanned. Pure: from the mapping and the guards' record.
#[expect(clippy::similar_names, reason = "the x and y of one quantity")]
fn plan_window(mapping: &ChartMapping, mechanism: &Mechanism, window: EdgeWindow) -> WindowPlan {
    let EdgeWindow { centre, dx_mm, dy_mm, forward_offset_pair } = window;
    let (x_mm, y_mm) = (centre.x.get(), centre.y.get());
    let start_x_mm = x_mm - dx_mm / 2.0;
    let start_y_mm =
        edge_scan_start_y(mapping, mechanism.y_floor(), Millimetres(start_x_mm), y_mm, dy_mm);
    let end_y_mm = y_mm + dy_mm / 2.0;
    if dy_mm > 0.0 && end_y_mm <= start_y_mm {
        debug!(
            "dtp70: edge window {:.2}..{end_y_mm:.2} mm ends before its raised start \
             {start_y_mm:.2} mm, not scanned",
            y_mm - dy_mm / 2.0
        );
        return WindowPlan::NoEdge;
    }

    let lengths =
        mapping.chart_length_to_ticks(Millimetres(dx_mm), Millimetres(end_y_mm - start_y_mm));
    let Ok((dx, dy)) = lengths else {
        debug!("dtp70: edge window maps to no finite ticks, not scanned");
        return WindowPlan::OutsideLimits(AlignmentError::PositionNotFinite);
    };
    let Some((direction, steps)) = scan_direction(dx, dy) else {
        return WindowPlan::NoEdge;
    };
    let forward_offset_pair = forward_offset_pair && direction == ScanDirection::Left;
    let run_ups = if forward_offset_pair { 2 * RUNUP_TICKS.unsigned_abs() } else { 0 };
    let steps = match u16::try_from(steps) {
        Ok(steps) if u32::from(steps) + run_ups <= u32::from(direction.max_steps()) => steps,
        _ => {
            debug!("dtp70: edge window of {steps} ticks is too large, not scanned");
            return WindowPlan::NoEdge;
        }
    };

    let start = ChartPoint::new(start_x_mm, start_y_mm);
    let Ok(start_ticks) = mapping.chart_to_instrument(start) else {
        debug!("dtp70: edge window start maps to no finite ticks, not scanned");
        return WindowPlan::OutsideLimits(AlignmentError::PositionNotFinite);
    };
    let (start_x, start_y) = (start_ticks.x.get(), start_ticks.y.get());
    let steps_i32 = i32::from(steps);
    let (low_x, high_x, end_y) = if forward_offset_pair {
        (start_x.saturating_sub(steps_i32), start_x.saturating_add(RUNUP_TICKS), start_y)
    } else {
        let (step_x, step_y) = step_of(direction);
        let end_x = start_x.saturating_add(step_x * steps_i32);
        (start_x.min(end_x), start_x.max(end_x), start_y.saturating_add(step_y * steps_i32))
    };
    let (low_x, high_x) = (XTicks::new(low_x), XTicks::new(high_x));
    let (start_y, end_y) = (YTicks::new(start_y), YTicks::new(end_y));
    if x_outside_travel_after_move(low_x)
        || x_outside_travel_after_move(high_x)
        || mechanism.y_beyond_ceiling_after_move(start_y)
        || mechanism.y_beyond_ceiling_after_move(end_y)
    {
        debug!(
            "dtp70: edge window X {}..{}, Y {}..{} ticks leaves the limits, not scanned",
            low_x.get(),
            high_x.get(),
            start_y.get(),
            end_y.get()
        );
        return WindowPlan::OutsideLimits(AlignmentError::EdgeWindowOutsideLimits {
            low_x,
            high_x,
            start_y,
            end_y,
            min_x: XTicks::new(x_min_after_move()),
            max_x: XTicks::new(x_max_after_move()),
            ceiling: mechanism.y_ceiling(),
        });
    }
    WindowPlan::Scan { start, direction, steps, forward_offset_pair }
}

/// The forward offset: how much further right a left to right scan sees an edge than a
/// right to left one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ForwardOffset {
    /// The left to right edge less the right to left edge (about 0.8 mm on the unit).
    pub offset: Millimetres,
    /// The run-out the scans used beyond the window on the left: [`RUNUP_TICKS`], or
    /// less where the X travel ends.
    pub runout: XTicks,
}

/// An edge window's outcome, once planned and, if allowed, scanned.
#[derive(Debug, Clone, PartialEq)]
enum WindowScan {
    /// Scanned (the move and scan were sent): the edge, and for the forward-offset pair
    /// the offset; `None` if no edge was found.
    Scanned(Option<(InstrumentPoint, Option<ForwardOffset>)>),
    /// The forward-offset pair was sent with this run-out: its edge and offset, `None`
    /// if a scan had no edge, or its error.
    Pair {
        /// The run-out of the pair's scans.
        runout: XTicks,
        /// What the pair found.
        result: Result<Option<(InstrumentPoint, ForwardOffset)>, Error>,
    },
    /// Not scanned, counted as no edge.
    NoEdge,
    /// Not scanned: outside the limits.
    OutsideLimits(AlignmentError),
}

/// The forward-offset pair from 61 ticks right of the start of a right to left window
/// of `steps` ticks (where the move put the head): `AS` right to left over the window
/// plus 61 ticks at each end ([`EdgeKind::Rising`]: the outer edge of the left mark), then
/// left to right back over the same span ([`EdgeKind::Falling`]: the same edge the other
/// way), each with the run-up and run-out records dropped. A run-out that would cross X -9 is shortened to
/// fit. **Moves the head** and lights the lamp.
///
/// Returns the right to left edge and the offset, `None` if either scan has no edge, as
/// [`WindowScan::Pair`] with the run-out used, also when the pair fails.
///
/// # Errors
///
/// [`Refusal::PositionUnknown`] before anything is decided.
fn scan_forward_offset_pair<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    divisor: AlignmentDivisor,
    scale: &ScaleFactors,
    steps: u16,
) -> Result<WindowScan, Error> {
    let HeadPosition::Known { x: head_x, .. } = instrument.mechanism().position() else {
        return Err(Refusal::PositionUnknown { command: Mnemonic::As }.into());
    };
    let window_start_x = head_x.get().saturating_sub(RUNUP_TICKS);
    let room = window_start_x.saturating_sub(i32::from(steps)).saturating_sub(x_min_after_move());
    let runout = if room < RUNUP_TICKS {
        info!(
            " Edge scan run-out shortened to {} ticks by the X travel limit (window from X \
             {window_start_x})",
            room.max(0)
        );
        room.max(0)
    } else {
        RUNUP_TICKS
    };
    let result = scan_forward_offset_pair_with_runout(instrument, divisor, scale, steps, runout);
    Ok(WindowScan::Pair { runout: XTicks::new(runout), result })
}

/// The two scans of the forward-offset pair with the run-out decided.
fn scan_forward_offset_pair_with_runout<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    divisor: AlignmentDivisor,
    scale: &ScaleFactors,
    steps: u16,
    runout: i32,
) -> Result<Option<(InstrumentPoint, ForwardOffset)>, Error> {
    let total = u16::try_from(i32::from(steps) + RUNUP_TICKS + runout).unwrap_or(u16::MAX);
    let (runup_records, runout_records) =
        (RUNUP_TICKS.unsigned_abs() as usize, runout.unsigned_abs() as usize);

    let right_to_left = AlignmentScan::new(ScanDirection::Left, total)?;
    let Some(right_to_left) = scan_for_edge(
        instrument,
        divisor,
        right_to_left,
        runup_records,
        runout_records,
        EdgeKind::Rising,
    )?
    else {
        return Ok(None);
    };
    let left_to_right = AlignmentScan::new(ScanDirection::Right, total)?;
    let Some(left_to_right) = scan_for_edge(
        instrument,
        divisor,
        left_to_right,
        runout_records,
        runup_records,
        EdgeKind::Falling,
    )?
    else {
        return Ok(None);
    };

    let offset_mm = (left_to_right.x_ticks - right_to_left.x_ticks) * scale.x_mm_per_tick();
    if offset_mm.abs() > MAX_FORWARD_OFFSET_MM {
        debug!(
            "dtp70: forward offset {offset_mm:.3} mm (R->L edge {:.2}, L->R edge {:.2} ticks) is \
             more than {MAX_FORWARD_OFFSET_MM:.1} mm: another crossing was taken",
            right_to_left.x_ticks, left_to_right.x_ticks
        );
        return Err(
            AlignmentError::ForwardOffsetImplausible { offset: Millimetres(offset_mm) }.into()
        );
    }
    debug!(
        "dtp70: forward offset {offset_mm:.3} mm (R->L edge {:.2}, L->R edge {:.2} ticks)",
        right_to_left.x_ticks, left_to_right.x_ticks
    );
    Ok(Some((
        right_to_left,
        ForwardOffset { offset: Millimetres(offset_mm), runout: XTicks::new(runout) },
    )))
}

/// One edge scan over a window: planned ([`plan_window`]); if allowed, a move to its
/// start (the forward-offset pair's 61 ticks of run-up to the right included) and the
/// scan ([`EdgeKind::Any`]), or the pair. **Moves the head and the paper** and lights the lamp.
fn scan_edge_window<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    divisor: AlignmentDivisor,
    mapping: &ChartMapping,
    window: EdgeWindow,
) -> Result<WindowScan, Error> {
    let (start, direction, steps, forward_offset_pair) =
        match plan_window(mapping, instrument.mechanism(), window) {
            WindowPlan::Scan { start, direction, steps, forward_offset_pair } => {
                (start, direction, steps, forward_offset_pair)
            }
            WindowPlan::NoEdge => return Ok(WindowScan::NoEdge),
            WindowPlan::OutsideLimits(error) => return Ok(WindowScan::OutsideLimits(error)),
        };
    let extra_x = if forward_offset_pair { RUNUP_TICKS } else { 0 };
    move_to_chart_point_plus_x(instrument, mapping, start, extra_x)?;
    if forward_offset_pair {
        return scan_forward_offset_pair(instrument, divisor, &mapping.scale(), steps);
    }
    let scan = AlignmentScan::new(direction, steps)?;
    let edge = scan_for_edge(instrument, divisor, scan, 0, 0, EdgeKind::Any)?;
    Ok(WindowScan::Scanned(edge.map(|edge| (edge, None))))
}

/// The top-edge search for one mark: scans top to bottom over `window_mm` centred on
/// `top_y`, at up to 8 X positions `centre_x + k probe_step`, k = 0, +1, -1, +2, -2, +3,
/// -3, +4, then 8 more with the window doubled. The window is doubled after each pass and
/// kept for the page. A window outside the limits is skipped, nothing sent. A pending
/// abort is checked after each position without an edge. **Moves the head and the
/// paper** (forward and back).
///
/// Returns the edge in ticks and the number of positions scanned.
#[expect(clippy::too_many_arguments, reason = "the search's inputs, all distinct")]
fn search_top_edge<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    operator: &mut impl Operator,
    divisor: AlignmentDivisor,
    mapping: &ChartMapping,
    centre_x: Millimetres,
    top_y: Millimetres,
    probe_step: Millimetres,
    window_mm: &mut f64,
) -> (Result<InstrumentPoint, Error>, u32) {
    let mut scans = 0_u32;
    let mut last_refusal = None;
    let mut any_tried = false;
    for _ in 0..TOP_EDGE_SEARCH_PASSES {
        for multiple in TOP_EDGE_PROBE_MULTIPLES {
            let probe_x = centre_x.get() + multiple * probe_step.get();
            let window = EdgeWindow {
                centre: ChartPoint { x: Millimetres(probe_x), y: top_y },
                dx_mm: 0.0,
                dy_mm: *window_mm,
                forward_offset_pair: false,
            };
            let outcome = scan_edge_window(instrument, divisor, mapping, window);
            if matches!(outcome, Ok(WindowScan::Scanned(_) | WindowScan::Pair { .. })) {
                scans += 1;
            }
            match outcome {
                Ok(WindowScan::OutsideLimits(error)) => {
                    last_refusal = Some(error);
                    continue;
                }
                Ok(WindowScan::Scanned(Some((edge, _)))) => {
                    debug!(
                        "dtp70: top edge at x {probe_x:.2} mm (window {window_mm:.0} mm): \
                         {:.2} {:.2} ticks",
                        edge.x_ticks, edge.y_ticks
                    );
                    return (Ok(edge), scans);
                }
                // The top edges are never searched with the pair.
                Ok(WindowScan::Scanned(None) | WindowScan::NoEdge | WindowScan::Pair { .. }) => {
                    any_tried = true;
                }
                // Only a command sent fails: the window was tried.
                Err(error) => return (Err(error), scans + 1),
            }
            debug!("dtp70: no top edge at x {probe_x:.2} mm (window {window_mm:.0} mm)");
            if let Err(abort) = check_abort(instrument, operator) {
                return (Err(abort.into()), scans);
            }
        }
        *window_mm *= 2.0;
    }
    let error = match last_refusal {
        Some(refusal) if !any_tried => refusal.into(),
        _ => AlignmentError::NoEdge.into(),
    };
    (Err(error), scans)
}

// ---------------------------------------------------------------------------------------
// The page alignment

/// Where the page alignment found the chart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChartLocation {
    /// The mapping from chart mm to ticks: rotation and translation.
    pub mapping: ChartMapping,
    /// The forward offset, measured at the left mark's outer edge.
    pub forward_offset: ForwardOffset,
}

/// What the page alignment did, recorded as it goes, so that a failed alignment still
/// says how far it got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct AlignmentProgress {
    /// The `AS` scans sent to find the left and the right mark's top edge.
    pub top_edge_scans: [u32; 2],
    /// The run-out of the forward-offset pair, once the pair was started.
    pub forward_offset_runout: Option<XTicks>,
}

/// The page alignment's outcome: where the chart is, or the error, and what was done.
#[derive(Debug)]
pub(crate) struct ChartSearch {
    /// What the alignment did, whether or not it succeeded.
    pub progress: AlignmentProgress,
    /// Where the chart is, or why it was not found.
    pub location: Result<ChartLocation, Error>,
}

/// The page alignment, once per page: locates the chart from the first (black) segments
/// of its two bars, the marks. Starting from `nominal` ([`nominal_mapping`]):
///
/// 1. the top edge of the left mark, then of the right mark (the paper is fed back to
///    above the top line first), each scanned top to bottom over a window of
///    2 x `PatchLocation` at up to 8 X positions across the mark, then at 8 more with
///    the window doubled (a window outside the limits is skipped, nothing sent);
/// 2. the rigid fit of the marks' centres on the top line to the two edges, and the
///    1 degree rotation limit;
/// 3. a pending abort;
/// 4. the left mark's outer edge, over a right to left window of 2 x `PatchOffset` at
///    the mark's vertical middle, scanned both ways: its right to left position,
///    truncated to whole ticks, sets the X origin, and the difference between the two
///    directions is the forward offset.
///
/// **Moves the head and the paper** (forward and back) and lights the lamp. Needs a
/// gripped sheet, reverse moves allowed and the chart's Y ceiling set.
///
/// # Errors
///
/// [`AlignmentError::NoEdge`] if a mark's top edge is not found;
/// [`AlignmentError::EdgeWindowOutsideLimits`] if every window of a search, or the outer
/// edge's window, lies outside the limits (nothing sent for them);
/// [`AlignmentError::AlignmentFailed`] if the fit fails;
/// [`AlignmentError::SkewTooLarge`]; [`AlignmentError::MarkNotFound`] if the outer edge
/// is not found; [`AlignmentError::ForwardOffsetImplausible`];
/// [`AlignmentError::PositionMismatch`] or [`CalibrationError::LampReset`] from a scan;
/// [`Error::Aborted`]; a command's error.
pub(crate) fn locate_chart<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    operator: &mut impl Operator,
    chart: &Chart,
    nominal: ChartMapping,
    divisor: AlignmentDivisor,
    tolerances: &Tolerances,
) -> ChartSearch {
    let mut progress = AlignmentProgress::default();
    let location = locate_chart_recording(
        instrument,
        operator,
        chart,
        nominal,
        divisor,
        tolerances,
        &mut progress,
    );
    ChartSearch { progress, location }
}

/// [`locate_chart`], recording in `progress` as it goes.
fn locate_chart_recording<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    operator: &mut impl Operator,
    chart: &Chart,
    nominal: ChartMapping,
    divisor: AlignmentDivisor,
    tolerances: &Tolerances,
    progress: &mut AlignmentProgress,
) -> Result<ChartLocation, Error> {
    info!(" Locating the chart");
    let mark_width = chart.pitch_x();
    let top_y = chart.top_y();
    let left_mark_x = chart.left_bar_outer_x();
    let left_centre = Millimetres(left_mark_x.get() + mark_width.get() / 2.0);
    let right_centre = Millimetres(chart.right_bar_inner_x().get() + mark_width.get() / 2.0);
    let mut window_mm = 2.0 * tolerances.patch_location().get();

    // 1. The top edges: the first probe of each mark moves toward the grid.
    let (left, scans) = search_top_edge(
        instrument,
        operator,
        divisor,
        &nominal,
        left_centre,
        top_y,
        Millimetres(mark_width.get() / 2.0),
        &mut window_mm,
    );
    progress.top_edge_scans[0] = scans;
    let left = log_scans(left, progress.top_edge_scans)?;
    let (right, scans) = search_top_edge(
        instrument,
        operator,
        divisor,
        &nominal,
        right_centre,
        top_y,
        Millimetres(-mark_width.get() / 2.0),
        &mut window_mm,
    );
    progress.top_edge_scans[1] = scans;
    let right = log_scans(right, progress.top_edge_scans)?;

    // 2. The fit and the rotation limit.
    let mut mapping = ChartMapping::fit(
        nominal.scale(),
        ChartPoint { x: left_centre, y: top_y },
        ChartPoint { x: right_centre, y: top_y },
        left,
        right,
    )
    .ok_or_else(|| {
        debug!("dtp70: the mark-to-head mapping fit failed (zero distance between the marks)");
        Error::from(AlignmentError::AlignmentFailed)
    })?;
    let rotation_deg = mapping.rotation_deg();
    debug!(
        "dtp70: rotation fit: dX {:.3} dY {:.3} dA {rotation_deg:.4} deg",
        mapping.offset().x.get(),
        mapping.offset().y.get()
    );
    if rotation_deg.abs() > crate::mechanism::MAX_SKEW_DEG {
        debug!("dtp70: sheet rotated {rotation_deg:.2} degrees, more than 1");
        return Err(AlignmentError::SkewTooLarge { rotation_deg }.into());
    }

    // 3. A pending abort.
    check_abort(instrument, operator)?;

    // 4. The outer edge of the left mark: the X origin and the forward offset.
    let window = EdgeWindow {
        centre: ChartPoint {
            x: left_mark_x,
            y: Millimetres(top_y.get() + chart.pitch_y().get() / 2.0),
        },
        dx_mm: -2.0 * tolerances.patch_offset().get(),
        dy_mm: 0.0,
        forward_offset_pair: true,
    };
    let (edge, forward_offset) = match scan_edge_window(instrument, divisor, &mapping, window)? {
        WindowScan::Pair { runout, result } => {
            progress.forward_offset_runout = Some(runout);
            result?.ok_or(AlignmentError::MarkNotFound)?
        }
        // Only a window too narrow to scan right to left is scanned without the pair;
        // the tolerances' ranges make that impossible.
        WindowScan::Scanned(_) | WindowScan::NoEdge => {
            return Err(AlignmentError::MarkNotFound.into());
        }
        WindowScan::OutsideLimits(error) => return Err(error.into()),
    };
    let edge_mm = mapping.instrument_to_chart(InstrumentPoint {
        x_ticks: edge.x_ticks.trunc(),
        y_ticks: edge.y_ticks.trunc(),
    });
    mapping = mapping.shifted(Millimetres(left_mark_x.get() - edge_mm.x.get()), Millimetres(0.0));
    debug!(
        "dtp70: left mark outer edge at {:.3} mm, expected {:.3}: dX {:.3}",
        edge_mm.x.get(),
        left_mark_x.get(),
        mapping.offset().x.get()
    );
    info!(
        " Chart found: dX {:.3} dY {:.3} mm, rotation {:.4} degrees, forward offset {:.3} mm",
        mapping.offset().x.get(),
        mapping.offset().y.get(),
        mapping.rotation_deg(),
        forward_offset.offset.get()
    );
    Ok(ChartLocation { mapping, forward_offset })
}

/// Logs the scans sent for the top edges when a search fails.
fn log_scans(
    result: Result<InstrumentPoint, Error>,
    scans: [u32; 2],
) -> Result<InstrumentPoint, Error> {
    if result.is_err() {
        debug!("dtp70: top edge scans sent: {} + {}", scans[0], scans[1]);
    }
    result
}

// ---------------------------------------------------------------------------------------
// Before each row

/// One alignment check before a row, from where the head is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RowCheck {
    /// Scan top to bottom over `length` across a bar segment boundary expected at chart
    /// y `expected_y`; corrects the mapping's Y offset.
    Y {
        /// The scan's length: a row pitch.
        length: Millimetres,
        /// Where the boundary should be, chart y.
        expected_y: Millimetres,
    },
    /// Scan right to left over `length` across the left bar's outer edge expected at
    /// chart x `expected_x`; corrects the mapping's X offset.
    X {
        /// The scan's length: a bar width.
        length: Millimetres,
        /// Where the edge should be, chart x.
        expected_x: Millimetres,
    },
}

/// One alignment check before a row: `XY`, one `AS` from where the head is (top to
/// bottom for [`RowCheck::Y`], right to left for [`RowCheck::X`]), [`EdgeKind::Any`],
/// and the edge, truncated to whole ticks and converted to chart mm, compared with where
/// the chart puts it. If the offset is within half the scan's length less the aperture,
/// it is added to the mapping. No retry, no widened window. **Moves the head or the
/// paper** and lights the lamp.
///
/// Returns the offset applied: where the edge should be less where it was found.
///
/// # Errors
///
/// [`AlignmentError::NoEdge`]; [`AlignmentError::RowOffsetExceeded`] (the mapping is
/// unchanged); a scan's or command's error; [`Error::Refused`] for a scan the allow list
/// does not take (a zero-length one), nothing sent.
#[expect(clippy::similar_names, reason = "the x and y of one quantity")]
pub(crate) fn correct_row_offset<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    mapping: &mut ChartMapping,
    divisor: AlignmentDivisor,
    check: RowCheck,
) -> Result<Millimetres, Error> {
    instrument.head_position()?;
    let (dx, dy) = match check {
        RowCheck::Y { length, .. } => (Millimetres(0.0), length),
        RowCheck::X { length, .. } => (-length, Millimetres(0.0)),
    };
    let (dx_ticks, dy_ticks) = mapping.chart_length_to_ticks(dx, dy)?;
    // A zero-length window becomes an AS of 0 steps, which the allow list refuses.
    let (direction, steps) =
        scan_direction(dx_ticks, dy_ticks).unwrap_or((ScanDirection::Backward, 0));
    let scan = AlignmentScan::new(direction, u16::try_from(steps).unwrap_or(u16::MAX))?;
    let edge = scan_for_edge(instrument, divisor, scan, 0, 0, EdgeKind::Any)?.ok_or_else(|| {
        debug!(
            "dtp70: no {} edge found: page aborted",
            match check {
                RowCheck::Y { .. } => "row",
                RowCheck::X { .. } => "bar",
            }
        );
        Error::from(AlignmentError::NoEdge)
    })?;
    let edge = mapping.instrument_to_chart(InstrumentPoint {
        x_ticks: edge.x_ticks.trunc(),
        y_ticks: edge.y_ticks.trunc(),
    });

    let (axis, offset_mm, limit_mm, measured_mm, expected_mm) = match check {
        RowCheck::Y { length, expected_y } => (
            AlignmentAxis::Y,
            expected_y.get() - edge.y.get(),
            0.5 * (length.get() - APERTURE_MM),
            edge.y.get(),
            expected_y.get(),
        ),
        RowCheck::X { length, expected_x } => (
            AlignmentAxis::X,
            expected_x.get() - edge.x.get(),
            0.5 * (length.get().abs() - APERTURE_MM),
            edge.x.get(),
            expected_x.get(),
        ),
    };
    debug!(
        "dtp70: {axis} edge at {measured_mm:.3} mm, expected {expected_mm:.3}: offset \
         {offset_mm:+.3} (limit {limit_mm:.2})"
    );
    if offset_mm.abs() > limit_mm {
        debug!("dtp70: {axis} offset {offset_mm:.2} mm exceeds {limit_mm:.2} mm: page aborted");
        return Err(AlignmentError::RowOffsetExceeded {
            axis,
            offset: Millimetres(offset_mm),
            limit: Millimetres(limit_mm),
        }
        .into());
    }
    *mapping = match axis {
        AlignmentAxis::Y => mapping.shifted(Millimetres(0.0), Millimetres(offset_mm)),
        AlignmentAxis::X => mapping.shifted(Millimetres(offset_mm), Millimetres(0.0)),
    };
    Ok(Millimetres(offset_mm))
}

/// The offsets the checks before a row measured: applied, or, for a check that failed
/// on its limit, beyond it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct RowOffsets {
    /// The Y offset, from the bar segment boundary; `None` if not measured.
    pub y: Option<Millimetres>,
    /// The X offset, from the left bar's outer edge: before even rows only; `None` if not
    /// measured.
    pub x: Option<Millimetres>,
}

/// The alignment before a row: the offsets measured, and whether it succeeded.
#[derive(Debug)]
pub(crate) struct RowAlignment {
    /// The offsets measured, also when the alignment failed.
    pub offsets: RowOffsets,
    /// The alignment's error, if it failed.
    pub result: Result<(), Error>,
}

/// The offset a row check measured: the one applied, or the one beyond the limit.
fn measured_offset(result: &Result<Millimetres, Error>) -> Option<Millimetres> {
    match result {
        Ok(offset) | Err(Error::Alignment(AlignmentError::RowOffsetExceeded { offset, .. })) => {
            Some(*offset)
        }
        Err(_) => None,
    }
}

/// The alignment before row `row` (1 or more): a move to `row_end`, the bar centre where
/// the previous row ended (on its centre line); the Y check down one row pitch across the
/// boundary between bar segments `row - 1` and `row`, expected at `boundary_y`; and on
/// even rows (after a right to left row, so at the left bar) the X check right to left
/// over one bar width across the left bar's outer edge. Each offset corrects `mapping`.
/// **Moves the head and the paper** and lights the lamp.
///
/// The result's error is as [`move_to_chart_point`] and [`correct_row_offset`]; the
/// offsets measured before it are kept (one beyond its limit included).
pub(crate) fn align_before_row<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    mapping: &mut ChartMapping,
    divisor: AlignmentDivisor,
    chart: &Chart,
    row: usize,
    row_end: ChartPoint,
    boundary_y: Millimetres,
) -> RowAlignment {
    let measure_x = row.is_multiple_of(2);
    info!(
        " Row alignment before row {row}: move to the bar, AS T->B (Y){}",
        if measure_x { ", AS R->L (X)" } else { "" }
    );
    let mut offsets = RowOffsets::default();
    if let Err(error) = move_to_chart_point(instrument, mapping, row_end) {
        return RowAlignment { offsets, result: Err(error) };
    }
    let y = correct_row_offset(
        instrument,
        mapping,
        divisor,
        RowCheck::Y { length: chart.pitch_y(), expected_y: boundary_y },
    );
    offsets.y = measured_offset(&y);
    if let Err(error) = y {
        return RowAlignment { offsets, result: Err(error) };
    }
    if measure_x {
        let x = correct_row_offset(
            instrument,
            mapping,
            divisor,
            RowCheck::X { length: chart.pitch_x(), expected_x: chart.left_bar_outer_x() },
        );
        offsets.x = measured_offset(&x);
        if let Err(error) = x {
            return RowAlignment { offsets, result: Err(error) };
        }
    }
    RowAlignment { offsets, result: Ok(()) }
}

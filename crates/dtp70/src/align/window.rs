//! Edge windows of the page alignment: planned before anything is sent (refused if the
//! head would leave its limits), then scanned, as one scan or as the forward-offset pair.

use log::{debug, info};

use super::RUNUP;
use super::edge::{AlignmentDivisor, EdgeKind};
use super::mapping::{ChartMapping, SubTickPosition};
use super::moves::move_to_chart_point_plus_x;
use super::scan::{AxisLength, scan_direction, scan_for_edge};
use crate::chart::ChartPoint;
use crate::error::{AlignmentError, Error};
use crate::instrument::Instrument;
use crate::mechanism::{
    HeadPosition, Mechanism, Refusal, x_outside_travel_after_move, x_travel_after_move,
};
use crate::protocol::command::{AlignmentScan, Mnemonic, Position, ScanDirection};
use crate::transport::{Clock, Transport};
use crate::units::{Millimetres, ScaleFactors, XTicks, YSubTicks, YTicks};

/// Largest plausible forward offset, either sign (about 0.8 mm on the unit). More means
/// one of the two scans took another crossing. A driver rule.
const MAX_FORWARD_OFFSET: Millimetres = Millimetres::new(2.0);

/// Lowest chart y an edge scan starts at.
pub(super) const MIN_SCAN_Y: Millimetres = Millimetres::new(25.4);

/// The start y of an edge scan: `y` raised to [`MIN_SCAN_Y`] and to the Y floor plus one
/// tick (where `GP` left the sheet), converted to chart y at the scan's start x.
fn edge_scan_start_y(
    mapping: &ChartMapping,
    floor: Option<YTicks>,
    x: Millimetres,
    y: Millimetres,
) -> Millimetres {
    let mut start_y = y.max(MIN_SCAN_Y);
    if let Some(floor) = floor
        && floor.get() >= 0
    {
        let above_floor = YTicks::new(floor.get().saturating_add(1));
        let floor_y = mapping.chart_y_at_instrument_y(x, YSubTicks::from(above_floor));
        if start_y < floor_y {
            debug!(
                "edge scan start y {:.2} raised to {:.2} mm (GP position)",
                start_y.get(),
                floor_y.get()
            );
            start_y = floor_y;
        }
    }
    start_y
}

/// How an edge window is scanned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EdgeScan {
    /// One scan, its edge found with this rule: [`EdgeKind::Any`], or
    /// [`EdgeKind::FallingFromBright`] for the top edge of a chart without bars.
    Single(EdgeKind),
    /// A right to left window as the forward-offset pair (which has its own rules); a
    /// window that is not right to left is scanned once, with [`EdgeKind::Any`].
    ForwardOffsetPair,
}

/// An edge window: centred on a chart point, along one axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct EdgeWindow {
    /// The window's centre.
    pub(super) centre: ChartPoint,
    /// The window's width (negative: scanned right to left) or height (positive: scanned
    /// top to bottom).
    pub(super) length: AxisLength,
    /// How it is scanned.
    pub(super) scan: EdgeScan,
}

/// What an edge window comes to before anything is sent.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum WindowPlan {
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
pub(super) fn plan_window(
    mapping: &ChartMapping,
    mechanism: &Mechanism,
    window: EdgeWindow,
) -> WindowPlan {
    let EdgeWindow { centre, length, scan } = window;
    let (start_x, start_y) = match length {
        AxisLength::X(dx) => (centre.x - dx / 2.0, centre.y),
        AxisLength::Y(dy) => (centre.x, centre.y - dy / 2.0),
    };
    let raised_y = edge_scan_start_y(mapping, mechanism.y_floor(), start_x, start_y);
    let scanned = match length {
        AxisLength::X(dx) => AxisLength::X(dx),
        AxisLength::Y(dy) => {
            let end_y = centre.y + dy / 2.0;
            if dy.get() > 0.0 && end_y <= raised_y {
                debug!(
                    "edge window {:.2}..{:.2} mm ends before its raised start {:.2} mm, not \
                     scanned",
                    start_y.get(),
                    end_y.get(),
                    raised_y.get()
                );
                return WindowPlan::NoEdge;
            }
            AxisLength::Y(end_y - raised_y)
        }
    };
    let start_y = raised_y;

    let (direction, steps) = match scan_direction(scanned, &mapping.scale()) {
        Ok(Some(scan)) => scan,
        Ok(None) => return WindowPlan::NoEdge,
        Err(_) => {
            debug!("edge window maps to no finite ticks, not scanned");
            return WindowPlan::OutsideLimits(AlignmentError::PositionNotFinite);
        }
    };
    let forward_offset_pair =
        scan == EdgeScan::ForwardOffsetPair && direction == ScanDirection::Left;
    let run_ups = if forward_offset_pair { 2 * RUNUP.unsigned_abs() } else { 0 };
    let steps = match u16::try_from(steps) {
        Ok(steps) if u32::from(steps) + run_ups <= u32::from(direction.max_steps()) => steps,
        _ => {
            debug!("edge window of {steps} ticks is too large, not scanned");
            return WindowPlan::NoEdge;
        }
    };

    let start = ChartPoint::from_xy(start_x, start_y);
    let Ok(start_ticks) = mapping.to_instrument(start) else {
        debug!("edge window start maps to no finite ticks, not scanned");
        return WindowPlan::OutsideLimits(AlignmentError::PositionNotFinite);
    };
    let Position { x: start_x, y: start_y } = start_ticks;
    let (low_x, high_x, end_y) = if forward_offset_pair {
        let pair_steps = XTicks::new(i32::from(steps));
        (start_x.saturating_sub(pair_steps), start_x.saturating_add(RUNUP), start_y)
    } else {
        let end = start_ticks.saturating_add(direction.travel(steps));
        (start_x.min(end.x), start_x.max(end.x), end.y)
    };
    if x_outside_travel_after_move(low_x)
        || x_outside_travel_after_move(high_x)
        || mechanism.y_beyond_ceiling_after_move(start_y)
        || mechanism.y_beyond_ceiling_after_move(end_y)
    {
        debug!(
            "edge window X {}..{}, Y {}..{} ticks leaves the limits, not scanned",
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
            min_x: *x_travel_after_move().start(),
            max_x: *x_travel_after_move().end(),
            ceiling: mechanism.y_ceiling(),
        });
    }
    WindowPlan::Scan { start, direction, steps, forward_offset_pair }
}

/// An edge window's outcome, once planned and, if allowed, scanned.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum WindowScan {
    /// Scanned (the move and scan were sent): the edge; `None` if no edge was found.
    Scanned(Option<SubTickPosition>),
    /// The forward-offset pair was sent with this run-out: its edge and offset, `None`
    /// if a scan had no edge, or its error.
    Pair {
        /// The run-out of the pair's scans.
        runout: XTicks,
        /// What the pair found.
        result: Result<Option<(SubTickPosition, Millimetres)>, Error>,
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
    let window_start_x = head_x.saturating_sub(RUNUP);
    let room = window_start_x
        .saturating_sub(XTicks::new(i32::from(steps)))
        .saturating_sub(*x_travel_after_move().start());
    let runout = if room < RUNUP {
        let runout = room.max(XTicks::ZERO);
        info!(
            " Edge scan run-out shortened to {} ticks by the X travel limit (window from X \
             {})",
            runout.get(),
            window_start_x.get()
        );
        runout
    } else {
        RUNUP
    };
    let result = scan_forward_offset_pair_with_runout(instrument, divisor, scale, steps, runout);
    Ok(WindowScan::Pair { runout, result })
}

/// The two scans of the forward-offset pair with the run-out decided.
fn scan_forward_offset_pair_with_runout<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    divisor: AlignmentDivisor,
    scale: &ScaleFactors,
    steps: u16,
    runout: XTicks,
) -> Result<Option<(SubTickPosition, Millimetres)>, Error> {
    let total = u16::try_from(i32::from(steps) + RUNUP.get() + runout.get()).unwrap_or(u16::MAX);
    let (runup_records, runout_records) =
        (RUNUP.unsigned_abs() as usize, runout.unsigned_abs() as usize);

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

    let offset = scale.to_mm(left_to_right.x - right_to_left.x);
    if offset.abs() > MAX_FORWARD_OFFSET {
        debug!(
            "forward offset {:.3} mm (R->L edge {:.2}, L->R edge {:.2} ticks) is more than \
             {:.1} mm: another crossing was taken",
            offset.get(),
            right_to_left.x.get(),
            left_to_right.x.get(),
            MAX_FORWARD_OFFSET.get()
        );
        return Err(AlignmentError::ForwardOffsetImplausible { offset }.into());
    }
    debug!(
        "forward offset {:.3} mm (R->L edge {:.2}, L->R edge {:.2} ticks)",
        offset.get(),
        right_to_left.x.get(),
        left_to_right.x.get()
    );
    Ok(Some((right_to_left, offset)))
}

/// One edge scan over a window: planned ([`plan_window`]); if allowed, a move to its
/// start (the forward-offset pair's 61 ticks of run-up to the right included) and the
/// scan (with the window's edge rule), or the pair. **Moves the head and the paper** and lights the lamp.
pub(super) fn scan_edge_window<T: Transport, C: Clock>(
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
    let extra_x = if forward_offset_pair { RUNUP } else { XTicks::ZERO };
    move_to_chart_point_plus_x(instrument, mapping, start, extra_x)?;
    if forward_offset_pair {
        return scan_forward_offset_pair(instrument, divisor, &mapping.scale(), steps);
    }
    let scan = AlignmentScan::new(direction, steps)?;
    let kind = match window.scan {
        EdgeScan::Single(kind) => kind,
        EdgeScan::ForwardOffsetPair => EdgeKind::Any,
    };
    let edge = scan_for_edge(instrument, divisor, scan, 0, 0, kind)?;
    Ok(WindowScan::Scanned(edge))
}

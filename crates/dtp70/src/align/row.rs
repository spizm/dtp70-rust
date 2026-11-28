//! The alignment before each row from row 1 on: the Y offset from a bar segment boundary,
//! and on even rows the X offset from the left bar's outer edge. On a chart without bars
//! the Y offset is taken from a boundary between two patches of the column the chart's
//! plan chose, and the X offset, on the even rows the plan names, from the grid's left
//! edge.

use log::{debug, info};

use super::edge::{AlignmentDivisor, EdgeKind};
use super::mapping::ChartMapping;
use super::moves::move_to_chart_point;
use super::scan::{AxisLength, scan_direction, scan_for_edge};
use crate::chart::{APERTURE, APERTURE_MARGIN, Chart, ChartOffset, ChartPoint, RowEdges};
use crate::error::{AlignmentAxis, AlignmentError, Error};
use crate::instrument::Instrument;
use crate::protocol::command::{AlignmentScan, ScanDirection};
use crate::transport::{Clock, Transport};
use crate::units::Millimetres;

/// One alignment check before a row, from where the head is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum RowCheck {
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
/// the chart puts it. If the offset is within half the scan's length less the measuring
/// spot and its margin, it is added to the mapping. No retry, no widened window. **Moves
/// the head or the paper** and lights the lamp.
///
/// Returns the offset applied: where the edge should be less where it was found.
///
/// # Errors
///
/// [`AlignmentError::NoEdge`]; [`AlignmentError::RowOffsetExceeded`] (the mapping is
/// unchanged); a scan's or command's error; [`Error::Refused`] for a scan the allow list
/// does not take (a zero-length one), nothing sent.
pub(super) fn correct_row_offset<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    mapping: &mut ChartMapping,
    divisor: AlignmentDivisor,
    check: RowCheck,
) -> Result<Millimetres, Error> {
    instrument.head_position()?;
    let window = match check {
        RowCheck::Y { length, .. } => AxisLength::Y(length),
        RowCheck::X { length, .. } => AxisLength::X(-length),
    };
    // A zero-length window becomes an AS of 0 steps, which the allow list refuses.
    let (direction, steps) =
        scan_direction(window, &mapping.scale())?.unwrap_or((ScanDirection::Backward, 0));
    let scan = AlignmentScan::new(direction, u16::try_from(steps).unwrap_or(u16::MAX))?;
    let edge = scan_for_edge(instrument, divisor, scan, 0, 0, EdgeKind::Any)?.ok_or_else(|| {
        debug!(
            "no {} edge found: page aborted",
            match check {
                RowCheck::Y { .. } => "row",
                RowCheck::X { .. } => "bar",
            }
        );
        Error::from(AlignmentError::NoEdge)
    })?;
    let edge = mapping.to_chart(edge.trunc()?);

    let (axis, offset, limit, measured, expected) = match check {
        RowCheck::Y { length, expected_y } => (
            AlignmentAxis::Y,
            expected_y - edge.y,
            (length - (APERTURE + APERTURE_MARGIN)) * 0.5,
            edge.y,
            expected_y,
        ),
        RowCheck::X { length, expected_x } => (
            AlignmentAxis::X,
            expected_x - edge.x,
            (length.abs() - (APERTURE + APERTURE_MARGIN)) * 0.5,
            edge.x,
            expected_x,
        ),
    };
    debug!(
        "{axis} edge at {:.3} mm, expected {:.3}: offset {:+.3} (limit {:.2})",
        measured.get(),
        expected.get(),
        offset.get(),
        limit.get()
    );
    if offset.abs() > limit {
        debug!("{axis} offset {:.2} mm exceeds {:.2} mm: page aborted", offset.get(), limit.get());
        return Err(AlignmentError::RowOffsetExceeded { axis, offset, limit }.into());
    }
    *mapping = match axis {
        AlignmentAxis::Y => mapping.shifted(ChartOffset::from_xy(Millimetres::new(0.0), offset)),
        AlignmentAxis::X => mapping.shifted(ChartOffset::from_xy(offset, Millimetres::new(0.0))),
    };
    Ok(offset)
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

/// Where the checks before a row are made.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RowMarks {
    /// Where the Y check starts: on the previous row's centre line, at the bar centre
    /// where it ended or at the centre of the chosen column.
    y_start: ChartPoint,
    /// The X check, if made.
    x_check: Option<XCheck>,
}

/// The X check before a row.
#[derive(Debug, Clone, Copy, PartialEq)]
struct XCheck {
    /// Where to move first: `None` to scan from where the Y check left the head (the bar
    /// centre, or the first column's centre), else the centre of the row's first cell.
    start: Option<ChartPoint>,
    /// Where the edge should be, chart x.
    expected_x: Millimetres,
}

impl RowMarks {
    /// The checks before row `row` of `chart`, the previous row having ended at
    /// `row_end` (a bar centre on its centre line).
    fn of(chart: &Chart, row: usize, row_end: ChartPoint) -> Self {
        let Some(plan) = chart.patch_plan() else {
            // The bars, every row: the bar where the previous row ended, and on even rows
            // the left bar's outer edge.
            return Self {
                y_start: row_end,
                x_check: row
                    .is_multiple_of(2)
                    .then(|| XCheck { start: None, expected_x: chart.left_bar_outer_x() }),
            };
        };
        // The plan has an entry for every row from row 1; the fallback, the first column
        // without an X check, is never taken.
        let edges = row
            .checked_sub(1)
            .and_then(|index| plan.rows.get(index))
            .copied()
            .unwrap_or(RowEdges { y_column: 0, x_check: false });
        let y_start = ChartPoint::from_xy(chart.column_centre_x(edges.y_column), row_end.y);
        let x_check = edges.x_check.then(|| XCheck {
            start: (edges.y_column != 0).then(|| {
                ChartPoint::from_xy(chart.column_centre_x(0), row_end.y + chart.pitch_y())
            }),
            expected_x: chart.left_x(),
        });
        Self { y_start, x_check }
    }
}

/// The alignment before row `row` (1 or more), the previous row having ended at
/// `row_end`, the bar centre on its centre line.
///
/// With bars: a move to `row_end`; the Y check down one row pitch across the boundary
/// between bar segments `row - 1` and `row`, expected at `boundary_y`; and on even rows
/// (after a right to left row, so at the left bar) the X check right to left over one bar
/// width across the left bar's outer edge.
///
/// Without bars: a move to the centre of the plan's column on the previous row's centre
/// line; the Y check down one row pitch across the boundary between its cells in rows
/// `row - 1` and `row`, expected at `boundary_y`; and where the plan says so (even rows
/// only) the X check right to left over one pitch from the centre of the row's first cell
/// (moved to first if the Y check was in another column) across the grid's left edge.
///
/// Each offset corrects `mapping`. **Moves the head and the paper** and lights the lamp.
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
    let marks = RowMarks::of(chart, row, row_end);
    info!(
        " Row alignment before row {row}: move to the {}, AS T->B (Y){}",
        if chart.has_bars() { "bar" } else { "patch boundary" },
        if marks.x_check.is_some() { ", AS R->L (X)" } else { "" }
    );
    let mut offsets = RowOffsets::default();
    if let Err(error) = move_to_chart_point(instrument, mapping, marks.y_start) {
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
    if let Some(XCheck { start, expected_x }) = marks.x_check {
        if let Some(start) = start
            && let Err(error) = move_to_chart_point(instrument, mapping, start)
        {
            return RowAlignment { offsets, result: Err(error) };
        }
        let x = correct_row_offset(
            instrument,
            mapping,
            divisor,
            RowCheck::X { length: chart.pitch_x(), expected_x },
        );
        offsets.x = measured_offset(&x);
        if let Err(error) = x {
            return RowAlignment { offsets, result: Err(error) };
        }
    }
    RowAlignment { offsets, result: Ok(()) }
}

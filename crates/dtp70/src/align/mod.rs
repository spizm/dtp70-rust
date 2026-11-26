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
//! per tick while the head or the paper moves) and the edge rule of [`find_edge`](edge::find_edge) on the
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
//!
//! The parts: `edge` (records and the edge rule) and `mapping` (chart mm to ticks, the
//! fit) are pure; `scan` sends one alignment scan, `moves` the moves to a chart point,
//! `window` plans and scans an edge window, `page` is the page alignment and `row` the
//! alignment before a row.

mod edge;
mod mapping;
mod moves;
mod page;
mod row;
mod scan;
#[cfg(all(test, feature = "sim"))]
#[expect(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "test helpers unwrap (clippy does not take a cfg(all(test, ...)) module for test code), and cast small, known values"
)]
mod tests;
mod window;

pub(crate) use edge::AlignmentDivisor;
pub(crate) use mapping::{ChartMapping, NotFiniteTicks};
pub(crate) use moves::move_to_chart_point;
pub(crate) use page::{locate_chart, nominal_mapping, read_alignment_divisor};
pub(crate) use row::align_before_row;

use crate::units::XTicks;

/// Ticks of run-up the instrument needs to reach speed: a left to right row starts this
/// far before its first bar centre, and the forward-offset scans drop this many records
/// at each end.
pub(crate) const RUNUP: XTicks = XTicks::new(61);

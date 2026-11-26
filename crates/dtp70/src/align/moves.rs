//! Moves to a chart point: `XY`, then `MH` by the difference, with long reverse feeds
//! split.

use log::debug;

use super::mapping::ChartMapping;
use crate::chart::ChartPoint;
use crate::error::Error;
use crate::instrument::Instrument;
use crate::protocol::command::{HeadMove, TickOffset};
use crate::transport::{Clock, Transport};
use crate::units::{XTicks, YTicks};

/// Ticks from a wide integer, saturating: a value beyond the `i32` range is refused by
/// the move guards' magnitude limit.
fn saturate(ticks: i64) -> i32 {
    i32::try_from(ticks).unwrap_or(if ticks < 0 { i32::MIN } else { i32::MAX })
}

/// One `MH` by (dx, dy), saturated to the `i32` range.
fn move_head<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    dx: i64,
    dy: i64,
) -> Result<(), Error> {
    let head_move =
        HeadMove::new(TickOffset::new(XTicks::new(saturate(dx)), YTicks::new(saturate(dy))))?;
    instrument.move_head_by(head_move)
}

/// `XY`, then one `MH` by the difference to the chart point (plus `extra_x` ticks),
/// converted with `mapping` and truncated. A reverse feed longer than the guards allow
/// in one move is split, the first move carrying the X part; a move of 0, 0 is not sent.
pub(super) fn move_to_chart_point_plus_x<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    mapping: &ChartMapping,
    point: ChartPoint,
    extra_x: XTicks,
) -> Result<(), Error> {
    let max_reverse = i64::from(instrument.mechanism().max_reverse_feed().get());
    let head = instrument.head_position()?;
    let target = mapping.to_instrument(point)?;
    let mut dx = i64::from(target.x.get()) + i64::from(extra_x.get()) - i64::from(head.x.get());
    let mut dy = i64::from(target.y.get()) - i64::from(head.y.get());
    while dy < -max_reverse {
        debug!("reverse feed of {} ticks split, moving {max_reverse} first", -dy);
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
    move_to_chart_point_plus_x(instrument, mapping, point, XTicks::ZERO)
}

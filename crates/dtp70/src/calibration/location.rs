//! The move to a fixed location for a calibration reading.

use std::time::Duration;

use log::debug;

use crate::error::Error;
use crate::instrument::Instrument;
use crate::protocol::command::{HeadMove, Location, TickOffset};
use crate::transport::{Clock, Transport};
use crate::units::{HeadSpeed, XTicks, YTicks};

/// The head X the head is moved to before an `ML` for a calibration reading. The approach
/// through it is taken as given, not varied on the instrument; why it is needed is not known.
const CALIBRATION_PRE_MOVE_X: XTicks = XTicks::new(50);

/// Pause after the `ML` of a calibration reading: the readings settle within about 30 ms
/// of the reply.
const LOCATION_SETTLE: Duration = Duration::from_millis(50);

/// Moves the head to a fixed location for a calibration reading: `HS 1000` (only if not
/// known to be in force), `XY`, `MH` to X = 50 ticks (only if X is not 50 already),
/// `ML location`, then a 50 ms pause. **Moves the head.** Leaves the head speed at 1000.
///
/// The `XY`, `MH`, `ML` and pause are skipped when the head is still at `location` from
/// an earlier `ML` with nothing moved since (as at the backer detection's plaque reading,
/// which follows the whites there).
pub(super) fn move_to_calibration_location<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    location: Location,
) -> Result<(), Error> {
    instrument.set_head_speed(HeadSpeed::BASE)?;
    if instrument.mechanism().location() == Some(location) {
        debug!("the head is at ML location {} already", location.byte());
        return Ok(());
    }
    let position = instrument.head_position()?;
    if position.x != CALIBRATION_PRE_MOVE_X {
        let dx = XTicks::new(CALIBRATION_PRE_MOVE_X.get().saturating_sub(position.x.get()));
        instrument.move_head_by(HeadMove::new(TickOffset::new(dx, YTicks::ZERO))?)?;
    }
    instrument.move_to_location(location)?;
    instrument.sleep(LOCATION_SETTLE);
    Ok(())
}

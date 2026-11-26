//! Stationary and moving scans through the lamp clock, and the lamp cool-down.

use std::time::Duration;

use log::{debug, info};

use super::PageCalibration;
use crate::error::{CalibrationError, Error};
use crate::instrument::Instrument;
use crate::operator::Operator;
use crate::protocol::command::{
    HeadMove, Location, MeasurementRecord, Position, ReadingCount, RowScan,
};
use crate::session::check_abort;
use crate::spectral::{MeasurementStream, Sample, StreamHeader};
use crate::transport::{Clock, Transport};
use crate::units::{Celsius, XTicks, YTicks};

/// A stream header reporting the lamp above this temperature starts the cool-down. Taken as
/// given, not varied on the instrument.
pub(crate) const LAMP_HOT: Celsius = Celsius(50.0);

/// The cool-down ends when `MT` reads this temperature or less. Taken as given, not varied
/// on the instrument.
pub(crate) const LAMP_COOLED: Celsius = Celsius(48.0);

/// The longest wait for the lamp to cool, a safety limit of the driver: the lamp stays on
/// through the wait and starts no new lamp timer epoch, so the wait must stay under the
/// 163.8 s (32,768 timer units) that the lamp timer unwrap can bridge between two
/// readings. A lamp that needs longer fails the page. The wait is timed in whole
/// milliseconds: the time waited is the difference of two host clock readings, each
/// truncated to whole milliseconds.
pub(crate) const COOLDOWN_MAX_WAIT: Duration = Duration::from_secs(150);

/// Interval between the `MT` polls of the cool-down. Taken as given, not varied on the
/// instrument.
pub(crate) const COOLDOWN_POLL_INTERVAL: Duration = Duration::from_secs(10);

/// The head's move away from the park location while the lamp cools, `MH +50 0`.
pub(crate) const COOLDOWN_PARK_DX: XTicks = XTicks::new(50);

/// A `CS` or `MS` stream with every reading stamped with its unwrapped lamp time.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StampedStream {
    /// The stream's header record: the instrument's state when it started.
    pub header: StreamHeader,
    /// The readings in the order the instrument sent them, never empty.
    pub samples: Vec<Sample>,
}

/// Which stream to run.
#[derive(Debug, Clone, Copy)]
enum StreamRequest {
    Stationary(ReadingCount),
    Moving(RowScan),
}

impl PageCalibration {
    /// `CS n`: n readings at the head's current position, stamped by the lamp clock. Lights
    /// the lamp if the lamp mode is on; nothing moves, unless the header reports the lamp
    /// above 50 C: then the lamp cool-down runs after the stream (see
    /// [`scan_moving`](Self::scan_moving)), which **moves the head**, and the stream's
    /// readings are still returned. A record count other than n + 1 is only logged.
    ///
    /// # Errors
    ///
    /// The stream's error ([`Instrument::scan_stationary`]);
    /// [`MeasurementError::StreamTooShort`](crate::error::MeasurementError::StreamTooShort)
    /// without a reading; the cool-down's error.
    pub(crate) fn scan_stationary<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        operator: &mut impl Operator,
        count: ReadingCount,
    ) -> Result<StampedStream, Error> {
        self.run_stream(instrument, operator, StreamRequest::Stationary(count))
    }

    /// `MS dx dy`: readings while the head **moves** by the row scan, stamped by the lamp
    /// clock. Guarded as [`Instrument::scan_moving`].
    ///
    /// Every reading's lamp timer is unwrapped: a new epoch starts at the first reading
    /// after the lamp changed state (`LM` changed, `LP 00`, the lamp-off event) and at the
    /// page start; a restart the driver did not cause is counted
    /// ([`unexpected_restarts`](Self::unexpected_restarts)).
    ///
    /// If the stream's header reports the lamp above [`LAMP_HOT`], the lamp cool-down runs
    /// after the stream: `XY` (the position to come back to), `ML 00`, `XY`, `MH +50 0`,
    /// then `MT` every 10 s until it reads [`LAMP_COOLED`] or less, with an abort check
    /// between polls, then `XY` and an `MH` back to the saved position if the head is
    /// elsewhere. **Moves the head.** The lamp stays on. It gives up after
    /// [`COOLDOWN_MAX_WAIT`] on the host clock. On any error the head is left where it is.
    /// The stream's readings are still returned. The cool-down has never run on the
    /// instrument.
    ///
    /// # Errors
    ///
    /// The stream's error; [`MeasurementError::StreamTooShort`](crate::error::MeasurementError::StreamTooShort)
    /// without a reading; [`CalibrationError::CooldownTimeout`]; an abort; a command's
    /// error in the cool-down.
    pub(crate) fn scan_moving<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        operator: &mut impl Operator,
        scan: RowScan,
    ) -> Result<StampedStream, Error> {
        self.run_stream(instrument, operator, StreamRequest::Moving(scan))
    }

    /// The single entry point of `CS` and `MS`: the stream, its records parsed, the lamp
    /// timer unwrapped, and the cool-down if the header says the lamp is hot.
    fn run_stream<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        operator: &mut impl Operator,
        request: StreamRequest,
    ) -> Result<StampedStream, Error> {
        let records: Vec<MeasurementRecord> = match request {
            StreamRequest::Stationary(count) => {
                let records = instrument.scan_stationary(count)?;
                if records.len() != usize::from(count.get()) + 1 {
                    debug!("dtp70: CS {} returned {} records", count.get(), records.len());
                }
                records
            }
            StreamRequest::Moving(scan) => instrument.scan_moving(scan)?,
        };
        let stream = MeasurementStream::from_records(&records)?;
        if instrument.take_lamp_epoch_pending() {
            self.timer.begin_epoch();
        }
        let samples = self.timer.stamp_all(&stream.readings);
        let temperature = stream.header.lamp_temperature;
        if temperature.get() > LAMP_HOT.get() {
            debug!("dtp70: lamp at {temperature} in a stream header");
            self.wait_for_lamp_to_cool(instrument, operator)?;
        }
        Ok(StampedStream { header: stream.header, samples })
    }

    /// The lamp cool-down (see [`scan_moving`](Self::scan_moving)). Nothing it sends runs
    /// a stream, so it cannot be entered again.
    fn wait_for_lamp_to_cool<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        operator: &mut impl Operator,
    ) -> Result<(), Error> {
        // The host clock in whole milliseconds, as the wait is timed.
        let start_ms = instrument.now().as_millis();
        self.info.cooldown_waits = self.info.cooldown_waits.saturating_add(1);
        info!("dtp70: lamp too warm, waiting for it to cool down");
        let saved = instrument.head_position()?;
        instrument.move_to_location(Location::Park)?;
        instrument.head_position()?;
        instrument.move_head_by(HeadMove::new(COOLDOWN_PARK_DX, YTicks::ZERO)?)?;
        let mut waited_ms: u128 = 0;
        loop {
            let temperature = instrument.lamp_temperature()?;
            debug!("dtp70: lamp {temperature} after {waited_ms} ms");
            if temperature.get() <= LAMP_COOLED.get() {
                break;
            }
            if waited_ms.saturating_add(COOLDOWN_POLL_INTERVAL.as_millis())
                > COOLDOWN_MAX_WAIT.as_millis()
            {
                debug!("dtp70: lamp still {temperature}, giving up after {waited_ms} ms");
                return Err(CalibrationError::CooldownTimeout.into());
            }
            check_abort(instrument, operator)?;
            instrument.sleep(COOLDOWN_POLL_INTERVAL);
            waited_ms = instrument.now().as_millis().saturating_sub(start_ms);
        }
        move_head_back(instrument, saved)
    }
}

/// Moves the head and paper back to a recorded position: `XY`, then one `MH` by the
/// difference unless the head is there already.
fn move_head_back<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    target: Position,
) -> Result<(), Error> {
    let position = instrument.head_position()?;
    if position == target {
        return Ok(());
    }
    let dx = XTicks::new(target.x.get().saturating_sub(position.x.get()));
    let dy = YTicks::new(target.y.get().saturating_sub(position.y.get()));
    instrument.move_head_by(HeadMove::new(dx, dy)?)
}

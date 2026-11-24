//! The lamp timer, unwrapped into a monotonic lamp time.
//!
//! Word 17 of a reading counts 5 ms units since the lamp last changed state, in 16 bits.
//! The lamp model and the warm-up rules need a time that keeps rising past 65,535 units
//! (327.7 s), so the driver unwraps it.

use crate::spectral::record::Reading;

/// Milliseconds in one unit of the lamp timer.
pub const MS_PER_UNIT: f64 = 5.0;

/// The range of the 16-bit lamp timer, in units: it counts 0 to 65,535 and wraps.
const WRAP_UNITS: f64 = 65_536.0;

/// A drop of the raw timer by more than this many units (half the range) is taken as a
/// wrap; a smaller drop is a restart. Assumed, not verified on the instrument: a wrap has
/// never been seen.
const HALF_WRAP_UNITS: u16 = 32_768;

/// Time since the lamp changed state, in 5 ms units, unwrapped. A mean of lamp times is a
/// lamp time too, so the value is a fraction of a unit.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct LampTime(f64);

impl LampTime {
    /// A lamp time of `units` units of 5 ms.
    #[must_use]
    pub const fn from_units(units: f64) -> Self {
        Self(units)
    }

    /// The time in units of 5 ms.
    #[must_use]
    pub const fn units(self) -> f64 {
        self.0
    }

    /// The time in milliseconds.
    #[must_use]
    pub fn milliseconds(self) -> f64 {
        MS_PER_UNIT * self.0
    }

    /// How long after `earlier` this time is, in milliseconds: `(self - earlier) * 5`.
    #[must_use]
    pub fn milliseconds_since(self, earlier: Self) -> f64 {
        (self.0 - earlier.0) * MS_PER_UNIT
    }
}

/// One reading with its unwrapped lamp time: the input of the conversion to reflectance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// The reading as the instrument sent it.
    pub reading: Reading,
    /// Its lamp timer, unwrapped.
    pub lamp_time: LampTime,
}

/// The unwrap of the lamp timer across the streams of a page.
///
/// The counter restarts when the lamp changes state, so a new epoch starts at the first
/// reading after the driver switched the lamp mode or the lamp off, after the instrument
/// reported the lamp off, and at a page start: the caller says so with
/// [`begin_epoch`](Self::begin_epoch). Within an epoch a drop of the raw value by more
/// than half the range is a wrap; any smaller drop is a restart the driver did not cause,
/// which is counted and fails the page.
///
/// The rule holds while less than 32,768 units (163.8 s) pass between two stamped
/// readings. A new timer is at the state of a counter whose last reading was 0.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LampTimer {
    last_raw: u16,
    wraps: u32,
    new_epoch_pending: bool,
    unexpected_restarts: u32,
}

impl LampTimer {
    /// A timer in its initial state, as at a page start before
    /// [`begin_epoch`](Self::begin_epoch).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The lamp changed state on purpose (or a page starts): the next reading starts a new
    /// epoch at its raw value.
    pub const fn begin_epoch(&mut self) {
        self.new_epoch_pending = true;
    }

    /// Restarts the count of unexpected restarts (at a page start).
    pub const fn clear_restarts(&mut self) {
        self.unexpected_restarts = 0;
    }

    /// Restarts the driver did not cause since the count was cleared.
    #[must_use]
    pub const fn unexpected_restarts(&self) -> u32 {
        self.unexpected_restarts
    }

    /// Unwraps one reading's timer, in stream order. Header records have no timer and are
    /// not stamped.
    pub fn stamp(&mut self, reading: Reading) -> Sample {
        let raw = reading.lamp_timer;
        if self.new_epoch_pending {
            self.new_epoch_pending = false;
            self.wraps = 0;
        } else if raw < self.last_raw {
            if self.last_raw - raw > HALF_WRAP_UNITS {
                self.wraps = self.wraps.saturating_add(1);
            } else {
                self.wraps = 0;
                self.unexpected_restarts = self.unexpected_restarts.saturating_add(1);
            }
        }
        self.last_raw = raw;
        let lamp_time = LampTime(f64::from(self.wraps) * WRAP_UNITS + f64::from(raw));
        Sample { reading, lamp_time }
    }

    /// Unwraps the readings of a stream, in order.
    pub fn stamp_all(&mut self, readings: &[Reading]) -> Vec<Sample> {
        readings.iter().map(|&reading| self.stamp(reading)).collect()
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::manual_midpoint,
    reason = "tests"
)]
mod tests {
    use super::*;
    use crate::spectral::test_data::READING_RECORD;

    fn reading_at(timer: u16) -> Reading {
        Reading { lamp_timer: timer, ..Reading::from_record(&READING_RECORD) }
    }

    fn times(timer: &mut LampTimer, raws: &[u16]) -> Vec<f64> {
        raws.iter().map(|&raw| timer.stamp(reading_at(raw)).lamp_time.units()).collect()
    }

    // The lamp timer rules are hand-made cases of measurement.md section 4.3 (the C
    // tests exercise them only through the replay of saved streams).

    #[test]
    fn rising_timer_passes_through() {
        let mut timer = LampTimer::new();
        // data-formats.md section 2: it rises by 2 per record at 100 readings/s.
        assert_eq!(times(&mut timer, &[61, 63, 65, 108]), [61.0, 63.0, 65.0, 108.0]);
        assert_eq!(timer.unexpected_restarts(), 0);
    }

    #[test]
    fn a_large_drop_is_a_wrap() {
        let mut timer = LampTimer::new();
        // 65,530 to 4 is a drop of 65,526 > 32,768: one wrap.
        assert_eq!(
            times(&mut timer, &[65_000, 65_530, 4, 6]),
            [65_000.0, 65_530.0, 65_540.0, 65_542.0]
        );
        // A second wrap adds another 65,536.
        assert_eq!(times(&mut timer, &[40_000, 9]), [65_536.0 + 40_000.0, 2.0 * 65_536.0 + 9.0]);
        assert_eq!(timer.unexpected_restarts(), 0);
    }

    #[test]
    fn a_drop_of_exactly_half_the_range_is_a_restart() {
        let mut timer = LampTimer::new();
        // 40,000 to 7,232 drops by 32,768, which is not more than half.
        assert_eq!(times(&mut timer, &[40_000, 7_232]), [40_000.0, 7_232.0]);
        assert_eq!(timer.unexpected_restarts(), 1);
        // One more than half is a wrap.
        let mut timer = LampTimer::new();
        assert_eq!(times(&mut timer, &[40_000, 7_231]), [40_000.0, 65_536.0 + 7_231.0]);
        assert_eq!(timer.unexpected_restarts(), 0);
    }

    #[test]
    fn a_small_drop_is_a_counted_restart_that_drops_the_base() {
        let mut timer = LampTimer::new();
        times(&mut timer, &[65_000, 5]); // one wrap
        assert_eq!(times(&mut timer, &[1_000]), [65_536.0 + 1_000.0]);
        // 500 after 1,000 is a drop of 500: a restart, so the base is lost.
        assert_eq!(times(&mut timer, &[500]), [500.0]);
        assert_eq!(timer.unexpected_restarts(), 1);
        timer.clear_restarts();
        assert_eq!(timer.unexpected_restarts(), 0);
    }

    #[test]
    fn a_new_epoch_starts_at_the_raw_value_without_a_restart() {
        let mut timer = LampTimer::new();
        times(&mut timer, &[65_000, 5, 1_000]); // one wrap, base 65,536
        // The lamp changed state on purpose: 100 after 1,000 would be a restart and 65,636
        // would be the time, but the epoch starts afresh at the raw value.
        timer.begin_epoch();
        assert_eq!(times(&mut timer, &[100, 102]), [100.0, 102.0]);
        assert_eq!(timer.unexpected_restarts(), 0);
        timer.begin_epoch();
        assert_eq!(times(&mut timer, &[10]), [10.0]);
        assert_eq!(timer.unexpected_restarts(), 0);
    }

    #[test]
    fn a_new_timer_starts_like_a_counter_that_last_read_zero() {
        let mut timer = LampTimer::new();
        assert_eq!(times(&mut timer, &[0]), [0.0]);
        assert_eq!(timer.unexpected_restarts(), 0);
    }

    #[test]
    fn stamping_a_stream_keeps_the_readings() {
        let mut timer = LampTimer::new();
        let readings = [reading_at(10), reading_at(12)];
        let samples = timer.stamp_all(&readings);
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[1].reading, readings[1]);
        assert_eq!(samples[1].lamp_time.units(), 12.0);
        assert_eq!(samples[1].lamp_time.milliseconds(), 60.0);
        assert_eq!(samples[1].lamp_time.milliseconds_since(samples[0].lamp_time), 10.0);
    }
}

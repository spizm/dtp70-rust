//! The simulated unit: its state, its firmware, and the time things happen at.
//!
//! A frame is carried out when it is written: the state moves on at once, and every frame
//! the instrument sends back is queued with the virtual time it becomes ready (the reply
//! after the command's latency and duration, the records of a stream one reading
//! interval apart). The host's reads wait for that time on the virtual clock.
//!
//! This module holds the unit's state and the test's view of it. The rest is in parts:
//! `exchange` (the host's writes and reads, carrying out a frame with what the injections
//! do, the button hold, happenings at a time), `allow_list` (the driver's command forms,
//! written out apart from its own types), `firmware` (parsing a command, queries, settings
//! and moves), `optics` (the lamp and what the measuring spot sees) and `streams` (the
//! three measurement streams and their records).

mod allow_list;
mod exchange;
mod firmware;
mod optics;
mod streams;

use std::collections::VecDeque;
use std::time::Duration;

use crate::protocol::command::{LampMode, LedState, Location};
use crate::transport::TransportError;
use crate::units::{XTicks, YTicks};

use super::config::{AlignmentStamps, Constants, Mechanics, Optics, Packets, Timing};
use super::fault::{Armed, Happening, UserAbortPeriod};
use super::recording::{Entry, Recording, Violation};
use super::sheet::Sheet;
use super::wire::{Output, Receiver};

/// The rollers.
#[derive(Debug, Clone, PartialEq)]
enum Grip {
    /// Open: no sheet held, Y 0.
    Open,
    /// Closed after `GP`, on this sheet (`None`: the feeder was empty).
    Closed(Option<Box<Sheet>>),
}

/// The lamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Lamp {
    on: bool,
    /// When it last changed state (the lamp timer and the drift count from here).
    changed_at: Duration,
    /// Lamp-on time before `changed_at`.
    on_time: Duration,
}

/// The 0x14 period after a hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AbortPeriod {
    Until(Duration),
    Commands(u32),
}

/// The extremes the mechanism reached through `MH`, `AS` and `MS`, and the reverse feeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Extremes {
    /// Lowest head X.
    pub min_x: Option<XTicks>,
    /// Highest head X.
    pub max_x: Option<XTicks>,
    /// Lowest paper Y.
    pub min_y: Option<YTicks>,
    /// Highest paper Y.
    pub max_y: Option<YTicks>,
    /// The longest single reverse feed, ticks.
    pub longest_reverse_feed: Option<YTicks>,
    /// Moves and scans that fed the paper backwards.
    pub reverse_feeds: u32,
}

impl Extremes {
    fn track(&mut self, head: HeadPosition) {
        let (x, y) = (XTicks::new(head.x), YTicks::new(head.y));
        self.min_x = Some(self.min_x.map_or(x, |min| min.min(x)));
        self.max_x = Some(self.max_x.map_or(x, |max| max.max(x)));
        self.min_y = Some(self.min_y.map_or(y, |min| min.min(y)));
        self.max_y = Some(self.max_y.map_or(y, |max| max.max(y)));
    }

    fn reverse(&mut self, dy: i32) {
        if dy < 0 {
            let feed = YTicks::new(dy.saturating_neg());
            self.longest_reverse_feed =
                Some(self.longest_reverse_feed.map_or(feed, |max| max.max(feed)));
            self.reverse_feeds = self.reverse_feeds.saturating_add(1);
        }
    }
}

/// A head position in whole ticks as the firmware counts it: head X and paper Y. The
/// simulation's own, apart from the driver's `Position`, as the allow list is apart from
/// the driver's command types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct HeadPosition {
    x: i32,
    y: i32,
}

/// The rollers of the paper feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rollers {
    /// Open: no sheet held, Y 0.
    Open,
    /// Closed by `GP` on an empty feeder.
    GrippingNothing,
    /// Closed by `GP` on a sheet.
    GrippingSheet,
}

/// What the simulated unit is doing, as a test sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitState {
    /// The virtual time.
    pub now: Duration,
    /// Head X.
    pub x: XTicks,
    /// Paper Y.
    pub y: YTicks,
    /// The fixed location the head is at, if it was put there with `ML` and has not
    /// moved since.
    pub location: Option<Location>,
    /// The rollers.
    pub rollers: Rollers,
    /// Sheets the feeder still offers (the last one repeats).
    pub sheets_in_feeder: usize,
    /// Whether the lamp is on.
    pub lamp_on: bool,
    /// The lamp mode, `LM`.
    pub lamp_mode: LampMode,
    /// The head speed, `HS`, ticks/s.
    pub head_speed: u16,
    /// The sample rate, `SR`, readings/s.
    pub sample_rate: u16,
    /// The LED.
    pub led: LedState,
    /// Whether commands are being answered 0x14 after a hold.
    pub answering_user_abort: bool,
    /// Whether the firmware lost the framing for good (only a power cycle would help).
    pub wedged: bool,
    /// Frames received whole.
    pub frames_received: u32,
    /// Reads that timed out.
    pub read_timeouts: u32,
}

/// A count rounded half away from zero into the u16 range.
fn count_u16(value: f64) -> u16 {
    let rounded = value.round();
    if rounded.is_nan() {
        return 0;
    }
    // Clamped into the u16 range just here.
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped")]
    let count = rounded.clamp(0.0, f64::from(u16::MAX)) as u16;
    count
}

/// A value rounded half away from zero into the i32 range.
fn round_i32(value: f64) -> i32 {
    let rounded = value.round();
    if rounded.is_nan() {
        return 0;
    }
    // Clamped into the i32 range just here.
    #[expect(clippy::cast_possible_truncation, reason = "clamped")]
    let whole = rounded.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
    whole
}

/// A position as the 16-bit field of a reply or record, saturated.
fn i16_bytes(value: i32) -> [u8; 2] {
    let value = i16::try_from(value).unwrap_or(if value < 0 { i16::MIN } else { i16::MAX });
    value.to_be_bytes()
}

/// A duration of `seconds`, zero if negative or not finite.
fn seconds(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds).unwrap_or(Duration::ZERO)
}

/// The simulated unit.
#[derive(Debug, Clone)]
pub(crate) struct Unit {
    pub(crate) constants: Constants,
    pub(crate) optics: Optics,
    pub(crate) mechanics: Mechanics,
    pub(crate) timing: Timing,
    pub(crate) packets: Packets,
    pub(crate) alignment_stamps: AlignmentStamps,

    now: Duration,
    /// When the last frame of the command being carried out is ready.
    busy_until: Duration,
    head: HeadPosition,
    location: Option<Location>,
    feeder: Vec<Sheet>,
    next_sheet: usize,
    grip: Grip,
    lamp: Lamp,
    head_speed: u16,
    sample_rate: u16,
    lamp_mode: u8,
    led: LedState,
    temperatures: VecDeque<u16>,
    abort_period: Option<AbortPeriod>,
    wedged: bool,
    receiver: Receiver,
    output: Output,
    read_error: Option<TransportError>,
    armed: Vec<Armed>,
    scheduled: Vec<(Duration, Happening)>,
    recording: Recording,
    violations: Vec<Violation>,
    extremes: Extremes,
    read_timeouts: u32,
    frames_received: u32,
}

/// The configuration a unit is built from.
#[derive(Debug, Clone)]
pub(crate) struct UnitConfig {
    pub(crate) constants: Constants,
    pub(crate) optics: Optics,
    pub(crate) mechanics: Mechanics,
    pub(crate) timing: Timing,
    pub(crate) packets: Packets,
    pub(crate) alignment_stamps: AlignmentStamps,
    pub(crate) feeder: Vec<Sheet>,
    pub(crate) gripped: Option<Sheet>,
}

impl Unit {
    /// A unit just switched on: power-on settings (`HS` 1000, `SR` 100, `LM` 1, LED
    /// idle), the lamp off, the head at 0, 0, at virtual time 0.
    pub(crate) fn new(config: UnitConfig) -> Self {
        let (grip, y) = match config.gripped {
            Some(sheet) => (Grip::Closed(Some(Box::new(sheet))), config.mechanics.grip_y.get()),
            None => (Grip::Open, 0),
        };
        Self {
            constants: config.constants,
            optics: config.optics,
            mechanics: config.mechanics,
            timing: config.timing,
            packets: config.packets,
            alignment_stamps: config.alignment_stamps,
            now: Duration::ZERO,
            busy_until: Duration::ZERO,
            head: HeadPosition { x: 0, y },
            location: None,
            feeder: config.feeder,
            next_sheet: 0,
            grip,
            lamp: Lamp { on: false, changed_at: Duration::ZERO, on_time: Duration::ZERO },
            head_speed: 1000,
            sample_rate: 100,
            lamp_mode: 1,
            led: LedState::Idle,
            temperatures: VecDeque::new(),
            abort_period: None,
            wedged: false,
            receiver: Receiver::default(),
            output: Output::default(),
            read_error: None,
            armed: Vec::new(),
            scheduled: Vec::new(),
            recording: Recording::default(),
            violations: Vec::new(),
            extremes: Extremes::default(),
            read_timeouts: 0,
            frames_received: 0,
        }
    }

    // -----------------------------------------------------------------------------------
    // The test's view and controls

    pub(crate) fn state(&self) -> UnitState {
        UnitState {
            now: self.now,
            x: XTicks::new(self.head.x),
            y: YTicks::new(self.head.y),
            location: self.location,
            rollers: match self.grip {
                Grip::Open => Rollers::Open,
                Grip::Closed(None) => Rollers::GrippingNothing,
                Grip::Closed(Some(_)) => Rollers::GrippingSheet,
            },
            sheets_in_feeder: self
                .feeder
                .len()
                .saturating_sub(self.next_sheet)
                .max(usize::from(!self.feeder.is_empty())),
            lamp_on: self.lamp.on,
            lamp_mode: if self.lamp_mode == 0 { LampMode::Off } else { LampMode::On },
            head_speed: self.head_speed,
            sample_rate: self.sample_rate,
            led: self.led,
            answering_user_abort: self.abort_period.is_some(),
            wedged: self.wedged,
            frames_received: self.frames_received,
            read_timeouts: self.read_timeouts,
        }
    }

    pub(crate) const fn now(&self) -> Duration {
        self.now
    }

    pub(crate) fn sleep(&mut self, duration: Duration) {
        self.now = self.now.saturating_add(duration);
        self.recording.push(Entry::Wait(duration));
    }

    pub(crate) fn annotate(&mut self, text: String) {
        self.recording.push(Entry::Note(text));
    }

    pub(crate) const fn recording(&self) -> &Recording {
        &self.recording
    }

    pub(crate) fn clear_recording(&mut self) {
        self.recording = Recording::default();
    }

    pub(crate) fn violations(&self) -> &[Violation] {
        &self.violations
    }

    pub(crate) const fn extremes(&self) -> Extremes {
        self.extremes
    }

    pub(crate) fn arm(&mut self, armed: Armed) {
        self.armed.push(armed);
    }

    pub(crate) fn disarm_all(&mut self) {
        self.armed.clear();
    }

    pub(crate) fn schedule(&mut self, at: Duration, happening: Happening) {
        self.scheduled.push((at, happening));
        self.scheduled.sort_by_key(|(at, _)| *at);
    }

    /// Queues bytes for the host as they are, ready now.
    pub(crate) fn queue_raw(&mut self, bytes: Vec<u8>) {
        self.output.push(self.now, bytes);
    }

    pub(crate) fn start_user_abort_period(&mut self, period: UserAbortPeriod) {
        self.begin_abort_period(period, self.now);
    }

    pub(crate) fn queue_lamp_temperatures(&mut self, counts: &[u16]) {
        self.temperatures.extend(counts);
    }

    pub(crate) fn load_feeder(&mut self, sheets: Vec<Sheet>) {
        self.feeder = sheets;
        self.next_sheet = 0;
    }

    pub(crate) fn gripped_sheet(&self) -> Option<&Sheet> {
        match &self.grip {
            Grip::Closed(sheet) => sheet.as_deref(),
            Grip::Open => None,
        }
    }

    pub(crate) fn gripped_sheet_mut(&mut self) -> Option<&mut Sheet> {
        match &mut self.grip {
            Grip::Closed(sheet) => sheet.as_deref_mut(),
            Grip::Open => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions_saturate() {
        assert_eq!(count_u16(-3.0), 0);
        assert_eq!(count_u16(70_000.0), u16::MAX);
        assert_eq!(count_u16(2.5), 3);
        assert_eq!(round_i32(-2.5), -3);
        assert_eq!(i16_bytes(40_000), i16::MAX.to_be_bytes());
        assert_eq!(seconds(-1.0), Duration::ZERO);
    }
}

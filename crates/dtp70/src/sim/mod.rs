//! A simulated DTP70 for device-free tests.
//!
//! [`SimulatedInstrument`] answers on the wire, in frames and packets, as the unit does:
//! the identity and factory constants, the settings, grip and eject, head moves, the lamp
//! with its timer, drift and temperature, the LED, the button, the events, and the three
//! measurement streams rendered from a printed [`Sheet`] seen through the 3.4 mm aperture.
//! Time is virtual: [`Clock::sleep`] advances it, every command takes its simulated time,
//! and a read waits on the virtual clock for the frame it gets; nothing really sleeps.
//! It records every frame it receives ([`Recording`], with the reference sequence's text
//! format), notes every frame the driver must never send ([`Violation`]), and can inject
//! faults ([`Injection`], armed with a [`Trigger`]).
//!
//! # One instrument, three handles
//!
//! The driver takes a [`Transport`] and a [`Clock`] by value, and the test must keep a way
//! to inspect and steer the instrument while the driver owns them. So
//! `SimulatedInstrument` is a cheap handle to one shared unit: clone it, give one clone to
//! the driver as the transport and one as the clock, and keep one. The unit sits in an
//! `Rc<RefCell<..>>`: the one place in the crate with interior mutability, needed because
//! the three handles must see one state, and safe because everything runs on the test's
//! thread and no borrow outlives a method call (the handle is neither `Send` nor `Sync`).
//!
//! ```
//! use dtp70::sim::SimulatedInstrument;
//! use dtp70::{Instrument, SheetAtStart};
//!
//! let sim = SimulatedInstrument::new();
//! let mut instrument = Instrument::new(sim.clone(), sim.clone(), SheetAtStart::NotGripped);
//! assert_eq!(instrument.model_name().unwrap().to_display_string(), "DTP70");
//! assert_eq!(sim.recording().command_texts(), ["MN"]);
//! ```
//!
//! # Fidelity
//!
//! By default the simulated unit is in its reference configuration, the one the golden
//! sequences of `tests/fixtures/` (`letter-sequence.txt`, `letter-replay.txt`,
//! `golden-sequences.txt`) were recorded with: its constants, chart, sheet placement,
//! optics and times. Where the reference configuration differs from the unit, the
//! field's documentation says so. Where the firmware's behaviour is known from the unit
//! and the reference read does not depend on it, the simulation follows the unit: event 6
//! right behind every reply and stream; an `AS`
//! lights the lamp whatever the lamp mode; a hold answers a pending command 0x14 after
//! 4.8 s of silence, with event 4 in front and event 5 behind; a lone 0x0D is answered on
//! id 0x0D with status 0x01; a frame out of step wedges the firmware for good. Options
//! give the unit's alignment stamps ([`AlignmentStamps::FirstStep`]) and timing
//! ([`Timing::unit`]).

mod config;
mod fault;
mod recording;
mod sheet;
mod unit;
mod wire;

/// The frame builders, for the in-crate tests' scripted replies.
#[cfg(test)]
pub(crate) use wire::{event, frame};

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

pub use config::{
    AlignmentStamps, BLOB_BYTES, Constants, DiagonalMoves, MATRIX_OFFSET, Mechanics, Optics,
    Packets, Timing,
};
pub use fault::{
    EventPlacement, Happening, HoldTiming, Injection, Matcher, Trigger, UserAbortPeriod,
};
pub use recording::{Entry, ReceivedCommand, Recording, Violation, ViolationKind};
pub use sheet::{
    A4_LENGTH_MM, A4_WIDTH_MM, BAR_REFLECTANCE, LETTER_LENGTH_MM, LETTER_WIDTH_MM, Placement,
    PrintedChart, Reflectance, Sheet, default_paper, synthetic_patch,
};
pub use unit::{Extremes, Rollers, UnitState};

use crate::instrument::Instrument;
use crate::mechanism::SheetAtStart;
use crate::transport::{Clock, PACKET_SIZE, Transport, TransportError};

use fault::Armed;
use unit::{Unit, UnitConfig};

/// Longest reverse feed of one move the driver allows, mm (its guards' limit).
const MAX_REVERSE_FEED_MM: f64 = 20.0;

/// The X range the driver commands, ticks (its guards' limits).
const DRIVER_X_RANGE: std::ops::RangeInclusive<i32> = -10..=940;

/// A handle to a simulated DTP70: the transport, the clock and the test's view of it.
/// Clones share one instrument.
#[derive(Clone)]
pub struct SimulatedInstrument {
    unit: Rc<RefCell<Unit>>,
}

impl fmt::Debug for SimulatedInstrument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimulatedInstrument").field("state", &self.state()).finish_non_exhaustive()
    }
}

impl Default for SimulatedInstrument {
    fn default() -> Self {
        Self::new()
    }
}

impl SimulatedInstrument {
    /// The default unit (see [`SimulatedInstrumentBuilder`]).
    #[must_use]
    pub fn new() -> Self {
        Self::builder().build()
    }

    /// A builder for a unit other than the default.
    #[must_use]
    pub fn builder() -> SimulatedInstrumentBuilder {
        SimulatedInstrumentBuilder::default()
    }

    /// A driver session on this instrument (both transport and clock are this
    /// instrument).
    #[must_use]
    pub fn instrument(&self, sheet: SheetAtStart) -> Instrument<Self, Self> {
        Instrument::new(self.clone(), self.clone(), sheet)
    }

    fn with<R>(&self, f: impl FnOnce(&Unit) -> R) -> R {
        f(&self.unit.borrow())
    }

    fn with_mut<R>(&self, f: impl FnOnce(&mut Unit) -> R) -> R {
        f(&mut self.unit.borrow_mut())
    }

    // -----------------------------------------------------------------------------------
    // Inspection

    /// What the unit is doing now.
    #[must_use]
    pub fn state(&self) -> UnitState {
        self.with(Unit::state)
    }

    /// The virtual time.
    #[must_use]
    pub fn now(&self) -> Duration {
        self.with(Unit::now)
    }

    /// Everything received so far, with the sleeps and the notes.
    #[must_use]
    pub fn recording(&self) -> Recording {
        self.with(|unit| unit.recording().clone())
    }

    /// Forgets the recording (the numbering of frames goes on).
    pub fn clear_recording(&self) {
        self.with_mut(Unit::clear_recording);
    }

    /// Adds a note to the recording (`# text` in the sequence lines): a phase of the
    /// driver, say.
    pub fn annotate(&self, text: impl Into<String>) {
        self.with_mut(|unit| unit.annotate(text.into()));
    }

    /// The frames and bytes received that the driver must never send. A test of the
    /// driver expects none.
    #[must_use]
    pub fn violations(&self) -> Vec<Violation> {
        self.with(|unit| unit.violations().to_vec())
    }

    /// The extremes the head and paper reached through moves and scans.
    #[must_use]
    pub fn extremes(&self) -> Extremes {
        self.with(Unit::extremes)
    }

    /// Forgets the extremes.
    pub fn reset_extremes(&self) {
        self.with_mut(Unit::reset_extremes);
    }

    /// Checks the extremes against the driver's guards: no reverse feed longer than
    /// 20 mm, Y never below the grip position, X within -10 to 940 ticks. Returns each
    /// breach in words (none when the moves were all inside).
    #[must_use]
    pub fn breaches_of_guards(&self) -> Vec<String> {
        self.with(|unit| {
            let extremes = unit.extremes();
            let mut breaches = Vec::new();
            let max_reverse = (MAX_REVERSE_FEED_MM / unit.mechanics.y_mm_per_tick).floor();
            if let Some(feed) = extremes.longest_reverse_feed
                && f64::from(feed.get()) > max_reverse
            {
                breaches.push(format!("a reverse feed of {feed}, above {max_reverse}"));
            }
            if let Some(min_y) = extremes.min_y
                && min_y.get() < unit.mechanics.grip_y
            {
                breaches.push(format!("Y went down to {min_y}, below the grip position"));
            }
            for x in [extremes.min_x, extremes.max_x].into_iter().flatten() {
                if !DRIVER_X_RANGE.contains(&x.get()) {
                    breaches.push(format!("X reached {x}, outside -10..=940"));
                }
            }
            breaches
        })
    }

    /// The sheet the rollers hold, as it lies now (after any slip).
    #[must_use]
    pub fn gripped_sheet(&self) -> Option<Sheet> {
        self.with(|unit| unit.gripped_sheet().cloned())
    }

    // -----------------------------------------------------------------------------------
    // Steering

    /// Arms `injection` for the commands `trigger` matches.
    pub fn inject(&self, trigger: Trigger, injection: Injection) {
        self.with_mut(|unit| unit.arm(Armed::new(trigger, injection)));
    }

    /// Disarms every injection.
    pub fn clear_injections(&self) {
        self.with_mut(Unit::disarm_all);
    }

    /// Schedules a happening at virtual time `at` (it takes effect between commands).
    pub fn schedule(&self, at: Duration, happening: Happening) {
        self.with_mut(|unit| unit.schedule(at, happening));
    }

    /// Queues a frame for the host, ready now, ahead of anything a later command sends: a
    /// stale reply left by an earlier session, say.
    pub fn queue_frame(&self, reply_id: u8, status: u8, payload: &[u8]) {
        self.with_mut(|unit| unit.queue_raw(wire::frame(reply_id, status, payload)));
    }

    /// Queues raw bytes for the host, ready now (a partial or malformed frame).
    pub fn queue_raw(&self, bytes: &[u8]) {
        self.with_mut(|unit| unit.queue_raw(bytes.to_vec()));
    }

    /// Answers commands with 0x14 for `period` from now, as within a hold's period.
    pub fn start_user_abort_period(&self, period: UserAbortPeriod) {
        self.with_mut(|unit| unit.start_user_abort_period(period));
    }

    /// Queues `MT` replies (counts of 0.0625 C), answered in order before the constant.
    pub fn queue_lamp_temperatures(&self, counts: &[u16]) {
        self.with_mut(|unit| unit.queue_lamp_temperatures(counts));
    }

    /// Changes the factory data.
    pub fn update_constants(&self, f: impl FnOnce(&mut Constants)) {
        self.with_mut(|unit| f(&mut unit.constants));
    }

    /// Changes the optics.
    pub fn update_optics(&self, f: impl FnOnce(&mut Optics)) {
        self.with_mut(|unit| f(&mut unit.optics));
    }

    /// Changes the mechanics.
    pub fn update_mechanics(&self, f: impl FnOnce(&mut Mechanics)) {
        self.with_mut(|unit| f(&mut unit.mechanics));
    }

    /// Changes the timing.
    pub fn set_timing(&self, timing: Timing) {
        self.with_mut(|unit| unit.timing = timing);
    }

    /// Fills the feeder: each `GP` takes the next sheet, the last one repeats; an empty
    /// feeder grips nothing.
    pub fn load_feeder(&self, sheets: Vec<Sheet>) {
        self.with_mut(|unit| unit.load_feeder(sheets));
    }

    /// Changes the gripped sheet (its chart, its placement). Returns whether a sheet is
    /// gripped.
    pub fn update_gripped_sheet(&self, f: impl FnOnce(&mut Sheet)) -> bool {
        self.with_mut(|unit| unit.gripped_sheet_mut().map(f).is_some())
    }
}

impl Transport for SimulatedInstrument {
    fn write(&mut self, frame: &[u8], _timeout: Duration) -> Result<(), TransportError> {
        self.with_mut(|unit| unit.write(frame))
    }

    fn read_packet(
        &mut self,
        packet: &mut [u8; PACKET_SIZE],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        self.with_mut(|unit| unit.read_packet(packet, timeout))
    }
}

impl Clock for SimulatedInstrument {
    fn now(&self) -> Duration {
        self.with(Unit::now)
    }

    /// Advances the virtual time and records the wait.
    fn sleep(&mut self, duration: Duration) {
        self.with_mut(|unit| unit.sleep(duration));
    }
}

/// Builds a [`SimulatedInstrument`].
///
/// The default is the reference configuration, the one `tests/fixtures/letter-sequence.txt`
/// was recorded with: its constants, optics and times, the Letter calibration sheet in
/// the feeder at carriage X 21.2 mm and
/// Y 1.4 mm, square, nothing gripped, the lamp off, the power-on settings (`HS` 1000,
/// `SR` 100, `LM` 1, LED idle), packed packets, alignment records stamped from the start.
#[derive(Debug, Clone)]
pub struct SimulatedInstrumentBuilder {
    config: UnitConfig,
}

impl Default for SimulatedInstrumentBuilder {
    fn default() -> Self {
        Self {
            config: UnitConfig {
                constants: Constants::default(),
                optics: Optics::default(),
                mechanics: Mechanics::default(),
                timing: Timing::default(),
                packets: Packets::default(),
                alignment_stamps: AlignmentStamps::default(),
                feeder: vec![Sheet::letter_calibration()],
                gripped: None,
            },
        }
    }
}

impl SimulatedInstrumentBuilder {
    /// The factory data.
    #[must_use]
    pub fn constants(mut self, constants: Constants) -> Self {
        self.config.constants = constants;
        self
    }

    /// The optics.
    #[must_use]
    pub fn optics(mut self, optics: Optics) -> Self {
        self.config.optics = optics;
        self
    }

    /// The mechanics.
    #[must_use]
    pub const fn mechanics(mut self, mechanics: Mechanics) -> Self {
        self.config.mechanics = mechanics;
        self
    }

    /// The timing.
    #[must_use]
    pub const fn timing(mut self, timing: Timing) -> Self {
        self.config.timing = timing;
        self
    }

    /// How output is cut into packets.
    #[must_use]
    pub const fn packets(mut self, packets: Packets) -> Self {
        self.config.packets = packets;
        self
    }

    /// How alignment records are stamped.
    #[must_use]
    pub const fn alignment_stamps(mut self, stamps: AlignmentStamps) -> Self {
        self.config.alignment_stamps = stamps;
        self
    }

    /// One sheet in the feeder (every `GP` grips it).
    #[must_use]
    pub fn sheet(mut self, sheet: Sheet) -> Self {
        self.config.feeder = vec![sheet];
        self
    }

    /// Sheets in the feeder: each `GP` takes the next, the last one repeats.
    #[must_use]
    pub fn feeder(mut self, sheets: Vec<Sheet>) -> Self {
        self.config.feeder = sheets;
        self
    }

    /// No sheet in the feeder: a `GP` grips nothing.
    #[must_use]
    pub fn empty_feeder(mut self) -> Self {
        self.config.feeder.clear();
        self
    }

    /// The rollers hold `sheet` at power-on (an earlier session left it gripped), at the
    /// grip position.
    #[must_use]
    pub fn gripped(mut self, sheet: Sheet) -> Self {
        self.config.gripped = Some(sheet);
        self
    }

    /// The simulated instrument.
    #[must_use]
    pub fn build(self) -> SimulatedInstrument {
        SimulatedInstrument { unit: Rc::new(RefCell::new(Unit::new(self.config))) }
    }
}

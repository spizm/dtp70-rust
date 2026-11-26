//! What the driver knows about the mechanism, and the guards on moves and scans.
//!
//! [`Mechanism`] is the driver's record of the head, the sheet, the lamp and the tracked
//! settings, kept from the replies alone and from the events that change them. The
//! guards ([`Mechanism::check`]) decide from this record, never from the instrument,
//! whether a move or scan may be sent; the bookkeeping (`apply_reply` and friends,
//! internal to the crate: only the instrument keeps the record) updates it after every
//! reply, successful or not. Pure: no I/O.
//!
//! The guards are safety rules of the driver; the instrument itself enforces none of them
//! except its X stop.
//!
//! This module holds the record and its types; the guards and the travel limits are in
//! `guards`, the bookkeeping in `bookkeeping`.

mod bookkeeping;
mod guards;
#[cfg(test)]
mod tests;

pub(crate) use bookkeeping::Outcome;
pub use guards::{Busy, Refusal};
pub(crate) use guards::{
    MAX_SKEW_DEG, X_MAX, X_MIN, x_outside_travel_after_move, x_travel_after_move,
};

use crate::protocol::command::{LampMode, Location, SampleRate};
use crate::units::{HeadSpeed, ScaleFactors, XTicks, YTicks};

/// Where the head is, as far as the driver knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HeadPosition {
    /// Not known: no `XY` since the last command that may have moved the head somewhere
    /// the driver cannot compute. Every move and scan is refused until an `XY`.
    #[default]
    Unknown,
    /// Known from an `XY`, plus the relative moves since.
    Known {
        /// Head X.
        x: XTicks,
        /// Paper Y.
        y: YTicks,
        /// Ticks the head may be off this position in X or Y: one per diagonal `MH`
        /// since the `XY` (such a move can end a tick off). Narrows every limit.
        uncertainty: u32,
    },
}

/// The lowest Y a move may reach on the held sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum YFloor {
    /// Not known: every reverse move is refused.
    #[default]
    Unknown,
    /// `GP` gripped the sheet: the next `XY` sets the floor.
    Pending,
    /// Where `GP` left the sheet (274 ticks on the unit).
    At(YTicks),
}

/// The bounds of a sheet that is, or may be, gripped: the lowest and highest Y a move may
/// reach on it, and whether a chart was read on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SheetBounds {
    /// The lowest Y a move may reach.
    pub floor: YFloor,
    /// The highest Y a move may reach, set from the chart; `None` refuses every forward
    /// move.
    pub ceiling: Option<YTicks>,
    /// Whether a chart read succeeded on this sheet.
    pub read: bool,
}

/// The sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sheet {
    /// No sheet is gripped.
    Out,
    /// A sheet is, or may be, gripped: `GP` answered (or failed with a status other than
    /// "aborted by user"), or nothing is known at a session start, and no `EP` succeeded
    /// and no button hold came since.
    Held(SheetBounds),
    /// Every `EP` of the last eject failed: a sheet may still be gripped, but not by a
    /// page's own `GP`, so the next page ejects again before it grips.
    EjectFailed,
}

impl Sheet {
    /// Whether a sheet is, or may be, gripped.
    #[must_use]
    pub const fn is_held(&self) -> bool {
        !matches!(self, Self::Out)
    }
}

/// How the session starts with respect to the sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SheetAtStart {
    /// An earlier session may have left a sheet gripped: it is recorded as held, so a
    /// close before the initialisation ejects (the default).
    MayBeGripped,
    /// The caller says no sheet is in the instrument.
    NotGripped,
}

/// Whether the head may be at the optics cleaning position (`ML 04`), as far as this
/// session knows. A session does not know where an earlier one left the head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CleaningPosition {
    /// No `ML 04` has been sent in this session since the last `ML 00` answered (or
    /// since the session started).
    #[default]
    NotSent,
    /// An `ML 04` was answered, or failed with a status (it may have moved the head),
    /// and no `ML 00` has been answered since. Only queries and settings, `ML 00` and
    /// `ML 04` are sent until an `ML 00` is answered.
    MayBeThere,
}

/// The lamp, as far as the driver knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Lamp {
    /// Off: no scan lit it since the last `LP 00` or button hold.
    #[default]
    Off,
    /// May be on: a `CS` or `MS` with the lamp mode not off, or any `AS`.
    MayBeOn,
}

/// A setting's value as the instrument holds it: one the driver sets, or another value
/// the instrument reported when it was read (the driver never sets one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Setting<T> {
    /// A value the driver sets.
    Known(T),
    /// A value outside those the driver sets, as the query answered it.
    OutOfRange(u16),
}

impl Setting<HeadSpeed> {
    /// The head speed `HS` reported, ticks/s.
    #[must_use]
    pub fn reported(ticks_per_second: u16) -> Self {
        HeadSpeed::new(ticks_per_second).map_or(Self::OutOfRange(ticks_per_second), Self::Known)
    }

    /// The speed, ticks/s.
    #[must_use]
    pub const fn ticks_per_second(self) -> u16 {
        match self {
            Self::Known(speed) => speed.ticks_per_second(),
            Self::OutOfRange(value) => value,
        }
    }
}

impl Setting<LampMode> {
    /// The lamp mode `LM` reported.
    #[must_use]
    pub fn reported(byte: u8) -> Self {
        match byte {
            0 => Self::Known(LampMode::Off),
            1 => Self::Known(LampMode::On),
            other => Self::OutOfRange(u16::from(other)),
        }
    }
}

impl Setting<SampleRate> {
    /// The sample rate `SR` reported, readings/s.
    #[must_use]
    pub fn reported(readings_per_second: u16) -> Self {
        if readings_per_second == SampleRate::PerSecond100.readings_per_second() {
            Self::Known(SampleRate::PerSecond100)
        } else {
            Self::OutOfRange(readings_per_second)
        }
    }

    /// The rate, readings/s.
    #[must_use]
    pub const fn readings_per_second(self) -> u16 {
        match self {
            Self::Known(rate) => rate.readings_per_second(),
            Self::OutOfRange(value) => value,
        }
    }
}

/// The settings the driver tracks instead of reading them back, as the instrument holds
/// them: `None` when not known (at a session start, after a failed set, after `MR` and
/// after a button hold). The driver is the instrument's only client, so a value it set
/// stays until it changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TrackedSettings {
    /// `HS`.
    pub head_speed: Option<Setting<HeadSpeed>>,
    /// `LM`.
    pub lamp_mode: Option<Setting<LampMode>>,
    /// `SR`.
    pub sample_rate: Option<Setting<SampleRate>>,
}

/// The driver's record of the mechanism. Created at a session start, when nothing is
/// known.
#[derive(Debug, Clone, PartialEq)]
pub struct Mechanism {
    position: HeadPosition,
    location: Option<Location>,
    cleaning: CleaningPosition,
    sheet: Sheet,
    lamp: Lamp,
    lamp_epoch_pending: bool,
    reverse_moves_allowed: bool,
    settings: TrackedSettings,
    scale: ScaleFactors,
    lamp_off_events_in_read: u32,
}

impl Mechanism {
    /// The record at a session start: position, lamp and settings unknown or off, the
    /// nominal scale, and the sheet as the caller says.
    #[must_use]
    pub fn new(sheet: SheetAtStart) -> Self {
        Self {
            position: HeadPosition::Unknown,
            location: None,
            cleaning: CleaningPosition::NotSent,
            sheet: match sheet {
                SheetAtStart::MayBeGripped => Sheet::Held(SheetBounds::default()),
                SheetAtStart::NotGripped => Sheet::Out,
            },
            lamp: Lamp::Off,
            lamp_epoch_pending: false,
            reverse_moves_allowed: false,
            settings: TrackedSettings::default(),
            scale: ScaleFactors::NOMINAL,
            lamp_off_events_in_read: 0,
        }
    }

    // -----------------------------------------------------------------------------------
    // The record

    /// The head position.
    #[must_use]
    pub const fn position(&self) -> HeadPosition {
        self.position
    }

    /// The fixed location the last `ML` took the head to, if nothing has moved it since.
    #[must_use]
    pub const fn location(&self) -> Option<Location> {
        self.location
    }

    /// Whether the head may be at the optics cleaning position (`ML 04`).
    #[must_use]
    pub const fn cleaning_position(&self) -> CleaningPosition {
        self.cleaning
    }

    /// The sheet.
    #[must_use]
    pub const fn sheet(&self) -> Sheet {
        self.sheet
    }

    /// The lowest Y a move may reach, if known.
    #[must_use]
    pub const fn y_floor(&self) -> Option<YTicks> {
        match self.sheet {
            Sheet::Held(SheetBounds { floor: YFloor::At(floor), .. }) => Some(floor),
            _ => None,
        }
    }

    /// The highest Y a move may reach, if a chart set one.
    #[must_use]
    pub const fn y_ceiling(&self) -> Option<YTicks> {
        match self.sheet {
            Sheet::Held(SheetBounds { ceiling, .. }) => ceiling,
            _ => None,
        }
    }

    /// The lamp.
    #[must_use]
    pub const fn lamp(&self) -> Lamp {
        self.lamp
    }

    /// Whether the lamp changed state on purpose (`LP 00`, a change of `LM`) or went off
    /// (event 5) since the flag was last taken: the lamp timer starts a new epoch.
    #[must_use]
    pub const fn lamp_epoch_pending(&self) -> bool {
        self.lamp_epoch_pending
    }

    /// Takes the lamp epoch flag, clearing it.
    pub(crate) const fn take_lamp_epoch_pending(&mut self) -> bool {
        std::mem::replace(&mut self.lamp_epoch_pending, false)
    }

    /// Lamp-off events (token 5) seen while reverse moves were allowed (inside a sheet
    /// read) since the count was last taken.
    #[must_use]
    pub const fn lamp_off_events_in_read(&self) -> u32 {
        self.lamp_off_events_in_read
    }

    /// Whether the lamp went off (event 5) inside the sheet read since the count was last
    /// taken (at the page start and by each full calibration): a row then starts with a
    /// full calibration if the lamp mode is on.
    #[must_use]
    pub const fn lamp_went_off_in_read(&self) -> bool {
        self.lamp_off_events_in_read > 0
    }

    /// Takes the count of lamp-off events in a sheet read, clearing it.
    pub(crate) const fn take_lamp_off_events_in_read(&mut self) -> u32 {
        std::mem::replace(&mut self.lamp_off_events_in_read, 0)
    }

    /// Whether reverse feeds and diagonal row scans are allowed: only inside a sheet
    /// read.
    #[must_use]
    pub const fn reverse_moves_allowed(&self) -> bool {
        self.reverse_moves_allowed
    }

    /// The tracked settings.
    #[must_use]
    pub const fn settings(&self) -> TrackedSettings {
        self.settings
    }

    /// The scale the guards use: the instrument's `SF` once loaded, nominal until then.
    #[must_use]
    pub const fn scale(&self) -> ScaleFactors {
        self.scale
    }

    // -----------------------------------------------------------------------------------
    // What the layers above set

    /// Uses the instrument's scale factors for the guards from now on.
    pub(crate) const fn set_scale(&mut self, scale: ScaleFactors) {
        self.scale = scale;
    }

    /// Allows or forbids reverse feeds and diagonal row scans (on for a sheet read only).
    pub(crate) const fn set_reverse_moves_allowed(&mut self, allowed: bool) {
        self.reverse_moves_allowed = allowed;
    }

    /// Sets the highest Y a forward move may reach on the held sheet (the chart's bottom
    /// edge plus its trailer). Returns `false`, changing nothing, if no sheet is held.
    pub(crate) const fn set_y_ceiling(&mut self, ceiling: YTicks) -> bool {
        match &mut self.sheet {
            Sheet::Held(bounds) => {
                bounds.ceiling = Some(ceiling);
                true
            }
            Sheet::Out | Sheet::EjectFailed => false,
        }
    }

    /// Records that a chart read succeeded on the held sheet.
    pub(crate) const fn mark_sheet_read(&mut self) {
        if let Sheet::Held(bounds) = &mut self.sheet {
            bounds.read = true;
        }
    }

    /// Records that every `EP` of an eject failed: a held sheet may still be gripped.
    pub(crate) const fn mark_eject_failed(&mut self) {
        if let Sheet::Held(_) = self.sheet {
            self.sheet = Sheet::EjectFailed;
        }
    }

    /// Records that no sheet is gripped without an `EP`: the initialisation without its
    /// eject, when the caller says no sheet is in the instrument.
    pub(crate) const fn assume_no_sheet(&mut self) {
        self.sheet = Sheet::Out;
    }

    /// Records that the lamp is off without an `LP 00`: the firmware switched it off
    /// itself (a button hold).
    pub(crate) const fn assume_lamp_off(&mut self) {
        self.lamp = Lamp::Off;
    }
}

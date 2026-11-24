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

use std::fmt;

use crate::protocol::command::{
    AlignmentScan, Command, FormError, LampMode, Location, Mnemonic, MoveHead, MoveToLocation,
    Position, Request, SampleRate, SetHeadSpeed, SetLampMode, SetSampleRate, StreamCommand,
    TimeoutClass,
};
use crate::protocol::event::Event;
use crate::units::{AxisY, HeadSpeed, Millimetres, ScaleFactors, XTicks, YTicks};

/// Lowest head X the driver ever commands, ticks (a margin of the driver's choosing; the
/// head reaches -2 at the dark reference).
pub const X_MIN: XTicks = XTicks::new(-10);

/// Highest head X the driver ever commands, ticks: one less than the firmware's stop at
/// 941.
pub const X_MAX: XTicks = XTicks::new(940);

/// Ticks the head may be off after the single diagonal `MH` that moves it to a chart
/// point. Checks made before such a move narrow the limits by this, as the guards will
/// after it.
pub const MOVE_UNCERTAINTY_TICKS: u32 = 1;

/// Largest reverse (negative Y) feed of one move, mm. 20 mm was accepted by the unit and
/// repeatable; a driver rule.
pub const MAX_REVERSE_FEED_MM: f64 = 20.0;

/// Largest sheet rotation the driver accepts, degrees: the limit of a diagonal row scan,
/// and the alignment's.
pub const MAX_SKEW_DEG: f64 = 1.0;

/// Degrees in a half turn, for degrees to radians as `deg * PI / 180`.
const DEGREES_PER_HALF_TURN: f64 = 180.0;

/// Ticks added to a diagonal row scan's Y travel for the truncation of each axis to
/// ticks.
pub const DIAGONAL_ROUNDING_TICKS: i64 = 2;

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

/// What the driver knows of a sheet that is, or may be, gripped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct HeldSheet {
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
    Held(HeldSheet),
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

/// Why the head may not go to a location now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Busy {
    /// A sheet is, or may be, gripped (also after an eject that failed).
    SheetHeld,
    /// A sheet read is in progress.
    ReadInProgress,
    /// The lamp may be on.
    LampMayBeOn,
}

impl fmt::Display for Busy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SheetHeld => "a sheet is or may be gripped (eject it first)",
            Self::ReadInProgress => "a sheet read is in progress",
            Self::LampMayBeOn => "the lamp may be on",
        })
    }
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

/// How the instrument answered a command or stream, for the bookkeeping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome<'a> {
    /// Status 00, with the reply's payload (empty for a stream).
    Answered(&'a [u8]),
    /// A non-zero status. `user_abort` is set for 0x14, the answer during and after a
    /// button hold.
    Failed {
        /// Whether the status was 0x14.
        user_abort: bool,
    },
}

/// A move or scan the allow list or a guard refused. Nothing was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// The form itself is not on the allow list (or its magnitude is beyond the limit).
    Form(FormError),
    /// The head position is not known: no `XY` since the last command that moved the
    /// head where the driver cannot follow.
    PositionUnknown {
        /// The command refused.
        command: Mnemonic,
    },
    /// A reverse feed outside a sheet read.
    ReverseOutsideRead {
        /// The command refused.
        command: Mnemonic,
        /// The feed asked for.
        dy: YTicks,
    },
    /// The end X lies outside the travel limits, narrowed by the position's uncertainty.
    XOutOfRange {
        /// The command refused.
        command: Mnemonic,
        /// Where the head would end.
        to: XTicks,
        /// Lowest X allowed.
        min: XTicks,
        /// Highest X allowed.
        max: XTicks,
    },
    /// A move along the feed with no sheet held.
    NoSheet {
        /// The command refused.
        command: Mnemonic,
    },
    /// A reverse feed longer than the driver allows in one move.
    ReverseTooLong {
        /// The command refused.
        command: Mnemonic,
        /// The feed asked for.
        dy: YTicks,
        /// The longest reverse feed allowed.
        max: YTicks,
    },
    /// A reverse feed that would end below where `GP` left the sheet (or the floor is
    /// not known).
    BelowFloor {
        /// The command refused.
        command: Mnemonic,
        /// Where the paper would end.
        to: YTicks,
        /// The floor, if known.
        floor: Option<YTicks>,
    },
    /// A forward feed beyond the chart's end (or no chart is being read).
    AboveCeiling {
        /// The command refused.
        command: Mnemonic,
        /// Where the paper would end.
        to: YTicks,
        /// The ceiling, if set.
        ceiling: Option<YTicks>,
    },
    /// A diagonal row scan outside a sheet read, or feeding more than a 1 degree rotation
    /// needs.
    DiagonalScan {
        /// The feed asked for.
        dy: YTicks,
        /// The largest feed allowed for this row.
        max: YTicks,
    },
    /// A backward alignment scan outside a sheet read.
    BackwardScanOutsideRead,
    /// A move to a fixed location while the instrument is busy: `ML 04`, the optics
    /// cleaning position, is sent only with no sheet held, outside a sheet read and with
    /// the lamp off; the operator's park ([`Dtp70::park_head`](crate::Dtp70::park_head))
    /// only with no sheet held.
    MoveWhileBusy {
        /// Where the head was to go.
        location: Location,
        /// What is in the way.
        reason: Busy,
    },
    /// A mechanical command or a scan while the head may be at the optics cleaning
    /// position: only `ML 00` (and `ML 04` again) may move it until `ML 00` is answered.
    HeadAtCleaningPosition {
        /// The command refused.
        command: Mnemonic,
    },
}

impl Refusal {
    /// Whether a position guard refused (a move outside the safe range), rather than the
    /// allow list (a form never sent) or the optics cleaning position's rules.
    #[must_use]
    pub const fn is_position_guard(&self) -> bool {
        match self {
            Self::Form(form) => form.is_position_guard(),
            Self::MoveWhileBusy { .. } | Self::HeadAtCleaningPosition { .. } => false,
            _ => true,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Self::Form(form) = self
            && !form.is_position_guard()
        {
            return write!(f, "Command not on the DTP70 driver's allow list (not sent): {form}");
        }
        match self {
            Self::MoveWhileBusy { location, reason } => {
                return write!(
                    f,
                    "The DTP70 head was not moved to {location}; nothing was sent: {reason}"
                );
            }
            Self::HeadAtCleaningPosition { command } => {
                return write!(
                    f,
                    "{command} was refused (nothing sent): the DTP70 head may be at the optics \
                     cleaning position - park it first (ML 00)"
                );
            }
            _ => {}
        }
        f.write_str("A DTP70 move outside the safe range was refused (nothing sent): ")?;
        match self {
            Self::Form(form) => write!(f, "{form}")?,
            Self::PositionUnknown { command } => {
                write!(f, "{command} with the head position unknown")?;
            }
            Self::ReverseOutsideRead { command, dy } => {
                write!(f, "{command} feeds {dy} backwards outside a sheet read")?;
            }
            Self::XOutOfRange { command, to, min, max } => {
                write!(f, "{command} would end at {to}, outside {}..={}", min.get(), max.get())?;
            }
            Self::NoSheet { command } => write!(f, "{command} feeds paper with no sheet held")?,
            Self::ReverseTooLong { command, dy, max } => {
                write!(f, "{command} feeds {dy} backwards, more than {max}")?;
            }
            Self::BelowFloor { command, to, floor } => match floor {
                Some(floor) => write!(f, "{command} would end at {to}, below the grip at {floor}")?,
                None => write!(f, "{command} feeds backwards with the grip position unknown")?,
            },
            Self::AboveCeiling { command, to, ceiling } => match ceiling {
                Some(ceiling) => {
                    write!(f, "{command} would end at {to}, beyond the chart's end at {ceiling}")?;
                }
                None => write!(f, "{command} feeds forwards with no chart being read")?,
            },
            Self::DiagonalScan { dy, max } => write!(
                f,
                "a diagonal row scan feeding {dy} (at most {max}, and only inside a sheet read)"
            )?,
            Self::BackwardScanOutsideRead => {
                f.write_str("a backward alignment scan outside a sheet read")?;
            }
            Self::MoveWhileBusy { .. } | Self::HeadAtCleaningPosition { .. } => {}
        }
        f.write_str(" - is the chart printed at 100% scale and placed where the chart file says?")
    }
}

impl std::error::Error for Refusal {}

impl From<FormError> for Refusal {
    fn from(form: FormError) -> Self {
        Self::Form(form)
    }
}

/// Whether X lies outside the travel limits narrowed by `margin` ticks at each end.
fn x_outside_narrowed_limits(x: XTicks, margin: u32) -> bool {
    let x = i64::from(x.get());
    let margin = i64::from(margin);
    x < i64::from(X_MIN.get()) + margin || x > i64::from(X_MAX.get()) - margin
}

/// Whether X is outside the travel limits narrowed by [`MOVE_UNCERTAINTY_TICKS`]: the
/// check made before a move to a chart point, so that a point that passes is not refused
/// by the guards after that move.
#[must_use]
pub fn x_outside_travel_after_move(x: XTicks) -> bool {
    x_outside_narrowed_limits(x, MOVE_UNCERTAINTY_TICKS)
}

/// A whole number of ticks from a computed `f64` (already floored or ceiled). Saturates;
/// NaN gives 0.
#[expect(clippy::cast_possible_truncation, reason = "a saturating float to integer cast")]
const fn whole_ticks(value: f64) -> i64 {
    value as i64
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
                SheetAtStart::MayBeGripped => Sheet::Held(HeldSheet::default()),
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
            Sheet::Held(HeldSheet { floor: YFloor::At(floor), .. }) => Some(floor),
            _ => None,
        }
    }

    /// The highest Y a move may reach, if a chart set one.
    #[must_use]
    pub const fn y_ceiling(&self) -> Option<YTicks> {
        match self.sheet {
            Sheet::Held(HeldSheet { ceiling, .. }) => ceiling,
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
            Sheet::Held(held) => {
                held.ceiling = Some(ceiling);
                true
            }
            Sheet::Out | Sheet::EjectFailed => false,
        }
    }

    /// Records that a chart read succeeded on the held sheet.
    pub(crate) const fn mark_sheet_read(&mut self) {
        if let Sheet::Held(held) = &mut self.sheet {
            held.read = true;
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

    // -----------------------------------------------------------------------------------
    // Limits

    /// Whether X is outside the travel limits, narrowed by the position's uncertainty.
    #[must_use]
    pub fn x_outside_travel_limits(&self, x: XTicks) -> bool {
        x_outside_narrowed_limits(x, self.uncertainty())
    }

    /// Whether Y would be beyond the ceiling narrowed by [`MOVE_UNCERTAINTY_TICKS`]: the
    /// check made before a move to a chart point. With no ceiling set nothing is refused
    /// here (the guards then refuse every forward move).
    #[must_use]
    pub fn y_beyond_ceiling_after_move(&self, y: YTicks) -> bool {
        self.y_ceiling().is_some_and(|ceiling| {
            i64::from(y.get()) > i64::from(ceiling.get()) - i64::from(MOVE_UNCERTAINTY_TICKS)
        })
    }

    /// The longest reverse feed of one move: [`MAX_REVERSE_FEED_MM`] in whole ticks (189
    /// with the unit's scale).
    #[must_use]
    pub fn max_reverse_feed(&self) -> YTicks {
        let ticks = whole_ticks((MAX_REVERSE_FEED_MM / self.scale.y_mm_per_tick()).floor());
        YTicks::new(i32::try_from(ticks).unwrap_or(i32::MAX))
    }

    /// The largest `|dy|` of a diagonal row scan with X travel `dx`: the Y travel of a row
    /// rotated by [`MAX_SKEW_DEG`], rounded up, plus [`DIAGONAL_ROUNDING_TICKS`]. A row
    /// the alignment accepts is never refused.
    #[must_use]
    pub fn max_diagonal_dy(&self, dx: XTicks) -> YTicks {
        let skew_rad = MAX_SKEW_DEG * std::f64::consts::PI / DEGREES_PER_HALF_TURN;
        let travel_ticks =
            f64::from(dx.unsigned_abs()) * self.scale.x_mm_per_tick() * skew_rad.tan()
                / self.scale.y_mm_per_tick();
        let ticks = whole_ticks(travel_ticks.ceil()) + DIAGONAL_ROUNDING_TICKS;
        YTicks::new(i32::try_from(ticks).unwrap_or(i32::MAX))
    }

    /// The reverse-feed limit in mm with this scale, for messages.
    #[must_use]
    pub fn max_reverse_feed_mm(&self) -> Millimetres {
        self.scale.to_mm::<AxisY>(self.max_reverse_feed())
    }

    fn uncertainty(&self) -> u32 {
        match self.position {
            HeadPosition::Known { uncertainty, .. } => uncertainty,
            HeadPosition::Unknown => 0,
        }
    }

    // -----------------------------------------------------------------------------------
    // Guards

    /// Decides from the record alone whether `request` may be sent now. `MH`, `MS` and
    /// `AS` are guarded by position; their forms were checked when they were built. The
    /// optics cleaning position adds two rules, checked first:
    ///
    /// - `ML 04` only with no sheet held (nor one an eject failed to push out), outside a
    ///   sheet read, and with the lamp off;
    /// - while the head may be at the cleaning position, no stream and no mechanical
    ///   command (`GP`, `EP`, `MR`, `MH`, `ML 01` to `ML 03`); `ML 00` and `ML 04` are
    ///   allowed, and queries and settings.
    ///
    /// For `MH` and `MS` the rules are checked in this order: position known, reverse
    /// feed only inside a sheet read, end X in range, the Y rules (a sheet held, the
    /// reverse-feed size, the floor, the ceiling), and for a diagonal `MS` its limit. For
    /// `AS`: position known, end X in range, backward only inside a sheet read, the Y
    /// rules.
    ///
    /// # Errors
    ///
    /// The first rule the request breaks.
    pub fn check(&self, request: &Request) -> Result<(), Refusal> {
        self.check_cleaning_position(request)?;
        match *request {
            Request::Command(Command::MoveHead(MoveHead(head_move))) => {
                self.check_move(Mnemonic::Mh, head_move.dx(), head_move.dy())
            }
            Request::Stream(StreamCommand::Moving(scan)) => {
                self.check_move(Mnemonic::Ms, scan.dx(), scan.dy())?;
                if scan.dy().is_zero() {
                    return Ok(());
                }
                let max = self.max_diagonal_dy(scan.dx());
                if !self.reverse_moves_allowed || scan.dy().unsigned_abs() > max.unsigned_abs() {
                    return Err(Refusal::DiagonalScan { dy: scan.dy(), max });
                }
                Ok(())
            }
            Request::Stream(StreamCommand::Alignment(scan)) => self.check_alignment_scan(scan),
            Request::Command(_) | Request::Stream(StreamCommand::Stationary(_)) => Ok(()),
        }
    }

    /// The optics cleaning position's rules (see [`Self::check`]).
    fn check_cleaning_position(&self, request: &Request) -> Result<(), Refusal> {
        if let Request::Command(Command::MoveToLocation(MoveToLocation(
            location @ Location::OpticsCleaning,
        ))) = *request
        {
            let reason = if self.sheet.is_held() {
                Some(Busy::SheetHeld)
            } else if self.reverse_moves_allowed {
                Some(Busy::ReadInProgress)
            } else if self.lamp == Lamp::MayBeOn {
                Some(Busy::LampMayBeOn)
            } else {
                None
            };
            return reason
                .map_or(Ok(()), |reason| Err(Refusal::MoveWhileBusy { location, reason }));
        }
        if self.cleaning == CleaningPosition::NotSent {
            return Ok(());
        }
        let mechanical = match *request {
            Request::Stream(_) => true,
            Request::Command(Command::MoveToLocation(MoveToLocation(location))) => {
                location != Location::Park
            }
            Request::Command(command) => command.timeout_class() == TimeoutClass::Move,
        };
        if mechanical {
            return Err(Refusal::HeadAtCleaningPosition { command: request.mnemonic() });
        }
        Ok(())
    }

    fn known_position(&self, command: Mnemonic) -> Result<(XTicks, YTicks, u32), Refusal> {
        match self.position {
            HeadPosition::Known { x, y, uncertainty } => Ok((x, y, uncertainty)),
            HeadPosition::Unknown => Err(Refusal::PositionUnknown { command }),
        }
    }

    fn check_x(command: Mnemonic, to: XTicks, uncertainty: u32) -> Result<(), Refusal> {
        if x_outside_narrowed_limits(to, uncertainty) {
            let margin = i32::try_from(uncertainty).unwrap_or(i32::MAX);
            return Err(Refusal::XOutOfRange {
                command,
                to,
                min: X_MIN.saturating_add(XTicks::new(margin)),
                max: X_MAX.saturating_add(XTicks::new(margin.saturating_neg())),
            });
        }
        Ok(())
    }

    fn check_move(&self, command: Mnemonic, dx: XTicks, dy: YTicks) -> Result<(), Refusal> {
        let (x, y, uncertainty) = self.known_position(command)?;
        if dy.is_negative() && !self.reverse_moves_allowed {
            return Err(Refusal::ReverseOutsideRead { command, dy });
        }
        Self::check_x(command, x.saturating_add(dx), uncertainty)?;
        self.check_y(command, dy, y.saturating_add(dy), uncertainty)
    }

    fn check_alignment_scan(&self, scan: AlignmentScan) -> Result<(), Refusal> {
        let command = Mnemonic::As;
        let (x, y, uncertainty) = self.known_position(command)?;
        Self::check_x(command, x.saturating_add(scan.dx()), uncertainty)?;
        if scan.dy().is_negative() && !self.reverse_moves_allowed {
            return Err(Refusal::BackwardScanOutsideRead);
        }
        self.check_y(command, scan.dy(), y.saturating_add(scan.dy()), uncertainty)
    }

    /// The Y rules: any feed needs a held sheet; a reverse feed is at most
    /// [`Self::max_reverse_feed`] and ends no lower than the floor; a forward feed ends no
    /// higher than the ceiling. Floor and ceiling are narrowed by the uncertainty, and an
    /// unknown one refuses its direction.
    fn check_y(
        &self,
        command: Mnemonic,
        dy: YTicks,
        to: YTicks,
        uncertainty: u32,
    ) -> Result<(), Refusal> {
        if !dy.is_zero() && !self.sheet.is_held() {
            return Err(Refusal::NoSheet { command });
        }
        let margin = i64::from(uncertainty);
        let to_ticks = i64::from(to.get());
        if dy.is_negative() {
            let max = self.max_reverse_feed();
            if dy.unsigned_abs() > max.unsigned_abs() {
                return Err(Refusal::ReverseTooLong { command, dy, max });
            }
            let floor = self.y_floor();
            if floor.is_none_or(|floor| to_ticks < i64::from(floor.get()) + margin) {
                return Err(Refusal::BelowFloor { command, to, floor });
            }
        }
        if dy.is_positive() {
            let ceiling = self.y_ceiling();
            if ceiling.is_none_or(|ceiling| to_ticks > i64::from(ceiling.get()) - margin) {
                return Err(Refusal::AboveCeiling { command, to, ceiling });
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Bookkeeping

    /// Records an event, as soon as it arrives.
    ///
    /// A button hold means the firmware has ejected any sheet, switched the lamp off and
    /// put the head back: no sheet, lamp off, head position and location unknown, and the
    /// tracked settings forgotten (they are not known to survive a hold). A lamp-off event
    /// starts a new lamp timer epoch and is counted if it comes inside a sheet read.
    pub(crate) fn apply_event(&mut self, event: Event) {
        match event {
            Event::ButtonPressed => {}
            Event::ButtonHeld => {
                self.sheet = Sheet::Out;
                self.lamp = Lamp::Off;
                self.position = HeadPosition::Unknown;
                self.location = None;
                self.forget_settings();
            }
            Event::LampOff => {
                self.lamp_epoch_pending = true;
                if self.reverse_moves_allowed {
                    self.lamp_off_events_in_read = self.lamp_off_events_in_read.saturating_add(1);
                }
            }
        }
    }

    /// Records a stale reply, found before a command was sent: the last exchange may have
    /// taken the wrong reply, so the head position is no longer trusted.
    pub(crate) const fn apply_stale_reply(&mut self) {
        self.position = HeadPosition::Unknown;
        self.location = None;
    }

    /// Records that a stream is about to be sent: a `CS` or `MS` with the lamp mode not
    /// known to be off lights the lamp, and so does every `AS`, whatever the lamp mode.
    pub(crate) fn note_stream_sent(&mut self, stream: &StreamCommand) {
        if self.settings.lamp_mode != Some(Setting::Known(LampMode::Off))
            || matches!(stream, StreamCommand::Alignment(_))
        {
            self.lamp = Lamp::MayBeOn;
        }
    }

    /// Updates the record once `request` has been answered, successfully or not.
    /// `button_held` says whether a button hold has been seen and not yet acknowledged:
    /// a `GP` that failed then is not taken to have gripped anything.
    ///
    /// - `XY` sets the position (and, after `GP`, the floor).
    /// - `MH` adds its move to a known position (a diagonal one adds a tick of
    ///   uncertainty); a failed `MH` makes the position unknown.
    /// - `ML`, `GP`, `EP`, `MR`, `MS` and `AS` make the position unknown. `ML` records its
    ///   location if answered; every other command that may move the head forgets it.
    ///   `ML 04`, answered or not, records that the head may be at the optics cleaning
    ///   position; only an `ML 00` answered clears that (not a button hold, an `XY` or a
    ///   stale reply).
    /// - `GP` answered grips the sheet (the floor pending the next `XY`); a `GP` failed
    ///   with a status other than 0x14, and no hold seen, records a sheet as held so that
    ///   the clean-up ejects: the grip runs whether or not a sheet is in.
    /// - `EP` forgets the sheet's bounds, and if answered, the sheet.
    /// - `LP 00` answered switches the lamp off and starts a lamp timer epoch.
    /// - `HS`, `LM` and `SR`, set or read, record the value; a failed set forgets it; a
    ///   change of `LM` starts a lamp timer epoch. `MR` forgets all three.
    /// - Status 0x14 (a button hold) forgets all three before anything else.
    pub(crate) fn apply_reply(
        &mut self,
        request: &Request,
        outcome: Outcome<'_>,
        button_held: bool,
    ) {
        let answered = matches!(outcome, Outcome::Answered(_));
        let user_abort = matches!(outcome, Outcome::Failed { user_abort: true });
        if user_abort {
            self.forget_settings();
        }

        match *request {
            Request::Command(Command::MoveToLocation(MoveToLocation(location))) => {
                self.location = answered.then_some(location);
                match location {
                    // Sent: it may have moved the head whatever the answer.
                    Location::OpticsCleaning => self.cleaning = CleaningPosition::MayBeThere,
                    Location::Park if answered => self.cleaning = CleaningPosition::NotSent,
                    _ => {}
                }
            }
            Request::Command(
                Command::MoveHead(_)
                | Command::GripSheet(_)
                | Command::EjectSheet(_)
                | Command::Reset(_),
            )
            | Request::Stream(StreamCommand::Moving(_) | StreamCommand::Alignment(_)) => {
                self.location = None;
            }
            Request::Command(_) | Request::Stream(StreamCommand::Stationary(_)) => {}
        }

        match *request {
            Request::Command(Command::ReadHeadPosition(_)) => {
                if let Outcome::Answered(reply) = outcome
                    && let Ok(position) = Position::decode(reply)
                {
                    self.record_position(position);
                }
            }
            Request::Command(Command::MoveHead(MoveHead(head_move))) => {
                self.position = match self.position {
                    HeadPosition::Known { x, y, uncertainty } if answered => {
                        match (x.checked_add(head_move.dx()), y.checked_add(head_move.dy())) {
                            (Some(x), Some(y)) => HeadPosition::Known {
                                x,
                                y,
                                uncertainty: uncertainty
                                    .saturating_add(u32::from(head_move.is_diagonal())),
                            },
                            _ => HeadPosition::Unknown,
                        }
                    }
                    _ => HeadPosition::Unknown,
                };
            }
            Request::Command(Command::GripSheet(_)) => {
                self.apply_grip(answered, !user_abort && !button_held);
            }
            Request::Command(Command::EjectSheet(_)) => {
                self.position = HeadPosition::Unknown;
                self.location = None;
                self.sheet = match self.sheet {
                    _ if answered => Sheet::Out,
                    Sheet::Held(_) => Sheet::Held(HeldSheet::default()),
                    other @ (Sheet::Out | Sheet::EjectFailed) => other,
                };
            }
            Request::Command(Command::MoveToLocation(_))
            | Request::Stream(StreamCommand::Moving(_) | StreamCommand::Alignment(_)) => {
                self.position = HeadPosition::Unknown;
            }
            Request::Command(Command::Reset(_)) => {
                self.position = HeadPosition::Unknown;
                self.forget_settings();
            }
            Request::Command(Command::SwitchLampOff(_)) => {
                if answered {
                    self.lamp = Lamp::Off;
                    self.lamp_epoch_pending = true;
                }
            }
            Request::Command(
                command @ (Command::SetHeadSpeed(_)
                | Command::SetSampleRate(_)
                | Command::SetLampMode(_)
                | Command::ReadHeadSpeed(_)
                | Command::ReadSampleRate(_)
                | Command::ReadLampMode(_)),
            ) => self.apply_setting_reply(command, outcome),
            Request::Command(_) | Request::Stream(StreamCommand::Stationary(_)) => {}
        }
    }

    /// The bookkeeping of `HS`, `LM` and `SR`, set or read.
    fn apply_setting_reply(&mut self, command: Command, outcome: Outcome<'_>) {
        let answered = matches!(outcome, Outcome::Answered(_));
        match command {
            Command::SetHeadSpeed(SetHeadSpeed(speed)) => {
                self.settings.head_speed = answered.then_some(Setting::Known(speed));
            }
            Command::SetSampleRate(SetSampleRate(rate)) => {
                self.settings.sample_rate = answered.then_some(Setting::Known(rate));
            }
            Command::SetLampMode(SetLampMode(mode)) => {
                if answered && self.settings.lamp_mode != Some(Setting::Known(mode)) {
                    self.lamp_epoch_pending = true;
                }
                self.settings.lamp_mode = answered.then_some(Setting::Known(mode));
            }
            Command::ReadHeadSpeed(_) => {
                if let Outcome::Answered(&[high, low]) = outcome {
                    self.settings.head_speed =
                        Some(Setting::<HeadSpeed>::reported(u16::from_be_bytes([high, low])));
                }
            }
            Command::ReadSampleRate(_) => {
                if let Outcome::Answered(&[high, low]) = outcome {
                    self.settings.sample_rate =
                        Some(Setting::<SampleRate>::reported(u16::from_be_bytes([high, low])));
                }
            }
            Command::ReadLampMode(_) => {
                if let Outcome::Answered(&[mode]) = outcome {
                    self.settings.lamp_mode = Some(Setting::<LampMode>::reported(mode));
                }
            }
            _ => {}
        }
    }

    fn record_position(&mut self, position: Position) {
        self.position = HeadPosition::Known { x: position.x, y: position.y, uncertainty: 0 };
        if let Sheet::Held(held) = &mut self.sheet
            && held.floor == YFloor::Pending
        {
            held.floor = YFloor::At(position.y);
        }
    }

    /// `GP`: the position becomes unknown and a known floor is forgotten (a pending one
    /// stays pending); the sheet is held if `GP` was answered, or if it failed in a way
    /// that may have gripped one (`may_have_gripped`).
    fn apply_grip(&mut self, answered: bool, may_have_gripped: bool) {
        self.position = HeadPosition::Unknown;
        if let Sheet::Held(held) = &mut self.sheet {
            if let YFloor::At(_) = held.floor {
                held.floor = YFloor::Unknown;
            }
            held.read = false;
        }
        if answered {
            let ceiling = self.y_ceiling();
            self.sheet = Sheet::Held(HeldSheet { floor: YFloor::Pending, ceiling, read: false });
        } else if may_have_gripped && self.sheet == Sheet::Out {
            self.sheet = Sheet::Held(HeldSheet::default());
        }
    }

    fn forget_settings(&mut self) {
        self.settings = TrackedSettings::default();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::protocol::command::{
        EjectSheet, GripSheet, HeadMove, LampMode, ReadHeadPosition, ReadHeadSpeed, ReadLampMode,
        ReadSampleRate, ReadingCount, Reset, RowScan, SampleRate, ScanDirection, SetHeadSpeed,
        SetLampMode, SetSampleRate, SwitchLampOff,
    };
    use crate::units::HeadSpeed;

    const OK: Outcome<'static> = Outcome::Answered(&[]);
    const FAILED: Outcome<'static> = Outcome::Failed { user_abort: false };
    const ABORTED: Outcome<'static> = Outcome::Failed { user_abort: true };

    fn request(command: impl Into<Command>) -> Request {
        Request::Command(command.into())
    }

    fn mh(dx: i32, dy: i32) -> Request {
        request(MoveHead(HeadMove::new(XTicks::new(dx), YTicks::new(dy)).unwrap()))
    }

    fn ms(dx: i32, dy: i32) -> Request {
        Request::Stream(StreamCommand::Moving(
            RowScan::new(XTicks::new(dx), YTicks::new(dy), HeadSpeed::BASE).unwrap(),
        ))
    }

    fn scan(direction: ScanDirection, steps: u16) -> Request {
        Request::Stream(StreamCommand::Alignment(AlignmentScan::new(direction, steps).unwrap()))
    }

    fn read_position(mechanism: &mut Mechanism, x: i16, y: i16) {
        let [x0, x1] = x.to_be_bytes();
        let [y0, y1] = y.to_be_bytes();
        mechanism.apply_reply(
            &request(ReadHeadPosition),
            Outcome::Answered(&[x0, x1, y0, y1]),
            false,
        );
    }

    /// A sheet gripped at Y 274 (the floor), a chart ceiling at 2000, the head at x, y.
    fn on_sheet(x: i16, y: i16) -> Mechanism {
        let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
        mechanism.apply_reply(&request(GripSheet), OK, false);
        read_position(&mut mechanism, 0, 274);
        assert!(mechanism.set_y_ceiling(YTicks::new(2000)));
        read_position(&mut mechanism, x, y);
        mechanism
    }

    fn refusal(mechanism: &Mechanism, request: &Request) -> Refusal {
        mechanism.check(request).unwrap_err()
    }

    #[test]
    fn a_move_needs_a_known_position() {
        // test_core.c: MH 10 0 with the position unknown is refused, nothing sent.
        let mechanism = Mechanism::new(SheetAtStart::MayBeGripped);
        assert_eq!(
            refusal(&mechanism, &mh(10, 0)),
            Refusal::PositionUnknown { command: Mnemonic::Mh }
        );
        // Checked before the reverse-feed rule.
        assert_eq!(
            refusal(&mechanism, &mh(0, -10)),
            Refusal::PositionUnknown { command: Mnemonic::Mh }
        );
        assert_eq!(
            refusal(&mechanism, &scan(ScanDirection::Backward, 10)),
            Refusal::PositionUnknown { command: Mnemonic::As }
        );
        assert!(refusal(&mechanism, &mh(10, 0)).is_position_guard());
        // Commands other than MH, MS and AS are not guarded.
        assert_eq!(mechanism.check(&request(GripSheet)), Ok(()));
        let cs = Request::Stream(StreamCommand::Stationary(ReadingCount::new(25).unwrap()));
        assert_eq!(mechanism.check(&cs), Ok(()));
    }

    #[test]
    fn x_travel_limits() {
        let mechanism = on_sheet(0, 274);
        assert_eq!(mechanism.check(&mh(-10, 0)), Ok(()));
        assert!(matches!(refusal(&mechanism, &mh(-11, 0)), Refusal::XOutOfRange { .. }));
        assert_eq!(mechanism.check(&mh(940, 0)), Ok(()));
        assert!(matches!(refusal(&mechanism, &mh(941, 0)), Refusal::XOutOfRange { .. }));
        assert_eq!(mechanism.check(&scan(ScanDirection::Right, 240)), Ok(()));
        let at_right = on_sheet(900, 274);
        assert!(matches!(
            refusal(&at_right, &scan(ScanDirection::Right, 41)),
            Refusal::XOutOfRange { .. }
        ));
        assert_eq!(at_right.check(&scan(ScanDirection::Right, 40)), Ok(()));
        // A diagonal MH narrows the limits by a tick at each end.
        let mut mechanism = on_sheet(100, 300);
        mechanism.apply_reply(&mh(-50, 10), OK, false);
        assert_eq!(
            mechanism.position(),
            HeadPosition::Known { x: XTicks::new(50), y: YTicks::new(310), uncertainty: 1 }
        );
        assert_eq!(mechanism.check(&mh(-59, 0)), Ok(()));
        assert_eq!(
            refusal(&mechanism, &mh(-60, 0)),
            Refusal::XOutOfRange {
                command: Mnemonic::Mh,
                to: XTicks::new(-10),
                min: XTicks::new(-9),
                max: XTicks::new(939)
            }
        );
    }

    #[test]
    fn travel_checks_before_a_move_agree_with_the_guards_after_it() {
        // test_dtp70.c, test_units: the limits narrowed by the move's uncertainty.
        let mut mechanism = on_sheet(100, 300);
        mechanism.apply_reply(&mh(1, 1), OK, false);
        for x in -15..=945 {
            let x = XTicks::new(x);
            assert_eq!(mechanism.x_outside_travel_limits(x), x_outside_travel_after_move(x), "{x}");
        }
        assert!(
            !x_outside_travel_after_move(XTicks::new(-9))
                && x_outside_travel_after_move(XTicks::new(-10))
        );
        assert!(
            !x_outside_travel_after_move(XTicks::new(939))
                && x_outside_travel_after_move(XTicks::new(940))
        );
        let no_ceiling = Mechanism::new(SheetAtStart::MayBeGripped);
        assert!(!no_ceiling.y_beyond_ceiling_after_move(YTicks::new(100_000)));
        let mut mechanism = on_sheet(0, 274);
        mechanism.set_y_ceiling(YTicks::new(2800));
        assert!(!mechanism.y_beyond_ceiling_after_move(YTicks::new(2799)));
        assert!(mechanism.y_beyond_ceiling_after_move(YTicks::new(2800)));
    }

    #[test]
    fn y_rules_and_their_order() {
        let mut mechanism = on_sheet(100, 400);
        // A reverse feed only inside a sheet read, checked before the X range.
        assert!(matches!(refusal(&mechanism, &mh(5000, -10)), Refusal::ReverseOutsideRead { .. }));
        mechanism.set_reverse_moves_allowed(true);
        // X before the Y rules.
        assert!(matches!(refusal(&mechanism, &mh(5000, -500)), Refusal::XOutOfRange { .. }));
        // Reverse-feed size before the floor: 189 ticks (20 mm) at most.
        assert_eq!(mechanism.max_reverse_feed(), YTicks::new(189));
        assert!(matches!(refusal(&mechanism, &mh(0, -190)), Refusal::ReverseTooLong { .. }));
        assert_eq!(mechanism.check(&mh(0, -126)), Ok(()));
        assert_eq!(
            refusal(&mechanism, &mh(0, -127)),
            Refusal::BelowFloor {
                command: Mnemonic::Mh,
                to: YTicks::new(273),
                floor: Some(YTicks::new(274))
            }
        );
        // The ceiling.
        assert_eq!(mechanism.check(&mh(0, 1600)), Ok(()));
        assert!(matches!(refusal(&mechanism, &mh(0, 1601)), Refusal::AboveCeiling { .. }));
        // Uncertainty narrows the floor and the ceiling.
        mechanism.apply_reply(&mh(1, 1), OK, false);
        assert!(matches!(refusal(&mechanism, &mh(0, -127)), Refusal::BelowFloor { .. }));
        assert_eq!(mechanism.check(&mh(0, -126)), Ok(()));
        assert!(matches!(refusal(&mechanism, &mh(0, 1599)), Refusal::AboveCeiling { .. }));
        assert_eq!(mechanism.check(&mh(0, 1598)), Ok(()));
    }

    #[test]
    fn y_moves_need_a_held_sheet() {
        // test_dtp70.c, A1-09: no Y move without a held sheet, whatever the ceiling.
        let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
        read_position(&mut mechanism, 0, 0);
        mechanism.set_reverse_moves_allowed(true);
        assert_eq!(refusal(&mechanism, &mh(0, 10)), Refusal::NoSheet { command: Mnemonic::Mh });
        // The sheet rule comes before the reverse-feed size.
        assert_eq!(refusal(&mechanism, &mh(0, -500)), Refusal::NoSheet { command: Mnemonic::Mh });
        assert_eq!(mechanism.check(&mh(10, 0)), Ok(()));
        // A sheet held with no floor and no ceiling: every Y move is refused.
        let mut mechanism = Mechanism::new(SheetAtStart::MayBeGripped);
        read_position(&mut mechanism, 0, 274);
        mechanism.set_reverse_moves_allowed(true);
        assert_eq!(
            refusal(&mechanism, &mh(0, -1)),
            Refusal::BelowFloor { command: Mnemonic::Mh, to: YTicks::new(273), floor: None }
        );
        assert_eq!(
            refusal(&mechanism, &mh(0, 1)),
            Refusal::AboveCeiling { command: Mnemonic::Mh, to: YTicks::new(275), ceiling: None }
        );
    }

    #[test]
    fn diagonal_row_scans() {
        let mut mechanism = on_sheet(50, 400);
        assert_eq!(mechanism.check(&ms(800, 0)), Ok(()));
        // Outside a sheet read a diagonal row is refused, after the Y rules.
        assert!(matches!(refusal(&mechanism, &ms(800, 3)), Refusal::DiagonalScan { .. }));
        assert!(matches!(refusal(&mechanism, &ms(800, -3)), Refusal::ReverseOutsideRead { .. }));
        mechanism.set_reverse_moves_allowed(true);
        let max = mechanism.max_diagonal_dy(XTicks::new(800));
        // ceil(800 x 0.25018 x tan 1 deg / 0.10556) + 2 = 36
        assert_eq!(max, YTicks::new(36));
        assert_eq!(mechanism.check(&ms(800, 36)), Ok(()));
        assert_eq!(mechanism.check(&ms(800, -36)), Ok(()));
        assert_eq!(
            refusal(&mechanism, &ms(800, 37)),
            Refusal::DiagonalScan { dy: YTicks::new(37), max }
        );
        // test_core.c, review fixes: with SF Y raw 3150 a full-width row at 1 degree needs
        // |dy| above 40, and the limit allows it, the same in both directions.
        mechanism.set_scale(ScaleFactors::from_raw(0x2006, 3150).unwrap());
        let scale = mechanism.scale();
        let skew = (MAX_SKEW_DEG * std::f64::consts::PI / 180.0).tan();
        let needed = (918.0 * scale.x_mm_per_tick() * skew / scale.y_mm_per_tick()).ceil();
        assert!(needed > 40.0);
        let limit = mechanism.max_diagonal_dy(XTicks::new(918));
        assert!(f64::from(limit.get()) >= needed);
        assert_eq!(mechanism.max_diagonal_dy(XTicks::new(-918)), limit);
    }

    #[test]
    fn alignment_scans() {
        let mut mechanism = on_sheet(100, 400);
        assert_eq!(mechanism.check(&scan(ScanDirection::Forward, 400)), Ok(()));
        // A backward scan only inside a sheet read, before the Y rules.
        assert_eq!(
            refusal(&mechanism, &scan(ScanDirection::Backward, 10)),
            Refusal::BackwardScanOutsideRead
        );
        let mut no_sheet = Mechanism::new(SheetAtStart::NotGripped);
        read_position(&mut no_sheet, 100, 0);
        assert_eq!(
            refusal(&no_sheet, &scan(ScanDirection::Backward, 10)),
            Refusal::BackwardScanOutsideRead
        );
        assert_eq!(
            refusal(&no_sheet, &scan(ScanDirection::Forward, 10)),
            Refusal::NoSheet { command: Mnemonic::As }
        );
        assert_eq!(no_sheet.check(&scan(ScanDirection::Left, 110)), Ok(()));
        mechanism.set_reverse_moves_allowed(true);
        assert_eq!(mechanism.check(&scan(ScanDirection::Backward, 126)), Ok(()));
        assert!(matches!(
            refusal(&mechanism, &scan(ScanDirection::Backward, 127)),
            Refusal::BelowFloor { .. }
        ));
        assert!(matches!(
            refusal(&mechanism, &scan(ScanDirection::Backward, 190)),
            Refusal::ReverseTooLong { .. }
        ));
        let near_end = on_sheet(100, 1700);
        assert!(matches!(
            refusal(&near_end, &scan(ScanDirection::Forward, 301)),
            Refusal::AboveCeiling { .. }
        ));
    }

    #[test]
    fn grip_eject_and_the_floor() {
        let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
        mechanism.apply_reply(&request(GripSheet), OK, false);
        assert_eq!(
            mechanism.sheet(),
            Sheet::Held(HeldSheet { floor: YFloor::Pending, ceiling: None, read: false })
        );
        assert_eq!(mechanism.position(), HeadPosition::Unknown);
        read_position(&mut mechanism, 0, 274);
        assert_eq!(mechanism.y_floor(), Some(YTicks::new(274)));
        // Only the first XY after GP sets the floor.
        read_position(&mut mechanism, 0, 500);
        assert_eq!(mechanism.y_floor(), Some(YTicks::new(274)));
        mechanism.set_y_ceiling(YTicks::new(2000));
        mechanism.mark_sheet_read();
        // A second GP keeps the ceiling, makes the floor pending, clears the read.
        mechanism.apply_reply(&request(GripSheet), OK, false);
        assert_eq!(
            mechanism.sheet(),
            Sheet::Held(HeldSheet {
                floor: YFloor::Pending,
                ceiling: Some(YTicks::new(2000)),
                read: false
            })
        );
        // A failed GP keeps a pending floor pending.
        mechanism.apply_reply(&request(GripSheet), FAILED, false);
        assert_eq!(
            mechanism.sheet(),
            Sheet::Held(HeldSheet {
                floor: YFloor::Pending,
                ceiling: Some(YTicks::new(2000)),
                read: false
            })
        );
        // A failed EP forgets the sheet's bounds but not the sheet.
        read_position(&mut mechanism, 0, 274);
        mechanism.apply_reply(&request(EjectSheet), FAILED, false);
        assert_eq!(mechanism.sheet(), Sheet::Held(HeldSheet::default()));
        assert_eq!(mechanism.position(), HeadPosition::Unknown);
        mechanism.mark_eject_failed();
        assert_eq!(mechanism.sheet(), Sheet::EjectFailed);
        assert!(!mechanism.set_y_ceiling(YTicks::new(100)));
        mechanism.apply_reply(&request(EjectSheet), FAILED, false);
        assert_eq!(mechanism.sheet(), Sheet::EjectFailed);
        // A GP failure keeps the failed eject; a GP answered clears it.
        mechanism.apply_reply(&request(GripSheet), FAILED, false);
        assert_eq!(mechanism.sheet(), Sheet::EjectFailed);
        mechanism.apply_reply(&request(GripSheet), OK, false);
        assert!(matches!(mechanism.sheet(), Sheet::Held(HeldSheet { floor: YFloor::Pending, .. })));
        mechanism.apply_reply(&request(EjectSheet), OK, false);
        assert_eq!(mechanism.sheet(), Sheet::Out);
        assert_eq!(mechanism.y_ceiling(), None);
        mechanism.mark_eject_failed();
        assert_eq!(mechanism.sheet(), Sheet::Out);
    }

    #[test]
    fn a_failed_grip_may_have_gripped() {
        // A GP failure other than 0x14, with no hold seen, records a sheet as held.
        let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
        mechanism.apply_reply(&request(GripSheet), FAILED, false);
        assert_eq!(mechanism.sheet(), Sheet::Held(HeldSheet::default()));
        // Status 0x14, or a hold seen: the firmware ejected by itself.
        let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
        mechanism.apply_reply(&request(GripSheet), ABORTED, false);
        assert_eq!(mechanism.sheet(), Sheet::Out);
        mechanism.apply_reply(&request(GripSheet), FAILED, true);
        assert_eq!(mechanism.sheet(), Sheet::Out);
    }

    #[test]
    fn moves_and_locations() {
        let mut mechanism = on_sheet(100, 400);
        mechanism.apply_reply(&mh(20, 0), OK, false);
        assert_eq!(
            mechanism.position(),
            HeadPosition::Known { x: XTicks::new(120), y: YTicks::new(400), uncertainty: 0 }
        );
        mechanism.apply_reply(&mh(-20, 30), OK, false);
        mechanism.apply_reply(&mh(5, 5), OK, false);
        assert_eq!(
            mechanism.position(),
            HeadPosition::Known { x: XTicks::new(105), y: YTicks::new(435), uncertainty: 2 }
        );
        read_position(&mut mechanism, 105, 436);
        assert_eq!(
            mechanism.position(),
            HeadPosition::Known { x: XTicks::new(105), y: YTicks::new(436), uncertainty: 0 }
        );
        mechanism.apply_reply(&mh(5, 0), FAILED, false);
        assert_eq!(mechanism.position(), HeadPosition::Unknown);
        // An MH answered on an unknown position leaves it unknown.
        mechanism.apply_reply(&mh(5, 0), OK, false);
        assert_eq!(mechanism.position(), HeadPosition::Unknown);
        // A short XY reply sets nothing.
        mechanism.apply_reply(&request(ReadHeadPosition), Outcome::Answered(&[0, 1]), false);
        assert_eq!(mechanism.position(), HeadPosition::Unknown);

        let plaque = request(MoveToLocation(Location::Plaque));
        read_position(&mut mechanism, 0, 400);
        mechanism.apply_reply(&plaque, OK, false);
        assert_eq!(mechanism.location(), Some(Location::Plaque));
        assert_eq!(mechanism.position(), HeadPosition::Unknown);
        let cs = Request::Stream(StreamCommand::Stationary(ReadingCount::new(25).unwrap()));
        mechanism.apply_reply(&cs, OK, false);
        read_position(&mut mechanism, 32, 400);
        assert_eq!(mechanism.location(), Some(Location::Plaque));
        mechanism.apply_reply(&ms(100, 0), OK, false);
        assert_eq!((mechanism.location(), mechanism.position()), (None, HeadPosition::Unknown));
        mechanism.apply_reply(&plaque, FAILED, false);
        assert_eq!(mechanism.location(), None);
        mechanism.apply_reply(&plaque, OK, false);
        read_position(&mut mechanism, 32, 400);
        mechanism.apply_stale_reply();
        assert_eq!((mechanism.location(), mechanism.position()), (None, HeadPosition::Unknown));
        read_position(&mut mechanism, 32, 400);
        mechanism.apply_reply(&scan(ScanDirection::Right, 10), FAILED, false);
        assert_eq!(mechanism.position(), HeadPosition::Unknown);
    }

    #[test]
    fn tracked_settings() {
        let mut mechanism = Mechanism::new(SheetAtStart::MayBeGripped);
        assert_eq!(mechanism.settings(), TrackedSettings::default());
        mechanism.apply_reply(&request(SetHeadSpeed(HeadSpeed::BASE)), OK, false);
        mechanism.apply_reply(&request(SetSampleRate(SampleRate::PerSecond100)), OK, false);
        mechanism.apply_reply(&request(SetLampMode(LampMode::On)), OK, false);
        assert_eq!(
            mechanism.settings(),
            TrackedSettings {
                head_speed: Some(Setting::Known(HeadSpeed::BASE)),
                lamp_mode: Some(Setting::Known(LampMode::On)),
                sample_rate: Some(Setting::Known(SampleRate::PerSecond100)),
            }
        );
        // A change of LM starts a lamp epoch; setting the same value does not.
        assert!(mechanism.take_lamp_epoch_pending());
        mechanism.apply_reply(&request(SetLampMode(LampMode::On)), OK, false);
        assert!(!mechanism.lamp_epoch_pending());
        // A failed set forgets that setting.
        mechanism.apply_reply(&request(SetHeadSpeed(HeadSpeed::DEFAULT_ROW_MAX)), FAILED, false);
        assert_eq!(mechanism.settings().head_speed, None);
        // A query records the value read (exact width only).
        mechanism.apply_reply(&request(ReadHeadSpeed), Outcome::Answered(&[0x02, 0x93]), false);
        let speed_659 = Some(Setting::Known(HeadSpeed::DEFAULT_ROW_MAX));
        assert_eq!(mechanism.settings().head_speed, speed_659);
        mechanism.apply_reply(&request(ReadHeadSpeed), Outcome::Answered(&[0x02, 0x93, 0]), false);
        assert_eq!(mechanism.settings().head_speed, speed_659);
        // A value the driver never sets is kept as reported.
        mechanism.apply_reply(&request(ReadHeadSpeed), Outcome::Answered(&[0x04, 0xB0]), false);
        assert_eq!(mechanism.settings().head_speed, Some(Setting::OutOfRange(1200)));
        assert_eq!(Setting::<HeadSpeed>::reported(1200).ticks_per_second(), 1200);
        mechanism.apply_reply(&request(ReadLampMode), Outcome::Answered(&[2]), false);
        assert_eq!(mechanism.settings().lamp_mode, Some(Setting::OutOfRange(2)));
        mechanism.apply_reply(&request(ReadSampleRate), Outcome::Answered(&[0, 50]), false);
        assert_eq!(mechanism.settings().sample_rate, Some(Setting::OutOfRange(50)));
        // Status 0x14 on any command forgets all three, and so does MR.
        mechanism.apply_reply(&request(GripSheet), ABORTED, false);
        assert_eq!(mechanism.settings(), TrackedSettings::default());
        mechanism.apply_reply(&request(SetSampleRate(SampleRate::PerSecond100)), OK, false);
        mechanism.apply_reply(&request(Reset), OK, false);
        assert_eq!(mechanism.settings(), TrackedSettings::default());
    }

    #[test]
    fn the_lamp() {
        let mut mechanism = Mechanism::new(SheetAtStart::MayBeGripped);
        let cs = StreamCommand::Stationary(ReadingCount::new(1).unwrap());
        // With the lamp mode not known, a CS may light the lamp.
        mechanism.note_stream_sent(&cs);
        assert_eq!(mechanism.lamp(), Lamp::MayBeOn);
        mechanism.apply_reply(&request(SwitchLampOff), FAILED, false);
        assert_eq!(mechanism.lamp(), Lamp::MayBeOn);
        mechanism.apply_reply(&request(SwitchLampOff), OK, false);
        assert_eq!(mechanism.lamp(), Lamp::Off);
        assert!(mechanism.take_lamp_epoch_pending());
        // LM 0: a CS reads dark, but an AS lights the lamp anyway.
        mechanism.apply_reply(&request(SetLampMode(LampMode::Off)), OK, false);
        mechanism.note_stream_sent(&cs);
        assert_eq!(mechanism.lamp(), Lamp::Off);
        let backward = AlignmentScan::new(ScanDirection::Forward, 10).unwrap();
        mechanism.note_stream_sent(&StreamCommand::Alignment(backward));
        assert_eq!(mechanism.lamp(), Lamp::MayBeOn);
        // Lamp-off events start an epoch; inside a sheet read they are counted.
        mechanism.take_lamp_epoch_pending();
        mechanism.apply_event(Event::LampOff);
        assert!(mechanism.take_lamp_epoch_pending());
        assert_eq!(mechanism.lamp_off_events_in_read(), 0);
        mechanism.set_reverse_moves_allowed(true);
        mechanism.apply_event(Event::LampOff);
        assert_eq!(mechanism.take_lamp_off_events_in_read(), 1);
        assert_eq!(mechanism.lamp_off_events_in_read(), 0);
    }

    #[test]
    fn a_button_hold_resets_the_record() {
        // test_dtp70.c, A1-01: sheet, lamp, position and Y limits reset; the MH refused.
        let mut mechanism = on_sheet(300, 600);
        mechanism.apply_reply(&request(SetHeadSpeed(HeadSpeed::BASE)), OK, false);
        mechanism.note_stream_sent(&StreamCommand::Stationary(ReadingCount::new(1).unwrap()));
        mechanism.apply_event(Event::ButtonPressed);
        assert!(mechanism.check(&mh(300, 0)).is_ok());
        mechanism.apply_event(Event::ButtonHeld);
        assert_eq!(mechanism.sheet(), Sheet::Out);
        assert_eq!(mechanism.lamp(), Lamp::Off);
        assert_eq!(mechanism.position(), HeadPosition::Unknown);
        assert_eq!((mechanism.y_floor(), mechanism.y_ceiling()), (None, None));
        assert_eq!(mechanism.settings(), TrackedSettings::default());
        assert!(matches!(refusal(&mechanism, &mh(300, 0)), Refusal::PositionUnknown { .. }));
    }

    #[test]
    fn refusals_read_as_the_user_guide_says() {
        let text = Refusal::NoSheet { command: Mnemonic::Mh }.to_string();
        assert!(text.starts_with("A DTP70 move outside the safe range was refused (nothing sent)"));
        let form = Refusal::Form(FormError::NullMove);
        assert!(!form.is_position_guard());
        assert!(form.to_string().starts_with("Command not on the DTP70 driver's allow list"));
        assert_eq!(
            Mechanism::new(SheetAtStart::NotGripped).max_reverse_feed_mm().get().round(),
            20.0
        );
    }

    fn ml(location: Location) -> Request {
        request(MoveToLocation(location))
    }

    #[test]
    fn the_cleaning_position_needs_an_idle_instrument() {
        let cleaning = Location::OpticsCleaning;
        let busy = |reason| Refusal::MoveWhileBusy { location: cleaning, reason };
        // At a session start a sheet may be gripped until the eject.
        let start = Mechanism::new(SheetAtStart::MayBeGripped);
        assert_eq!(refusal(&start, &ml(cleaning)), busy(Busy::SheetHeld));
        let mut idle = Mechanism::new(SheetAtStart::MayBeGripped);
        idle.apply_reply(&request(EjectSheet), OK, false);
        assert_eq!(idle.check(&ml(cleaning)), Ok(()));
        // Without a known position: ML needs none.
        assert_eq!(idle.position(), HeadPosition::Unknown);
        // An eject that failed.
        let mut failed = Mechanism::new(SheetAtStart::MayBeGripped);
        failed.mark_eject_failed();
        assert_eq!(refusal(&failed, &ml(cleaning)), busy(Busy::SheetHeld));
        // A sheet gripped.
        assert_eq!(refusal(&on_sheet(0, 274), &ml(cleaning)), busy(Busy::SheetHeld));
        // Inside a sheet read (not reachable without a sheet, refused all the same).
        let mut reading = Mechanism::new(SheetAtStart::NotGripped);
        reading.set_reverse_moves_allowed(true);
        assert_eq!(refusal(&reading, &ml(cleaning)), busy(Busy::ReadInProgress));
        // The lamp may be on, until LP 00.
        let mut lit = Mechanism::new(SheetAtStart::NotGripped);
        lit.note_stream_sent(&StreamCommand::Stationary(ReadingCount::new(1).unwrap()));
        assert_eq!(refusal(&lit, &ml(cleaning)), busy(Busy::LampMayBeOn));
        lit.apply_reply(&request(SwitchLampOff), OK, false);
        assert_eq!(lit.check(&ml(cleaning)), Ok(()));
        // Not a position guard: a read is not retried for it.
        assert!(!busy(Busy::SheetHeld).is_position_guard());
        assert_eq!(
            busy(Busy::SheetHeld).to_string(),
            "The DTP70 head was not moved to the optics cleaning position (ML 04); nothing was \
             sent: a sheet is or may be gripped (eject it first)"
        );
    }

    #[test]
    fn after_the_cleaning_position_only_the_park_moves() {
        let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
        assert_eq!(mechanism.cleaning_position(), CleaningPosition::NotSent);
        mechanism.apply_reply(&ml(Location::OpticsCleaning), OK, false);
        assert_eq!(mechanism.cleaning_position(), CleaningPosition::MayBeThere);
        assert_eq!(mechanism.location(), Some(Location::OpticsCleaning));
        assert_eq!(mechanism.position(), HeadPosition::Unknown);
        // An XY makes the position known; the moves stay refused.
        read_position(&mut mechanism, 520, 0);
        assert!(matches!(mechanism.position(), HeadPosition::Known { .. }));
        assert_eq!(mechanism.cleaning_position(), CleaningPosition::MayBeThere);
        let at_cleaning = |command| Refusal::HeadAtCleaningPosition { command };
        for (request, mnemonic) in [
            (mh(10, 0), Mnemonic::Mh),
            (request(GripSheet), Mnemonic::Gp),
            (request(EjectSheet), Mnemonic::Ep),
            (request(Reset), Mnemonic::Mr),
            (ml(Location::Plaque), Mnemonic::Ml),
            (ml(Location::DarkReference), Mnemonic::Ml),
            (ml(Location::Backer), Mnemonic::Ml),
            (ms(100, 0), Mnemonic::Ms),
            (scan(ScanDirection::Right, 10), Mnemonic::As),
            (
                Request::Stream(StreamCommand::Stationary(ReadingCount::new(1).unwrap())),
                Mnemonic::Cs,
            ),
        ] {
            assert_eq!(refusal(&mechanism, &request), at_cleaning(mnemonic), "{request}");
            assert!(!at_cleaning(mnemonic).is_position_guard());
        }
        // Queries, settings, the lamp off, ML 04 again and ML 00 are allowed.
        for allowed in [
            request(ReadHeadPosition),
            request(SetHeadSpeed(HeadSpeed::BASE)),
            request(SwitchLampOff),
            ml(Location::OpticsCleaning),
            ml(Location::Park),
        ] {
            assert_eq!(mechanism.check(&allowed), Ok(()), "{allowed}");
        }
        // A button hold, a stale reply and a failed ML 00 leave the head where it may be.
        mechanism.apply_event(Event::ButtonHeld);
        mechanism.apply_stale_reply();
        mechanism.apply_reply(&ml(Location::Park), FAILED, false);
        assert_eq!(mechanism.cleaning_position(), CleaningPosition::MayBeThere);
        assert!(mechanism.check(&request(GripSheet)).is_err());
        // An ML 00 answered parks it: everything is allowed again.
        mechanism.apply_reply(&ml(Location::Park), OK, false);
        assert_eq!(mechanism.cleaning_position(), CleaningPosition::NotSent);
        assert_eq!(mechanism.location(), Some(Location::Park));
        assert_eq!(mechanism.check(&request(GripSheet)), Ok(()));
        assert_eq!(
            at_cleaning(Mnemonic::Gp).to_string(),
            "GP was refused (nothing sent): the DTP70 head may be at the optics cleaning \
             position - park it first (ML 00)"
        );
    }

    #[test]
    fn a_failed_move_to_the_cleaning_position_may_have_moved() {
        let mut mechanism = Mechanism::new(SheetAtStart::NotGripped);
        mechanism.apply_reply(&ml(Location::OpticsCleaning), FAILED, false);
        assert_eq!(mechanism.cleaning_position(), CleaningPosition::MayBeThere);
        assert_eq!(mechanism.location(), None);
        assert!(mechanism.check(&request(GripSheet)).is_err());
        let mut aborted = Mechanism::new(SheetAtStart::NotGripped);
        aborted.apply_reply(&ml(Location::OpticsCleaning), ABORTED, true);
        assert_eq!(aborted.cleaning_position(), CleaningPosition::MayBeThere);
    }
}

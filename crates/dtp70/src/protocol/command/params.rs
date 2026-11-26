//! The parameters of the command forms: range-checked types, so that a value outside the
//! permitted range cannot be written down, and [`FormError`] for a form the allow list
//! does not contain.

use std::fmt;

use crate::units::{HeadSpeed, OutOfRange, XTicks, YTicks};

/// A command form the allow list does not contain. Nothing was sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FormError {
    /// `|dx|` or `|dy|` of a move or row scan above [`MAX_MOVE_TICKS`]: far beyond any
    /// real move. Checked before any arithmetic on the move.
    #[error("move of {dx}, {dy} exceeds {MAX_MOVE_TICKS} ticks on an axis")]
    MoveTooLarge {
        /// The X part.
        dx: XTicks,
        /// The Y part.
        dy: YTicks,
    },
    /// `MH 0 0`: never sent to the instrument, and no caller needs it.
    #[error("a move of 0, 0 has never been sent to the DTP70")]
    NullMove,
    /// An `MS` with dx 0: never sent to the instrument.
    #[error("a row scan without X travel has never been sent to the DTP70")]
    ScanWithoutX,
    /// A parameter outside its range.
    #[error(transparent)]
    OutOfRange(#[from] OutOfRange),
}

impl FormError {
    /// Whether the refusal comes from the position guards' magnitude rule rather than
    /// from the form itself.
    #[must_use]
    pub const fn is_position_guard(&self) -> bool {
        matches!(self, Self::MoveTooLarge { .. })
    }
}

/// Largest `|dx|` or `|dy|` of an `MH` or `MS`, ticks: far beyond the X travel (950 ticks)
/// and the longest sheet, 381 mm (about 3610 Y ticks), and small enough that a position plus a move
/// cannot overflow. A safety limit of the driver.
pub const MAX_MOVE_TICKS: u32 = 100_000;

/// The version string `VI` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum VersionId {
    /// The boot code.
    Boot = 0,
    /// The firmware stored in flash.
    Firmware = 1,
    /// The application currently executing.
    Application = 2,
}

impl VersionId {
    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        self as u8
    }
}

/// The serial number slot `SN` reads (read form only). The meaning of slots 1 to 3 is
/// assumed, not verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SerialSlot {
    /// The instrument's serial number.
    Instrument = 0,
    /// Digital board.
    DigitalBoard = 1,
    /// Optics.
    Optics = 2,
    /// Calibration plaque.
    Plaque = 3,
}

impl SerialSlot {
    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        self as u8
    }
}

/// The position of the UV filter lever, by the index of its factory white R400/R700 ratio:
/// the index `UR` reads (read form only), and the UV filter state a calibration detects
/// (the index of the ratio the white is nearer) or may be required to detect. Index 1 is
/// "UV excluded" (lever on the right), index 0 "UV included" (lever on the left, the
/// factory setting).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum UvRatioIndex {
    /// `UR 00`: UV included.
    Zero = 0,
    /// `UR 01`: UV excluded.
    One = 1,
}

impl UvRatioIndex {
    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        self as u8
    }
}

/// The LED colour `IS` sets. The instrument's indicator is documented as amber (yellow)
/// when ready for commands, green when ready to scan or scanning, and red on an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum LedState {
    /// Idle, amber.
    Idle = 0,
    /// Ready, or a page in progress: green.
    Ready = 1,
    /// Error: red.
    Error = 2,
}

impl LedState {
    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        self as u8
    }
}

/// The lamp mode `LM` sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum LampMode {
    /// A stationary scan reads with the lamp dark (the dark reading).
    Off = 0,
    /// The lamp lights at the next scan and stays on.
    On = 1,
}

impl LampMode {
    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        self as u8
    }
}

/// The sample rate `SR` sets: only 100 readings per second, the instrument's specified
/// rate, the power-on value and the only one ever sent. Other rates have never been sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SampleRate {
    /// 100 readings per second.
    PerSecond100,
}

impl SampleRate {
    /// Readings per second.
    #[must_use]
    pub const fn readings_per_second(self) -> u16 {
        match self {
            Self::PerSecond100 => 100,
        }
    }
}

/// The head X of the white plaque (`ML 01`) on the unit, ticks: also the nominal mapping
/// before `ML 01` is read.
pub(crate) const PLAQUE_NOMINAL_X: XTicks = XTicks::new(32);

/// A fixed head location `ML` moves to. Y is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Location {
    /// Home or park, and measuring start, X 0.
    Park = 0,
    /// The white calibration plaque, X 32 on the unit.
    Plaque = 1,
    /// The black calibration region (the dark reference), X -2 on the unit.
    DarkReference = 2,
    /// The black/white backer test location, X 86 on the unit.
    Backer = 3,
    /// The optics cleaning position: the head at the centre of the measurement path,
    /// where the operator can reach the optics glass (from below), the UV filter lever and
    /// the white calibration reference (behind the front cover). The move takes about
    /// 0.8 s, and `ML 00` back about 1.05 s. Its head X there is not known. The
    /// guards allow it only with no sheet held, outside a sheet read and with the lamp
    /// off, and allow nothing mechanical after it but `ML 00` and `ML 04` again
    /// ([`Mechanism::check`](crate::mechanism::Mechanism::check)).
    OpticsCleaning = 4,
}

impl Location {
    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        self as u8
    }

    /// The head X the location has on the unit, ticks; `None` for
    /// [`Location::OpticsCleaning`], whose X on the unit is not known.
    #[must_use]
    pub const fn nominal_x(self) -> Option<XTicks> {
        match self {
            Self::Park => Some(XTicks::new(0)),
            Self::Plaque => Some(PLAQUE_NOMINAL_X),
            Self::DarkReference => Some(XTicks::new(-2)),
            Self::Backer => Some(XTicks::new(86)),
            Self::OpticsCleaning => None,
        }
    }
}

impl fmt::Display for Location {
    /// Where the location is, in words, with its `ML` form.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Park => "the park position",
            Self::Plaque => "the white calibration plaque",
            Self::DarkReference => "the dark reference",
            Self::Backer => "the backer test location",
            Self::OpticsCleaning => "the optics cleaning position",
        };
        write!(f, "{name} (ML {:02})", self.byte())
    }
}

/// A displacement of the head and the paper in whole ticks: a move, a row's travel, a
/// scan's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TickOffset {
    /// Head X.
    pub x: XTicks,
    /// Paper Y.
    pub y: YTicks,
}

impl TickOffset {
    /// The offset (`x`, `y`).
    #[must_use]
    pub const fn new(x: XTicks, y: YTicks) -> Self {
        Self { x, y }
    }
}

/// Checks the magnitude of a move, the guards' first rule, before any arithmetic on it.
fn check_magnitude(offset: TickOffset) -> Result<(), FormError> {
    let TickOffset { x: dx, y: dy } = offset;
    if dx.unsigned_abs() > MAX_MOVE_TICKS || dy.unsigned_abs() > MAX_MOVE_TICKS {
        Err(FormError::MoveTooLarge { dx, dy })
    } else {
        Ok(())
    }
}

/// A relative move of the head (dx) and the paper (dy), for `MH`. Never 0, 0, and at most
/// [`MAX_MOVE_TICKS`] on each axis. Positive dx moves the head right; positive dy feeds
/// the paper forward, negative dy backwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HeadMove {
    offset: TickOffset,
}

impl HeadMove {
    /// A move by `offset`.
    ///
    /// # Errors
    ///
    /// [`FormError::MoveTooLarge`] (checked first), then [`FormError::NullMove`].
    pub fn new(offset: TickOffset) -> Result<Self, FormError> {
        check_magnitude(offset)?;
        if offset.x.is_zero() && offset.y.is_zero() {
            return Err(FormError::NullMove);
        }
        Ok(Self { offset })
    }

    /// The head move (x) and the paper feed (y).
    #[must_use]
    pub const fn offset(self) -> TickOffset {
        self.offset
    }

    /// Whether both axes move: such a move can end a tick off in X or Y.
    #[must_use]
    pub const fn is_diagonal(self) -> bool {
        !self.offset.x.is_zero() && !self.offset.y.is_zero()
    }
}

/// A scan while moving, for `MS`: travel dx (never 0) and dy (0, or a small feed for a
/// rotated sheet), at most [`MAX_MOVE_TICKS`] on each axis. It carries the head speed the
/// row runs at (set with `HS` before): it is not sent, but sets the stream's timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RowScan {
    travel: TickOffset,
    timeout_speed: u16,
}

impl RowScan {
    /// A row scan by `travel` at `speed`.
    ///
    /// # Errors
    ///
    /// [`FormError::MoveTooLarge`] (checked first), then [`FormError::ScanWithoutX`].
    pub fn new(travel: TickOffset, speed: HeadSpeed) -> Result<Self, FormError> {
        Self::with_reported_speed(travel, speed.ticks_per_second())
    }

    /// A row scan by `travel` at the head speed the instrument reported for `HS`, in
    /// ticks/s, which may lie outside the speeds the driver sets; 0 times the scan as the
    /// slowest speed the driver sets, 50 ticks/s.
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn with_reported_speed(
        travel: TickOffset,
        ticks_per_second: u16,
    ) -> Result<Self, FormError> {
        check_magnitude(travel)?;
        if travel.x.is_zero() {
            return Err(FormError::ScanWithoutX);
        }
        let timeout_speed =
            if ticks_per_second > 0 { ticks_per_second } else { HeadSpeed::MIN.ticks_per_second() };
        Ok(Self { travel, timeout_speed })
    }

    /// The head travel (x) and the paper feed (y).
    #[must_use]
    pub const fn travel(self) -> TickOffset {
        self.travel
    }

    /// The head travel.
    #[must_use]
    pub const fn dx(self) -> XTicks {
        self.travel.x
    }

    /// The paper feed.
    #[must_use]
    pub const fn dy(self) -> YTicks {
        self.travel.y
    }

    /// The head speed the timeout is computed from, ticks/s (never 0).
    #[must_use]
    pub const fn timeout_speed(self) -> u16 {
        self.timeout_speed
    }
}

/// The number of readings of a stationary scan, `CS n`: 1 to 500 (a driver rule; the
/// largest sent to the unit is 300, which streamed its readings in 3.0 s; the lamp warm-up
/// may ask for up to 500).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReadingCount(u16);

impl ReadingCount {
    /// The largest count.
    const MAX: u16 = 500;

    /// A count of readings.
    ///
    /// # Errors
    ///
    /// [`FormError::OutOfRange`] outside 1..=500.
    pub fn new(readings: u16) -> Result<Self, FormError> {
        if (1..=Self::MAX).contains(&readings) {
            Ok(Self(readings))
        } else {
            Err(FormError::OutOfRange(OutOfRange {
                quantity: "stationary scan readings",
                value: i64::from(readings),
                range: format!("1..={}", Self::MAX),
            }))
        }
    }

    /// The count.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }
}

/// The direction of an alignment scan, `AS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ScanDirection {
    /// +X, the head moves right.
    Right = 0,
    /// -X, the head moves left.
    Left = 1,
    /// +Y, the paper is fed forward (top to bottom of the sheet).
    Forward = 2,
    /// -Y, the paper is fed back (bottom to top).
    Backward = 3,
}

impl ScanDirection {
    /// Every direction, in code order.
    #[cfg(test)]
    pub(super) const ALL: [Self; 4] = [Self::Right, Self::Left, Self::Forward, Self::Backward];

    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        self as u8
    }

    /// The most steps the driver scans in this direction (a driver rule): 240 across the
    /// feed, 400 along it.
    #[must_use]
    pub const fn max_steps(self) -> u16 {
        match self {
            Self::Right | Self::Left => AlignmentScan::MAX_STEPS_ACROSS,
            Self::Forward | Self::Backward => AlignmentScan::MAX_STEPS_ALONG,
        }
    }

    /// The travel of `steps` ticks in this direction: one tick per step on its axis, none
    /// on the other.
    #[must_use]
    pub fn travel(self, steps: u16) -> TickOffset {
        let steps = i32::from(steps);
        let (x, y) = match self {
            Self::Right => (steps, 0),
            Self::Left => (-steps, 0),
            Self::Forward => (0, steps),
            Self::Backward => (0, -steps),
        };
        TickOffset { x: XTicks::new(x), y: YTicks::new(y) }
    }
}

/// An alignment scan, `AS wl n dir step`: sample the 540 nm channel at each of `steps`
/// whole steps of one tick in `direction`. The wavelength (540 nm) and the step code
/// (0, whole steps) are the only ones ever sent and are fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AlignmentScan {
    direction: ScanDirection,
    steps: u16,
}

impl AlignmentScan {
    /// Most steps across the feed (directions right and left).
    const MAX_STEPS_ACROSS: u16 = 240;

    /// Most steps along the feed (directions forward and backward).
    const MAX_STEPS_ALONG: u16 = 400;

    /// The step code of whole steps, one tick each: the only one sent.
    pub(super) const WHOLE_STEPS: u8 = 0;

    /// A scan of `steps` ticks in `direction`.
    ///
    /// # Errors
    ///
    /// [`FormError::OutOfRange`] unless `steps` is 1 to the direction's maximum.
    pub fn new(direction: ScanDirection, steps: u16) -> Result<Self, FormError> {
        if (1..=direction.max_steps()).contains(&steps) {
            Ok(Self { direction, steps })
        } else {
            Err(FormError::OutOfRange(OutOfRange {
                quantity: "alignment scan steps",
                value: i64::from(steps),
                range: format!(
                    "1..={} across the feed, 1..={} along it",
                    Self::MAX_STEPS_ACROSS,
                    Self::MAX_STEPS_ALONG
                ),
            }))
        }
    }

    /// The direction.
    #[must_use]
    pub const fn direction(self) -> ScanDirection {
        self.direction
    }

    /// The number of steps, one tick each.
    #[must_use]
    pub const fn steps(self) -> u16 {
        self.steps
    }

    /// The head's and the paper's travel over the scan: [`ScanDirection::travel`].
    #[must_use]
    pub fn travel(self) -> TickOffset {
        self.direction.travel(self.steps)
    }
}

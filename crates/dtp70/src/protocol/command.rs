//! Every command the driver can send, as types.
//!
//! This module is the allow list. A command form exists here only if it has been sent to
//! the instrument in exactly that form and the owner approved it; its parameters are
//! range-checked types, so a value outside the permitted range cannot be written down.
//! The write forms of factory data (`SN`, `FS`, `LC`, `LW`, `UR`, `SS`, `GG` with a
//! longer payload), the blob writes, firmware loading and every command of unknown
//! effect have no type and cannot be sent.
//!
//! [`Command`] holds the forms answered by one reply; each form is also a type that
//! implements [`CommandForm`], which decodes its reply into a typed value.
//! [`StreamCommand`] holds the three measurement streams. [`Request`] is either.

use std::fmt;
use std::time::Duration;

use crate::units::{Band, Celsius, HeadSpeed, OutOfRange, XTicks, YTicks};

/// The two letters that name a command on the wire. Only the mnemonics the driver may
/// send exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mnemonic {
    /// `MN`: model name.
    Mn,
    /// `VI`: version strings.
    Vi,
    /// `SN`: serial numbers.
    Sn,
    /// `SF`: mm per tick.
    Sf,
    /// `FS`: actual channel wavelength.
    Fs,
    /// `LC`: lamp compensation coefficient.
    Lc,
    /// `LW`: white plaque reflectance.
    Lw,
    /// `UR`: UV ratio.
    Ur,
    /// `GC`: protected blob (size, or a read).
    Gc,
    /// `MT`: lamp temperature.
    Mt,
    /// `GG`: usage counter.
    Gg,
    /// `IS`: LED.
    Is,
    /// `XY`: head position.
    Xy,
    /// `HS`: head speed.
    Hs,
    /// `SR`: sample rate.
    Sr,
    /// `LM`: lamp mode.
    Lm,
    /// `AF`: divisor of alignment scan positions.
    Af,
    /// `SS`: 560 nm white baseline.
    Ss,
    /// `LP`: lamp off.
    Lp,
    /// `GP`: grip paper.
    Gp,
    /// `EP`: eject paper.
    Ep,
    /// `MR`: reset of unknown scope.
    Mr,
    /// `ML`: move the head to a fixed location.
    Ml,
    /// `MH`: relative move.
    Mh,
    /// `CS`: counted stationary scan (stream).
    Cs,
    /// `MS`: scan while moving (stream).
    Ms,
    /// `AS`: alignment scan (stream).
    As,
}

impl Mnemonic {
    /// The two ASCII letters, as sent.
    #[must_use]
    pub const fn letters(self) -> [u8; 2] {
        match self {
            Self::Mn => *b"MN",
            Self::Vi => *b"VI",
            Self::Sn => *b"SN",
            Self::Sf => *b"SF",
            Self::Fs => *b"FS",
            Self::Lc => *b"LC",
            Self::Lw => *b"LW",
            Self::Ur => *b"UR",
            Self::Gc => *b"GC",
            Self::Mt => *b"MT",
            Self::Gg => *b"GG",
            Self::Is => *b"IS",
            Self::Xy => *b"XY",
            Self::Hs => *b"HS",
            Self::Sr => *b"SR",
            Self::Lm => *b"LM",
            Self::Af => *b"AF",
            Self::Ss => *b"SS",
            Self::Lp => *b"LP",
            Self::Gp => *b"GP",
            Self::Ep => *b"EP",
            Self::Mr => *b"MR",
            Self::Ml => *b"ML",
            Self::Mh => *b"MH",
            Self::Cs => *b"CS",
            Self::Ms => *b"MS",
            Self::As => *b"AS",
        }
    }
}

impl fmt::Display for Mnemonic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [first, second] = self.letters();
        write!(f, "{}{}", char::from(first), char::from(second))
    }
}

// ---------------------------------------------------------------------------------------
// Timeouts

/// Reply timeout of a query or setting. The firmware stays silent for about 4.8 s while
/// it acts on a button hold, so a short timeout would kill a live session.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(12);

/// Reply timeout of a mechanical command (`GP`, `EP`, `ML`, `MH`, `MR`). No observed move
/// took a second.
pub const MOVE_TIMEOUT: Duration = Duration::from_secs(60);

/// `CS n` stream timeout: this base, plus [`STATIONARY_SCAN_PER_READING`] per reading.
pub const STATIONARY_SCAN_BASE: Duration = Duration::from_secs(12);

/// `CS n` stream timeout added per reading.
pub const STATIONARY_SCAN_PER_READING: Duration = Duration::from_millis(50);

/// `MS` stream timeout: this base, plus [`ROW_SCAN_TIMEOUT_FACTOR`] times the nominal
/// travel time.
pub const ROW_SCAN_BASE: Duration = Duration::from_secs(10);

/// `MS` stream timeout: the factor on the nominal travel time |dx| / head speed.
pub const ROW_SCAN_TIMEOUT_FACTOR: f64 = 2.0;

/// `AS n` stream timeout: this base, plus [`ALIGNMENT_SCAN_PER_STEP`] per step (the lamp
/// may have to light, and the speed is not known).
pub const ALIGNMENT_SCAN_BASE: Duration = Duration::from_secs(15);

/// `AS n` stream timeout added per step.
pub const ALIGNMENT_SCAN_PER_STEP: Duration = Duration::from_millis(100);

/// The reply timeout class of a command that is answered by one reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimeoutClass {
    /// A query or setting: [`QUERY_TIMEOUT`].
    Query,
    /// A mechanical command: [`MOVE_TIMEOUT`].
    Move,
}

impl TimeoutClass {
    /// The timeout.
    #[must_use]
    pub const fn duration(self) -> Duration {
        match self {
            Self::Query => QUERY_TIMEOUT,
            Self::Move => MOVE_TIMEOUT,
        }
    }
}

// ---------------------------------------------------------------------------------------
// Parameters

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
pub enum VersionId {
    /// 0: the boot code.
    Boot,
    /// 1: the firmware stored in flash.
    Firmware,
    /// 2: the application currently executing.
    Application,
}

impl VersionId {
    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        match self {
            Self::Boot => 0,
            Self::Firmware => 1,
            Self::Application => 2,
        }
    }
}

/// The serial number slot `SN` reads (read form only). The meaning of slots 1 to 3 is
/// assumed, not verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SerialSlot {
    /// 0: the instrument's serial number.
    Instrument,
    /// 1: digital board.
    DigitalBoard,
    /// 2: optics.
    Optics,
    /// 3: calibration plaque.
    Plaque,
}

impl SerialSlot {
    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        match self {
            Self::Instrument => 0,
            Self::DigitalBoard => 1,
            Self::Optics => 2,
            Self::Plaque => 3,
        }
    }
}

/// The UV ratio index `UR` reads (read form only): the factory white R400/R700 ratio for
/// each position of the UV filter lever. Index 1 is "UV excluded" (lever on the right),
/// index 0 "UV included" (lever on the left, the factory setting).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UvRatioIndex {
    /// `UR 00`: UV included.
    Zero,
    /// `UR 01`: UV excluded.
    One,
}

impl UvRatioIndex {
    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        match self {
            Self::Zero => 0,
            Self::One => 1,
        }
    }
}

/// The LED colour `IS` sets. The instrument's indicator is documented as amber (yellow)
/// when ready for commands, green when ready to scan or scanning, and red on an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LedState {
    /// 0: idle, amber.
    Idle,
    /// 1: ready, or a page in progress: green.
    Ready,
    /// 2: error: red.
    Error,
}

impl LedState {
    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Ready => 1,
            Self::Error => 2,
        }
    }
}

/// The lamp mode `LM` sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LampMode {
    /// 0: a stationary scan reads with the lamp dark (the dark reading).
    Off,
    /// 1: the lamp lights at the next scan and stays on.
    On,
}

impl LampMode {
    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::On => 1,
        }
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
pub const PLAQUE_NOMINAL_X: XTicks = XTicks::new(32);

/// A fixed head location `ML` moves to. Y is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Location {
    /// 0: home or park, and measuring start, X 0.
    Park,
    /// 1: the white calibration plaque, X 32 on the unit.
    Plaque,
    /// 2: the black calibration region (the dark reference), X -2 on the unit.
    DarkReference,
    /// 3: the black/white backer test location, X 86 on the unit.
    Backer,
    /// 4: the optics cleaning position: the head at the centre of the measurement path,
    /// where the operator can reach the optics glass (from below), the UV filter lever and
    /// the white calibration reference (behind the front cover). The move takes about
    /// 0.8 s, and `ML 00` back about 1.05 s. Its head X there is not known. The
    /// guards allow it only with no sheet held, outside a sheet read and with the lamp
    /// off, and allow nothing mechanical after it but `ML 00` and `ML 04` again
    /// ([`Mechanism::check`](crate::mechanism::Mechanism::check)).
    OpticsCleaning,
}

impl Location {
    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        match self {
            Self::Park => 0,
            Self::Plaque => 1,
            Self::DarkReference => 2,
            Self::Backer => 3,
            Self::OpticsCleaning => 4,
        }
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

/// Checks the magnitude of a move, the guards' first rule, before any arithmetic on it.
fn check_magnitude(dx: XTicks, dy: YTicks) -> Result<(), FormError> {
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
    dx: XTicks,
    dy: YTicks,
}

impl HeadMove {
    /// A move by dx, dy.
    ///
    /// # Errors
    ///
    /// [`FormError::MoveTooLarge`] (checked first), then [`FormError::NullMove`].
    pub fn new(dx: XTicks, dy: YTicks) -> Result<Self, FormError> {
        check_magnitude(dx, dy)?;
        if dx.is_zero() && dy.is_zero() {
            return Err(FormError::NullMove);
        }
        Ok(Self { dx, dy })
    }

    /// The head move.
    #[must_use]
    pub const fn dx(self) -> XTicks {
        self.dx
    }

    /// The paper feed.
    #[must_use]
    pub const fn dy(self) -> YTicks {
        self.dy
    }

    /// Whether both axes move: such a move can end a tick off in X or Y.
    #[must_use]
    pub const fn is_diagonal(self) -> bool {
        !self.dx.is_zero() && !self.dy.is_zero()
    }
}

/// A scan while moving, for `MS`: travel dx (never 0) and dy (0, or a small feed for a
/// rotated sheet), at most [`MAX_MOVE_TICKS`] on each axis. It carries the head speed the
/// row runs at (set with `HS` before): it is not sent, but sets the stream's timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RowScan {
    dx: XTicks,
    dy: YTicks,
    timeout_speed: u16,
}

impl RowScan {
    /// A row scan by dx, dy at `speed`.
    ///
    /// # Errors
    ///
    /// [`FormError::MoveTooLarge`] (checked first), then [`FormError::ScanWithoutX`].
    pub fn new(dx: XTicks, dy: YTicks, speed: HeadSpeed) -> Result<Self, FormError> {
        Self::with_reported_speed(dx, dy, speed.ticks_per_second())
    }

    /// A row scan by dx, dy at the head speed the instrument reported for `HS`, in
    /// ticks/s, which may lie outside the speeds the driver sets; 0 times the scan as
    /// [`HeadSpeed::MIN`].
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn with_reported_speed(
        dx: XTicks,
        dy: YTicks,
        ticks_per_second: u16,
    ) -> Result<Self, FormError> {
        check_magnitude(dx, dy)?;
        if dx.is_zero() {
            return Err(FormError::ScanWithoutX);
        }
        let timeout_speed =
            if ticks_per_second > 0 { ticks_per_second } else { HeadSpeed::MIN.ticks_per_second() };
        Ok(Self { dx, dy, timeout_speed })
    }

    /// The head travel.
    #[must_use]
    pub const fn dx(self) -> XTicks {
        self.dx
    }

    /// The paper feed.
    #[must_use]
    pub const fn dy(self) -> YTicks {
        self.dy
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
    pub const MAX: u16 = 500;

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
pub enum ScanDirection {
    /// 0: +X, the head moves right.
    Right,
    /// 1: -X, the head moves left.
    Left,
    /// 2: +Y, the paper is fed forward (top to bottom of the sheet).
    Forward,
    /// 3: -Y, the paper is fed back (bottom to top).
    Backward,
}

impl ScanDirection {
    /// Every direction, in code order.
    pub const ALL: [Self; 4] = [Self::Right, Self::Left, Self::Forward, Self::Backward];

    /// The value on the wire.
    #[must_use]
    pub const fn byte(self) -> u8 {
        match self {
            Self::Right => 0,
            Self::Left => 1,
            Self::Forward => 2,
            Self::Backward => 3,
        }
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
    pub const MAX_STEPS_ACROSS: u16 = 240;

    /// Most steps along the feed (directions forward and backward).
    pub const MAX_STEPS_ALONG: u16 = 400;

    /// The step code of whole steps, one tick each: the only one sent.
    pub const WHOLE_STEPS: u8 = 0;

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

    /// The head's travel in X, ticks: one per step for the X directions, else 0.
    #[must_use]
    pub fn dx(self) -> XTicks {
        let steps = i32::from(self.steps);
        match self.direction {
            ScanDirection::Right => XTicks::new(steps),
            ScanDirection::Left => XTicks::new(-steps),
            ScanDirection::Forward | ScanDirection::Backward => XTicks::ZERO,
        }
    }

    /// The paper's travel in Y, ticks: one per step for the Y directions, else 0.
    #[must_use]
    pub fn dy(self) -> YTicks {
        let steps = i32::from(self.steps);
        match self.direction {
            ScanDirection::Forward => YTicks::new(steps),
            ScanDirection::Backward => YTicks::new(-steps),
            ScanDirection::Right | ScanDirection::Left => YTicks::ZERO,
        }
    }
}

// ---------------------------------------------------------------------------------------
// Replies

/// Most bytes of a reply whose payload is not used (an action): longer is an error, as
/// the reply cannot be right.
pub const ACTION_REPLY_LIMIT: usize = 64;

/// Most bytes of the `MN` reply ("DTP70" and a NUL on the unit).
pub const MODEL_REPLY_LIMIT: usize = 63;

/// Most bytes of a `VI` or `SN` reply (35 at most on the unit).
pub const IDENTITY_REPLY_LIMIT: usize = 128;

/// A reply payload that cannot be the answer to its command. The session stays alive:
/// the frame was consumed whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReplyError {
    /// The reply has fewer bytes than the command's reply must have.
    #[error("{actual} bytes, expected {expected}")]
    Length {
        /// Bytes required.
        expected: usize,
        /// Bytes received.
        actual: usize,
    },
    /// The reply has more bytes than the command's reply can have.
    #[error("{actual} bytes, at most {limit} expected")]
    TooLong {
        /// Most bytes allowed.
        limit: usize,
        /// Bytes received.
        actual: usize,
    },
}

/// A text reply (`MN`, `VI`, `SN`), as received: ASCII, not reliably NUL terminated.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TextReply(Vec<u8>);

impl TextReply {
    /// The bytes as received.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// Whether the reply starts with `prefix` (for example `b"DTP70"` for the model).
    #[must_use]
    pub fn starts_with(&self, prefix: &[u8]) -> bool {
        self.0.starts_with(prefix)
    }

    /// The reply as a printable string: up to the first NUL, each byte that is not
    /// printable ASCII replaced by '.', trailing spaces removed.
    #[must_use]
    pub fn to_display_string(&self) -> String {
        let text: String = self
            .0
            .iter()
            .take_while(|&&byte| byte != 0)
            .map(
                |&byte| {
                    if byte == b' ' || byte.is_ascii_graphic() { char::from(byte) } else { '.' }
                },
            )
            .collect();
        text.trim_end_matches(' ').to_owned()
    }
}

impl fmt::Display for TextReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_display_string())
    }
}

/// The raw `SF` reply: mm per tick = value / 32768 for each axis. See
/// [`ScaleFactors::from_raw`](crate::units::ScaleFactors::from_raw).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RawScale {
    /// X, u16.
    pub x: u16,
    /// Y, u16.
    pub y: u16,
}

/// The head position `XY` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    /// Head X.
    pub x: XTicks,
    /// Paper Y.
    pub y: YTicks,
}

impl Position {
    /// Decodes an `XY` reply.
    ///
    /// # Errors
    ///
    /// [`ReplyError`] unless the reply is exactly 4 bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ReplyError> {
        let [x0, x1, y0, y1] = exact::<4>(payload)?;
        Ok(Self {
            x: XTicks::from(i16::from_be_bytes([x0, x1])),
            y: YTicks::from(i16::from_be_bytes([y0, y1])),
        })
    }
}

/// Requires a reply of exactly `N` bytes.
fn exact<const N: usize>(payload: &[u8]) -> Result<[u8; N], ReplyError> {
    <[u8; N]>::try_from(payload).map_err(|_| {
        if payload.len() > N {
            ReplyError::TooLong { limit: N, actual: payload.len() }
        } else {
            ReplyError::Length { expected: N, actual: payload.len() }
        }
    })
}

/// Accepts any reply up to `limit` bytes.
fn at_most(payload: &[u8], limit: usize) -> Result<&[u8], ReplyError> {
    if payload.len() > limit {
        Err(ReplyError::TooLong { limit, actual: payload.len() })
    } else {
        Ok(payload)
    }
}

/// A command form answered by one reply, with its typed reply.
pub trait CommandForm: Into<Command> + Copy {
    /// The decoded reply.
    type Reply;

    /// Decodes the payload of a status 00 reply.
    ///
    /// # Errors
    ///
    /// [`ReplyError`] if the payload has the wrong length.
    fn decode_reply(&self, payload: &[u8]) -> Result<Self::Reply, ReplyError>;
}

macro_rules! command_forms {
    ($(
        $(#[$doc:meta])*
        $name:ident => $mnemonic:ident, $class:ident;
    )*) => {
        /// Every command form the driver may send that is answered by one reply.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Command {
            $(
                $(#[$doc])*
                $name($name),
            )*
        }

        $(
            impl From<$name> for Command {
                fn from(command: $name) -> Self {
                    Self::$name(command)
                }
            }
        )*

        impl Command {
            /// The command's mnemonic.
            #[must_use]
            pub const fn mnemonic(&self) -> Mnemonic {
                match self {
                    $(Self::$name(_) => Mnemonic::$mnemonic,)*
                }
            }

            /// The command's reply timeout class.
            #[must_use]
            pub const fn timeout_class(&self) -> TimeoutClass {
                match self {
                    $(Self::$name(_) => TimeoutClass::$class,)*
                }
            }
        }

        #[cfg(test)]
        impl Command {
            /// The name of every form, in declaration order: the allow-list test checks
            /// that it builds every one.
            const FORM_NAMES: &[&str] = &[$(stringify!($name)),*];

            /// The name of the form.
            const fn form_name(&self) -> &'static str {
                match self {
                    $(Self::$name(_) => stringify!($name),)*
                }
            }
        }
    };
}

command_forms! {
    /// `MN`: the model name.
    ReadModelName => Mn, Query;
    /// `VI id`: a version string.
    ReadVersion => Vi, Query;
    /// `SN id`: a serial number (read form).
    ReadSerialNumber => Sn, Query;
    /// `SF`: mm per tick of both axes.
    ReadScaleFactors => Sf, Query;
    /// `FS wl`: a channel's actual centre wavelength (read form).
    ReadChannelWavelength => Fs, Query;
    /// `LC wl`: a channel's lamp compensation coefficient (read form).
    ReadLampCompensation => Lc, Query;
    /// `LW wl`: the white plaque's reflectance in a channel (read form).
    ReadPlaqueReflectance => Lw, Query;
    /// `UR n`: a UV ratio (read form).
    ReadUvRatio => Ur, Query;
    /// `GC`: the protected blob's size.
    ReadBlobSize => Gc, Query;
    /// `GC off len`: part of the protected blob.
    ReadBlob => Gc, Query;
    /// `MT`: the lamp temperature, sent without a parameter.
    ReadLampTemperature => Mt, Query;
    /// `GG 00`: the lamp-on time, seconds (read form).
    ReadLampUsage => Gg, Query;
    /// `IS v`: set the LED (the query form is never sent).
    SetLed => Is, Query;
    /// `XY`: the head position.
    ReadHeadPosition => Xy, Query;
    /// `HS`: read the head speed.
    ReadHeadSpeed => Hs, Query;
    /// `SR`: read the sample rate.
    ReadSampleRate => Sr, Query;
    /// `LM`: read the lamp mode.
    ReadLampMode => Lm, Query;
    /// `AF`: the divisor of alignment scan positions.
    ReadAlignmentDivisor => Af, Query;
    /// `SS`: the 560 nm white baseline (read form; the 2-byte form would write it).
    ReadWhiteBaseline => Ss, Query;
    /// `HS v`: set the head speed.
    SetHeadSpeed => Hs, Query;
    /// `SR v`: set the sample rate.
    SetSampleRate => Sr, Query;
    /// `LM v`: set the lamp mode.
    SetLampMode => Lm, Query;
    /// `LP 00`: switch the lamp off now.
    SwitchLampOff => Lp, Query;
    /// `GP`: grip the sheet. Moves the paper.
    GripSheet => Gp, Move;
    /// `EP`: eject the sheet. Moves the paper.
    EjectSheet => Ep, Move;
    /// `MR`: reset of unknown scope; nothing has been seen to move.
    Reset => Mr, Move;
    /// `ML n`: move the head to a fixed location. Moves the head.
    MoveToLocation => Ml, Move;
    /// `MH dx dy`: relative move. Moves the head and the paper.
    MoveHead => Mh, Move;
}

/// `MN`: the model name ("DTP70" and a NUL on the unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadModelName;

/// `VI id`: a version string ("X-Rite DTP70 Firmware Version: G718" for id 1 on the unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadVersion(pub VersionId);

/// `SN id`: a serial number ("002367" for slot 0 on the unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadSerialNumber(pub SerialSlot);

/// `SF`: mm per tick of both axes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadScaleFactors;

/// `FS wl`: a channel's actual centre wavelength; the reply is nm x 100.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadChannelWavelength(pub Band);

/// `LC wl`: a channel's lamp compensation coefficient; the reply is the coefficient
/// x 1e7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadLampCompensation(pub Band);

/// `LW wl`: the white plaque's reflectance in a channel; the reply is signed, percent
/// x 1e6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadPlaqueReflectance(pub Band);

/// `UR n`: a UV ratio; the reply is the ratio x 1e7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadUvRatio(pub UvRatioIndex);

/// `GC`: the protected blob's size, bytes (1280 on the unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadBlobSize;

/// `GC off len`: `length` bytes of the protected blob from `offset`. The only payload
/// whose values the allow list does not check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadBlob {
    /// First byte, from the blob's start.
    pub offset: u16,
    /// Bytes to read; the reply must have exactly this many.
    pub length: u16,
}

/// `MT`: the lamp temperature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadLampTemperature;

/// `GG 00`: the lamp usage counter, seconds of lamp-on time. Gauges 1 and 2 do not exist
/// here: the unit answers both with 0x04 (bad parameters), so firmware G718 does not
/// implement them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadLampUsage;

/// `IS v`: set the LED.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SetLed(pub LedState);

/// `XY`: the head position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadHeadPosition;

/// `HS`: read the head speed, ticks/s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadHeadSpeed;

/// `SR`: read the sample rate, readings/s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadSampleRate;

/// `LM`: read the lamp mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadLampMode;

/// `AF`: the divisor of alignment scan positions (8 on the unit: positions are in 1/8
/// tick).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadAlignmentDivisor;

/// `SS`: the factory 560 nm white count (15961 on the unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadWhiteBaseline;

/// `HS v`: set the head speed, ticks/s; 1000 is the documented maximum setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SetHeadSpeed(pub HeadSpeed);

/// `SR v`: set the sample rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SetSampleRate(pub SampleRate);

/// `LM v`: set the lamp mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SetLampMode(pub LampMode);

/// `LP 00`: switch the lamp off now; event 5 follows. `LP` with any other value has never
/// been sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SwitchLampOff;

/// `GP`: grip the sheet and pull it in by 2-3 mm. Runs whether or not a sheet is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GripSheet;

/// `EP`: push the sheet out. Harmless with an empty feeder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EjectSheet;

/// `MR`: a reset of unknown scope, sent before each calibration. Nothing has been seen
/// to move; it is treated as potentially mechanical.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Reset;

/// `ML n`: move the head to a fixed location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MoveToLocation(pub Location);

/// `MH dx dy`: move the head and the paper relative to where they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MoveHead(pub HeadMove);

macro_rules! fixed_reply {
    ($($name:ident => $reply:ty, $decode:expr;)*) => {
        $(
            impl CommandForm for $name {
                type Reply = $reply;

                fn decode_reply(&self, payload: &[u8]) -> Result<Self::Reply, ReplyError> {
                    $decode(payload)
                }
            }
        )*
    };
}

fixed_reply! {
    ReadModelName => TextReply,
        |payload| at_most(payload, MODEL_REPLY_LIMIT).map(|bytes| TextReply(bytes.to_vec()));
    ReadVersion => TextReply,
        |payload| at_most(payload, IDENTITY_REPLY_LIMIT).map(|bytes| TextReply(bytes.to_vec()));
    ReadSerialNumber => TextReply,
        |payload| at_most(payload, IDENTITY_REPLY_LIMIT).map(|bytes| TextReply(bytes.to_vec()));
    ReadScaleFactors => RawScale, |payload| {
        exact::<4>(payload).map(|[x0, x1, y0, y1]| RawScale {
            x: u16::from_be_bytes([x0, x1]),
            y: u16::from_be_bytes([y0, y1]),
        })
    };
    ReadChannelWavelength => u32, |payload| exact::<4>(payload).map(u32::from_be_bytes);
    ReadLampCompensation => u32, |payload| exact::<4>(payload).map(u32::from_be_bytes);
    ReadPlaqueReflectance => i32, |payload| exact::<4>(payload).map(i32::from_be_bytes);
    ReadUvRatio => u32, |payload| exact::<4>(payload).map(u32::from_be_bytes);
    ReadBlobSize => u16, |payload| exact::<2>(payload).map(u16::from_be_bytes);
    ReadLampTemperature => Celsius,
        |payload| exact::<2>(payload).map(|bytes| Celsius::from_lamp_count(u16::from_be_bytes(bytes)));
    ReadLampUsage => u32, |payload| exact::<4>(payload).map(u32::from_be_bytes);
    ReadHeadPosition => Position, Position::decode;
    ReadHeadSpeed => u16, |payload| exact::<2>(payload).map(u16::from_be_bytes);
    ReadSampleRate => u16, |payload| exact::<2>(payload).map(u16::from_be_bytes);
    ReadLampMode => u8, |payload| exact::<1>(payload).map(u8::from_be_bytes);
    ReadAlignmentDivisor => u8, |payload| exact::<1>(payload).map(u8::from_be_bytes);
    ReadWhiteBaseline => u16, |payload| exact::<2>(payload).map(u16::from_be_bytes);
    SetLed => (), action;
    SetHeadSpeed => (), action;
    SetSampleRate => (), action;
    SetLampMode => (), action;
    SwitchLampOff => (), action;
    GripSheet => (), action;
    EjectSheet => (), action;
    Reset => (), action;
    MoveToLocation => (), action;
    MoveHead => (), action;
}

impl CommandForm for ReadBlob {
    type Reply = Vec<u8>;

    fn decode_reply(&self, payload: &[u8]) -> Result<Self::Reply, ReplyError> {
        let expected = usize::from(self.length);
        match payload.len() {
            length if length > expected => {
                Err(ReplyError::TooLong { limit: expected, actual: length })
            }
            length if length < expected => Err(ReplyError::Length { expected, actual: length }),
            _ => Ok(payload.to_vec()),
        }
    }
}

/// The reply of an action: its payload is not used, but more than
/// [`ACTION_REPLY_LIMIT`] bytes cannot be right.
fn action(payload: &[u8]) -> Result<(), ReplyError> {
    at_most(payload, ACTION_REPLY_LIMIT).map(|_| ())
}

impl Command {
    /// The payload, big endian, in wire order.
    #[must_use]
    pub fn payload(&self) -> Payload {
        match *self {
            Self::ReadModelName(_)
            | Self::ReadScaleFactors(_)
            | Self::ReadBlobSize(_)
            | Self::ReadLampTemperature(_)
            | Self::ReadHeadPosition(_)
            | Self::ReadHeadSpeed(_)
            | Self::ReadSampleRate(_)
            | Self::ReadLampMode(_)
            | Self::ReadAlignmentDivisor(_)
            | Self::ReadWhiteBaseline(_)
            | Self::GripSheet(_)
            | Self::EjectSheet(_)
            | Self::Reset(_) => Payload::new([]),
            Self::ReadVersion(ReadVersion(id)) => Payload::new([id.byte()]),
            Self::ReadSerialNumber(ReadSerialNumber(slot)) => Payload::new([slot.byte()]),
            Self::ReadChannelWavelength(ReadChannelWavelength(band))
            | Self::ReadLampCompensation(ReadLampCompensation(band))
            | Self::ReadPlaqueReflectance(ReadPlaqueReflectance(band)) => {
                Payload::new(band.wavelength_nm().to_be_bytes())
            }
            Self::ReadUvRatio(ReadUvRatio(index)) => Payload::new([index.byte()]),
            Self::ReadBlob(ReadBlob { offset, length }) => {
                let [offset_high, offset_low] = offset.to_be_bytes();
                let [length_high, length_low] = length.to_be_bytes();
                Payload::new([offset_high, offset_low, length_high, length_low])
            }
            Self::ReadLampUsage(_) | Self::SwitchLampOff(_) => Payload::new([0]),
            Self::SetLed(SetLed(state)) => Payload::new([state.byte()]),
            Self::SetHeadSpeed(SetHeadSpeed(speed)) => {
                Payload::new(speed.ticks_per_second().to_be_bytes())
            }
            Self::SetSampleRate(SetSampleRate(rate)) => {
                Payload::new(rate.readings_per_second().to_be_bytes())
            }
            Self::SetLampMode(SetLampMode(mode)) => Payload::new([mode.byte()]),
            Self::MoveToLocation(MoveToLocation(location)) => Payload::new([location.byte()]),
            Self::MoveHead(MoveHead(head_move)) => move_payload(head_move.dx, head_move.dy),
        }
    }

    /// The reply timeout.
    #[must_use]
    pub const fn reply_timeout(&self) -> Duration {
        self.timeout_class().duration()
    }
}

/// The payload of `MH` and `MS`: i32 dx, then i32 dy.
fn move_payload(dx: XTicks, dy: YTicks) -> Payload {
    let [x0, x1, x2, x3] = dx.get().to_be_bytes();
    let [y0, y1, y2, y3] = dy.get().to_be_bytes();
    Payload::new([x0, x1, x2, x3, y0, y1, y2, y3])
}

/// Most payload bytes of a request: `MH` and `MS` carry 8.
pub const MAX_REQUEST_PAYLOAD: usize = 8;

/// A request's payload: at most [`MAX_REQUEST_PAYLOAD`] bytes, held inline. Its length is
/// fixed when it is built, from an array whose size is checked at compile time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Payload {
    bytes: [u8; MAX_REQUEST_PAYLOAD],
    length: u8,
}

impl Payload {
    /// The payload of `bytes`. An array longer than [`MAX_REQUEST_PAYLOAD`] does not
    /// compile.
    #[must_use]
    pub fn new<const N: usize>(bytes: [u8; N]) -> Self {
        #[expect(clippy::cast_possible_truncation, reason = "N is at most 8, checked first")]
        let length = const {
            assert!(N <= MAX_REQUEST_PAYLOAD, "a request payload has at most 8 bytes");
            N as u8
        };
        let mut inline = [0; MAX_REQUEST_PAYLOAD];
        for (slot, byte) in inline.iter_mut().zip(bytes) {
            *slot = byte;
        }
        Self { bytes: inline, length }
    }

    /// The bytes.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.length)).unwrap_or_default()
    }

    /// The number of bytes, as the frame's size field carries it.
    #[must_use]
    pub const fn size(&self) -> u32 {
        // Lossless: at most 8.
        self.length as u32
    }
}

impl std::ops::Deref for Payload {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

// ---------------------------------------------------------------------------------------
// Streams

/// Bytes of a `CS` or `MS` stream record. The first record of a stream is its header.
pub const MEASUREMENT_RECORD_BYTES: usize = 40;

/// Bytes of an `AS` stream record. `AS` has no header record.
pub const ALIGNMENT_RECORD_BYTES: usize = 6;

/// A raw `CS` or `MS` record: twenty big-endian 16-bit words (decoded by the spectral
/// layer).
pub type MeasurementRecord = [u8; MEASUREMENT_RECORD_BYTES];

/// A raw `AS` record: u16 count, then X and Y relative to the scan start in 1/`AF` tick.
pub type AlignmentRecord = [u8; ALIGNMENT_RECORD_BYTES];

/// A measurement stream: sent with reply id 0x06 and answered by a start token, one data
/// frame per record and an end token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamCommand {
    /// `CS n`: n readings at the current position, after a header record. The lamp
    /// lights if the lamp mode is on; nothing moves.
    Stationary(ReadingCount),
    /// `MS dx dy`: a reading every 1/`SR` s while the head moves by dx, dy, after a
    /// header record. Moves the head (and the paper for a diagonal row).
    Moving(RowScan),
    /// `AS 540 n dir 0`: one 540 nm reading per step, no header. Moves the head or the
    /// paper, and lights the lamp whatever the lamp mode.
    Alignment(AlignmentScan),
}

impl StreamCommand {
    /// The command's mnemonic.
    #[must_use]
    pub const fn mnemonic(&self) -> Mnemonic {
        match self {
            Self::Stationary(_) => Mnemonic::Cs,
            Self::Moving(_) => Mnemonic::Ms,
            Self::Alignment(_) => Mnemonic::As,
        }
    }

    /// The payload, big endian.
    #[must_use]
    pub fn payload(&self) -> Payload {
        match *self {
            Self::Stationary(count) => Payload::new(count.get().to_be_bytes()),
            Self::Moving(scan) => move_payload(scan.dx, scan.dy),
            Self::Alignment(scan) => {
                let [wavelength_high, wavelength_low] =
                    Band::ALIGNMENT.wavelength_nm().to_be_bytes();
                let [steps_high, steps_low] = scan.steps.to_be_bytes();
                Payload::new([
                    wavelength_high,
                    wavelength_low,
                    steps_high,
                    steps_low,
                    scan.direction.byte(),
                    AlignmentScan::WHOLE_STEPS,
                ])
            }
        }
    }

    /// The timeout of the whole stream, from the moment it is sent. It is summed in `f64`
    /// seconds and rounded to the nanosecond once.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        let seconds = match *self {
            Self::Stationary(count) => {
                STATIONARY_SCAN_BASE.as_secs_f64()
                    + f64::from(count.get()) * STATIONARY_SCAN_PER_READING.as_secs_f64()
            }
            Self::Moving(scan) => {
                ROW_SCAN_BASE.as_secs_f64()
                    + ROW_SCAN_TIMEOUT_FACTOR * f64::from(scan.dx.unsigned_abs())
                        / f64::from(scan.timeout_speed)
            }
            Self::Alignment(scan) => {
                ALIGNMENT_SCAN_BASE.as_secs_f64()
                    + ALIGNMENT_SCAN_PER_STEP.as_secs_f64() * f64::from(scan.steps)
            }
        };
        Duration::from_secs_f64(seconds)
    }
}

/// Splits a stream's concatenated data into records of `N` bytes.
///
/// # Errors
///
/// The data's length if it is not a whole number of records.
pub fn split_records<const N: usize>(data: &[u8]) -> Result<Vec<[u8; N]>, usize> {
    let (records, rest) = data.as_chunks::<N>();
    if rest.is_empty() { Ok(records.to_vec()) } else { Err(data.len()) }
}

/// A command or a stream: everything that can go on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Request {
    /// A command answered by one reply.
    Command(Command),
    /// A measurement stream.
    Stream(StreamCommand),
}

impl Request {
    /// The mnemonic.
    #[must_use]
    pub const fn mnemonic(&self) -> Mnemonic {
        match self {
            Self::Command(command) => command.mnemonic(),
            Self::Stream(stream) => stream.mnemonic(),
        }
    }

    /// The payload.
    #[must_use]
    pub fn payload(&self) -> Payload {
        match self {
            Self::Command(command) => command.payload(),
            Self::Stream(stream) => stream.payload(),
        }
    }

    /// Whether it is a stream (sent with reply id 0x06).
    #[must_use]
    pub const fn is_stream(&self) -> bool {
        matches!(self, Self::Stream(_))
    }
}

impl From<Command> for Request {
    fn from(command: Command) -> Self {
        Self::Command(command)
    }
}

impl From<StreamCommand> for Request {
    fn from(stream: StreamCommand) -> Self {
        Self::Stream(stream)
    }
}

impl fmt::Display for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.mnemonic())?;
        for byte in self.payload().iter() {
            write!(f, " {byte:02x}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use crate::protocol::frame::encode;

    /// The allow list, written out: mnemonic, payload bytes, stream, and the parameter
    /// values allowed (for one-byte and two-byte parameters), or `None` where a guard, not a
    /// range, decides.
    fn allow_list() -> BTreeMap<(String, usize, bool), Option<BTreeSet<u32>>> {
        let range = |values: std::ops::RangeInclusive<u32>| Some(values.collect::<BTreeSet<_>>());
        let bands = Some((400..=700).step_by(20).collect::<BTreeSet<u32>>());
        let mut table = BTreeMap::new();
        for mnemonic in
            ["MN", "SF", "GC", "MT", "XY", "AF", "SS", "HS", "SR", "LM", "GP", "EP", "MR"]
        {
            table.insert((mnemonic.to_owned(), 0, false), None);
        }
        table.insert(("VI".to_owned(), 1, false), range(0..=2));
        table.insert(("SN".to_owned(), 1, false), range(0..=3));
        for mnemonic in ["FS", "LC", "LW"] {
            table.insert((mnemonic.to_owned(), 2, false), bands.clone());
        }
        table.insert(("UR".to_owned(), 1, false), range(0..=1));
        table.insert(("GG".to_owned(), 1, false), range(0..=0));
        table.insert(("GC".to_owned(), 4, false), None);
        table.insert(("IS".to_owned(), 1, false), range(0..=2));
        table.insert(("HS".to_owned(), 2, false), range(50..=1000));
        table.insert(("SR".to_owned(), 2, false), range(100..=100));
        table.insert(("LM".to_owned(), 1, false), range(0..=1));
        table.insert(("LP".to_owned(), 1, false), range(0..=0));
        // ML 04 is the optics cleaning position.
        table.insert(("ML".to_owned(), 1, false), range(0..=4));
        table.insert(("MH".to_owned(), 8, false), None);
        table.insert(("CS".to_owned(), 2, true), range(1..=500));
        table.insert(("MS".to_owned(), 8, true), None);
        table.insert(("AS".to_owned(), 6, true), None);
        table
    }

    /// Moves and row scans whose payload layout is checked: both signs, both axes, the
    /// magnitude limit.
    const MOVES: [(i32, i32); 6] =
        [(1, -1), (-1, 1), (600, 0), (-600, 12), (100_000, -100_000), (-100_000, 100_000)];

    /// One command of each form: the allow-list test expands each into every value of its
    /// form ([`every_value_of_form`]) and checks that every form has a witness.
    fn command_witnesses() -> Vec<Command> {
        vec![
            ReadModelName.into(),
            ReadVersion(VersionId::Boot).into(),
            ReadSerialNumber(SerialSlot::Instrument).into(),
            ReadScaleFactors.into(),
            ReadChannelWavelength(Band::ALL[0]).into(),
            ReadLampCompensation(Band::ALL[0]).into(),
            ReadPlaqueReflectance(Band::ALL[0]).into(),
            ReadUvRatio(UvRatioIndex::Zero).into(),
            ReadBlobSize.into(),
            ReadBlob { offset: 0, length: 0x500 }.into(),
            ReadLampTemperature.into(),
            ReadLampUsage.into(),
            SetLed(LedState::Idle).into(),
            ReadHeadPosition.into(),
            ReadHeadSpeed.into(),
            ReadSampleRate.into(),
            ReadLampMode.into(),
            ReadAlignmentDivisor.into(),
            ReadWhiteBaseline.into(),
            SetHeadSpeed(HeadSpeed::BASE).into(),
            SetSampleRate(SampleRate::PerSecond100).into(),
            SetLampMode(LampMode::On).into(),
            SwitchLampOff.into(),
            GripSheet.into(),
            EjectSheet.into(),
            Reset.into(),
            MoveToLocation(Location::Park).into(),
            MoveHead(HeadMove::new(XTicks::new(1), YTicks::new(-1)).unwrap()).into(),
        ]
    }

    /// Every value of the form `witness` is of that its types accept (every raw value of a
    /// ranged parameter is tried). The match is exhaustive, so a new form does not compile
    /// until it is expanded here.
    fn every_value_of_form(witness: Command) -> Vec<Command> {
        match witness {
            Command::ReadModelName(_) => vec![ReadModelName.into()],
            Command::ReadVersion(_) => {
                [VersionId::Boot, VersionId::Firmware, VersionId::Application]
                    .map(|id| ReadVersion(id).into())
                    .to_vec()
            }
            Command::ReadSerialNumber(_) => [
                SerialSlot::Instrument,
                SerialSlot::DigitalBoard,
                SerialSlot::Optics,
                SerialSlot::Plaque,
            ]
            .map(|slot| ReadSerialNumber(slot).into())
            .to_vec(),
            Command::ReadScaleFactors(_) => vec![ReadScaleFactors.into()],
            Command::ReadChannelWavelength(_) => {
                every_band().map(|band| ReadChannelWavelength(band).into()).collect()
            }
            Command::ReadLampCompensation(_) => {
                every_band().map(|band| ReadLampCompensation(band).into()).collect()
            }
            Command::ReadPlaqueReflectance(_) => {
                every_band().map(|band| ReadPlaqueReflectance(band).into()).collect()
            }
            Command::ReadUvRatio(_) => [UvRatioIndex::Zero, UvRatioIndex::One]
                .map(|index| ReadUvRatio(index).into())
                .to_vec(),
            Command::ReadBlobSize(_) => vec![ReadBlobSize.into()],
            Command::ReadBlob(_) => vec![ReadBlob { offset: 0, length: 0x500 }.into()],
            Command::ReadLampTemperature(_) => vec![ReadLampTemperature.into()],
            Command::ReadLampUsage(_) => vec![ReadLampUsage.into()],
            Command::SetLed(_) => [LedState::Idle, LedState::Ready, LedState::Error]
                .map(|state| SetLed(state).into())
                .to_vec(),
            Command::ReadHeadPosition(_) => vec![ReadHeadPosition.into()],
            Command::ReadHeadSpeed(_) => vec![ReadHeadSpeed.into()],
            Command::ReadSampleRate(_) => vec![ReadSampleRate.into()],
            Command::ReadLampMode(_) => vec![ReadLampMode.into()],
            Command::ReadAlignmentDivisor(_) => vec![ReadAlignmentDivisor.into()],
            Command::ReadWhiteBaseline(_) => vec![ReadWhiteBaseline.into()],
            Command::SetHeadSpeed(_) => (0..=u16::MAX)
                .filter_map(|speed| HeadSpeed::new(speed).ok())
                .map(|speed| SetHeadSpeed(speed).into())
                .collect(),
            Command::SetSampleRate(_) => vec![SetSampleRate(SampleRate::PerSecond100).into()],
            Command::SetLampMode(_) => {
                [LampMode::Off, LampMode::On].map(|mode| SetLampMode(mode).into()).to_vec()
            }
            Command::SwitchLampOff(_) => vec![SwitchLampOff.into()],
            Command::GripSheet(_) => vec![GripSheet.into()],
            Command::EjectSheet(_) => vec![EjectSheet.into()],
            Command::Reset(_) => vec![Reset.into()],
            Command::MoveToLocation(_) => [
                Location::Park,
                Location::Plaque,
                Location::DarkReference,
                Location::Backer,
                Location::OpticsCleaning,
            ]
            .map(|location| MoveToLocation(location).into())
            .to_vec(),
            Command::MoveHead(_) => MOVES
                .map(|(dx, dy)| {
                    MoveHead(HeadMove::new(XTicks::new(dx), YTicks::new(dy)).unwrap()).into()
                })
                .to_vec(),
        }
    }

    /// Every value of the stream form `witness` is of that its types accept. Exhaustive,
    /// like [`every_value_of_form`].
    fn every_value_of_stream_form(witness: StreamCommand) -> Vec<StreamCommand> {
        match witness {
            StreamCommand::Stationary(_) => (0..=u16::MAX)
                .filter_map(|count| ReadingCount::new(count).ok())
                .map(StreamCommand::Stationary)
                .collect(),
            StreamCommand::Moving(_) => MOVES
                .map(|(dx, dy)| {
                    let scan =
                        RowScan::new(XTicks::new(dx), YTicks::new(dy), HeadSpeed::BASE).unwrap();
                    StreamCommand::Moving(scan)
                })
                .to_vec(),
            StreamCommand::Alignment(_) => ScanDirection::ALL
                .into_iter()
                .flat_map(|direction| {
                    (0..=u16::MAX)
                        .filter_map(move |steps| AlignmentScan::new(direction, steps).ok())
                })
                .map(StreamCommand::Alignment)
                .collect(),
        }
    }

    fn every_band() -> impl Iterator<Item = Band> {
        (0..=u16::MAX).filter_map(|wavelength| Band::from_wavelength_nm(wavelength).ok())
    }

    /// Every form the crate can encode, with every value of each ranged parameter that
    /// its type accepts.
    fn every_encodable_request() -> Vec<Request> {
        let witnesses = command_witnesses();
        let names: BTreeSet<&str> = witnesses.iter().map(Command::form_name).collect();
        let all: BTreeSet<&str> = Command::FORM_NAMES.iter().copied().collect();
        assert_eq!(names, all, "a command form has no witness");
        assert_eq!(witnesses.len(), all.len(), "a command form has two witnesses");
        let stream_witnesses = [
            StreamCommand::Stationary(ReadingCount::new(1).unwrap()),
            StreamCommand::Moving(
                RowScan::new(XTicks::new(600), YTicks::ZERO, HeadSpeed::BASE).unwrap(),
            ),
            StreamCommand::Alignment(AlignmentScan::new(ScanDirection::Right, 1).unwrap()),
        ];
        let mut requests: Vec<Request> =
            witnesses.into_iter().flat_map(every_value_of_form).map(Request::from).collect();
        requests.extend(
            stream_witnesses.into_iter().flat_map(every_value_of_stream_form).map(Request::from),
        );
        requests
    }

    #[test]
    fn the_fixed_fields_and_layouts_of_the_move_and_scan_payloads() {
        // MH and MS carry dx then dy as signed 32-bit big endian; AS carries 540 nm (u16), the
        // steps (u16), the direction byte and step code 0, and nothing else.
        for request in every_encodable_request() {
            let payload = request.payload().to_vec();
            match request {
                Request::Command(Command::MoveHead(MoveHead(head_move))) => {
                    let expected =
                        [head_move.dx().get().to_be_bytes(), head_move.dy().get().to_be_bytes()]
                            .concat();
                    assert_eq!(payload, expected, "{request}");
                }
                Request::Stream(StreamCommand::Moving(scan)) => {
                    let expected =
                        [scan.dx().get().to_be_bytes(), scan.dy().get().to_be_bytes()].concat();
                    assert_eq!(payload, expected, "{request}");
                }
                Request::Stream(StreamCommand::Alignment(scan)) => {
                    let [steps_high, steps_low] = scan.steps().to_be_bytes();
                    assert_eq!(
                        payload,
                        [0x02, 0x1C, steps_high, steps_low, scan.direction().byte(), 0],
                        "{request}"
                    );
                }
                _ => {}
            }
        }
        // The layout with the sign bits spelled out.
        let back = HeadMove::new(XTicks::new(-2), YTicks::new(189)).unwrap();
        assert_eq!(
            Command::from(MoveHead(back)).payload().as_slice(),
            [0xFF, 0xFF, 0xFF, 0xFE, 0, 0, 0, 0xBD]
        );
    }

    #[test]
    fn every_encodable_command_is_on_the_allow_list() {
        let expected = allow_list();
        let mut seen: BTreeMap<(String, usize, bool), BTreeSet<u32>> = BTreeMap::new();
        for request in every_encodable_request() {
            let frame = encode(&request);
            let reply_id = frame[0];
            let size =
                usize::try_from(u32::from_be_bytes(frame[1..5].try_into().unwrap())).unwrap();
            let mnemonic = String::from_utf8(frame[5..7].to_vec()).unwrap();
            let payload = &frame[7..frame.len() - 1];
            assert_eq!(payload.len(), size, "{request}");
            assert_eq!(frame.last(), Some(&0x0D), "{request}");
            assert_eq!(reply_id == 0x06, request.is_stream(), "{request}");
            assert_eq!(reply_id == 0x02, !request.is_stream(), "{request}");
            assert_eq!(mnemonic, request.mnemonic().to_string());
            let value = match *payload {
                [byte] => u32::from(byte),
                [high, low] => u32::from(u16::from_be_bytes([high, low])),
                _ => 0,
            };
            seen.entry((mnemonic, size, request.is_stream())).or_default().insert(value);
        }
        let expected_keys: BTreeSet<_> = expected.keys().cloned().collect();
        let seen_keys: BTreeSet<_> = seen.keys().cloned().collect();
        assert_eq!(seen_keys, expected_keys, "forms the crate can encode != the allow list");
        for (key, allowed) in expected {
            if let Some(allowed) = allowed {
                assert_eq!(seen[&key], allowed, "values of {key:?}");
            }
        }
    }

    #[test]
    fn forms_never_sent_cannot_be_built() {
        // MH 0 0 and an MS with dx 0 were never sent to the instrument.
        assert_eq!(HeadMove::new(XTicks::ZERO, YTicks::ZERO), Err(FormError::NullMove));
        assert_eq!(
            RowScan::new(XTicks::ZERO, YTicks::new(5), HeadSpeed::BASE),
            Err(FormError::ScanWithoutX)
        );
        assert_eq!(
            RowScan::new(XTicks::ZERO, YTicks::ZERO, HeadSpeed::BASE),
            Err(FormError::ScanWithoutX)
        );
        // The magnitude rule comes first, and is a position guard's refusal.
        let too_far = HeadMove::new(XTicks::ZERO, YTicks::new(-100_001)).unwrap_err();
        assert!(matches!(too_far, FormError::MoveTooLarge { .. }));
        assert!(too_far.is_position_guard());
        assert!(!FormError::NullMove.is_position_guard());
        assert!(HeadMove::new(XTicks::new(100_000), YTicks::new(-100_000)).is_ok());
        assert!(RowScan::new(XTicks::new(i32::MIN), YTicks::ZERO, HeadSpeed::BASE).is_err());
        // AS: 240 steps across, 400 along.
        assert!(AlignmentScan::new(ScanDirection::Right, 240).is_ok());
        assert!(AlignmentScan::new(ScanDirection::Left, 241).is_err());
        assert!(AlignmentScan::new(ScanDirection::Backward, 400).is_ok());
        assert!(AlignmentScan::new(ScanDirection::Forward, 401).is_err());
        assert!(AlignmentScan::new(ScanDirection::Forward, 0).is_err());
        assert!(ReadingCount::new(0).is_err() && ReadingCount::new(501).is_err());
    }

    #[test]
    fn the_fixed_locations() {
        let all = [
            Location::Park,
            Location::Plaque,
            Location::DarkReference,
            Location::Backer,
            Location::OpticsCleaning,
        ];
        assert_eq!(all.map(Location::byte), [0, 1, 2, 3, 4]);
        // The cleaning position's X on the unit is not known.
        assert_eq!(
            all.map(|location| location.nominal_x().map(XTicks::get)),
            [Some(0), Some(32), Some(-2), Some(86), None]
        );
        assert_eq!(Location::Plaque.nominal_x(), Some(PLAQUE_NOMINAL_X));
        let ml04 = Request::Command(MoveToLocation(Location::OpticsCleaning).into());
        assert_eq!(ml04.to_string(), "ML 04");
        assert_eq!(Location::OpticsCleaning.to_string(), "the optics cleaning position (ML 04)");
    }

    #[test]
    fn timeouts() {
        let command = |command: Command| command.reply_timeout();
        assert_eq!(command(ReadModelName.into()), Duration::from_secs(12));
        assert_eq!(command(SetLed(LedState::Ready).into()), Duration::from_secs(12));
        assert_eq!(command(SwitchLampOff.into()), Duration::from_secs(12));
        for mechanical in [
            GripSheet.into(),
            EjectSheet.into(),
            Reset.into(),
            MoveToLocation(Location::Plaque).into(),
            MoveToLocation(Location::OpticsCleaning).into(),
        ] {
            assert_eq!(command(mechanical), Duration::from_secs(60));
        }
        let stream = |stream: StreamCommand| stream.timeout();
        // 12 s + 0.05 s x n
        assert_eq!(
            stream(StreamCommand::Stationary(ReadingCount::new(25).unwrap())),
            Duration::from_millis(13_250)
        );
        // 15 s + 0.1 s x n
        let scan = AlignmentScan::new(ScanDirection::Forward, 189).unwrap();
        assert_eq!(
            stream(StreamCommand::Alignment(scan)),
            Duration::from_secs_f64(15.0 + 0.1 * 189.0)
        );
        // 10 s + 2 x |dx| / speed
        let row =
            RowScan::new(XTicks::new(-600), YTicks::new(3), HeadSpeed::new(200).unwrap()).unwrap();
        assert_eq!(stream(StreamCommand::Moving(row)), Duration::from_secs(16));
        // A speed the instrument reported outside 50..=1000 times the scan as it is; a
        // reported 0 times it as the slowest speed, 50 ticks/s.
        let reported = |speed| {
            let row = RowScan::with_reported_speed(XTicks::new(600), YTicks::ZERO, speed).unwrap();
            stream(StreamCommand::Moving(row))
        };
        assert_eq!(reported(1200), Duration::from_secs(11));
        assert_eq!(reported(20), Duration::from_secs(70));
        assert_eq!(reported(0), Duration::from_secs(34));
    }

    #[test]
    fn replies_decode_with_exact_lengths() {
        assert_eq!(
            ReadHeadPosition.decode_reply(&[0, 0, 0x01, 0x12]).unwrap(),
            Position { x: XTicks::ZERO, y: YTicks::new(274) }
        );
        assert_eq!(ReadHeadPosition.decode_reply(&[0xFF, 0xFE, 0, 0]).unwrap().x, XTicks::new(-2));
        assert_eq!(
            ReadHeadPosition.decode_reply(&[0, 0]),
            Err(ReplyError::Length { expected: 4, actual: 2 })
        );
        assert_eq!(
            ReadHeadPosition.decode_reply(&[0; 5]),
            Err(ReplyError::TooLong { limit: 4, actual: 5 })
        );
        // SF 0x2006 0x0D83 and MT 0x01D9 on the unit.
        assert_eq!(
            ReadScaleFactors.decode_reply(&[0x20, 0x06, 0x0D, 0x83]).unwrap(),
            RawScale { x: 0x2006, y: 0x0D83 }
        );
        assert!(
            (ReadLampTemperature.decode_reply(&[0x01, 0xD9]).unwrap().get() - 29.5625).abs()
                < 1e-12
        );
        assert_eq!(
            ReadPlaqueReflectance(Band::ALL[0]).decode_reply(&[0xFF, 0xFF, 0xFF, 0xFE]).unwrap(),
            -2
        );
        assert_eq!(ReadLampMode.decode_reply(&[1]).unwrap(), 1);
        assert_eq!(ReadBlob { offset: 0, length: 3 }.decode_reply(&[1, 2, 3]).unwrap(), [1, 2, 3]);
        assert!(ReadBlob { offset: 0, length: 3 }.decode_reply(&[1, 2]).is_err());
        assert!(ReadBlob { offset: 0, length: 3 }.decode_reply(&[1, 2, 3, 4]).is_err());
        // Actions take any reply up to 64 bytes.
        assert_eq!(GripSheet.decode_reply(&[]), Ok(()));
        assert_eq!(GripSheet.decode_reply(&[0; 64]), Ok(()));
        assert!(GripSheet.decode_reply(&[0; 65]).is_err());
        // Text: MN up to 63 bytes, VI and SN up to 128.
        let model = ReadModelName.decode_reply(b"DTP70\0").unwrap();
        assert!(model.starts_with(b"DTP70"));
        assert_eq!(model.to_display_string(), "DTP70");
        assert!(ReadModelName.decode_reply(&[b'A'; 64]).is_err());
        let version =
            ReadVersion(VersionId::Firmware).decode_reply(b"X-Rite DTP70\x01 G718  ").unwrap();
        assert_eq!(version.to_display_string(), "X-Rite DTP70. G718");
        assert!(ReadSerialNumber(SerialSlot::Instrument).decode_reply(&[b'0'; 129]).is_err());
    }

    #[test]
    fn records_split_into_whole_records_only() {
        let data = vec![7_u8; 3 * MEASUREMENT_RECORD_BYTES];
        assert_eq!(split_records::<MEASUREMENT_RECORD_BYTES>(&data).unwrap().len(), 3);
        assert_eq!(split_records::<MEASUREMENT_RECORD_BYTES>(&data[..119]), Err(119));
        assert_eq!(split_records::<ALIGNMENT_RECORD_BYTES>(&[]).unwrap().len(), 0);
        let scan = AlignmentScan::new(ScanDirection::Left, 10).unwrap();
        assert_eq!((scan.dx(), scan.dy()), (XTicks::new(-10), YTicks::ZERO));
    }
}

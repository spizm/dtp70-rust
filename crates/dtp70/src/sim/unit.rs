//! The simulated unit: its state, its firmware, and the time things happen at.
//!
//! A frame is carried out when it is written: the state moves on at once, and every frame
//! the instrument sends back is queued with the virtual time it becomes ready (the reply
//! after the command's latency and duration, the records of a stream one reading
//! interval apart). The host's reads wait for that time on the virtual clock.

use std::collections::VecDeque;
use std::time::Duration;

use crate::protocol::command::{LampMode, LedState, Location};
use crate::protocol::frame::{COMMAND_ID, EVENT_ID, STREAM_ID};
use crate::transport::{PACKET_SIZE, TransportError};
use crate::units::{Band, XTicks, YTicks};

use super::config::{
    AlignmentStamps, Constants, DiagonalMoves, Mechanics, Optics, Packets, Timing,
};
use super::fault::{Armed, EventPlacement, Happening, HoldTiming, Injection, UserAbortPeriod};
use super::recording::{Entry, ReceivedCommand, Recording, Violation, ViolationKind};
use super::sheet::{Reflectance, Sheet, SheetView};
use super::wire::{InputFrame, Output, Received, Receiver, event, frame};

/// Status of a command the firmware does not know (also a lone 0x0D).
const STATUS_BAD_COMMAND: u8 = 0x01;

/// Status the simulation gives a known command with a value it does not model (assumed:
/// the firmware's answer to such values is not known).
const STATUS_BAD_PARAMETERS: u8 = 0x04;

/// Status for a `GC` read past the end of the blob (assumed).
const STATUS_PAST_BLOB_END: u8 = 0x06;

/// Status of a command answered during a button hold.
const STATUS_USER_ABORT: u8 = 0x14;

/// Event tokens.
const TOKEN_STREAM_START: u8 = 1;
const TOKEN_STREAM_END: u8 = 2;
const TOKEN_BUTTON_PRESSED: u8 = 3;
const TOKEN_BUTTON_HELD: u8 = 4;
const TOKEN_LAMP_OFF: u8 = 5;
const TOKEN_AFTER_REPLY: u8 = 6;

/// The band an alignment scan reads: 540 nm.
const ALIGNMENT_BAND: usize = 7;

/// Half the side of the measuring aperture's sampling grid, in steps: points at
/// (i x 1.7 / 6, j x 1.7 / 6) mm from the centre, -6 <= i, j <= 6, within a circle of 6
/// steps (a 3.4 mm aperture). The offsets are computed as `i * 1.7 / 6.0`, in that order,
/// so that the counts match the golden answers of `tests/fixtures/letter-replay.txt` to
/// the last bit.
const APERTURE_STEPS: i32 = 6;

/// Lamp timer counts per second (5 ms units).
const LAMP_TIMER_PER_SECOND: f64 = 200.0;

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
    fn track(&mut self, x: i32, y: i32) {
        let (x, y) = (XTicks::new(x), YTicks::new(y));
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

/// What a command gives back.
#[derive(Debug, Clone)]
enum Answer {
    /// One reply frame.
    Reply {
        /// When it is ready.
        at: Duration,
        status: u8,
        payload: Vec<u8>,
        /// Event tokens (id 0xFF) sent in front of it.
        events_before: Vec<u8>,
    },
    /// A stream.
    Stream {
        /// Its frames (start token, data, end token if it ended normally) with times.
        frames: Vec<(Duration, Vec<u8>)>,
        /// When it ended.
        end_at: Duration,
        /// Event tokens (id 0xFF) sent in front of the start token.
        events_before: Vec<u8>,
    },
}

impl Answer {
    fn reply(at: Duration, status: u8, payload: Vec<u8>) -> Self {
        Self::Reply { at, status, payload, events_before: Vec::new() }
    }

    fn end(&self) -> Duration {
        match self {
            Self::Reply { at, .. } => *at,
            Self::Stream { end_at, .. } => *end_at,
        }
    }
}

/// Stream changes asked for by injections.
#[derive(Debug, Clone, Default)]
struct StreamTweaks {
    abort: bool,
    oversized: Option<(u32, u32)>,
    header_temperature: Option<u16>,
    drop_readings: Vec<(f64, f64, Option<u16>)>,
    flat_alignment: Option<u16>,
    alignment_shift: i32,
}

/// What injections add around a command's own output.
#[derive(Debug, Clone, Default)]
struct Extras {
    before: Vec<Vec<u8>>,
    inside: Vec<Vec<u8>>,
    after: Vec<Vec<u8>>,
    hold: Option<(HoldTiming, UserAbortPeriod)>,
    lamp_off: bool,
    replace: Option<Vec<u8>>,
    duplicate: bool,
    stale_stream_frames: bool,
    append: Vec<Vec<u8>>,
}

impl Extras {
    fn from_injections(injections: &[Injection]) -> Self {
        let mut extras = Self::default();
        for injection in injections {
            let (placement, bytes) = match injection {
                Injection::Event { reply_id, token, placement } => {
                    (*placement, event(*reply_id, *token))
                }
                Injection::ButtonPress(placement) => {
                    (*placement, event(EVENT_ID, TOKEN_BUTTON_PRESSED))
                }
                Injection::LampOff(placement) => {
                    extras.lamp_off = true;
                    (*placement, event(EVENT_ID, TOKEN_LAMP_OFF))
                }
                Injection::ButtonHold { timing, period } => {
                    extras.hold = Some((*timing, *period));
                    continue;
                }
                Injection::ReplaceReply(bytes) => {
                    extras.replace = Some(bytes.clone());
                    continue;
                }
                Injection::AppendRaw(bytes) => {
                    extras.append.push(bytes.clone());
                    continue;
                }
                Injection::DuplicateReply => {
                    extras.duplicate = true;
                    continue;
                }
                Injection::StaleStreamFrames => {
                    extras.stale_stream_frames = true;
                    continue;
                }
                _ => continue,
            };
            match placement {
                EventPlacement::BeforeReply => extras.before.push(bytes),
                EventPlacement::InsideStream => extras.inside.push(bytes),
                EventPlacement::AfterReply => extras.after.push(bytes),
            }
        }
        extras
    }
}

/// A command as the firmware parses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    ModelName,
    Version(u8),
    Serial(u8),
    Scale,
    ChannelWavelength(u16),
    LampCompensation(u16),
    PlaqueReflectance(u16),
    UvRatio(u8),
    BlobSize,
    Blob {
        offset: u16,
        length: u16,
    },
    LampTemperature,
    LampUsage(u8),
    AlignmentDivisor,
    WhiteBaseline,
    Position,
    ReadHeadSpeed,
    SetHeadSpeed(u16),
    ReadSampleRate,
    SetSampleRate(u16),
    ReadLampMode,
    SetLampMode(u8),
    ReadLed,
    SetLed(u8),
    LampOffNow(u8),
    Grip,
    Eject,
    Reset,
    MoveToLocation(u8),
    MoveBy {
        dx: i32,
        dy: i32,
    },
    Stationary(u16),
    Moving {
        dx: i32,
        dy: i32,
    },
    Alignment {
        wavelength: u16,
        steps: u16,
        direction: u8,
        step_code: u8,
    },
    /// A write of factory data or firmware: never carried out.
    Write,
    /// A command the simulation does not know.
    Unknown,
}

impl Op {
    fn parse(letters: [u8; 2], payload: &[u8]) -> Self {
        let byte = payload.first().copied().unwrap_or(0);
        let u16_at = |at: usize| {
            payload
                .get(at..at + 2)
                .and_then(|b| <[u8; 2]>::try_from(b).ok())
                .map_or(0, u16::from_be_bytes)
        };
        let i32_at = |at: usize| {
            payload
                .get(at..at + 4)
                .and_then(|b| <[u8; 4]>::try_from(b).ok())
                .map_or(0, i32::from_be_bytes)
        };
        match (&letters, payload.len()) {
            (b"MN", 0) => Self::ModelName,
            (b"VI", 1) => Self::Version(byte),
            (b"SN", 1) => Self::Serial(byte),
            (b"SF", 0) => Self::Scale,
            (b"FS", 2) => Self::ChannelWavelength(u16_at(0)),
            (b"LC", 2) => Self::LampCompensation(u16_at(0)),
            (b"LW", 2) => Self::PlaqueReflectance(u16_at(0)),
            (b"UR", 1) => Self::UvRatio(byte),
            (b"GC", 0) => Self::BlobSize,
            (b"GC", 4) => Self::Blob { offset: u16_at(0), length: u16_at(2) },
            (b"MT", 0 | 1) => Self::LampTemperature,
            (b"GG", 1) => Self::LampUsage(byte),
            (b"AF", 0) => Self::AlignmentDivisor,
            (b"SS", 0) => Self::WhiteBaseline,
            (b"XY", 0) => Self::Position,
            (b"HS", 0) => Self::ReadHeadSpeed,
            (b"HS", 2) => Self::SetHeadSpeed(u16_at(0)),
            (b"SR", 0) => Self::ReadSampleRate,
            (b"SR", 2) => Self::SetSampleRate(u16_at(0)),
            (b"LM", 0) => Self::ReadLampMode,
            (b"LM", 1) => Self::SetLampMode(byte),
            (b"IS", 0) => Self::ReadLed,
            (b"IS", 1) => Self::SetLed(byte),
            (b"LP", 1) => Self::LampOffNow(byte),
            (b"GP", 0) => Self::Grip,
            (b"EP", 0) => Self::Eject,
            (b"MR", 0) => Self::Reset,
            (b"ML", 1) => Self::MoveToLocation(byte),
            (b"MH", 8) => Self::MoveBy { dx: i32_at(0), dy: i32_at(4) },
            (b"CS", 2) => Self::Stationary(u16_at(0)),
            (b"MS", 8) => Self::Moving { dx: i32_at(0), dy: i32_at(4) },
            (b"AS", 6) => Self::Alignment {
                wavelength: u16_at(0),
                steps: u16_at(2),
                direction: payload.get(4).copied().unwrap_or(0),
                step_code: payload.get(5).copied().unwrap_or(0),
            },
            // The write forms of factory data, the blob writes, firmware loading and
            // factory restores.
            (
                b"SN" | b"FS" | b"LC" | b"LW" | b"UR" | b"GG" | b"SS" | b"CT" | b"CV" | b"WC"
                | b"WM" | b"NS" | b"IF" | b"RI",
                _,
            ) => Self::Write,
            _ => Self::Unknown,
        }
    }
}

/// Whether a frame is on the driver's allow list (the command forms of
/// `protocol::command`): mnemonic, payload length, reply id and parameter ranges. Written
/// out here apart from the driver's own command types on purpose, so that a mistake in
/// them shows up as a violation instead of being mirrored.
fn on_allow_list(reply_id: u8, letters: [u8; 2], payload: &[u8]) -> bool {
    let stream = match reply_id {
        COMMAND_ID => false,
        STREAM_ID => true,
        _ => return false,
    };
    let byte = payload.first().copied().unwrap_or(u8::MAX);
    let word = |at: usize| {
        payload.get(at..at + 2).and_then(|b| <[u8; 2]>::try_from(b).ok()).map(u16::from_be_bytes)
    };
    let long = |at: usize| {
        payload.get(at..at + 4).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(i32::from_be_bytes)
    };
    let band =
        |value: Option<u16>| value.is_some_and(|nm| (400..=700).contains(&nm) && nm % 20 == 0);
    let within_move_limit = |value: i32| value.unsigned_abs() <= 100_000;
    match (&letters, payload.len(), stream) {
        (
            b"MN" | b"SF" | b"GC" | b"MT" | b"XY" | b"AF" | b"SS" | b"HS" | b"SR" | b"LM" | b"GP"
            | b"EP" | b"MR",
            0,
            false,
        )
        | (b"GC", 4, false) => true,
        (b"VI" | b"IS", 1, false) => byte <= 2,
        (b"SN", 1, false) => byte <= 3,
        // ML 04 moves the head to the optics cleaning position; the unit answers it 00.
        (b"ML", 1, false) => byte <= 4,
        (b"FS" | b"LC" | b"LW", 2, false) => band(word(0)),
        (b"UR" | b"LM", 1, false) => byte <= 1,
        (b"GG" | b"LP", 1, false) => byte == 0,
        (b"HS", 2, false) => word(0).is_some_and(|speed| (50..=1000).contains(&speed)),
        (b"SR", 2, false) => word(0) == Some(100),
        (b"MH", 8, false) => match (long(0), long(4)) {
            (Some(dx), Some(dy)) => {
                (dx, dy) != (0, 0) && within_move_limit(dx) && within_move_limit(dy)
            }
            _ => false,
        },
        (b"CS", 2, true) => word(0).is_some_and(|count| (1..=500).contains(&count)),
        (b"MS", 8, true) => match (long(0), long(4)) {
            (Some(dx), Some(dy)) => dx != 0 && within_move_limit(dx) && within_move_limit(dy),
            _ => false,
        },
        (b"AS", 6, true) => {
            let steps = word(2).unwrap_or(0);
            let limit = match payload.get(4) {
                Some(0 | 1) => 240,
                Some(2 | 3) => 400,
                _ => 0,
            };
            word(0) == Some(540) && (1..=limit).contains(&steps) && payload.get(5) == Some(&0)
        }
        _ => false,
    }
}

/// Head X after `ML 04`, the optics cleaning position, ticks. Assumed, not measured: the
/// centre of the measurement path, taken here as a sheet's centre line, 122 mm right of
/// the plaque at X 32: (32 x 8198 / 32768 + 122) / (8198 / 32768) = 519.6.
const OPTICS_CLEANING_X: i32 = 520;

/// The band of a nominal wavelength, nm.
fn band_of(wavelength_nm: u16) -> Option<usize> {
    Band::from_wavelength_nm(wavelength_nm).ok().map(Band::index)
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
    x: i32,
    y: i32,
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
            Some(sheet) => (Grip::Closed(Some(Box::new(sheet))), config.mechanics.grip_y),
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
            x: 0,
            y,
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
            x: XTicks::new(self.x),
            y: YTicks::new(self.y),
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

    pub(crate) fn reset_extremes(&mut self) {
        self.extremes = Extremes::default();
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

    // -----------------------------------------------------------------------------------
    // The transport

    /// The host writes `bytes` (one frame, from the driver). A short write (injected)
    /// delivers all but the last byte and is reported as [`TransportError::ShortWrite`].
    pub(crate) fn write(&mut self, bytes: &[u8]) -> Result<(), TransportError> {
        self.run_happenings(self.now);
        let letters = [bytes.get(5).copied().unwrap_or(0), bytes.get(6).copied().unwrap_or(0)];
        let payload = bytes.get(7..bytes.len().saturating_sub(1)).unwrap_or_default();
        let mut fired = Vec::new();
        for armed in &mut self.armed {
            if let Some(injection) = armed.fire(letters, payload) {
                fired.push(injection);
            }
        }
        self.armed.retain(Armed::is_live);
        if let Some(error) = fired.iter().find_map(|injection| match injection {
            Injection::FailWrite(error) => Some(error.clone()),
            _ => None,
        }) {
            self.recording.push(Entry::Unframed {
                at: self.now,
                bytes: bytes.to_vec(),
                error: Some(error.clone()),
            });
            return Err(error);
        }
        if let Some(error) = fired.iter().find_map(|injection| match injection {
            Injection::FailRead(error) => Some(error.clone()),
            _ => None,
        }) {
            self.read_error = Some(error);
        }
        let short = fired.contains(&Injection::ShortWrite);
        let received = if short {
            bytes.get(..bytes.len().saturating_sub(1)).unwrap_or_default()
        } else {
            bytes
        };
        if short {
            self.recording.push(Entry::Unframed {
                at: self.now,
                bytes: bytes.to_vec(),
                error: None,
            });
        }
        self.receive(received, fired, short);
        if short {
            return Err(TransportError::ShortWrite {
                written: received.len(),
                length: bytes.len(),
            });
        }
        Ok(())
    }

    /// The host reads one packet, waiting at most `timeout` of virtual time.
    pub(crate) fn read_packet(
        &mut self,
        packet: &mut [u8; PACKET_SIZE],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        if let Some(error) = self.read_error.take() {
            return Err(error);
        }
        let deadline = self.now.saturating_add(timeout);
        while let Some(due) = self.next_happening_time()
            && due <= deadline
            && self.output.next_ready().is_none_or(|ready| due < ready)
        {
            self.run_happenings(due);
        }
        match self.output.next_ready() {
            Some(ready) if ready <= deadline => {
                self.now = self.now.max(ready);
                Ok(self.output.take_packet(self.now, self.packets == Packets::Packed, packet))
            }
            _ => {
                self.now = deadline;
                self.read_timeouts = self.read_timeouts.saturating_add(1);
                Err(TransportError::Timeout)
            }
        }
    }

    // -----------------------------------------------------------------------------------
    // Receiving

    fn receive(&mut self, bytes: &[u8], fired: Vec<Injection>, short: bool) {
        if self.wedged {
            if !short {
                self.recording.push(Entry::Unframed {
                    at: self.now,
                    bytes: bytes.to_vec(),
                    error: None,
                });
            }
            return;
        }
        self.receiver.push(bytes);
        let mut fired = Some(fired);
        while let Some(received) = self.receiver.next() {
            match received {
                Received::Frame(input) => {
                    let injections = fired.take().unwrap_or_default();
                    self.execute(&input, &injections);
                }
                Received::LoneCarriageReturn => {
                    self.violation(ViolationKind::LoneCarriageReturn, vec![0x0D]);
                    let at =
                        self.now.max(self.busy_until).saturating_add(self.timing.reply_latency);
                    self.output.push(at, frame(0x0D, STATUS_BAD_COMMAND, &[]));
                    self.output.push(at, event(EVENT_ID, TOKEN_AFTER_REPLY));
                    self.busy_until = at;
                }
                Received::ImplausibleSize(bytes) => {
                    self.wedge(ViolationKind::ImplausibleSize, bytes);
                    return;
                }
                Received::MissingTerminator(bytes) => {
                    self.wedge(ViolationKind::MissingTerminator, bytes);
                    return;
                }
            }
        }
        if !short && !self.receiver.pending().is_empty() {
            self.violation(ViolationKind::IncompleteFrame, self.receiver.pending().to_vec());
        }
    }

    fn violation(&mut self, kind: ViolationKind, bytes: Vec<u8>) {
        log::warn!("dtp70 sim: {kind:?}: {bytes:02x?}");
        self.violations.push(Violation { at: self.now, kind, bytes });
    }

    fn wedge(&mut self, kind: ViolationKind, bytes: Vec<u8>) {
        self.recording.push(Entry::Unframed { at: self.now, bytes: bytes.clone(), error: None });
        self.violation(kind, bytes);
        self.wedged = true;
        self.receiver.clear();
    }

    // -----------------------------------------------------------------------------------
    // Carrying out a frame

    fn execute(&mut self, input: &InputFrame, injections: &[Injection]) {
        self.frames_received = self.frames_received.saturating_add(1);
        self.recording.push(Entry::Command(ReceivedCommand {
            number: self.frames_received,
            at: self.now,
            reply_id: input.reply_id,
            letters: input.letters,
            payload: input.payload.clone(),
            x: XTicks::new(self.x),
            y: YTicks::new(self.y),
        }));
        if !on_allow_list(input.reply_id, input.letters, &input.payload) {
            self.violation(ViolationKind::NotOnAllowList, input.bytes.clone());
        }
        let arrival = self.now.max(self.busy_until);
        let ready = arrival.saturating_add(self.timing.reply_latency);
        let op = Op::parse(input.letters, &input.payload);
        let is_stream = matches!(op, Op::Stationary(_) | Op::Moving { .. } | Op::Alignment { .. });
        let tweaks = stream_tweaks(injections);
        let status_override = injections.iter().find_map(|injection| match injection {
            Injection::Status { status, performed } => Some((*status, *performed)),
            _ => None,
        });

        let mut answer = match status_override {
            Some((status, false)) => Answer::reply(ready, status, Vec::new()),
            _ if !is_stream && self.take_user_abort(arrival) => {
                Answer::reply(ready, STATUS_USER_ABORT, Vec::new())
            }
            _ => self.run(op, input.reply_id, ready, &tweaks),
        };
        if let Some((status, true)) = status_override {
            answer = Answer::reply(answer.end(), status, Vec::new());
        }
        if let Some(payload) = injections.iter().find_map(|injection| match injection {
            Injection::Payload(payload) => Some(payload.clone()),
            _ => None,
        }) && let Answer::Reply { status, payload: reply_payload, .. } = &mut answer
        {
            *status = 0;
            *reply_payload = payload;
        }

        let mut output = self.compose(input, answer, injections, ready);
        for injection in injections {
            if let Injection::PaperSlip { mm } = injection
                && let Some(sheet) = self.gripped_sheet_mut()
            {
                sheet.slip(*mm);
            }
        }
        if injections.contains(&Injection::DropReply) {
            output.clear();
        }
        if let Some(delay) = injections.iter().find_map(|injection| match injection {
            Injection::DelayReply(delay) => Some(*delay),
            _ => None,
        }) {
            for (at, _) in &mut output {
                *at = at.saturating_add(delay);
            }
        }
        let mut last = ready;
        for (at, bytes) in output {
            last = last.max(at);
            self.output.push(at, bytes);
        }
        self.busy_until = last;
    }

    /// Whether a command arriving at `arrival` is answered 0x14 (and counts it).
    fn take_user_abort(&mut self, arrival: Duration) -> bool {
        match self.abort_period {
            Some(AbortPeriod::Until(end)) if arrival < end => true,
            Some(AbortPeriod::Commands(count)) if count > 0 => {
                self.abort_period = (count > 1).then(|| AbortPeriod::Commands(count - 1));
                true
            }
            _ => {
                self.abort_period = None;
                false
            }
        }
    }

    /// The frames a command sends, with their times: the answer, the events and what the
    /// injections add.
    fn compose(
        &mut self,
        input: &InputFrame,
        answer: Answer,
        injections: &[Injection],
        ready: Duration,
    ) -> Vec<(Duration, Vec<u8>)> {
        let mut extras = Extras::from_injections(injections);
        if extras.lamp_off {
            self.switch_lamp_off(answer.end());
        }
        let mut output = Vec::new();
        if extras.stale_stream_frames {
            output.push((ready, frame(input.reply_id, 0, &[0; 40])));
            output.push((ready, event(input.reply_id, TOKEN_STREAM_END)));
        }
        let end = match answer {
            Answer::Reply { at, status, payload, events_before } => {
                if let Some((HoldTiming::WhilePending, period)) = extras.hold
                    && !is_stream_op(input)
                {
                    extras.hold = None;
                    self.pending_hold(
                        input.reply_id,
                        at,
                        &events_before,
                        &mut extras,
                        period,
                        &mut output,
                    )
                } else {
                    for token in events_before {
                        output.push((at, event(EVENT_ID, token)));
                    }
                    for bytes in extras.before.drain(..).chain(extras.inside.drain(..)) {
                        output.push((at, bytes));
                    }
                    let reply = frame(input.reply_id, status, &payload);
                    output.push((at, extras.replace.clone().unwrap_or_else(|| reply.clone())));
                    if extras.duplicate {
                        output.push((at, reply));
                    }
                    output.push((at, event(EVENT_ID, TOKEN_AFTER_REPLY)));
                    at
                }
            }
            Answer::Stream { frames, end_at, events_before } => {
                let start = frames.first().map_or(end_at, |(at, _)| *at);
                for token in events_before {
                    output.push((start, event(EVENT_ID, token)));
                }
                for bytes in extras.before.drain(..) {
                    output.push((start, bytes));
                }
                let middle = frames.len() / 2;
                for (index, (at, bytes)) in frames.into_iter().enumerate() {
                    if index == middle {
                        for bytes in extras.inside.drain(..) {
                            output.push((at, bytes));
                        }
                    }
                    output.push((at, bytes));
                }
                for bytes in extras.inside.drain(..).chain(extras.replace.take()) {
                    output.push((end_at, bytes));
                }
                output.push((end_at, event(EVENT_ID, TOKEN_AFTER_REPLY)));
                end_at
            }
        };
        for bytes in extras.after.drain(..) {
            output.push((end, bytes));
        }
        if let Some((_, period)) = extras.hold {
            let lamp_was_on = self.hold_action(end);
            output.push((end, event(EVENT_ID, TOKEN_BUTTON_HELD)));
            if lamp_was_on {
                output.push((end, event(EVENT_ID, TOKEN_LAMP_OFF)));
            }
            self.begin_abort_period(period, end);
        }
        for bytes in extras.append {
            output.push((end, bytes));
        }
        output
    }

    /// A hold while a command is pending: silence, then event 4 and status 0x14 instead
    /// of the reply, event 6, and event 5 if the lamp was on. Returns when the reply came.
    fn pending_hold(
        &mut self,
        reply_id: u8,
        reply_at: Duration,
        events_before: &[u8],
        extras: &mut Extras,
        period: UserAbortPeriod,
        output: &mut Vec<(Duration, Vec<u8>)>,
    ) -> Duration {
        let at = reply_at.saturating_add(self.timing.hold_silence);
        for token in events_before {
            output.push((at, event(EVENT_ID, *token)));
        }
        for bytes in extras.before.drain(..).chain(extras.inside.drain(..)) {
            output.push((at, bytes));
        }
        let lamp_was_on = self.hold_action(at);
        output.push((at, event(EVENT_ID, TOKEN_BUTTON_HELD)));
        output.push((at, frame(reply_id, STATUS_USER_ABORT, &[])));
        output.push((at, event(EVENT_ID, TOKEN_AFTER_REPLY)));
        if lamp_was_on {
            output.push((at, event(EVENT_ID, TOKEN_LAMP_OFF)));
        }
        self.begin_abort_period(period, at);
        at
    }

    fn begin_abort_period(&mut self, period: UserAbortPeriod, from: Duration) {
        self.abort_period = match period {
            UserAbortPeriod::Lasting(duration) => {
                Some(AbortPeriod::Until(from.saturating_add(duration)))
            }
            UserAbortPeriod::Commands(0) => None,
            UserAbortPeriod::Commands(count) => Some(AbortPeriod::Commands(count)),
        };
    }

    /// The firmware's action on a button hold, at `at`: the sheet out, the lamp off, the
    /// head at 0, 0, the LED idle. Returns whether the lamp was on.
    fn hold_action(&mut self, at: Duration) -> bool {
        let lamp_was_on = self.lamp.on;
        if lamp_was_on {
            self.switch_lamp(false, at);
        }
        self.grip = Grip::Open;
        self.x = 0;
        self.y = 0;
        self.location = None;
        self.led = LedState::Idle;
        lamp_was_on
    }

    // -----------------------------------------------------------------------------------
    // Happenings at a time

    fn next_happening_time(&self) -> Option<Duration> {
        self.scheduled.first().map(|(at, _)| (*at).max(self.busy_until))
    }

    /// Carries out the scheduled happenings due by `limit`.
    fn run_happenings(&mut self, limit: Duration) {
        while let Some(due) = self.next_happening_time()
            && due <= limit
        {
            let (_, happening) = self.scheduled.remove(0);
            match happening {
                Happening::ButtonPress => {
                    self.output.push(due, event(EVENT_ID, TOKEN_BUTTON_PRESSED));
                }
                Happening::LampOff => {
                    self.switch_lamp_off(due);
                    self.output.push(due, event(EVENT_ID, TOKEN_LAMP_OFF));
                }
                Happening::ButtonHold(period) => {
                    let lamp_was_on = self.hold_action(due);
                    self.output.push(due, event(EVENT_ID, TOKEN_BUTTON_HELD));
                    if lamp_was_on {
                        self.output.push(due, event(EVENT_ID, TOKEN_LAMP_OFF));
                    }
                    self.begin_abort_period(period, due);
                }
            }
        }
    }

    // -----------------------------------------------------------------------------------
    // The lamp

    fn switch_lamp(&mut self, on: bool, at: Duration) {
        if self.lamp.on {
            self.lamp.on_time =
                self.lamp.on_time.saturating_add(at.saturating_sub(self.lamp.changed_at));
        }
        self.lamp.on = on;
        self.lamp.changed_at = at;
    }

    /// The lamp goes off (its timer restarts even if it was off already).
    fn switch_lamp_off(&mut self, at: Duration) {
        self.switch_lamp(false, at);
    }

    /// Seconds since the lamp last changed state, at `at`.
    fn lamp_seconds(&self, at: Duration) -> f64 {
        at.saturating_sub(self.lamp.changed_at).as_secs_f64()
    }

    /// The lamp's light left at `at`, as a fraction of a fresh lamp's.
    fn lamp_drift(&self, at: Duration) -> f64 {
        1.0 - self.optics.lamp_drift_per_second * self.lamp_seconds(at)
    }

    /// Whole seconds of lamp-on time by `at`, for `GG`.
    fn lamp_usage(&self, at: Duration) -> u32 {
        let mut on_time = self.lamp.on_time;
        if self.lamp.on {
            on_time = on_time.saturating_add(at.saturating_sub(self.lamp.changed_at));
        }
        let seconds = u32::try_from(on_time.as_secs()).unwrap_or(u32::MAX);
        self.constants.lamp_usage_seconds.saturating_add(seconds)
    }

    /// The lamp at a stream's start, `at`: `LM 1` lights it (an `AS` lights it whatever
    /// `LM`), `LM 0` puts it out for a `CS` or `MS`. Returns the events to send before
    /// the stream and when its data starts.
    fn lamp_for_stream(&mut self, at: Duration, lights_whatever_mode: bool) -> (Vec<u8>, Duration) {
        if !self.lamp.on && (self.lamp_mode == 1 || lights_whatever_mode) {
            self.switch_lamp(true, at);
            return (Vec::new(), at.saturating_add(self.timing.lamp_lighting));
        }
        if self.lamp.on && self.lamp_mode == 0 && !lights_whatever_mode {
            self.switch_lamp_off(at);
            return (vec![TOKEN_LAMP_OFF], at);
        }
        (Vec::new(), at)
    }

    // -----------------------------------------------------------------------------------
    // Optics

    /// The mean reflectance under the aperture centred at head (`x`, `y`) ticks.
    fn aperture(&self, x: i32, y: i32) -> Reflectance {
        let view: Option<SheetView<'_>> = self.gripped_sheet().map(Sheet::view);
        let centre_x = f64::from(x) * self.mechanics.x_mm_per_tick;
        let centre_y = f64::from(y) * self.mechanics.y_mm_per_tick;
        let mut sums = [0.0; Band::COUNT];
        let mut points = 0_u32;
        for i in -APERTURE_STEPS..=APERTURE_STEPS {
            for j in -APERTURE_STEPS..=APERTURE_STEPS {
                if i * i + j * j > APERTURE_STEPS * APERTURE_STEPS {
                    continue;
                }
                points += 1;
                let Some(view) = &view else {
                    for sum in &mut sums {
                        *sum += self.optics.beyond_sheet;
                    }
                    continue;
                };
                let (paper_x, paper_y) = view.paper_point(
                    centre_x + f64::from(i) * 1.7 / 6.0,
                    centre_y + f64::from(j) * 1.7 / 6.0,
                );
                let surface = view.surface(paper_x, paper_y);
                for (band, sum) in sums.iter_mut().enumerate() {
                    *sum += view.reflectance(surface, band, self.optics.beyond_sheet);
                }
            }
        }
        sums.map(|sum| sum / f64::from(points))
    }

    /// The reflectance a reading sees in every band at head (`x`, `y`): a fixed location's
    /// own, else the sheet's under the aperture.
    fn seen(&self, x: i32, y: i32) -> Reflectance {
        match self.location {
            Some(Location::DarkReference) => [self.optics.dark_reference; Band::COUNT],
            Some(Location::Plaque) => self.optics.plaque,
            Some(Location::Backer) => [self.optics.backer; Band::COUNT],
            Some(Location::Park | Location::OpticsCleaning) | None => self.aperture(x, y),
        }
    }

    /// Counts of a band seeing reflectance `reflectance` at `at`.
    fn counts(&self, reflectance: f64, band: usize, at: Duration) -> f64 {
        let lit = if self.lamp.on { self.lamp_drift(at) } else { 0.0 };
        let dark = self.optics.dark_counts;
        let white = self.optics.white_counts.get(band).copied().unwrap_or(dark);
        let plaque = self.optics.plaque.get(band).copied().unwrap_or(1.0);
        dark + lit * reflectance / plaque * (white - dark)
    }

    /// A reading record at head (`x`, `y`) taken at `at`.
    fn reading(&self, x: i32, y: i32, at: Duration) -> [u8; 40] {
        let seen = self.seen(x, y);
        let mut record = [0_u8; 40];
        for (band, (word, reflectance)) in
            record.as_chunks_mut::<2>().0.iter_mut().zip(seen).enumerate()
        {
            word.copy_from_slice(&count_u16(self.counts(reflectance, band, at)).to_be_bytes());
        }
        let side_sensor = if self.lamp.on {
            let value = (self.optics.side_sensor_lit * self.lamp_drift(at)).trunc();
            // Truncated as the firmware's counter is; clamped to the field.
            #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped")]
            let value = value.clamp(0.0, f64::from(u16::MAX)) as u16;
            value
        } else {
            self.optics.side_sensor_dark
        };
        let timer = (self.lamp_seconds(at) * LAMP_TIMER_PER_SECOND).trunc();
        // The timer is a 16-bit counter: it wraps.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "wraps by design"
        )]
        let timer = (timer.clamp(0.0, 1e15) as u64 & 0xFFFF) as u16;
        write_tail(&mut record, side_sensor, timer, x, y);
        record
    }

    /// A stream's header record: the dark offsets, the lamp temperature, the position.
    fn header(&self, temperature: u16) -> [u8; 40] {
        let mut record = [0_u8; 40];
        for (word, offset) in
            record.as_chunks_mut::<2>().0.iter_mut().zip(self.optics.header_dark_offsets)
        {
            word.copy_from_slice(&offset.to_be_bytes());
        }
        write_tail(&mut record, 0, temperature, self.x, self.y);
        record
    }

    /// Time between readings at the sample rate.
    fn reading_interval(&self) -> Duration {
        seconds(1.0 / f64::from(self.sample_rate.max(1)))
    }

    // -----------------------------------------------------------------------------------
    // The firmware

    fn run(&mut self, op: Op, reply_id: u8, ready: Duration, tweaks: &StreamTweaks) -> Answer {
        let answer = match op {
            Op::Stationary(count @ 1..) => Some(self.stationary(reply_id, ready, count, tweaks)),
            Op::Moving { dx, dy } if dx != 0 => Some(self.moving(reply_id, ready, dx, dy, tweaks)),
            Op::Alignment {
                wavelength: 540,
                steps: steps @ 1..,
                direction: direction @ 0..=3,
                step_code: 0,
            } => Some(self.alignment(reply_id, ready, steps, direction, tweaks)),
            Op::Grip | Op::Eject | Op::MoveToLocation(_) | Op::MoveBy { .. } => {
                self.mechanical(op, ready)
            }
            Op::Write | Op::Unknown => Some(Answer::reply(ready, STATUS_BAD_COMMAND, Vec::new())),
            _ => self.query_or_setting(op, ready),
        };
        answer.unwrap_or_else(|| Answer::reply(ready, STATUS_BAD_PARAMETERS, Vec::new()))
    }

    /// The answer to a query or a setting; `None` for a value the simulation does not
    /// model (answered 0x04).
    fn query_or_setting(&mut self, op: Op, ready: Duration) -> Option<Answer> {
        let constants = &self.constants;
        let per_band = |wavelength: u16, values: &[u32; Band::COUNT]| {
            band_of(wavelength)
                .and_then(|band| values.get(band))
                .map(|value| value.to_be_bytes().to_vec())
        };
        let payload = match op {
            Op::ModelName => constants.model.clone(),
            Op::Version(id) => constants.versions.get(usize::from(id))?.clone(),
            Op::Serial(id) => constants.serial_numbers.get(usize::from(id))?.clone(),
            Op::Scale => {
                let [x, y] = constants.scale_raw;
                [x.to_be_bytes(), y.to_be_bytes()].concat()
            }
            Op::ChannelWavelength(wavelength) => {
                per_band(wavelength, &constants.channel_wavelength)?
            }
            Op::LampCompensation(wavelength) => per_band(wavelength, &constants.lamp_compensation)?,
            Op::PlaqueReflectance(wavelength) => {
                constants.plaque_reflectance.get(band_of(wavelength)?)?.to_be_bytes().to_vec()
            }
            Op::UvRatio(index) => {
                constants.uv_ratio.get(usize::from(index))?.to_be_bytes().to_vec()
            }
            Op::BlobSize => {
                u16::try_from(constants.blob.len()).unwrap_or(u16::MAX).to_be_bytes().to_vec()
            }
            Op::Blob { offset, length } => {
                let start = usize::from(offset);
                match constants.blob.get(start..start + usize::from(length)) {
                    Some(bytes) => bytes.to_vec(),
                    None => return Some(Answer::reply(ready, STATUS_PAST_BLOB_END, Vec::new())),
                }
            }
            Op::LampTemperature => {
                let count =
                    self.temperatures.pop_front().unwrap_or(self.constants.lamp_temperature);
                count.to_be_bytes().to_vec()
            }
            Op::LampUsage(0) => self.lamp_usage(ready).to_be_bytes().to_vec(),
            Op::AlignmentDivisor => vec![constants.alignment_divisor],
            Op::WhiteBaseline => constants.white_baseline.to_be_bytes().to_vec(),
            Op::Position => [i16_bytes(self.x), i16_bytes(self.y)].concat(),
            Op::ReadHeadSpeed => self.head_speed.to_be_bytes().to_vec(),
            Op::SetHeadSpeed(speed @ 1..) => {
                self.head_speed = speed;
                Vec::new()
            }
            Op::ReadSampleRate => self.sample_rate.to_be_bytes().to_vec(),
            Op::SetSampleRate(rate @ 1..) => {
                self.sample_rate = rate;
                Vec::new()
            }
            Op::ReadLampMode => vec![self.lamp_mode],
            Op::SetLampMode(mode @ (0 | 1)) => {
                self.lamp_mode = mode;
                Vec::new()
            }
            Op::ReadLed => vec![match self.led {
                LedState::Idle => 0,
                LedState::Ready => 1,
                LedState::Error => 2,
            }],
            Op::SetLed(value) => {
                self.led = match value {
                    0 => LedState::Idle,
                    1 => LedState::Ready,
                    2 => LedState::Error,
                    _ => return None,
                };
                Vec::new()
            }
            Op::LampOffNow(0) => {
                self.switch_lamp_off(ready);
                return Some(Answer::Reply {
                    at: ready,
                    status: 0,
                    payload: Vec::new(),
                    events_before: vec![TOKEN_LAMP_OFF],
                });
            }
            Op::Reset => Vec::new(),
            _ => return None,
        };
        Some(Answer::reply(ready, 0, payload))
    }

    /// The answer to a command that moves the paper or the head, after the motion.
    fn mechanical(&mut self, op: Op, ready: Duration) -> Option<Answer> {
        let duration = match op {
            Op::Grip => {
                if matches!(self.grip, Grip::Open) {
                    let sheet = self.feeder.get(self.next_sheet).or_else(|| self.feeder.last());
                    self.grip = Grip::Closed(sheet.cloned().map(Box::new));
                    self.next_sheet = self.next_sheet.saturating_add(1);
                }
                self.x = 0;
                self.y = self.mechanics.grip_y;
                self.timing.grip
            }
            Op::Eject => {
                self.grip = Grip::Open;
                self.x = 0;
                self.y = 0;
                self.timing.eject
            }
            Op::MoveToLocation(number) => {
                let location = match number {
                    0 => Location::Park,
                    1 => Location::Plaque,
                    2 => Location::DarkReference,
                    3 => Location::Backer,
                    4 => Location::OpticsCleaning,
                    _ => return None,
                };
                self.x = location.nominal_x().map_or(OPTICS_CLEANING_X, XTicks::get);
                self.location = Some(location);
                return Some(Answer::reply(
                    ready.saturating_add(self.timing.location_move),
                    0,
                    Vec::new(),
                ));
            }
            Op::MoveBy { dx, dy } => {
                let diagonal = dx != 0 && dy != 0;
                self.x = self.x.saturating_add(dx);
                self.y = self.y.saturating_add(dy);
                match self.mechanics.diagonal_moves {
                    DiagonalMoves::XOneShort if diagonal => self.x = self.x.saturating_sub(1),
                    DiagonalMoves::YOneFurther if diagonal => self.y = self.y.saturating_add(1),
                    DiagonalMoves::Exact
                    | DiagonalMoves::XOneShort
                    | DiagonalMoves::YOneFurther => {}
                }
                self.extremes.reverse(dy);
                self.extremes.track(self.x, self.y);
                let travel = f64::from(dx.unsigned_abs()) + f64::from(dy.unsigned_abs());
                seconds(travel / f64::from(self.head_speed.max(1)))
                    .saturating_add(self.timing.move_settle)
            }
            _ => return None,
        };
        self.location = None;
        Some(Answer::reply(ready.saturating_add(duration), 0, Vec::new()))
    }

    /// `CS n`: a header and n readings where the head is.
    fn stationary(
        &mut self,
        reply_id: u8,
        ready: Duration,
        count: u16,
        tweaks: &StreamTweaks,
    ) -> Answer {
        let (events_before, start) = self.lamp_for_stream(ready, false);
        let interval = self.reading_interval();
        let mut frames = vec![
            (start, event(reply_id, TOKEN_STREAM_START)),
            (
                start,
                frame(
                    reply_id,
                    0,
                    &self.header(
                        tweaks.header_temperature.unwrap_or(self.constants.header_temperature),
                    ),
                ),
            ),
        ];
        if let Some((count, bytes)) = tweaks.oversized {
            let payload = vec![0_u8; usize::try_from(bytes).unwrap_or(0)];
            for _ in 0..count {
                frames.push((start, frame(reply_id, 0, &payload)));
            }
        }
        for index in 0..u32::from(count) {
            let at = start.saturating_add(interval.saturating_mul(index));
            frames.push((at, frame(reply_id, 0, &self.reading(self.x, self.y, at))));
        }
        let end_at = start.saturating_add(interval.saturating_mul(u32::from(count)));
        frames.push((end_at, event(reply_id, TOKEN_STREAM_END)));
        Answer::Stream { frames, end_at, events_before }
    }

    /// `MS dx dy`: a header, then a reading every interval while the head moves.
    fn moving(
        &mut self,
        reply_id: u8,
        ready: Duration,
        dx: i32,
        dy: i32,
        tweaks: &StreamTweaks,
    ) -> Answer {
        self.location = None;
        let (events_before, start) = self.lamp_for_stream(ready, false);
        let (x0, y0) = (self.x, self.y);
        let speed = f64::from(self.head_speed.max(1));
        let rate = f64::from(self.sample_rate.max(1));
        let distance = f64::from(dx.unsigned_abs());
        let interval = self.reading_interval();
        let count = (distance / (speed / rate)).ceil() + 1.0;
        // At most a few hundred thousand readings for any i32 move.
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped")]
        let count = count.clamp(1.0, f64::from(u32::MAX)) as u32;
        let sign = if dx > 0 { 1 } else { -1 };
        let mut frames = vec![
            (start, event(reply_id, TOKEN_STREAM_START)),
            (
                start,
                frame(
                    reply_id,
                    0,
                    &self.header(
                        tweaks.header_temperature.unwrap_or(self.constants.header_temperature),
                    ),
                ),
            ),
        ];
        let view_width = self.gripped_sheet().map(Sheet::width_mm);
        let mut aborted_at = None;
        for index in 0..count {
            let travelled = (f64::from(index) * speed / rate).min(distance);
            let fraction = if distance > 0.0 { travelled / distance } else { 0.0 };
            let x = x0.saturating_add(sign * round_i32(travelled)).min(self.mechanics.x_stop);
            let y = y0.saturating_add(round_i32(fraction * f64::from(dy)));
            let at = start.saturating_add(interval.saturating_mul(index));
            if tweaks.abort && index == count / 2 {
                frames.push((at, frame(reply_id, STATUS_USER_ABORT, &[])));
                aborted_at = Some((x, y, at));
                break;
            }
            if self.reading_dropped(x, y, view_width, tweaks) {
                continue;
            }
            frames.push((at, frame(reply_id, 0, &self.reading(x, y, at))));
        }
        let end_at = if let Some((x, y, at)) = aborted_at {
            self.x = x;
            self.y = y;
            at
        } else {
            self.x = x0.saturating_add(dx).min(self.mechanics.x_stop);
            self.y = y0.saturating_add(dy);
            let end_at = start.saturating_add(interval.saturating_mul(count));
            frames.push((end_at, event(reply_id, TOKEN_STREAM_END)));
            end_at
        };
        self.extremes.reverse(dy);
        self.extremes.track(self.x, self.y);
        Answer::Stream { frames, end_at, events_before }
    }

    /// Whether an injected gap drops the reading at head (`x`, `y`).
    fn reading_dropped(&self, x: i32, y: i32, width: Option<f64>, tweaks: &StreamTweaks) -> bool {
        let (Some(sheet), Some(width)) = (self.gripped_sheet(), width) else { return false };
        let view = sheet.view();
        let (paper_x, _) = view.paper_point(
            f64::from(x) * self.mechanics.x_mm_per_tick,
            f64::from(y) * self.mechanics.y_mm_per_tick,
        );
        let chart_x = paper_x - width / 2.0;
        tweaks.drop_readings.iter().any(|&(from, to, min_speed)| {
            chart_x > from && chart_x < to && min_speed.is_none_or(|min| self.head_speed >= min)
        })
    }

    /// `AS 540 n dir 0`: one 540 nm count per tick while the head or the paper moves.
    fn alignment(
        &mut self,
        reply_id: u8,
        ready: Duration,
        steps: u16,
        direction: u8,
        tweaks: &StreamTweaks,
    ) -> Answer {
        self.location = None;
        let (events_before, start) = self.lamp_for_stream(ready, true);
        let (step_x, step_y) = match direction {
            0 => (1, 0),
            1 => (-1, 0),
            2 => (0, 1),
            _ => (0, -1),
        };
        let step_time = self
            .timing
            .alignment_step
            .unwrap_or_else(|| seconds(1.0 / f64::from(self.head_speed.max(1))));
        let first = match self.alignment_stamps {
            AlignmentStamps::FromStart => 0,
            AlignmentStamps::FirstStep => 1,
        };
        let divisor = i32::from(self.constants.alignment_divisor);
        let (x0, y0) = (self.x, self.y);
        let mut frames = vec![(start, event(reply_id, TOKEN_STREAM_START))];
        for index in 0..u32::from(steps) {
            let step = i32::try_from(index).unwrap_or(i32::MAX).saturating_add(first);
            let x = x0.saturating_add(step_x * step);
            let y = y0.saturating_add(step_y * step);
            let at = start.saturating_add(step_time.saturating_mul(index));
            let count = tweaks.flat_alignment.unwrap_or_else(|| {
                let seen = self.aperture(x.saturating_sub(tweaks.alignment_shift), y);
                let reflectance = seen.get(ALIGNMENT_BAND).copied().unwrap_or(0.0);
                count_u16(self.counts(reflectance, ALIGNMENT_BAND, at))
            });
            let record = [
                count.to_be_bytes(),
                i16_bytes(step_x * step * divisor),
                i16_bytes(step_y * step * divisor),
            ]
            .concat();
            frames.push((at, frame(reply_id, 0, &record)));
        }
        let end_at = start.saturating_add(step_time.saturating_mul(u32::from(steps)));
        frames.push((end_at, event(reply_id, TOKEN_STREAM_END)));
        let steps = i32::from(steps);
        self.x = x0.saturating_add(step_x * steps);
        self.y = y0.saturating_add(step_y * steps);
        self.extremes.reverse(step_y * steps);
        self.extremes.track(self.x, self.y);
        Answer::Stream { frames, end_at, events_before }
    }
}

/// Words 16 to 19 of a record.
fn write_tail(record: &mut [u8; 40], word16: u16, word17: u16, x: i32, y: i32) {
    let tail = [word16.to_be_bytes(), word17.to_be_bytes(), i16_bytes(x), i16_bytes(y)].concat();
    if let Some(target) = record.get_mut(32..) {
        target.copy_from_slice(&tail);
    }
}

/// Whether a frame asks for a stream (by its mnemonic).
fn is_stream_op(input: &InputFrame) -> bool {
    matches!(&input.letters, b"CS" | b"MS" | b"AS")
}

/// The stream changes the injections ask for.
fn stream_tweaks(injections: &[Injection]) -> StreamTweaks {
    let mut tweaks = StreamTweaks::default();
    for injection in injections {
        match injection {
            Injection::AbortStream => tweaks.abort = true,
            Injection::OversizedStream { frames, frame_bytes } => {
                tweaks.oversized = Some((*frames, *frame_bytes));
            }
            Injection::HeaderTemperature(count) => tweaks.header_temperature = Some(*count),
            Injection::DropReadings { from_mm, to_mm, min_head_speed } => {
                tweaks.drop_readings.push((*from_mm, *to_mm, *min_head_speed));
            }
            Injection::FlatAlignmentScan(count) => tweaks.flat_alignment = Some(*count),
            Injection::ShiftAlignmentScan(ticks) => {
                tweaks.alignment_shift = tweaks.alignment_shift.saturating_add(*ticks);
            }
            _ => {}
        }
    }
    tweaks
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn the_allow_list_is_the_documented_one() {
        assert!(on_allow_list(2, *b"MN", &[]));
        assert!(!on_allow_list(6, *b"MN", &[]));
        assert!(!on_allow_list(2, *b"SN", b"\x00123456"));
        assert!(on_allow_list(2, *b"FS", &[0x02, 0xBC]));
        assert!(!on_allow_list(2, *b"FS", &[0x02, 0xBD]));
        assert!(on_allow_list(2, *b"ML", &[4]));
        assert!(!on_allow_list(2, *b"ML", &[5]));
        assert!(!on_allow_list(2, *b"SN", &[4]));
        assert!(!on_allow_list(2, *b"LP", &[1]));
        assert!(!on_allow_list(2, *b"IS", &[]));
        assert!(!on_allow_list(2, *b"MH", &[0; 8]));
        assert!(on_allow_list(2, *b"MH", &[0, 0, 0, 1, 0, 0, 0, 0]));
        assert!(!on_allow_list(2, *b"MH", &[0, 1, 0x86, 0xA1, 0, 0, 0, 0]));
        assert!(!on_allow_list(2, *b"SR", &[0, 50]));
        assert!(on_allow_list(6, *b"AS", &[0x02, 0x1C, 0, 240, 1, 0]));
        assert!(!on_allow_list(6, *b"AS", &[0x02, 0x1C, 0, 241, 1, 0]));
        assert!(on_allow_list(6, *b"AS", &[0x02, 0x1C, 1, 0x90, 3, 0]));
        assert!(!on_allow_list(6, *b"AS", &[0x02, 0x1C, 0, 9, 3, 1]));
        assert!(!on_allow_list(6, *b"MS", &[0, 0, 0, 0, 0, 0, 0, 5]));
        assert!(!on_allow_list(2, *b"CS", &[0, 1]));
        assert!(!on_allow_list(0, *b"XY", &[]));
    }

    #[test]
    fn writes_of_factory_data_are_never_carried_out() {
        assert_eq!(Op::parse(*b"SS", &[0, 1]), Op::Write);
        assert_eq!(Op::parse(*b"GG", &[0, 0, 0, 0, 1]), Op::Write);
        assert_eq!(Op::parse(*b"WC", &[]), Op::Write);
        assert_eq!(Op::parse(*b"GI", &[]), Op::Unknown);
        assert_eq!(Op::parse(*b"MT", &[1]), Op::LampTemperature);
    }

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

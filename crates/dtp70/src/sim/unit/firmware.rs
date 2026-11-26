//! The firmware: how it parses a command, and what it answers to a query, a setting or a
//! move. The streams are in `streams`.

use std::time::Duration;

use crate::protocol::command::{LedState, Location};
use crate::sim::config::DiagonalMoves;
use crate::sim::fault::StreamTweaks;
use crate::sim::wire::{TOKEN_LAMP_OFF, i32_at, u16_at};
use crate::spectral::PerBand;
use crate::units::{Band, XTicks};

use super::{Grip, HeadPosition, Unit, i16_bytes, seconds};

/// Status of a command the firmware does not know (also a lone 0x0D).
pub(super) const STATUS_BAD_COMMAND: u8 = 0x01;

/// Status the simulation gives a known command with a value it does not model (assumed:
/// the firmware's answer to such values is not known).
const STATUS_BAD_PARAMETERS: u8 = 0x04;

/// Status for a `GC` read past the end of the blob (assumed).
const STATUS_PAST_BLOB_END: u8 = 0x06;

/// Status of a command answered during a button hold.
pub(super) const STATUS_USER_ABORT: u8 = 0x14;

/// Head X after `ML 04`, the optics cleaning position, ticks. Assumed, not measured: the
/// centre of the measurement path, taken here as a sheet's centre line, 122 mm right of
/// the plaque at X 32: (32 x 8198 / 32768 + 122) / (8198 / 32768) = 519.6.
const OPTICS_CLEANING_X: i32 = 520;

/// What a command gives back.
#[derive(Debug, Clone)]
pub(super) enum Answer {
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
    pub(super) const fn reply(at: Duration, status: u8, payload: Vec<u8>) -> Self {
        Self::Reply { at, status, payload, events_before: Vec::new() }
    }

    pub(super) const fn end(&self) -> Duration {
        match self {
            Self::Reply { at, .. } => *at,
            Self::Stream { end_at, .. } => *end_at,
        }
    }
}

/// A command as the firmware parses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Op {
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
    pub(super) fn parse(letters: [u8; 2], payload: &[u8]) -> Self {
        let byte = payload.first().copied().unwrap_or(0);
        let word = |at: usize| u16_at(payload, at).unwrap_or(0);
        let long = |at: usize| i32_at(payload, at).unwrap_or(0);
        match (&letters, payload.len()) {
            (b"MN", 0) => Self::ModelName,
            (b"VI", 1) => Self::Version(byte),
            (b"SN", 1) => Self::Serial(byte),
            (b"SF", 0) => Self::Scale,
            (b"FS", 2) => Self::ChannelWavelength(word(0)),
            (b"LC", 2) => Self::LampCompensation(word(0)),
            (b"LW", 2) => Self::PlaqueReflectance(word(0)),
            (b"UR", 1) => Self::UvRatio(byte),
            (b"GC", 0) => Self::BlobSize,
            (b"GC", 4) => Self::Blob { offset: word(0), length: word(2) },
            (b"MT", 0 | 1) => Self::LampTemperature,
            (b"GG", 1) => Self::LampUsage(byte),
            (b"AF", 0) => Self::AlignmentDivisor,
            (b"SS", 0) => Self::WhiteBaseline,
            (b"XY", 0) => Self::Position,
            (b"HS", 0) => Self::ReadHeadSpeed,
            (b"HS", 2) => Self::SetHeadSpeed(word(0)),
            (b"SR", 0) => Self::ReadSampleRate,
            (b"SR", 2) => Self::SetSampleRate(word(0)),
            (b"LM", 0) => Self::ReadLampMode,
            (b"LM", 1) => Self::SetLampMode(byte),
            (b"IS", 0) => Self::ReadLed,
            (b"IS", 1) => Self::SetLed(byte),
            (b"LP", 1) => Self::LampOffNow(byte),
            (b"GP", 0) => Self::Grip,
            (b"EP", 0) => Self::Eject,
            (b"MR", 0) => Self::Reset,
            (b"ML", 1) => Self::MoveToLocation(byte),
            (b"MH", 8) => Self::MoveBy { dx: long(0), dy: long(4) },
            (b"CS", 2) => Self::Stationary(word(0)),
            (b"MS", 8) => Self::Moving { dx: long(0), dy: long(4) },
            (b"AS", 6) => Self::Alignment {
                wavelength: word(0),
                steps: word(2),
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

/// The entry of a factory table (one raw value per band, as the firmware holds and sends
/// it) for a nominal wavelength, nm; `None` for a wavelength that is not a band's.
fn table_entry<T: Copy>(table: &PerBand<T>, wavelength_nm: u16) -> Option<T> {
    let band = Band::from_wavelength_nm(wavelength_nm).ok()?;
    Some(table[band])
}

impl Unit {
    pub(super) fn run(
        &mut self,
        op: Op,
        reply_id: u8,
        ready: Duration,
        tweaks: &StreamTweaks,
    ) -> Answer {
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
        let payload = match op {
            Op::ModelName => constants.model.clone(),
            Op::Version(id) => constants.versions.get(usize::from(id))?.clone(),
            Op::Serial(id) => constants.serial_numbers.get(usize::from(id))?.clone(),
            Op::Scale => {
                let [x, y] = constants.scale_raw;
                [x.to_be_bytes(), y.to_be_bytes()].concat()
            }
            Op::ChannelWavelength(wavelength) => {
                table_entry(&constants.channel_wavelength, wavelength)?.to_be_bytes().to_vec()
            }
            Op::LampCompensation(wavelength) => {
                table_entry(&constants.lamp_compensation, wavelength)?.to_be_bytes().to_vec()
            }
            Op::PlaqueReflectance(wavelength) => {
                table_entry(&constants.plaque_reflectance, wavelength)?.to_be_bytes().to_vec()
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
            Op::Position => [i16_bytes(self.head.x), i16_bytes(self.head.y)].concat(),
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
            Op::ReadLed => vec![self.led.byte()],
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
                self.head = HeadPosition { x: 0, y: self.mechanics.grip_y.get() };
                self.timing.grip
            }
            Op::Eject => {
                self.grip = Grip::Open;
                self.head = HeadPosition::default();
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
                self.head.x = location.nominal_x().map_or(OPTICS_CLEANING_X, XTicks::get);
                self.location = Some(location);
                return Some(Answer::reply(
                    ready.saturating_add(self.timing.location_move),
                    0,
                    Vec::new(),
                ));
            }
            Op::MoveBy { dx, dy } => {
                let diagonal = dx != 0 && dy != 0;
                self.head.x = self.head.x.saturating_add(dx);
                self.head.y = self.head.y.saturating_add(dy);
                match self.mechanics.diagonal_moves {
                    DiagonalMoves::XOneShort if diagonal => {
                        self.head.x = self.head.x.saturating_sub(1);
                    }
                    DiagonalMoves::YOneFurther if diagonal => {
                        self.head.y = self.head.y.saturating_add(1);
                    }
                    DiagonalMoves::Exact
                    | DiagonalMoves::XOneShort
                    | DiagonalMoves::YOneFurther => {}
                }
                self.extremes.reverse(dy);
                self.extremes.track(self.head);
                let travel = f64::from(dx.unsigned_abs()) + f64::from(dy.unsigned_abs());
                seconds(travel / f64::from(self.head_speed.max(1)))
                    .saturating_add(self.timing.move_settle)
            }
            _ => return None,
        };
        self.location = None;
        Some(Answer::reply(ready.saturating_add(duration), 0, Vec::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_of_factory_data_are_never_carried_out() {
        assert_eq!(Op::parse(*b"SS", &[0, 1]), Op::Write);
        assert_eq!(Op::parse(*b"GG", &[0, 0, 0, 0, 1]), Op::Write);
        assert_eq!(Op::parse(*b"WC", &[]), Op::Write);
        assert_eq!(Op::parse(*b"GI", &[]), Op::Unknown);
        assert_eq!(Op::parse(*b"MT", &[1]), Op::LampTemperature);
    }
}

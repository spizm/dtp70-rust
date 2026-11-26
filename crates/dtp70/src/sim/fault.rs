//! Fault injection: what to do differently, and at which command.
//!
//! An [`Injection`] is armed with a [`Trigger`]: the commands the trigger matches are
//! counted from the moment it is armed, and the injection applies to the n-th of them
//! (and, if asked, to several after it). Several injections can apply to one command;
//! they are applied in the order they were armed. Happenings that do not belong to a
//! command (a button press while the host only polls) can also be scheduled at a virtual
//! time with [`Happening`]. What the injections that fire at a command do is decided in
//! one place, [`Effects`], which the rest of the simulation reads.

use std::time::Duration;

use crate::protocol::command::{Mnemonic, ScanDirection};
use crate::protocol::frame::EVENT_ID;
use crate::transport::TransportError;
use crate::units::{Millimetres, XTicks};

use super::wire::{TOKEN_BUTTON_PRESSED, TOKEN_LAMP_OFF, event};

/// Which commands a trigger counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matcher {
    /// Frames with this mnemonic.
    Mnemonic(Mnemonic),
    /// Measurement streams: `CS` and `MS`.
    MeasurementStream,
    /// Alignment scans (`AS`) in this direction.
    Alignment(ScanDirection),
    /// Alignment scans along the feed (directions forward and backward).
    AlignmentAlongFeed,
}

impl From<Mnemonic> for Matcher {
    fn from(mnemonic: Mnemonic) -> Self {
        Self::Mnemonic(mnemonic)
    }
}

impl Matcher {
    /// Whether a frame with these mnemonic letters and payload matches.
    pub(crate) fn matches(self, letters: [u8; 2], payload: &[u8]) -> bool {
        let alignment_direction = || (letters == *b"AS").then(|| payload.get(4).copied()).flatten();
        match self {
            Self::Mnemonic(mnemonic) => mnemonic.letters() == letters,
            Self::MeasurementStream => letters == *b"CS" || letters == *b"MS",
            Self::Alignment(direction) => alignment_direction() == Some(direction.byte()),
            Self::AlignmentAlongFeed => matches!(alignment_direction(), Some(2 | 3)),
        }
    }
}

/// When an injection applies: the `occurrence`-th matching command after it is armed,
/// and the `times - 1` matching commands after that (or every one after it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trigger {
    matcher: Matcher,
    occurrence: u32,
    times: Option<u32>,
}

impl Trigger {
    /// The next matching command.
    #[must_use]
    pub fn next(matcher: impl Into<Matcher>) -> Self {
        Self::nth(matcher, 1)
    }

    /// The `occurrence`-th matching command (1 is the next; 0 is taken as 1).
    #[must_use]
    pub fn nth(matcher: impl Into<Matcher>, occurrence: u32) -> Self {
        Self { matcher: matcher.into(), occurrence: occurrence.max(1), times: Some(1) }
    }

    /// Every matching command from the next on.
    #[must_use]
    pub fn every(matcher: impl Into<Matcher>) -> Self {
        Self { matcher: matcher.into(), occurrence: 1, times: None }
    }

    /// Applies to `times` matching commands in a row from the first it applies to (0 is
    /// taken as 1).
    #[must_use]
    pub const fn times(mut self, times: u32) -> Self {
        self.times = Some(if times == 0 { 1 } else { times });
        self
    }
}

/// Where an injected event frame goes relative to the command's own output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventPlacement {
    /// In front of the reply (of a stream: in front of its start token), as an event
    /// that arrived while the command ran.
    BeforeReply,
    /// Between the data frames of a stream, halfway; in front of the reply for a
    /// command.
    InsideStream,
    /// Right behind the reply (and its event 6), so that it shares the reply's packet.
    AfterReply,
}

/// How long the instrument answers commands with status 0x14 after a button hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserAbortPeriod {
    /// Commands that arrive within this time of the hold's 0x14 reply (or of its event).
    /// About 2.9 s on the unit, presumably while the button is still down.
    Lasting(Duration),
    /// The next this-many commands (streams excepted).
    Commands(u32),
}

impl Default for UserAbortPeriod {
    /// 2.9 s, as timed on the unit.
    fn default() -> Self {
        Self::Lasting(Duration::from_millis(2900))
    }
}

/// When a button hold happens relative to the command its trigger matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldTiming {
    /// The command is pending when the hold happens, as on the unit: it is carried out,
    /// then nothing comes for the hold silence, then event 4 and, instead of its reply,
    /// status 0x14 (then event 6, and event 5 if the lamp was on). A stream runs to its
    /// end first (how a hold ends a stream is not known); its end is followed by event 4.
    WhilePending,
    /// Right after the command: event 4 behind its reply, the firmware's action already
    /// done.
    AfterReply,
}

/// Something done differently at a command.
#[derive(Debug, Clone, PartialEq)]
pub enum Injection {
    // ----- Transport
    /// The write fails with this error; the instrument receives nothing.
    FailWrite(TransportError),
    /// The write reports one byte fewer than the frame; the instrument receives all but
    /// the frame's last byte and waits for it, so the next frame is taken into this one
    /// and the instrument wedges (only a power cycle recovers the unit from a frame out
    /// of step).
    ShortWrite,
    /// The first packet read after this command fails with this error.
    FailRead(TransportError),
    /// The command is carried out but nothing comes back: no reply, no events.
    DropReply,
    /// Everything the command sends comes this much later.
    DelayReply(Duration),

    // ----- The reply
    /// The reply carries this status (and no payload), the command carried out first or
    /// not.
    Status(InjectedStatus),
    /// The reply carries this payload, status 00 (another model string, say).
    Payload(Vec<u8>),
    /// These bytes are sent instead of the reply frame (a frame with an impossible size,
    /// a truncated frame, garbage); the events around it are kept.
    ReplaceReply(Vec<u8>),
    /// These bytes follow the reply and its event 6 (the start of a frame that never
    /// ends, say).
    AppendRaw(Vec<u8>),
    /// A copy of the reply frame right behind it (a stale reply in the pipe).
    DuplicateReply,

    // ----- Events and the button
    /// An event frame with this reply id and token, and no effect on the instrument.
    Event {
        /// The reply id (0xFF for instrument events).
        reply_id: u8,
        /// The token.
        token: u8,
        /// Where it goes.
        placement: EventPlacement,
    },
    /// The button is pressed: event 3. Nothing else happens, as on the unit.
    ButtonPress(EventPlacement),
    /// The button is held: the firmware ejects the sheet, switches the lamp off, puts
    /// the head at 0, 0 and the LED to idle, sends event 4, then event 5 if the lamp was
    /// on, and answers commands with status 0x14 for the period.
    ButtonHold {
        /// When it happens.
        timing: HoldTiming,
        /// How long 0x14 is answered afterwards.
        period: UserAbortPeriod,
    },
    /// The lamp goes off by itself: event 5.
    LampOff(EventPlacement),
    /// After the command the gripped sheet slips along the feed by `by`.
    PaperSlip {
        /// The slip (positive: the page is seen further back).
        by: Millimetres,
    },

    // ----- Streams (no effect on another command)
    /// The stream ends halfway with a data frame of status 0x14 and no end token; the head
    /// stops where it got to.
    AbortStream,
    /// A stale data frame and end token, left from an earlier stream, come before the
    /// start token.
    StaleStreamFrames,
    /// Data frames follow the header record (to push a stream past the driver's cap).
    OversizedStream(OversizedFrames),
    /// The header record of a `CS` or `MS` stream reports this lamp temperature count
    /// (808 = 50.5 C).
    HeaderTemperature(u16),
    /// Readings of an `MS` taken over part of the sheet are not sent, as if the
    /// instrument skipped them.
    DropReadings(DroppedReadings),
    /// An `AS` sees no contrast: every record has this count.
    FlatAlignmentScan(u16),
    /// An `AS` sees the sheet this many X ticks further right than it is.
    ShiftAlignmentScan(XTicks),
}

/// A happening at a virtual time rather than at a command. It takes effect between
/// commands: at its time, or once the command running then has sent everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Happening {
    /// The button is pressed: event 3.
    ButtonPress,
    /// The button is held (see [`Injection::ButtonHold`]), with no command pending.
    ButtonHold(UserAbortPeriod),
    /// The lamp goes off by itself: event 5.
    LampOff,
}

/// An injection with what is left of its trigger.
#[derive(Debug, Clone)]
pub(crate) struct Armed {
    matcher: Matcher,
    skip: u32,
    remaining: Option<u32>,
    injection: Injection,
}

impl Armed {
    pub(crate) fn new(trigger: Trigger, injection: Injection) -> Self {
        Self {
            matcher: trigger.matcher,
            skip: trigger.occurrence.saturating_sub(1),
            remaining: trigger.times,
            injection,
        }
    }

    /// Counts a frame; returns the injection if it applies to this one.
    pub(crate) fn fire(&mut self, letters: [u8; 2], payload: &[u8]) -> Option<Injection> {
        if self.remaining == Some(0) || !self.matcher.matches(letters, payload) {
            return None;
        }
        if self.skip > 0 {
            self.skip -= 1;
            return None;
        }
        if let Some(remaining) = &mut self.remaining {
            *remaining -= 1;
        }
        Some(self.injection.clone())
    }

    /// Whether it can still apply.
    pub(crate) const fn is_live(&self) -> bool {
        !matches!(self.remaining, Some(0))
    }
}

/// What the injections that fired at one command do, decided in one place.
///
/// [`Effects::from`] takes every [`Injection`] variant in one `match` with no catch-all
/// arm, so a new variant does not compile until its effect is decided here. Where several
/// injections of a kind fire at one command, the field says which counts.
#[derive(Debug, Clone, Default)]
pub(crate) struct Effects {
    /// What happens to the write and the next read, on the host's side.
    pub(crate) transport: TransportEffects,
    /// What the firmware does differently with the frame.
    pub(crate) firmware: FirmwareEffects,
}

/// The injections' effects on the transport, taken when the frame is written.
#[derive(Debug, Clone, Default)]
pub(crate) struct TransportEffects {
    /// [`Injection::FailWrite`]: the first one's error.
    pub(crate) fail_write: Option<TransportError>,
    /// [`Injection::ShortWrite`].
    pub(crate) short_write: bool,
    /// [`Injection::FailRead`]: the first one's error.
    pub(crate) fail_read: Option<TransportError>,
}

/// The injections' effects on how the firmware carries out the frame and answers.
#[derive(Debug, Clone, Default)]
pub(crate) struct FirmwareEffects {
    /// [`Injection::DropReply`].
    pub(crate) drop_reply: bool,
    /// [`Injection::DelayReply`]: the first one's delay.
    pub(crate) delay: Option<Duration>,
    /// [`Injection::Status`]: the first one's.
    pub(crate) status: Option<InjectedStatus>,
    /// [`Injection::Payload`]: the first one's payload.
    pub(crate) payload: Option<Vec<u8>>,
    /// [`Injection::PaperSlip`]: every slip, in the order armed.
    pub(crate) paper_slips: Vec<Millimetres>,
    /// What goes around the command's own output.
    pub(crate) extras: Extras,
    /// What changes in a stream.
    pub(crate) stream: StreamTweaks,
}

/// The status an [`Injection::Status`] puts in the reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InjectedStatus {
    /// The status byte.
    pub status: u8,
    /// Whether the command is carried out first (a `GP` that grips, then fails) or not
    /// (an `EP` that leaves the sheet in).
    pub performed: bool,
}

/// What injections add around a command's own output.
#[derive(Debug, Clone, Default)]
pub(crate) struct Extras {
    /// Frames in front of the reply.
    pub(crate) before: Vec<Vec<u8>>,
    /// Frames halfway through a stream (in front of the reply for a command).
    pub(crate) inside: Vec<Vec<u8>>,
    /// Frames behind the reply and its event 6.
    pub(crate) after: Vec<Vec<u8>>,
    /// [`Injection::ButtonHold`]: the last one's timing and period.
    pub(crate) hold: Option<(HoldTiming, UserAbortPeriod)>,
    /// [`Injection::LampOff`]: the lamp goes off.
    pub(crate) lamp_off: bool,
    /// [`Injection::ReplaceReply`]: the last one's bytes.
    pub(crate) replace: Option<Vec<u8>>,
    /// [`Injection::DuplicateReply`].
    pub(crate) duplicate: bool,
    /// [`Injection::StaleStreamFrames`].
    pub(crate) stale_stream_frames: bool,
    /// [`Injection::AppendRaw`]: every one's bytes, in the order armed.
    pub(crate) append: Vec<Vec<u8>>,
}

impl Extras {
    /// Puts an event frame where `placement` says.
    fn place(&mut self, placement: EventPlacement, bytes: Vec<u8>) {
        match placement {
            EventPlacement::BeforeReply => self.before.push(bytes),
            EventPlacement::InsideStream => self.inside.push(bytes),
            EventPlacement::AfterReply => self.after.push(bytes),
        }
    }
}

/// Stream changes asked for by injections.
#[derive(Debug, Clone, Default)]
pub(crate) struct StreamTweaks {
    /// [`Injection::AbortStream`].
    pub(crate) abort: bool,
    /// [`Injection::OversizedStream`]: the last one's.
    pub(crate) oversized: Option<OversizedFrames>,
    /// [`Injection::HeaderTemperature`]: the last one's count.
    pub(crate) header_temperature: Option<u16>,
    /// [`Injection::DropReadings`]: every one's.
    pub(crate) drop_readings: Vec<DroppedReadings>,
    /// [`Injection::FlatAlignmentScan`]: the last one's count.
    pub(crate) flat_alignment: Option<u16>,
    /// [`Injection::ShiftAlignmentScan`]: the shifts added up.
    pub(crate) alignment_shift: XTicks,
}

/// The frames an [`Injection::OversizedStream`] adds after the header record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OversizedFrames {
    /// How many.
    pub frames: u32,
    /// Payload bytes of each (65536 is the largest legal frame).
    pub frame_bytes: u32,
}

/// The readings an [`Injection::DropReadings`] leaves out of an `MS`: those taken between
/// two chart x values (from the sheet's centre line, exclusive), only at a head speed of
/// `min_head_speed` or more, if given.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DroppedReadings {
    /// Lower chart x, exclusive.
    pub from: Millimetres,
    /// Upper chart x, exclusive.
    pub to: Millimetres,
    /// Lowest head speed it happens at, ticks/s.
    pub min_head_speed: Option<u16>,
}

impl From<Vec<Injection>> for Effects {
    fn from(injections: Vec<Injection>) -> Self {
        let mut effects = Self::default();
        for injection in injections {
            effects.add(injection);
        }
        effects
    }
}

impl Effects {
    /// Adds one injection's effect.
    fn add(&mut self, injection: Injection) {
        let transport = &mut self.transport;
        let firmware = &mut self.firmware;
        let extras = &mut firmware.extras;
        let stream = &mut firmware.stream;
        match injection {
            Injection::FailWrite(error) => {
                transport.fail_write.get_or_insert(error);
            }
            Injection::ShortWrite => transport.short_write = true,
            Injection::FailRead(error) => {
                transport.fail_read.get_or_insert(error);
            }
            Injection::DropReply => firmware.drop_reply = true,
            Injection::DelayReply(delay) => {
                firmware.delay.get_or_insert(delay);
            }
            Injection::Status(status) => {
                firmware.status.get_or_insert(status);
            }
            Injection::Payload(payload) => {
                firmware.payload.get_or_insert(payload);
            }
            Injection::ReplaceReply(bytes) => extras.replace = Some(bytes),
            Injection::AppendRaw(bytes) => extras.append.push(bytes),
            Injection::DuplicateReply => extras.duplicate = true,
            Injection::Event { reply_id, token, placement } => {
                extras.place(placement, event(reply_id, token));
            }
            Injection::ButtonPress(placement) => {
                extras.place(placement, event(EVENT_ID, TOKEN_BUTTON_PRESSED));
            }
            Injection::ButtonHold { timing, period } => extras.hold = Some((timing, period)),
            Injection::LampOff(placement) => {
                extras.lamp_off = true;
                extras.place(placement, event(EVENT_ID, TOKEN_LAMP_OFF));
            }
            Injection::PaperSlip { by } => firmware.paper_slips.push(by),
            Injection::AbortStream => stream.abort = true,
            Injection::StaleStreamFrames => extras.stale_stream_frames = true,
            Injection::OversizedStream(frames) => stream.oversized = Some(frames),
            Injection::HeaderTemperature(count) => stream.header_temperature = Some(count),
            Injection::DropReadings(readings) => stream.drop_readings.push(readings),
            Injection::FlatAlignmentScan(count) => stream.flat_alignment = Some(count),
            Injection::ShiftAlignmentScan(ticks) => {
                stream.alignment_shift = stream.alignment_shift.saturating_add(ticks);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_take_the_first_or_the_last_or_all_as_documented() {
        let effects = Effects::from(vec![
            Injection::Status(InjectedStatus { status: 0x05, performed: false }),
            Injection::Status(InjectedStatus { status: 0x06, performed: true }),
            Injection::ReplaceReply(vec![1]),
            Injection::ReplaceReply(vec![2]),
            Injection::PaperSlip { by: Millimetres::new(1.0) },
            Injection::PaperSlip { by: Millimetres::new(2.0) },
            Injection::ShiftAlignmentScan(XTicks::new(3)),
            Injection::ShiftAlignmentScan(XTicks::new(4)),
            Injection::LampOff(EventPlacement::AfterReply),
        ]);
        let FirmwareEffects { status, extras, paper_slips, stream, .. } = effects.firmware;
        assert_eq!(status, Some(InjectedStatus { status: 0x05, performed: false }));
        assert_eq!(extras.replace, Some(vec![2]));
        assert_eq!(paper_slips, [Millimetres::new(1.0), Millimetres::new(2.0)]);
        assert_eq!(stream.alignment_shift, XTicks::new(7));
        assert!(extras.lamp_off);
        assert_eq!(extras.after, [event(EVENT_ID, TOKEN_LAMP_OFF)]);
        assert!(extras.before.is_empty() && !effects.transport.short_write);
    }

    #[test]
    fn triggers_count_matching_frames() {
        let mut armed = Armed::new(Trigger::nth(Mnemonic::Xy, 2).times(2), Injection::DropReply);
        assert_eq!(armed.fire(*b"MN", &[]), None);
        assert_eq!(armed.fire(*b"XY", &[]), None);
        assert_eq!(armed.fire(*b"XY", &[]), Some(Injection::DropReply));
        assert_eq!(armed.fire(*b"XY", &[]), Some(Injection::DropReply));
        assert!(!armed.is_live());
        assert_eq!(armed.fire(*b"XY", &[]), None);
        let mut every =
            Armed::new(Trigger::every(Matcher::AlignmentAlongFeed), Injection::DropReply);
        assert_eq!(every.fire(*b"AS", &[2, 0x1C, 0, 9, 0, 0]), None);
        assert!(every.fire(*b"AS", &[2, 0x1C, 0, 9, 3, 0]).is_some());
        assert!(every.fire(*b"AS", &[2, 0x1C, 0, 9, 2, 0]).is_some());
        assert!(every.is_live());
        assert!(Matcher::Alignment(ScanDirection::Right).matches(*b"AS", &[2, 0x1C, 0, 9, 0, 0]));
        assert!(Matcher::MeasurementStream.matches(*b"MS", &[]));
        assert!(!Matcher::MeasurementStream.matches(*b"AS", &[]));
    }
}

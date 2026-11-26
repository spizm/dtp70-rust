//! Frames in and out: the host's writes and reads, the firmware's receiver, carrying out a
//! frame with what the injections that fired at it do ([`Effects`]), the button hold, and
//! the happenings scheduled at a time.

use std::time::Duration;

use crate::protocol::command::LedState;
use crate::protocol::frame::EVENT_ID;
use crate::sim::config::Packets;
use crate::sim::fault::{
    Armed, Effects, Extras, FirmwareEffects, Happening, HoldTiming, InjectedStatus, UserAbortPeriod,
};
use crate::sim::recording::{Entry, ReceivedCommand, Violation, ViolationKind};
use crate::sim::wire::{
    InputFrame, Received, TOKEN_AFTER_REPLY, TOKEN_BUTTON_HELD, TOKEN_BUTTON_PRESSED,
    TOKEN_LAMP_OFF, TOKEN_STREAM_END, event, frame,
};
use crate::transport::{PACKET_SIZE, TransportError};
use crate::units::{XTicks, YTicks};

use super::allow_list::on_allow_list;
use super::firmware::{Answer, Op, STATUS_BAD_COMMAND, STATUS_USER_ABORT};
use super::{AbortPeriod, Grip, HeadPosition, Unit};

impl Unit {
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
        let Effects { transport, firmware } = Effects::from(fired);
        if let Some(error) = transport.fail_write {
            self.recording.push(Entry::Unframed {
                at: self.now,
                bytes: bytes.to_vec(),
                error: Some(error.clone()),
            });
            return Err(error);
        }
        if let Some(error) = transport.fail_read {
            self.read_error = Some(error);
        }
        let short = transport.short_write;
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
        self.receive(received, firmware, short);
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

    /// Takes `bytes` into the firmware's receiver and carries out every whole frame; the
    /// first one gets `effects`. `short`: the bytes are a short write's, all but the
    /// frame's last.
    fn receive(&mut self, bytes: &[u8], effects: FirmwareEffects, short: bool) {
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
        let mut effects = Some(effects);
        while let Some(received) = self.receiver.next() {
            match received {
                Received::Frame(input) => {
                    let effects = effects.take().unwrap_or_default();
                    self.execute(&input, effects);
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
        log::warn!("{kind:?}: {bytes:02x?}");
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

    fn execute(&mut self, input: &InputFrame, effects: FirmwareEffects) {
        self.frames_received = self.frames_received.saturating_add(1);
        self.recording.push(Entry::Command(ReceivedCommand {
            number: self.frames_received,
            at: self.now,
            reply_id: input.reply_id,
            letters: input.letters,
            payload: input.payload.clone(),
            x: XTicks::new(self.head.x),
            y: YTicks::new(self.head.y),
        }));
        if !on_allow_list(input.reply_id, input.letters, &input.payload) {
            self.violation(ViolationKind::NotOnAllowList, input.bytes.clone());
        }
        let arrival = self.now.max(self.busy_until);
        let ready = arrival.saturating_add(self.timing.reply_latency);
        let op = Op::parse(input.letters, &input.payload);
        let is_stream = matches!(op, Op::Stationary(_) | Op::Moving { .. } | Op::Alignment { .. });

        let mut answer = match effects.status {
            Some(InjectedStatus { status, performed: false }) => {
                Answer::reply(ready, status, Vec::new())
            }
            _ if !is_stream && self.take_user_abort(arrival) => {
                Answer::reply(ready, STATUS_USER_ABORT, Vec::new())
            }
            _ => self.run(op, input.reply_id, ready, &effects.stream),
        };
        if let Some(InjectedStatus { status, performed: true }) = effects.status {
            answer = Answer::reply(answer.end(), status, Vec::new());
        }
        if let Some(payload) = effects.payload
            && let Answer::Reply { status, payload: reply_payload, .. } = &mut answer
        {
            *status = 0;
            *reply_payload = payload;
        }

        let mut output = self.compose(input, answer, effects.extras, ready);
        for mm in effects.paper_slips {
            if let Some(sheet) = self.gripped_sheet_mut() {
                sheet.slip(mm);
            }
        }
        if effects.drop_reply {
            output.clear();
        }
        if let Some(delay) = effects.delay {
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
        mut extras: Extras,
        ready: Duration,
    ) -> Vec<(Duration, Vec<u8>)> {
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
                    let duplicate = extras.duplicate.then(|| reply.clone());
                    output.push((at, extras.replace.take().unwrap_or(reply)));
                    output.extend(duplicate.map(|reply| (at, reply)));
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

    pub(super) fn begin_abort_period(&mut self, period: UserAbortPeriod, from: Duration) {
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
        self.head = HeadPosition::default();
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
}

/// Whether a frame asks for a stream (by its mnemonic).
fn is_stream_op(input: &InputFrame) -> bool {
    matches!(&input.letters, b"CS" | b"MS" | b"AS")
}

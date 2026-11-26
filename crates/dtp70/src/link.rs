//! Command and stream exchanges over a transport, and the dead-session rule.
//!
//! [`Link`] is the only code that calls the [`Transport`]. It sends each request as one
//! frame in one write, reads packets with one generous timeout per expected reply,
//! reassembles frames, records events, drains stale frames before a command, and keeps
//! the dead-session rule:
//!
//! - A write failure, a short write, a read failure, a reply or stream timeout, and a
//!   declared frame size above [`MAX_REPLY_PAYLOAD`](crate::protocol::frame::MAX_REPLY_PAYLOAD)
//!   kill the session: the instrument and the host may be out of step (a partial or
//!   mis-sized frame wedges the instrument until it is power-cycled). From then on every
//!   command is refused with [`Error::SessionDead`] and nothing is sent.
//! - An instrument error status (0x14 included), an oversized or short reply, a stale
//!   reply found by the drain and a data frame with a non-zero status inside a stream do
//!   not: the frames were consumed whole and the link is in step.
//! - One read is exempt: [`Link::read_reply_if_any`], the session start's read for a
//!   stale reply, made with no command outstanding. If it times out with nothing
//!   received and nothing buffered, no reply was on its way, so none can arrive late and
//!   be taken for a later command's. A timeout after part of a frame still kills.
//!
//! There are no retries anywhere: a retry after a partial write would corrupt the next
//! frame, and a resent command could be answered twice.

use std::fmt;
use std::time::Duration;

use log::{debug, trace, warn};

use crate::error::{Error, FatalError};
use crate::protocol::command::{Command, Request, StreamCommand};
use crate::protocol::event::{Event, Token};
use crate::protocol::frame::{self, COMMAND_ID, Reassembler, ReceivedFrame, STREAM_ID};
use crate::protocol::status::{InstrumentStatus, STATUS_EVENT, STATUS_OK};
use crate::transport::{Clock, PACKET_SIZE, Transport, TransportError};

/// USB write timeout. A write that does not finish promptly means trouble; it is never
/// retried.
pub(crate) const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// Shortest timeout of one packet read: when less of an exchange's timeout remains, the
/// read still waits this long, so an exchange can end up to 1 s past its timeout. The USB
/// transport does not cancel a read that times out; the pending read carries over to the
/// next. The 1 s is taken as given, not varied on the instrument.
pub(crate) const MIN_READ_TIMEOUT: Duration = Duration::from_secs(1);

/// Largest stream data kept, bytes: 20,000 records of 40 bytes. Beyond it the frames are
/// read and dropped and the stream is an error.
pub(crate) const MAX_STREAM_BYTES: usize = 800_000;

/// Hex bytes shown in a log line before it is cut.
const HEX_LOG_BYTES: usize = 64;

/// The events the link has recorded since each was last cleared. The layers above clear
/// each once they have acted on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "four independent facts, each cleared on its own"
)]
pub struct EventLog {
    button_pressed: bool,
    button_held: bool,
    lamp_off: bool,
    user_abort_status: bool,
}

impl EventLog {
    /// Event 3: the button was pressed.
    #[must_use]
    pub const fn button_pressed(&self) -> bool {
        self.button_pressed
    }

    /// Event 4: the button was held.
    #[must_use]
    pub const fn button_held(&self) -> bool {
        self.button_held
    }

    /// Event 5: the lamp went off.
    #[must_use]
    pub const fn lamp_off(&self) -> bool {
        self.lamp_off
    }

    /// A reply or stream frame had status 0x14 ("aborted by user").
    #[must_use]
    pub const fn user_abort_status(&self) -> bool {
        self.user_abort_status
    }

    /// Whether a button hold or a status 0x14 has been seen and not yet waited out: the
    /// instrument may answer every command with 0x14 for a few seconds.
    #[must_use]
    pub const fn release_wait_pending(&self) -> bool {
        self.button_held || self.user_abort_status
    }

    /// Records an event.
    pub(crate) const fn record(&mut self, event: Event) {
        match event {
            Event::ButtonPressed => self.button_pressed = true,
            Event::ButtonHeld => self.button_held = true,
            Event::LampOff => self.lamp_off = true,
        }
    }

    /// Records a status 0x14.
    pub(crate) const fn note_user_abort_status(&mut self) {
        self.user_abort_status = true;
    }

    /// Clears the button press, once acted on.
    pub(crate) const fn clear_button_press(&mut self) {
        self.button_pressed = false;
    }

    /// Clears the button hold, once waited out.
    pub(crate) const fn clear_button_hold(&mut self) {
        self.button_held = false;
    }

    /// Clears the status 0x14, once waited out.
    pub(crate) const fn clear_user_abort_status(&mut self) {
        self.user_abort_status = false;
    }

    /// Clears everything: a session start.
    pub(crate) const fn clear(&mut self) {
        *self = Self {
            button_pressed: false,
            button_held: false,
            lamp_off: false,
            user_abort_status: false,
        };
    }
}

/// A complete frame found in the receive buffer before a command was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Drained {
    /// An event the driver acts on.
    Event(Event),
    /// A reply no command was waiting for: the last exchange may have taken the wrong
    /// reply. It was dropped.
    StaleReply {
        /// Its status byte.
        status: u8,
        /// Its payload length, bytes.
        length: usize,
    },
}

/// A reply, with the events that came before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reply {
    /// Events that arrived while the reply was awaited, in order.
    pub(crate) events: Vec<Event>,
    /// The status byte.
    pub(crate) status: u8,
    /// The payload.
    pub(crate) payload: Vec<u8>,
}

/// What a read for a reply that may not come found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MaybeReply {
    /// A reply came.
    Reply(Reply),
    /// The read timed out with nothing received and nothing buffered; the session is
    /// alive.
    Nothing {
        /// Events that arrived before the timeout, in order.
        events: Vec<Event>,
    },
}

/// How a stream ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StreamEnd {
    /// The end token came: the data frames' payloads, concatenated.
    Complete(Vec<u8>),
    /// The end token came, but the data passed [`MAX_STREAM_BYTES`]; the frames beyond it
    /// were dropped.
    TooLong,
    /// A data frame with a non-zero status ended the stream (0x14: aborted). The link is
    /// in step.
    Failed {
        /// The status byte.
        status: u8,
    },
}

/// A stream's outcome, with the events that came during it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StreamReply {
    /// Events that arrived during the stream, in order.
    pub(crate) events: Vec<Event>,
    /// How it ended.
    pub(crate) end: StreamEnd,
}

/// The result of one receive: a frame, or (only where allowed) a clean timeout.
enum Received {
    Frame(ReceivedFrame),
    CleanTimeout,
}

/// What a frame is, for a reader waiting for a reply.
enum Incoming {
    /// An event frame (any id); the event, if it is one the driver acts on.
    Event(Option<Event>),
    /// A reply on the command id.
    Reply,
    /// A frame for an id nobody waits for.
    Other,
}

/// Hex dump for the log: at most [`HEX_LOG_BYTES`] bytes, then " ...".
struct Hex<'a>(&'a [u8]);

impl fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, byte) in self.0.iter().take(HEX_LOG_BYTES).enumerate() {
            if index > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{byte:02x}")?;
        }
        if self.0.len() > HEX_LOG_BYTES {
            f.write_str(" ...")?;
        }
        Ok(())
    }
}

/// Exchanges with the instrument over a transport: one session.
///
/// A dead session stays dead: start a new session (after a power cycle) with a new link,
/// [`Link::into_parts`] gives the transport back.
pub(crate) struct Link<T, C> {
    transport: T,
    clock: C,
    reassembler: Reassembler,
    death: Option<FatalError>,
    events: EventLog,
    frames_sent: u64,
}

impl<T, C> fmt::Debug for Link<T, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Link")
            .field("buffered", &self.reassembler.buffered())
            .field("death", &self.death)
            .field("events", &self.events)
            .field("frames_sent", &self.frames_sent)
            .finish_non_exhaustive()
    }
}

impl<T: Transport, C: Clock> Link<T, C> {
    /// A new session over `transport`, timed by `clock`. Sends nothing.
    pub(crate) const fn new(transport: T, clock: C) -> Self {
        Self {
            transport,
            clock,
            reassembler: Reassembler::new(),
            death: None,
            events: EventLog {
                button_pressed: false,
                button_held: false,
                lamp_off: false,
                user_abort_status: false,
            },
            frames_sent: 0,
        }
    }

    /// Ends the session and gives back the transport and the clock.
    pub(crate) fn into_parts(self) -> (T, C) {
        (self.transport, self.clock)
    }

    /// The failure that killed the session, if one did.
    #[must_use]
    pub(crate) const fn death(&self) -> Option<&FatalError> {
        self.death.as_ref()
    }

    /// Whether the session is dead.
    #[must_use]
    pub(crate) const fn is_dead(&self) -> bool {
        self.death.is_some()
    }

    /// The events recorded.
    #[must_use]
    pub(crate) const fn events(&self) -> &EventLog {
        &self.events
    }

    /// The events recorded, to clear the ones acted on.
    pub(crate) const fn events_mut(&mut self) -> &mut EventLog {
        &mut self.events
    }

    /// Frames sent in this session.
    #[must_use]
    pub(crate) const fn frames_sent(&self) -> u64 {
        self.frames_sent
    }

    /// The clock's time.
    #[must_use]
    pub(crate) fn now(&self) -> Duration {
        self.clock.now()
    }

    /// Waits on the clock.
    pub(crate) fn sleep(&mut self, duration: Duration) {
        self.clock.sleep(duration);
    }

    /// Kills the session because the replies were found out of step (the session start's
    /// check of `VI 01`). Returns the error to report.
    pub(crate) fn declare_out_of_step(&mut self) -> Error {
        self.kill(FatalError::OutOfStep)
    }

    /// Starts an exchange: refuses on a dead session, then drains complete frames left in
    /// the receive buffer (nothing is read from the device). The caller acts on what was
    /// drained, checks its guards, then sends through the returned [`Prepared`].
    ///
    /// # Errors
    ///
    /// [`Error::SessionDead`]; or lost framing in the buffer (the session is then dead).
    pub(crate) fn prepare(&mut self) -> Result<Prepared<'_, T, C>, Error> {
        self.check_alive()?;
        let drained = self.drain()?;
        Ok(Prepared { link: self, drained })
    }

    /// Reads the next reply without sending anything: a reply to a command already
    /// answered (the session start's check that the replies are in step). Every timeout
    /// is fatal.
    ///
    /// # Errors
    ///
    /// [`Error::SessionDead`]; or the receive failure that killed the session.
    pub(crate) fn read_reply(&mut self, timeout: Duration) -> Result<Reply, Error> {
        self.check_alive()?;
        let start = self.clock.now();
        let mut events = Vec::new();
        loop {
            let frame = self.receive_fatal(start, timeout)?;
            if let Some(reply) = self.take_if_reply(frame, &mut events) {
                return Ok(reply);
            }
        }
    }

    /// Reads a reply that may not come, sending nothing: the session start's read for a
    /// stale reply. A timeout with nothing received and nothing buffered leaves the
    /// session alive.
    ///
    /// # Errors
    ///
    /// [`Error::SessionDead`]; or the receive failure that killed the session (a timeout
    /// after part of a frame included).
    pub(crate) fn read_reply_if_any(&mut self, timeout: Duration) -> Result<MaybeReply, Error> {
        self.check_alive()?;
        let start = self.clock.now();
        let mut events = Vec::new();
        loop {
            match self.receive(start, timeout, true)? {
                Received::CleanTimeout => {
                    debug!("dtp70: no reply behind the last one (clean timeout, session alive)");
                    return Ok(MaybeReply::Nothing { events });
                }
                Received::Frame(frame) => {
                    if let Some(reply) = self.take_if_reply(frame, &mut events) {
                        return Ok(MaybeReply::Reply(reply));
                    }
                }
            }
        }
    }

    fn check_alive(&self) -> Result<(), Error> {
        match &self.death {
            Some(cause) => {
                debug!("dtp70: refused, the session is dead ({cause}): power-cycle the DTP70");
                Err(Error::SessionDead(cause.clone()))
            }
            None => Ok(()),
        }
    }

    /// Marks the session dead (keeping the first cause) and returns the error to report.
    fn kill(&mut self, cause: FatalError) -> Error {
        if self.death.is_none() {
            warn!(
                "dtp70: fatal communications error ({cause}): the session is dead, power-cycle the DTP70"
            );
            self.death = Some(cause.clone());
        }
        Error::from(cause)
    }

    /// Classifies a frame and records its event.
    fn classify(&mut self, frame: &ReceivedFrame) -> Incoming {
        if frame.status == STATUS_EVENT {
            let token = Token::from_payload(&frame.payload);
            let event = Event::from_frame(frame.reply_id, token);
            if let Some(event) = event {
                self.events.record(event);
                debug!("dtp70: event {event:?} (id {:#04x})", frame.reply_id);
            } else {
                trace!("dtp70: event id {:#04x} token {token:?}", frame.reply_id);
            }
            return Incoming::Event(event);
        }
        if frame.reply_id != COMMAND_ID {
            debug!(
                "dtp70: ignoring a frame for id {:#04x}, status {:#04x}, {} payload bytes",
                frame.reply_id,
                frame.status,
                frame.payload.len()
            );
            return Incoming::Other;
        }
        Incoming::Reply
    }

    /// Takes a frame read while a reply is awaited: an event is recorded and collected,
    /// a frame for another id ignored, a reply returned.
    fn take_if_reply(&mut self, frame: ReceivedFrame, events: &mut Vec<Event>) -> Option<Reply> {
        match self.classify(&frame) {
            Incoming::Event(Some(event)) => {
                events.push(event);
                None
            }
            Incoming::Event(None) | Incoming::Other => None,
            Incoming::Reply => {
                if frame.status == InstrumentStatus::UserAbort.code() {
                    self.events.note_user_abort_status();
                }
                debug!(
                    "dtp70: reply status {:#04x}, {} bytes [{}]",
                    frame.status,
                    frame.payload.len(),
                    Hex(&frame.payload)
                );
                Some(Reply {
                    events: std::mem::take(events),
                    status: frame.status,
                    payload: frame.payload,
                })
            }
        }
    }

    /// Takes the complete frames in the receive buffer, reading nothing: events are
    /// recorded, a reply is stale and dropped, other frames are ignored.
    fn drain(&mut self) -> Result<Vec<Drained>, Error> {
        let mut drained = Vec::new();
        loop {
            let frame = match self.reassembler.next_frame() {
                Ok(Some(frame)) => frame,
                Ok(None) => return Ok(drained),
                Err(lost) => return Err(self.kill(FatalError::FramingLost(lost))),
            };
            match self.classify(&frame) {
                Incoming::Event(Some(event)) => drained.push(Drained::Event(event)),
                Incoming::Event(None) | Incoming::Other => {}
                Incoming::Reply => {
                    warn!(
                        "dtp70: dropping a stale reply (status {:#04x}, [{}]); head position now unknown",
                        frame.status,
                        Hex(&frame.payload)
                    );
                    drained.push(Drained::StaleReply {
                        status: frame.status,
                        length: frame.payload.len(),
                    });
                }
            }
        }
    }

    /// Sends a request's frame in one write. A failed or short write kills the session.
    fn send(&mut self, request: &Request) -> Result<(), Error> {
        let frame = frame::encode(request);
        debug!("dtp70: sending {request} [{}]", Hex(&frame));
        self.frames_sent = self.frames_sent.saturating_add(1);
        match self.transport.write(&frame, WRITE_TIMEOUT) {
            Ok(()) => {
                trace!("dtp70: wrote {} bytes to ep 0x01", frame.len());
                Ok(())
            }
            Err(error) => Err(self.kill(FatalError::Transport(error))),
        }
    }

    /// Gets the next complete frame, reading packets until one is complete or `timeout`
    /// from `start` has passed. Every failure kills the session, except a clean timeout
    /// (nothing received and nothing buffered) when `clean_timeout_allowed`.
    fn receive(
        &mut self,
        start: Duration,
        timeout: Duration,
        clean_timeout_allowed: bool,
    ) -> Result<Received, Error> {
        loop {
            match self.reassembler.next_frame() {
                Ok(Some(frame)) => return Ok(Received::Frame(frame)),
                Ok(None) => {}
                Err(lost) => return Err(self.kill(FatalError::FramingLost(lost))),
            }
            let clean = clean_timeout_allowed && self.reassembler.buffered() == 0;
            let elapsed = self.clock.now().saturating_sub(start);
            let Some(remaining) =
                timeout.checked_sub(elapsed).filter(|remaining| !remaining.is_zero())
            else {
                debug!("dtp70: timed out with {} bytes buffered", self.reassembler.buffered());
                if clean {
                    return Ok(Received::CleanTimeout);
                }
                return Err(self.kill(FatalError::Transport(TransportError::Timeout)));
            };
            let mut packet = [0_u8; PACKET_SIZE];
            match self.transport.read_packet(&mut packet, remaining.max(MIN_READ_TIMEOUT)) {
                Ok(length) => {
                    let bytes = packet.get(..length.min(PACKET_SIZE)).unwrap_or_default();
                    trace!("dtp70: read {} bytes [{}] from ep 0x81", bytes.len(), Hex(bytes));
                    self.reassembler.push(bytes);
                }
                Err(TransportError::Timeout) if clean => return Ok(Received::CleanTimeout),
                Err(error) => return Err(self.kill(FatalError::Transport(error))),
            }
        }
    }

    /// [`Self::receive`] with every timeout fatal.
    fn receive_fatal(
        &mut self,
        start: Duration,
        timeout: Duration,
    ) -> Result<ReceivedFrame, Error> {
        match self.receive(start, timeout, false)? {
            Received::Frame(frame) => Ok(frame),
            Received::CleanTimeout => {
                Err(self.kill(FatalError::Transport(TransportError::Timeout)))
            }
        }
    }
}

/// An exchange whose receive buffer has been drained: what was drained, and the right to
/// send one request.
pub(crate) struct Prepared<'a, T, C> {
    link: &'a mut Link<T, C>,
    drained: Vec<Drained>,
}

impl<T, C> fmt::Debug for Prepared<'_, T, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Prepared").field("drained", &self.drained).finish_non_exhaustive()
    }
}

impl<T: Transport, C: Clock> Prepared<'_, T, C> {
    /// What the drain found, in arrival order.
    #[must_use]
    pub(crate) fn drained(&self) -> &[Drained] {
        &self.drained
    }

    /// Sends `command` and reads frames until its reply comes, within the command's
    /// timeout. Events are recorded and returned; frames for other ids are ignored.
    ///
    /// # Errors
    ///
    /// The write or receive failure that killed the session.
    pub(crate) fn exchange(self, command: &Command) -> Result<Reply, Error> {
        let request = Request::Command(*command);
        self.link.send(&request)?;
        let start = self.link.clock.now();
        let timeout = command.reply_timeout();
        let mut events = Vec::new();
        loop {
            let frame = self.link.receive_fatal(start, timeout)?;
            if let Some(reply) = self.link.take_if_reply(frame, &mut events) {
                return Ok(reply);
            }
        }
    }

    /// Sends `stream` and collects its data until the end token, within the stream's
    /// timeout.
    ///
    /// Data frames and an end token before the start token are left over from an earlier
    /// stream and are dropped. A data frame with a non-zero status ends the stream with
    /// that status (before or after the start token). Events on the event id are recorded
    /// and returned; replies on the command id are dropped. Once the data would pass
    /// [`MAX_STREAM_BYTES`], that frame and every later one are dropped, so the data kept
    /// has no gap.
    ///
    /// # Errors
    ///
    /// The write or receive failure that killed the session.
    pub(crate) fn stream(self, stream: &StreamCommand) -> Result<StreamReply, Error> {
        let request = Request::Stream(*stream);
        let mnemonic = stream.mnemonic();
        self.link.send(&request)?;
        let start = self.link.clock.now();
        let timeout = stream.timeout();
        let mut events = Vec::new();
        let mut data = Vec::new();
        let mut started = false;
        let mut too_long = false;
        let mut data_frames: usize = 0;
        loop {
            let frame = self.link.receive_fatal(start, timeout)?;
            if frame.reply_id != STREAM_ID {
                match self.link.classify(&frame) {
                    Incoming::Event(Some(event)) => events.push(event),
                    Incoming::Reply => debug!(
                        "dtp70: {mnemonic} stream: dropping an unexpected reply (status {:#04x})",
                        frame.status
                    ),
                    Incoming::Event(None) | Incoming::Other => {}
                }
                continue;
            }
            if frame.status == STATUS_EVENT {
                match Token::from_payload(&frame.payload) {
                    Some(Token::StreamStart) => started = true,
                    Some(Token::StreamEnd) if started => break,
                    Some(Token::StreamEnd) => debug!(
                        "dtp70: {mnemonic} stream: end token before the start token (left from an \
                         earlier stream), dropped"
                    ),
                    other => debug!("dtp70: {mnemonic} stream: unexpected stream token {other:?}"),
                }
                continue;
            }
            if frame.status != STATUS_OK {
                debug!(
                    "dtp70: {mnemonic} stream ended with status {:#04x} after {data_frames} data frames",
                    frame.status
                );
                if frame.status == InstrumentStatus::UserAbort.code() {
                    self.link.events.note_user_abort_status();
                }
                return Ok(StreamReply { events, end: StreamEnd::Failed { status: frame.status } });
            }
            if !started {
                debug!(
                    "dtp70: {mnemonic} stream: {} data bytes before the start token (left from an \
                     earlier stream), dropped",
                    frame.payload.len()
                );
                continue;
            }
            data_frames = data_frames.saturating_add(1);
            if too_long || data.len().saturating_add(frame.payload.len()) > MAX_STREAM_BYTES {
                too_long = true;
            } else {
                data.extend_from_slice(&frame.payload);
            }
        }
        debug!("dtp70: {mnemonic} stream done, {data_frames} data frames, {} bytes", data.len());
        let end = if too_long {
            warn!("dtp70: {mnemonic} stream passed {MAX_STREAM_BYTES} bytes; the rest was dropped");
            StreamEnd::TooLong
        } else {
            StreamEnd::Complete(data)
        };
        Ok(StreamReply { events, end })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic, reason = "tests")]
mod tests {
    use super::*;
    use crate::error::ProtocolError;
    use crate::protocol::command::{GripSheet, ReadHeadPosition, ReadModelName, ReadingCount};
    use crate::test_support::{Script, ScriptedClock, ScriptedTransport, event, frame, reply};
    use crate::transport::IoError;

    type TestLink = Link<ScriptedTransport, ScriptedClock>;

    fn xy() -> Command {
        ReadHeadPosition.into()
    }

    fn cs(count: u16) -> StreamCommand {
        StreamCommand::Stationary(ReadingCount::new(count).unwrap())
    }

    fn exchange(link: &mut TestLink, command: Command) -> Result<Reply, Error> {
        link.prepare()?.exchange(&command)
    }

    fn stream(link: &mut TestLink, stream: StreamCommand) -> Result<StreamReply, Error> {
        link.prepare()?.stream(&stream)
    }

    /// The link is dead: the next command is refused with nothing written or read.
    fn assert_dead(script: &Script, link: &mut TestLink) {
        assert!(link.is_dead());
        let writes = script.writes().len();
        let unread = script.unread();
        assert!(matches!(exchange(link, xy()), Err(Error::SessionDead(_))));
        assert!(matches!(link.read_reply(QUERY), Err(Error::SessionDead(_))));
        assert!(matches!(link.read_reply_if_any(QUERY), Err(Error::SessionDead(_))));
        assert_eq!((script.writes().len(), script.unread()), (writes, unread));
    }

    const QUERY: Duration = Duration::from_secs(12);

    #[test]
    fn a_query_and_its_reply() {
        // As the unit sends them: event 6 left from the previous reply, then the reply.
        let script = Script::new();
        let mut link = script.link();
        let mut bytes = event(0xFF, 6);
        bytes.extend(reply(0, &[0, 0, 0x01, 0x12]));
        script.packet(&bytes);
        let answer = exchange(&mut link, xy()).unwrap();
        assert_eq!(answer, Reply { events: vec![], status: 0, payload: vec![0, 0, 1, 0x12] });
        assert_eq!(script.writes(), [vec![0x02, 0, 0, 0, 0, b'X', b'Y', 0x0D]]);
        assert_eq!(link.frames_sent(), 1);
        assert_eq!(script.read_timeouts(), 0);
    }

    #[test]
    fn events_and_foreign_frames_while_a_reply_is_awaited() {
        let script = Script::new();
        let mut link = script.link();
        // A press, an error reply addressed to 0x0D (as for a lone CR), a hold, the reply.
        script.bytes(&event(0xFF, 3));
        script.bytes(&frame(0x0D, 0x01, &[]));
        script.bytes(&event(0x06, 3));
        let mut bytes = event(0xFF, 4);
        bytes.extend(reply(0x14, &[]));
        script.bytes(&bytes);
        let answer = exchange(&mut link, GripSheet.into()).unwrap();
        assert_eq!(answer.events, [Event::ButtonPressed, Event::ButtonHeld]);
        assert_eq!(answer.status, 0x14);
        let events = *link.events();
        assert!(events.button_pressed() && events.button_held() && events.user_abort_status());
        assert!(!events.lamp_off());
        assert!(events.release_wait_pending());
        // An instrument error status leaves the session alive.
        assert!(!link.is_dead());
        link.events_mut().clear_button_hold();
        link.events_mut().clear_user_abort_status();
        assert!(!link.events().release_wait_pending());
    }

    #[test]
    fn a_reply_split_across_packets_after_a_partial_header() {
        let script = Script::new();
        let mut link = script.link();
        let bytes = reply(0, b"DTP70\0");
        script.packet(&bytes[..3]);
        script.packet(&bytes[3..8]);
        script.packet(&bytes[8..]);
        let answer = exchange(&mut link, ReadModelName.into()).unwrap();
        assert_eq!(answer.payload, b"DTP70\0");
    }

    #[test]
    fn stale_frames_are_drained_before_the_next_command() {
        let script = Script::new();
        let mut link = script.link();
        // The reply, then in the same packet a stale reply, a hold and a lamp-off event.
        let mut bytes = reply(0, &[0, 0, 0x01, 0x12]);
        bytes.extend(reply(0, &[0, 5, 0, 7]));
        bytes.extend(event(0xFF, 4));
        bytes.extend(event(0xFF, 6));
        bytes.extend(event(0xFF, 5));
        script.packet(&bytes);
        exchange(&mut link, xy()).unwrap();
        assert!(!link.events().button_held());
        let unread = script.unread();
        let prepared = link.prepare().unwrap();
        assert_eq!(
            prepared.drained(),
            [
                Drained::StaleReply { status: 0, length: 4 },
                Drained::Event(Event::ButtonHeld),
                Drained::Event(Event::LampOff)
            ]
        );
        drop(prepared);
        // The drain reads nothing from the device, and the session goes on.
        assert_eq!(script.unread(), unread);
        assert!(link.events().button_held() && link.events().lamp_off());
        assert!(!link.is_dead());
        script.ok(&[0, 0, 0, 0]);
        assert_eq!(exchange(&mut link, xy()).unwrap().payload, [0, 0, 0, 0]);
    }

    #[test]
    fn a_failed_write_kills_the_session() {
        let script = Script::new();
        let mut link = script.link();
        let pipe = || TransportError::Io(IoError::described("pipe error"));
        script.next_write(Err(pipe()));
        let error = exchange(&mut link, xy()).unwrap_err();
        assert_eq!(error, Error::Transport(pipe()));
        assert!(error.is_session_dead());
        assert_dead(&script, &mut link);
        assert_eq!(link.death(), Some(&FatalError::Transport(pipe())));
    }

    #[test]
    fn a_short_write_kills_the_session() {
        // A short write kills the session; then nothing is sent.
        let script = Script::new();
        let mut link = script.link();
        script.next_write(Err(TransportError::ShortWrite { written: 3, length: 8 }));
        let error = exchange(&mut link, xy()).unwrap_err();
        assert_eq!(error, Error::Transport(TransportError::ShortWrite { written: 3, length: 8 }));
        assert_dead(&script, &mut link);
        // The write was made once, never retried.
        assert_eq!(script.writes().len(), 1);
    }

    #[test]
    fn a_read_failure_kills_the_session() {
        let script = Script::new();
        let mut link = script.link();
        script.fail_read(TransportError::Disconnected);
        assert_eq!(
            exchange(&mut link, xy()).unwrap_err(),
            Error::Transport(TransportError::Disconnected)
        );
        assert_dead(&script, &mut link);
    }

    #[test]
    fn a_reply_timeout_kills_the_session() {
        let script = Script::new();
        let mut link = script.link();
        let error = exchange(&mut link, xy()).unwrap_err();
        assert_eq!(error, Error::Transport(TransportError::Timeout));
        assert_eq!(script.now(), Duration::from_secs(12));
        assert_dead(&script, &mut link);
        // A late reply in a later read is never taken: nothing more is read.
        script.ok(&[0, 0, 0, 0]);
        assert_dead(&script, &mut link);
    }

    #[test]
    fn short_read_timeouts_are_raised_to_a_second() {
        let script = Script::new();
        let mut link = script.link();
        // Half a header 11.5 s into the 12 s timeout, then nothing: the last read waits
        // 1 s, not 0.5 s.
        script.delayed_packet(Duration::from_millis(11_500), &[0x02, 0, 0]);
        assert!(exchange(&mut link, xy()).is_err());
        assert_eq!(script.now(), Duration::from_millis(12_500));
        assert_eq!(script.read_timeouts(), 1);
    }

    #[test]
    fn an_oversized_declared_length_kills_the_session() {
        let script = Script::new();
        let mut link = script.link();
        script.packet(&[0x02, 0x00, 0x01, 0x00, 0x11, 0x00]);
        let error = exchange(&mut link, xy()).unwrap_err();
        assert!(matches!(error, Error::Protocol(ProtocolError::FramingLost(_))));
        assert_dead(&script, &mut link);
        // In the drain too: an oversized header left behind a reply.
        let script = Script::new();
        let mut link = script.link();
        let mut bytes = reply(0, &[0, 0, 0, 0]);
        bytes.extend([0xFF, 0x7F, 0x7F, 0x7F, 0x7F, 0x7F]);
        script.packet(&bytes);
        exchange(&mut link, xy()).unwrap();
        assert!(matches!(link.prepare(), Err(Error::Protocol(ProtocolError::FramingLost(_)))));
        assert_dead(&script, &mut link);
    }

    #[test]
    fn the_session_start_read_for_a_stale_reply() {
        // Nothing behind: a clean timeout, the session alive (one read timeout).
        let script = Script::new();
        let mut link = script.link();
        script.bytes(&event(0xFF, 6));
        assert_eq!(link.read_reply_if_any(QUERY).unwrap(), MaybeReply::Nothing { events: vec![] });
        assert!(!link.is_dead());
        assert_eq!(script.read_timeouts(), 1);
        // An event before the timeout is returned.
        script.bytes(&event(0xFF, 4));
        assert_eq!(
            link.read_reply_if_any(QUERY).unwrap(),
            MaybeReply::Nothing { events: vec![Event::ButtonHeld] }
        );
        // A reply behind: it is read.
        script.ok(b"DTP70\0");
        let MaybeReply::Reply(answer) = link.read_reply_if_any(QUERY).unwrap() else {
            panic!("no reply")
        };
        assert_eq!(answer.payload, b"DTP70\0");
        // A partial frame behind: the timeout kills.
        script.packet(&[0x02, 0, 0, 0, 6, 0, b'D']);
        assert_eq!(
            link.read_reply_if_any(QUERY).unwrap_err(),
            Error::Transport(TransportError::Timeout)
        );
        assert_dead(&script, &mut link);
        // Any other failure of that read kills too.
        let script = Script::new();
        let mut link = script.link();
        script.fail_read(TransportError::Cancelled);
        assert!(link.read_reply_if_any(QUERY).is_err());
        assert!(link.is_dead());
    }

    #[test]
    fn reading_a_further_reply_without_sending() {
        let script = Script::new();
        let mut link = script.link();
        script.ok(b"X-Rite DTP70 Firmware Version: G718");
        assert_eq!(link.read_reply(QUERY).unwrap().payload, b"X-Rite DTP70 Firmware Version: G718");
        assert_eq!(script.writes().len(), 0);
        // Its timeout is fatal.
        assert!(link.read_reply(QUERY).is_err());
        assert!(link.is_dead());
        let script = Script::new();
        let mut link = script.link();
        assert_eq!(link.declare_out_of_step(), Error::Protocol(ProtocolError::OutOfStep));
        assert_dead(&script, &mut link);
    }

    fn stream_bytes(frames: &[Vec<u8>]) -> Vec<u8> {
        frames.concat()
    }

    fn record(byte: u8) -> Vec<u8> {
        frame(0x06, 0, &[byte; 40])
    }

    #[test]
    fn a_stream() {
        let script = Script::new();
        let mut link = script.link();
        script.bytes(&stream_bytes(&[
            event(0x06, 1),
            record(1),
            event(0xFF, 3),
            reply(0, &[9, 9]),
            event(0x06, 3),
            record(2),
            record(3),
            event(0x06, 2),
            event(0xFF, 6),
        ]));
        let answer = stream(&mut link, cs(2)).unwrap();
        assert_eq!(answer.events, [Event::ButtonPressed]);
        let StreamEnd::Complete(data) = answer.end else { panic!("{:?}", answer.end) };
        assert_eq!(data.len(), 120);
        assert_eq!((data[0], data[40], data[80]), (1, 2, 3));
        assert_eq!(script.writes(), [vec![0x06, 0, 0, 0, 2, b'C', b'S', 0, 2, 0x0D]]);
    }

    #[test]
    fn stale_stream_frames_before_the_start_token_are_dropped() {
        // A stale data frame and end token ahead of a CS 2.
        let script = Script::new();
        let mut link = script.link();
        script.bytes(&stream_bytes(&[
            record(9),
            event(0x06, 2),
            event(0x06, 1),
            record(1),
            record(2),
            record(3),
            event(0x06, 2),
            event(0xFF, 6),
        ]));
        let answer = stream(&mut link, cs(2)).unwrap();
        assert_eq!(answer.end, StreamEnd::Complete([[1_u8; 40], [2; 40], [3; 40]].concat()));
        // The next command is in step.
        script.ok(&[0, 0, 0, 0]);
        assert_eq!(exchange(&mut link, xy()).unwrap().payload.len(), 4);
    }

    #[test]
    fn a_data_frame_with_a_status_ends_the_stream() {
        let script = Script::new();
        let mut link = script.link();
        script.bytes(&stream_bytes(&[event(0x06, 1), record(1), frame(0x06, 0x14, &[])]));
        assert_eq!(stream(&mut link, cs(2)).unwrap().end, StreamEnd::Failed { status: 0x14 });
        assert!(link.events().user_abort_status());
        assert!(!link.is_dead());
        // Before the start token too.
        script.bytes(&frame(0x06, 0x04, &[]));
        assert_eq!(stream(&mut link, cs(2)).unwrap().end, StreamEnd::Failed { status: 0x04 });
        assert!(!link.is_dead());
    }

    #[test]
    fn a_stream_over_the_cap_is_read_to_its_end() {
        // 40 + 12 x 65536 bytes fit; the next frame passes the cap, and it and every later
        // frame are dropped.
        let script = Script::new();
        let mut link = script.link();
        let mut frames = vec![event(0x06, 1), record(0)];
        frames.extend((0..13).map(|_| frame(0x06, 0, &vec![5; 65_536])));
        frames.extend([record(7), event(0x06, 2), event(0xFF, 6)]);
        script.bytes(&stream_bytes(&frames));
        assert_eq!(stream(&mut link, cs(2)).unwrap().end, StreamEnd::TooLong);
        assert!(!link.is_dead());
        assert_eq!(script.unread(), 0);
        script.ok(&[0, 0, 0, 0]);
        assert!(exchange(&mut link, xy()).is_ok());
    }

    #[test]
    fn a_stream_timeout_kills_the_session() {
        let script = Script::new();
        let mut link = script.link();
        script.bytes(&stream_bytes(&[event(0x06, 1), record(1)]));
        assert_eq!(
            stream(&mut link, cs(2)).unwrap_err(),
            Error::Transport(TransportError::Timeout)
        );
        // 12 s + 0.05 s x 2
        assert_eq!(script.now(), Duration::from_millis(12_100));
        assert_dead(&script, &mut link);
    }
}

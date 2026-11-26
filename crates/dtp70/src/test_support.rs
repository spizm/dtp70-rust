//! A scripted transport and clock for the unit tests: packets to deliver in order,
//! writes recorded, virtual time. Not the simulated instrument: it answers nothing by
//! itself.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use crate::instrument::Instrument;
use crate::link::Link;
use crate::mechanism::SheetAtStart;
use crate::transport::{Clock, PACKET_SIZE, Transport, TransportError};

pub(crate) mod golden;

#[derive(Debug, Default)]
struct State {
    now: Duration,
    reads: VecDeque<(Duration, Result<Vec<u8>, TransportError>)>,
    write_results: VecDeque<Result<(), TransportError>>,
    writes: Vec<Vec<u8>>,
    read_timeouts: usize,
}

/// The script, shared by the transport, the clock and the test.
#[derive(Debug, Clone, Default)]
pub(crate) struct Script(Rc<RefCell<State>>);

/// The scripted transport.
#[derive(Debug)]
pub(crate) struct ScriptedTransport(Script);

/// The scripted clock: virtual time, advanced by sleeps and by reads that time out.
#[derive(Debug)]
pub(crate) struct ScriptedClock(Script);

/// A received frame's bytes: id, size, status, payload.
pub(crate) fn frame(reply_id: u8, status: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![reply_id];
    bytes.extend_from_slice(&u32::try_from(payload.len()).unwrap_or(u32::MAX).to_be_bytes());
    bytes.push(status);
    bytes.extend_from_slice(payload);
    bytes
}

/// A reply frame on the command id.
pub(crate) fn reply(status: u8, payload: &[u8]) -> Vec<u8> {
    frame(0x02, status, payload)
}

/// An event frame.
pub(crate) fn event(reply_id: u8, token: u8) -> Vec<u8> {
    frame(reply_id, 0x7F, &[token])
}

impl Script {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn link(&self) -> Link<ScriptedTransport, ScriptedClock> {
        Link::new(ScriptedTransport(self.clone()), ScriptedClock(self.clone()))
    }

    pub(crate) fn instrument(
        &self,
        sheet: SheetAtStart,
    ) -> Instrument<ScriptedTransport, ScriptedClock> {
        Instrument::new(ScriptedTransport(self.clone()), ScriptedClock(self.clone()), sheet)
    }

    /// Queues bytes to be read, cut into 64-byte packets.
    pub(crate) fn bytes(&self, bytes: &[u8]) {
        let mut state = self.0.borrow_mut();
        for packet in bytes.chunks(PACKET_SIZE) {
            state.reads.push_back((Duration::ZERO, Ok(packet.to_vec())));
        }
    }

    /// Queues one packet as given (at most 64 bytes in a real one).
    pub(crate) fn packet(&self, bytes: &[u8]) {
        self.0.borrow_mut().reads.push_back((Duration::ZERO, Ok(bytes.to_vec())));
    }

    /// Queues one packet that arrives `delay` after the read for it starts.
    pub(crate) fn delayed_packet(&self, delay: Duration, bytes: &[u8]) {
        self.0.borrow_mut().reads.push_back((delay, Ok(bytes.to_vec())));
    }

    /// Queues a reply frame with status 00 and event 6 behind it, in one packet, as the
    /// unit sends them.
    pub(crate) fn ok(&self, payload: &[u8]) {
        let mut bytes = reply(0, payload);
        bytes.extend(event(0xFF, 6));
        self.bytes(&bytes);
    }

    /// Queues a reply frame with a status and no payload, and event 6.
    pub(crate) fn status(&self, status: u8) {
        let mut bytes = reply(status, &[]);
        bytes.extend(event(0xFF, 6));
        self.bytes(&bytes);
    }

    /// Queues a read failure.
    pub(crate) fn fail_read(&self, error: TransportError) {
        self.0.borrow_mut().reads.push_back((Duration::ZERO, Err(error)));
    }

    /// Makes the next write return this instead of writing everything.
    pub(crate) fn next_write(&self, result: Result<(), TransportError>) {
        self.0.borrow_mut().write_results.push_back(result);
    }

    /// The frames written.
    pub(crate) fn writes(&self) -> Vec<Vec<u8>> {
        self.0.borrow().writes.clone()
    }

    /// The mnemonics written, with the payload in hex: "XY", "MH 00 00 00 0a 00 00 00 00".
    pub(crate) fn sent(&self) -> Vec<String> {
        self.writes()
            .iter()
            .map(|frame| {
                let mnemonic: String =
                    frame.iter().skip(5).take(2).map(|&byte| char::from(byte)).collect();
                let payload_end = frame.len().saturating_sub(1);
                let payload: Vec<String> = frame
                    .iter()
                    .take(payload_end)
                    .skip(7)
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                if payload.is_empty() {
                    mnemonic
                } else {
                    format!("{mnemonic} {}", payload.join(" "))
                }
            })
            .collect()
    }

    /// Reads that timed out (each would be a clear-halt on macOS).
    pub(crate) fn read_timeouts(&self) -> usize {
        self.0.borrow().read_timeouts
    }

    /// Packets not yet read.
    pub(crate) fn unread(&self) -> usize {
        self.0.borrow().reads.len()
    }

    /// The virtual time.
    pub(crate) fn now(&self) -> Duration {
        self.0.borrow().now
    }
}

impl Transport for ScriptedTransport {
    fn write(&mut self, frame: &[u8], _timeout: Duration) -> Result<(), TransportError> {
        let mut state = self.0.0.borrow_mut();
        let result = state.write_results.pop_front().unwrap_or(Ok(()));
        let written = match &result {
            Ok(()) => frame.len(),
            Err(TransportError::ShortWrite { written, .. }) => *written,
            Err(_) => return result,
        };
        state.writes.push(frame.iter().take(written).copied().collect());
        result
    }

    fn read_packet(
        &mut self,
        packet: &mut [u8; PACKET_SIZE],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        let mut state = self.0.0.borrow_mut();
        match state.reads.pop_front() {
            Some((delay, Ok(bytes))) => {
                state.now += delay;
                let length = bytes.len().min(PACKET_SIZE);
                for (slot, byte) in packet.iter_mut().zip(bytes) {
                    *slot = byte;
                }
                Ok(length)
            }
            Some((_, Err(error))) => {
                if error == TransportError::Timeout {
                    state.now += timeout;
                    state.read_timeouts += 1;
                }
                Err(error)
            }
            None => {
                state.now += timeout;
                state.read_timeouts += 1;
                Err(TransportError::Timeout)
            }
        }
    }
}

impl Clock for ScriptedClock {
    fn now(&self) -> Duration {
        self.0.0.borrow().now
    }

    fn sleep(&mut self, duration: Duration) {
        self.0.0.borrow_mut().now += duration;
    }
}

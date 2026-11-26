//! What the unit tests share: a scripted transport and clock (packets to deliver in
//! order, writes recorded, virtual time; not the simulated instrument, it answers nothing
//! by itself), the replies the unit sends around a button hold, a scripted operator, and
//! the unit's scale, the Letter calibration sheet's grid and hand-made spectral constants.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

pub(crate) use crate::sim::{event, frame};

use crate::chart::{ChartGrid, ChartOffset, ChartPoint};
use crate::instrument::Instrument;
use crate::link::Link;
use crate::mechanism::SheetAtStart;
use crate::operator::{Armed, Measuring, Operator};
use crate::protocol::command::ReadingCount;
use crate::spectral::{
    ChannelWavelengths, CrossTalk, PerBand, PlaqueReflectance, SpectralConstants,
};
use crate::transport::{Clock, PACKET_SIZE, Transport, TransportError};
use crate::units::{Band, ScaleFactors};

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

/// The instrument over the scripted transport and clock.
pub(crate) type TestInstrument = Instrument<ScriptedTransport, ScriptedClock>;

/// A reply frame on the command id.
pub(crate) fn reply(status: u8, payload: &[u8]) -> Vec<u8> {
    frame(0x02, status, payload)
}

/// A new script and an instrument on it.
pub(crate) fn start(sheet: SheetAtStart) -> (Script, TestInstrument) {
    let script = Script::new();
    let instrument = script.instrument(sheet);
    (script, instrument)
}

/// An `XY` reply payload.
pub(crate) fn position(x: i16, y: i16) -> Vec<u8> {
    [x.to_be_bytes(), y.to_be_bytes()].concat()
}

impl Script {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn link(&self) -> Link<ScriptedTransport, ScriptedClock> {
        Link::new(ScriptedTransport(self.clone()), ScriptedClock(self.clone()))
    }

    pub(crate) fn instrument(&self, sheet: SheetAtStart) -> TestInstrument {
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

/// A reply as the unit sends it to the command pending during a button hold: event 4,
/// the reply with status 0x14, event 6, then the lamp-off event 5.
pub(crate) fn hold_reply(script: &Script) {
    script.bytes(&[event(0xFF, 4), reply(0x14, &[]), event(0xFF, 6), event(0xFF, 5)].concat());
}

/// A reply with status 00 and `payload`, with an event in front of it (as an `XY` poll's
/// reply brings a press or a hold).
pub(crate) fn ok_after_event(script: &Script, token: u8, payload: &[u8]) {
    script.bytes(&[event(0xFF, token), reply(0, payload), event(0xFF, 6)].concat());
}

/// Queues `count` replies with status `status`.
pub(crate) fn statuses(script: &Script, status: u8, count: usize) {
    for _ in 0..count {
        script.status(status);
    }
}

/// Runs a one-reading `CS`, so that the lamp may be on (the lamp mode is not known).
pub(crate) fn light_lamp(script: &Script, instrument: &mut TestInstrument) {
    script.bytes(
        &[event(0x06, 1), frame(0x06, 0, &[0; 40]), event(0x06, 2), event(0xFF, 6)].concat(),
    );
    instrument.scan_stationary(ReadingCount::new(1).unwrap()).ok();
}

/// An operator whose answers are scripted; [`Armed::Wait`] and [`Measuring::Continue`] once
/// the script runs out. Counts the calls.
#[derive(Debug, Default)]
pub(crate) struct ScriptedOperator {
    pub(crate) armed_answers: VecDeque<Armed>,
    pub(crate) measuring_answers: VecDeque<Measuring>,
    pub(crate) armed_calls: usize,
    pub(crate) triggered_calls: usize,
    pub(crate) measuring_calls: usize,
}

impl ScriptedOperator {
    /// Answers [`Armed::Wait`] `waits` times, then `then`.
    pub(crate) fn armed_after(waits: usize, then: Armed) -> Self {
        let mut armed_answers: VecDeque<Armed> = std::iter::repeat_n(Armed::Wait, waits).collect();
        armed_answers.push_back(then);
        Self { armed_answers, ..Self::default() }
    }

    /// Answers `measuring` once.
    pub(crate) fn measuring(answer: Measuring) -> Self {
        Self { measuring_answers: VecDeque::from([answer]), ..Self::default() }
    }

    /// Answers [`Measuring::Abort`] at the `call`-th `measuring` call (1-based), and
    /// [`Measuring::Continue`] before it.
    pub(crate) fn aborting_at(call: usize) -> Self {
        let mut measuring_answers: VecDeque<Measuring> =
            std::iter::repeat_n(Measuring::Continue, call.saturating_sub(1)).collect();
        measuring_answers.push_back(Measuring::Abort);
        Self { measuring_answers, ..Self::default() }
    }
}

impl Operator for ScriptedOperator {
    fn armed(&mut self) -> Armed {
        self.armed_calls += 1;
        self.armed_answers.pop_front().unwrap_or(Armed::Wait)
    }

    fn triggered(&mut self) {
        self.triggered_calls += 1;
    }

    fn measuring(&mut self) -> Measuring {
        self.measuring_calls += 1;
        self.measuring_answers.pop_front().unwrap_or(Measuring::Continue)
    }
}

/// The scale of the unit: its `SF` reply in `frame-05.log`, 8198 and 3459 (0x2006 and
/// 0x0D83) over 32768 mm per tick. The simulated instrument answers the same.
pub(crate) fn unit_scale() -> ScaleFactors {
    ScaleFactors::from_raw(0x2006, 0x0D83).unwrap()
}

/// The Letter calibration sheet's grid: 14 x 6 patches of 10 mm, `XY_ORIGIN "-65 165"`,
/// as chartread passes it.
pub(crate) fn letter_grid() -> ChartGrid {
    ChartGrid {
        passes: 14,
        steps: 6,
        patch_count: 84,
        origin: ChartPoint::new(-65.0, 165.0),
        pass_increment: ChartOffset::new(10.0, 0.0),
        pass_offset: ChartOffset::new(0.0, 0.0),
        step_increment: ChartOffset::new(0.0, 10.0),
    }
}

/// Raw `FS` replies at the nominal wavelengths (400.00 to 700.00 nm).
pub(crate) fn nominal_wavelengths_raw() -> PerBand<u32> {
    PerBand::from_fn(|band| 100 * u32::from(band.wavelength_nm()))
}

/// Raw `FS` replies like the unit's in `frame-06.log`: 399.50 to 699.50 nm in 20 nm steps
/// (each channel 0.5 nm below nominal), except 657.30 nm in the 660 nm channel.
pub(crate) fn unit_like_wavelengths_raw() -> PerBand<u32> {
    let mut raw = PerBand::from_fn(|band| 39_950 + 2_000 * u32::try_from(band.index()).unwrap());
    raw[Band::ALL[13]] = 65_730; // the 660 nm channel (index 13) reads 657.30 nm
    raw
}

/// The identity matrix as raw cross-talk entries (1.0 is 10,000,000 raw), in the blob's
/// layout.
pub(crate) fn identity_cross_talk_raw() -> [[i32; Band::COUNT]; Band::COUNT] {
    std::array::from_fn(|i| std::array::from_fn(|j| if i == j { 10_000_000 } else { 0 }))
}

/// Hand-made spectral constants: FS at the nominal wavelengths, LW 0.9 in every channel
/// and the identity as cross-talk matrix, so that the plaque reference is 0.9 in every
/// channel.
pub(crate) fn flat_spectral_constants() -> SpectralConstants {
    SpectralConstants::new(
        ChannelWavelengths::from_raw(nominal_wavelengths_raw()).unwrap(),
        PlaqueReflectance::from_raw(PerBand::new([90_000_000; Band::COUNT])).unwrap(),
        CrossTalk::from_raw(identity_cross_talk_raw()).unwrap(),
    )
    .unwrap()
}

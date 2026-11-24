//! Helpers for the session tests: a scripted operator, and the replies the unit sends
//! around a button hold.

use std::collections::VecDeque;

use crate::instrument::Instrument;
use crate::mechanism::SheetAtStart;
use crate::operator::{Armed, Measuring, Operator};
use crate::protocol::command::ReadingCount;
use crate::test_support::{Script, ScriptedClock, ScriptedTransport, event, frame, reply};

pub(super) type TestInstrument = Instrument<ScriptedTransport, ScriptedClock>;

/// A new script and instrument.
pub(super) fn start(sheet: SheetAtStart) -> (Script, TestInstrument) {
    let script = Script::new();
    let instrument = script.instrument(sheet);
    (script, instrument)
}

/// An `XY` reply payload.
pub(super) fn position(x: i16, y: i16) -> Vec<u8> {
    [x.to_be_bytes(), y.to_be_bytes()].concat()
}

/// A reply as the unit sends it to the command pending during a button hold: event 4,
/// the reply with status 0x14, event 6, then the lamp-off event 5.
pub(super) fn hold_reply(script: &Script) {
    script.bytes(&[event(0xFF, 4), reply(0x14, &[]), event(0xFF, 6), event(0xFF, 5)].concat());
}

/// A reply with status 00 and `payload`, with an event in front of it (as an `XY` poll's
/// reply brings a press or a hold).
pub(super) fn ok_after_event(script: &Script, token: u8, payload: &[u8]) {
    script.bytes(&[event(0xFF, token), reply(0, payload), event(0xFF, 6)].concat());
}

/// Queues `count` replies with status `status`.
pub(super) fn statuses(script: &Script, status: u8, count: usize) {
    for _ in 0..count {
        script.status(status);
    }
}

/// Runs a one-reading `CS`, so that the lamp may be on (the lamp mode is not known).
pub(super) fn light_lamp(script: &Script, instrument: &mut TestInstrument) {
    script.bytes(
        &[event(0x06, 1), frame(0x06, 0, &[0; 40]), event(0x06, 2), event(0xFF, 6)].concat(),
    );
    instrument.scan_stationary(ReadingCount::new(1).unwrap()).ok();
}

/// An operator whose answers are scripted; the default once the script runs out. Counts
/// the calls.
#[derive(Debug, Default)]
pub(super) struct ScriptedOperator {
    pub(super) armed_answers: VecDeque<Armed>,
    pub(super) measuring_answers: VecDeque<Measuring>,
    pub(super) armed_calls: usize,
    pub(super) triggered_calls: usize,
    pub(super) measuring_calls: usize,
}

impl ScriptedOperator {
    /// Answers [`Armed::Wait`] `waits` times, then `then`.
    pub(super) fn armed_after(waits: usize, then: Armed) -> Self {
        let mut armed_answers: VecDeque<Armed> = std::iter::repeat_n(Armed::Wait, waits).collect();
        armed_answers.push_back(then);
        Self { armed_answers, ..Self::default() }
    }

    /// Answers `measuring` once.
    pub(super) fn measuring(answer: Measuring) -> Self {
        Self { measuring_answers: VecDeque::from([answer]), ..Self::default() }
    }
}

impl Operator for ScriptedOperator {
    fn armed(&mut self) -> Armed {
        self.armed_calls += 1;
        self.armed_answers.pop_front().unwrap_or_default()
    }

    fn triggered(&mut self) {
        self.triggered_calls += 1;
    }

    fn measuring(&mut self) -> Measuring {
        self.measuring_calls += 1;
        self.measuring_answers.pop_front().unwrap_or_default()
    }
}

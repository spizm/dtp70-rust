//! Firmware behaviours the driver's guards never let it provoke, fed to the simulated
//! instrument as raw frames through its `Transport`. The behaviours are those
//! `../dtp70/docs/protocol.md` and `instrument.md` mark Confirmed, unless a test says
//! otherwise.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic, reason = "tests")]

use std::time::Duration;

use dtp70::protocol::command::Mnemonic;
use dtp70::protocol::frame::Reassembler;
use dtp70::sim::{
    Injection, Rollers, SimulatedInstrument, Trigger, UserAbortPeriod, ViolationKind,
};
use dtp70::{Clock, Transport, TransportError};

/// A frame as the host sends it.
fn request(reply_id: u8, letters: [u8; 2], payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![reply_id];
    bytes.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(&letters);
    bytes.extend_from_slice(payload);
    bytes.push(0x0D);
    bytes
}

/// Writes `bytes`, then reads until a read times out: every frame that came, as
/// (reply id, status, payload).
fn exchange(sim: &mut SimulatedInstrument, bytes: &[u8]) -> Vec<(u8, u8, Vec<u8>)> {
    assert_eq!(sim.write(bytes, Duration::from_secs(2)).unwrap(), bytes.len());
    read_all(sim)
}

fn read_all(sim: &mut SimulatedInstrument) -> Vec<(u8, u8, Vec<u8>)> {
    read_within(sim, Duration::from_secs(1))
}

/// Reads with this timeout until a read times out.
fn read_within(sim: &mut SimulatedInstrument, timeout: Duration) -> Vec<(u8, u8, Vec<u8>)> {
    let mut reassembler = Reassembler::new();
    let mut frames = Vec::new();
    let mut packet = [0; 64];
    loop {
        match sim.read_packet(&mut packet, timeout) {
            Ok(length) => reassembler.push(&packet[..length]),
            Err(TransportError::Timeout) => break,
            Err(error) => panic!("{error}"),
        }
        while let Some(frame) = reassembler.next_frame().unwrap() {
            frames.push((frame.reply_id, frame.status, frame.payload));
        }
    }
    assert_eq!(reassembler.buffered(), 0);
    frames
}

const EVENT_6: (u8, u8, &[u8]) = (0xFF, 0x7F, &[6]);

fn with_event_6(reply: (u8, u8, Vec<u8>)) -> Vec<(u8, u8, Vec<u8>)> {
    vec![reply, (EVENT_6.0, EVENT_6.1, EVENT_6.2.to_vec())]
}

#[test]
fn event_6_follows_every_reply_and_every_stream() {
    let mut sim = SimulatedInstrument::new();
    assert_eq!(
        exchange(&mut sim, &request(2, *b"XY", &[])),
        with_event_6((2, 0, vec![0, 0, 0, 0]))
    );
    // An error reply too: a mnemonic the firmware does not know.
    assert_eq!(exchange(&mut sim, &request(2, *b"ZZ", &[])), with_event_6((2, 0x01, vec![])));
    // A stream: token 1, the header and the readings, token 2, then event 6.
    let frames = exchange(&mut sim, &request(6, *b"CS", &[0, 2]));
    let shape: Vec<(u8, u8, usize)> =
        frames.iter().map(|(id, status, payload)| (*id, *status, payload.len())).collect();
    assert_eq!(
        shape,
        [(6, 0x7F, 1), (6, 0, 40), (6, 0, 40), (6, 0, 40), (6, 0x7F, 1), (0xFF, 0x7F, 1)]
    );
    assert_eq!((frames[0].2[0], frames[4].2[0], frames[5].2[0]), (1, 2, 6));
    assert!(
        sim.violations().iter().any(|violation| violation.kind == ViolationKind::NotOnAllowList)
    );
}

#[test]
fn a_lone_carriage_return_is_answered_on_id_0x0d() {
    // protocol.md section 14.6.
    let mut sim = SimulatedInstrument::new();
    assert_eq!(exchange(&mut sim, &[0x0D]), with_event_6((0x0D, 0x01, vec![])));
    assert_eq!(sim.violations()[0].kind, ViolationKind::LoneCarriageReturn);
    // The firmware is still in step.
    assert_eq!(exchange(&mut sim, &request(2, *b"AF", &[])), with_event_6((2, 0, vec![8])));
}

#[test]
fn stray_ascii_wedges_the_firmware() {
    // instrument.md section 7, item 1: "GI\r" and "SV\r" taken for a header that declares
    // a payload of 1.2 GB; every later command is swallowed.
    let mut sim = SimulatedInstrument::new();
    assert_eq!(exchange(&mut sim, b"GI\r"), []);
    assert_eq!(exchange(&mut sim, b"SV\r"), []);
    assert!(!sim.state().wedged);
    assert_eq!(exchange(&mut sim, &request(2, *b"MN", &[])), []);
    assert!(sim.state().wedged);
    assert_eq!(exchange(&mut sim, &request(2, *b"MN", &[])), []);
    let kinds: Vec<ViolationKind> =
        sim.violations().iter().map(|violation| violation.kind).collect();
    assert_eq!(
        kinds,
        [
            ViolationKind::IncompleteFrame,
            ViolationKind::IncompleteFrame,
            ViolationKind::ImplausibleSize
        ]
    );
    assert_eq!(sim.state().frames_received, 0);
}

#[test]
fn a_frame_without_its_terminator_wedges_the_firmware() {
    let mut sim = SimulatedInstrument::new();
    let mut frame = request(2, *b"XY", &[]);
    *frame.last_mut().unwrap() = 0x00;
    assert_eq!(exchange(&mut sim, &frame), []);
    assert!(sim.state().wedged);
    assert_eq!(sim.violations()[0].kind, ViolationKind::MissingTerminator);
}

#[test]
fn write_forms_of_factory_data_are_refused_and_noted() {
    let mut sim = SimulatedInstrument::new();
    assert_eq!(
        exchange(&mut sim, &request(2, *b"SS", &[0x12, 0x34])),
        with_event_6((2, 0x01, vec![]))
    );
    assert_eq!(
        exchange(&mut sim, &request(2, *b"SS", &[])),
        with_event_6((2, 0, 15961_u16.to_be_bytes().to_vec()))
    );
    assert_eq!(
        exchange(&mut sim, &request(2, *b"SN", b"\x00999999")),
        with_event_6((2, 0x01, vec![]))
    );
    assert_eq!(sim.violations().len(), 2);
    assert!(
        sim.violations().iter().all(|violation| violation.kind == ViolationKind::NotOnAllowList)
    );
}

#[test]
fn forms_off_the_allow_list_are_answered_and_noted() {
    let mut sim = SimulatedInstrument::new();
    // The LED's read form, and MT with a byte (accepted by the unit).
    assert_eq!(exchange(&mut sim, &request(2, *b"IS", &[])), with_event_6((2, 0, vec![0])));
    assert_eq!(
        exchange(&mut sim, &request(2, *b"MT", &[1])),
        with_event_6((2, 0, vec![0x01, 0xD9]))
    );
    // ML 4 has never been sent: not modelled, refused.
    assert_eq!(exchange(&mut sim, &request(2, *b"ML", &[4])), with_event_6((2, 0x04, vec![])));
    assert_eq!(sim.violations().len(), 3);
}

#[test]
fn a_blob_read_past_its_end() {
    let mut sim = SimulatedInstrument::new();
    assert_eq!(
        exchange(&mut sim, &request(2, *b"GC", &[0x04, 0xFF, 0x00, 0x02])),
        with_event_6((2, 0x06, vec![]))
    );
    let frames = exchange(&mut sim, &request(2, *b"GC", &[0x04, 0xFE, 0x00, 0x02]));
    // The last two bytes of the matrix's last diagonal value, 1e7 = 0x00989680.
    assert_eq!(frames[0], (2, 0, vec![0x96, 0x80]));
}

#[test]
fn a_row_scan_stops_at_the_x_stop_with_a_normal_end() {
    // instrument.md section 3.3: asked to end beyond 941, a row stops there.
    let mut sim = SimulatedInstrument::new();
    exchange(&mut sim, &request(2, *b"GP", &[]));
    exchange(&mut sim, &request(2, *b"MH", &[0, 0, 0x03, 0x84, 0, 0, 0, 0]));
    let frames = exchange(&mut sim, &request(6, *b"MS", &[0, 0, 0, 60, 0, 0, 0, 0]));
    assert_eq!(frames[frames.len() - 2], (6, 0x7F, vec![2]));
    let last_reading = &frames[frames.len() - 3].2;
    assert_eq!(i16::from_be_bytes([last_reading[36], last_reading[37]]), 941);
    assert_eq!(exchange(&mut sim, &request(2, *b"XY", &[]))[0].2, [0x03, 0xAD, 0x01, 0x12]);
}

#[test]
fn lamp_off_now_and_alignment_scans_that_light_the_lamp() {
    let mut sim = SimulatedInstrument::new();
    exchange(&mut sim, &request(2, *b"GP", &[]));
    exchange(&mut sim, &request(6, *b"CS", &[0, 1]));
    assert!(sim.state().lamp_on);
    // LP 00: event 5, then the reply.
    let frames = exchange(&mut sim, &request(2, *b"LP", &[0]));
    assert_eq!(frames[0], (0xFF, 0x7F, vec![5]));
    assert_eq!(frames[1], (2, 0, vec![]));
    assert!(!sim.state().lamp_on);
    // With LM 0 an AS still lights the lamp (instrument.md 4.1); a CS then puts it out
    // with event 5 in front of its start token and reads dark.
    exchange(&mut sim, &request(2, *b"LM", &[0]));
    exchange(&mut sim, &request(6, *b"AS", &[0x02, 0x1C, 0, 5, 0, 0]));
    assert!(sim.state().lamp_on);
    let frames = exchange(&mut sim, &request(6, *b"CS", &[0, 1]));
    assert_eq!(frames[0], (0xFF, 0x7F, vec![5]));
    assert_eq!(frames[3].2[..2], 150_u16.to_be_bytes());
    assert!(!sim.state().lamp_on);
}

#[test]
fn the_lamp_usage_counter_counts_lamp_on_seconds() {
    let mut sim = SimulatedInstrument::new();
    exchange(&mut sim, &request(6, *b"CS", &[0x01, 0xF4]));
    // 500 readings at 10 ms: 5 s of lamp, and a little more for the read timeouts.
    let usage = exchange(&mut sim, &request(2, *b"GG", &[0]))[0].2.clone();
    let seconds = u32::from_be_bytes(usage.try_into().unwrap());
    assert!((4567..=4570).contains(&seconds), "{seconds}");
}

#[test]
fn a_hold_answers_the_pending_command_late_then_0x14_for_the_period() {
    // protocol.md section 9, the unit's timeline: 4.8 s of silence, event 4 and the
    // pending reply 0x14, then 0x14 for about 2.9 s, then 00; event 5 behind the 0x14.
    let mut sim = SimulatedInstrument::new();
    exchange(&mut sim, &request(2, *b"GP", &[]));
    exchange(&mut sim, &request(6, *b"CS", &[0, 1]));
    exchange(&mut sim, &request(2, *b"IS", &[1]));
    sim.inject(
        Trigger::next(Mnemonic::Xy),
        Injection::ButtonHold {
            timing: dtp70::sim::HoldTiming::WhilePending,
            period: UserAbortPeriod::default(),
        },
    );
    let sent_at = sim.now();
    assert_eq!(sim.write(&request(2, *b"XY", &[]), Duration::from_secs(2)).unwrap(), 8);
    let mut packet = [0; 64];
    // Nothing for 4.8 s: a 3 s read times out; then everything comes at once.
    assert_eq!(sim.read_packet(&mut packet, Duration::from_secs(3)), Err(TransportError::Timeout));
    let frames = read_within(&mut sim, Duration::from_secs(2));
    assert_eq!(
        frames,
        [(0xFF, 0x7F, vec![4]), (2, 0x14, vec![]), (0xFF, 0x7F, vec![6]), (0xFF, 0x7F, vec![5])]
    );
    let state = sim.state();
    assert_eq!(state.rollers, Rollers::Open);
    assert!(state.answering_user_abort);
    // The reply came 4.85 s after the XY, and the last read waited 2 s more; 0x14 is
    // answered until 2.9 s after the reply.
    assert_eq!(sim.now(), sent_at + Duration::from_millis(4850 + 2000));
    assert_eq!(exchange(&mut sim, &request(2, *b"IS", &[1])), with_event_6((2, 0x14, vec![])));
    sim.sleep(Duration::from_secs(1));
    assert_eq!(exchange(&mut sim, &request(2, *b"IS", &[1])), with_event_6((2, 0x00, vec![])));
    assert_eq!(sim.state().led, dtp70::protocol::command::LedState::Ready);
}

#[test]
fn reverse_feeds_beyond_the_guards_are_reported() {
    let mut sim = SimulatedInstrument::new();
    exchange(&mut sim, &request(2, *b"GP", &[]));
    exchange(&mut sim, &request(2, *b"MH", &[0, 0, 0, 0, 0, 0, 1, 0]));
    assert!(sim.breaches_of_guards().is_empty(), "{:?}", sim.breaches_of_guards());
    // MH 0 -200: 21 mm back, and down to Y 330.
    exchange(&mut sim, &request(2, *b"MH", &[0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0x38]));
    assert_eq!(sim.breaches_of_guards().len(), 1);
    exchange(&mut sim, &request(2, *b"MH", &[0, 0, 0x03, 0xAD, 0xFF, 0xFF, 0xFF, 0x9C]));
    assert_eq!(sim.breaches_of_guards().len(), 3, "{:?}", sim.breaches_of_guards());
}

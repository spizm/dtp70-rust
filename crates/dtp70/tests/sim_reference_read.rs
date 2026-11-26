//! The reference read, replayed command by command against the simulated instrument.
//!
//! `fixtures/letter-sequence.txt` is every command the driver sends to read the Letter
//! calibration sheet; `fixtures/letter-replay.txt` is a regression snapshot of the
//! simulator's answers to the first page of it (the clock after each command and a hash of
//! the frames sent back). Replaying the same commands must give the same frames at the
//! same times. A deliberate change to the simulator re-baselines the snapshot with
//! `cargo test -p dtp70 --all-features --test sim_reference_read -- --ignored`.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "helpers outside #[test] functions unwrap and index too: a failing test stops at the line that failed"
)]

use std::fmt::Write as _;
use std::time::Duration;

use dtp70::protocol::frame::{FrameKind, FrameStatus, Reassembler, ReceivedFrame};
use dtp70::sim::{Rollers, SimulatedInstrument};
use dtp70::{Clock, Transport};

const SEQUENCE: &str = include_str!("fixtures/letter-sequence.txt");
const REPLAY: &str = include_str!("fixtures/letter-replay.txt");

/// A line of the first page of the reference sequence.
enum Line {
    Wait(Duration),
    Command { number: u32, mnemonic: String, frame: Vec<u8>, stream: bool },
}

/// Mnemonics whose one parameter is a byte (the others' one parameter is a u16).
const BYTE_PARAMETER: [&str; 8] = ["VI", "SN", "UR", "GG", "IS", "LM", "LP", "ML"];

/// The first page's lines: commands (encoded as they are sent) and waits.
fn first_page() -> Vec<Line> {
    let mut lines = Vec::new();
    for text in SEQUENCE.lines() {
        if text.contains("later pages") {
            break;
        }
        let text = text.trim();
        if text.starts_with('#') {
            continue;
        }
        if let Some(wait) = text.strip_prefix("(wait ") {
            let ms = wait.trim_end_matches(" ms)").parse().unwrap();
            lines.push(Line::Wait(Duration::from_millis(ms)));
            continue;
        }
        let mut words = text.split_whitespace();
        let number = words.next().unwrap().parse().unwrap();
        let mnemonic = words.next().unwrap().to_owned();
        let rest: Vec<&str> = words.collect();
        let stream = rest.contains(&"*");
        let values: Vec<i64> =
            rest.iter().filter(|word| **word != "*").map(|word| word.parse().unwrap()).collect();
        let u16_of = |value: i64| u16::try_from(value).unwrap().to_be_bytes();
        let payload: Vec<u8> = match (mnemonic.as_str(), values.as_slice()) {
            (_, []) => Vec::new(),
            ("MH" | "MS", [dx, dy]) => [
                i32::try_from(*dx).unwrap().to_be_bytes(),
                i32::try_from(*dy).unwrap().to_be_bytes(),
            ]
            .concat(),
            ("AS", [wavelength, steps, direction, step]) => [
                u16_of(*wavelength).as_slice(),
                &u16_of(*steps),
                &[u8::try_from(*direction).unwrap(), u8::try_from(*step).unwrap()],
            ]
            .concat(),
            ("GC", [offset, length]) => [u16_of(*offset), u16_of(*length)].concat(),
            (mnemonic, [value]) if BYTE_PARAMETER.contains(&mnemonic) => {
                vec![u8::try_from(*value).unwrap()]
            }
            (_, [value]) => u16_of(*value).to_vec(),
            _ => panic!("unexpected line {text}"),
        };
        let mut frame = vec![if stream { 0x06 } else { 0x02 }];
        frame.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
        frame.extend_from_slice(mnemonic.as_bytes());
        frame.extend_from_slice(&payload);
        frame.push(0x0D);
        lines.push(Line::Command { number, mnemonic, frame, stream });
    }
    lines
}

/// Writes a frame and reads until its reply (or its stream's end) and whatever came with
/// it, as the driver does, without waiting for more.
fn exchange(sim: &mut SimulatedInstrument, frame: &[u8], stream: bool) -> Vec<ReceivedFrame> {
    sim.write(frame, Duration::from_secs(2)).unwrap();
    let mut reassembler = Reassembler::new();
    let mut frames = Vec::new();
    let mut packet = [0; 64];
    loop {
        let length = sim.read_packet(&mut packet, Duration::from_secs(60)).unwrap();
        reassembler.push(&packet[..length]);
        while let Some(frame) = reassembler.next_frame().unwrap() {
            let last = if stream {
                frame.kind == FrameKind::Stream
                    && frame.status != FrameStatus::Ok
                    && frame.payload != [1]
            } else {
                frame.kind == FrameKind::Reply
            };
            frames.push(frame);
            if last {
                while let Some(frame) = reassembler.next_frame().unwrap() {
                    frames.push(frame);
                }
                return frames;
            }
        }
    }
}

/// FNV-1a 64 of the text " id/status/payload-hex" of every frame.
fn hash(frames: &[ReceivedFrame]) -> u64 {
    let mut text = String::new();
    for frame in frames {
        write!(text, " {:02x}/{:02x}/", frame.kind.byte(), frame.status.byte()).unwrap();
        for byte in &frame.payload {
            write!(text, "{byte:02x}").unwrap();
        }
    }
    text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The first page replayed against a fresh simulated instrument: one snapshot line per
/// command, and the instrument afterwards.
fn replay() -> (Vec<String>, SimulatedInstrument) {
    let mut sim = SimulatedInstrument::new();
    let mut lines = Vec::new();
    for line in first_page() {
        match line {
            Line::Wait(duration) => sim.sleep(duration),
            Line::Command { number, mnemonic, frame, stream } => {
                let frames = exchange(&mut sim, &frame, stream);
                assert!(
                    frames
                        .iter()
                        .all(|frame| matches!(frame.status, FrameStatus::Ok | FrameStatus::Event)),
                    "{number} {mnemonic}: {frames:?}"
                );
                let clock_ns = sim.now().as_nanos();
                lines.push(format!("{number} {mnemonic} {clock_ns} {:016x}", hash(&frames)));
            }
        }
    }
    (lines, sim)
}

/// The header of `fixtures/letter-replay.txt`.
const REPLAY_HEADER: &str = "\
# Regression snapshot: the simulated instrument's reference configuration
# answering the commands of the first page of letter-sequence.txt. Written
# by the simulator, not recorded from the unit; a deliberate change to the
# simulator re-baselines it (and says so in its commit) with
#   cargo test -p dtp70 --all-features --test sim_reference_read -- --ignored
# One line per command: \"number mnemonic clock hash\", the clock after the
# command in nanoseconds of virtual time, the hash an FNV-1a 64 (hex) of the
# text \" id/status/payload-hex\" of every frame sent back.
";

#[test]
fn the_reference_read_gets_the_recorded_answers() {
    let (lines, sim) = replay();
    let recorded: Vec<&str> = REPLAY.lines().filter(|line| !line.starts_with('#')).collect();
    for (line, recorded) in lines.iter().zip(&recorded) {
        assert_eq!(line, recorded);
    }
    assert_eq!((lines.len(), recorded.len()), (194, 194));
    assert!(sim.violations().is_empty(), "{:?}", sim.violations());
    assert!(sim.breaches_of_guards().is_empty(), "{:?}", sim.breaches_of_guards());
    let state = sim.state();
    assert_eq!((state.rollers, state.lamp_on), (Rollers::Open, false));
}

#[test]
#[ignore = "rewrites fixtures/letter-replay.txt: run it to re-baseline the snapshot"]
fn write_the_replay_snapshot() {
    let (lines, _) = replay();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/letter-replay.txt");
    std::fs::write(path, format!("{REPLAY_HEADER}{}\n", lines.join("\n"))).unwrap();
}

#[test]
fn the_recording_reads_as_the_reference_sequence() {
    // The phase note just before the first command goes into the recording as a note.
    let note = SEQUENCE.lines().take_while(|line| !line.ends_with("  MN")).last().unwrap();
    let mut sim = SimulatedInstrument::new();
    sim.annotate(note.strip_prefix("# ").unwrap());
    for line in first_page() {
        match line {
            Line::Wait(duration) => sim.sleep(duration),
            Line::Command { frame, stream, .. } => {
                exchange(&mut sim, &frame, stream);
            }
        }
    }
    let commands_and_waits = SEQUENCE
        .lines()
        .take_while(|line| !line.contains("later pages"))
        .filter(|line| !line.starts_with('#'));
    let expected: Vec<&str> = std::iter::once(note).chain(commands_and_waits).collect();
    assert_eq!(sim.recording().sequence_lines(), expected);
}

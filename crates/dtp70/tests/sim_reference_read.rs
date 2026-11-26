//! The reference read, replayed command by command against the simulated instrument.
//!
//! `fixtures/letter-sequence.txt` is every command the driver sends to read the Letter
//! calibration sheet; `fixtures/letter-replay.txt` holds the golden answers to each of
//! those commands (the clock after the command, and hashes of the frames). Replaying the
//! same commands here must give the same frames at the same times.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "helpers outside #[test] functions unwrap and index too: a failing test stops at the line that failed"
)]

use std::fmt::Write as _;
use std::time::Duration;

use dtp70::protocol::frame::{Reassembler, ReceivedFrame};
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
                frame.reply_id == 0x06 && frame.status != 0 && frame.payload != [1]
            } else {
                frame.reply_id == 0x02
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

/// FNV-1a 64 of the text " id/status/payload-hex" of every frame but event 6, and of the
/// same text with word 17 (the lamp timer) of each 40-byte record zeroed.
fn hashes(frames: &[ReceivedFrame]) -> (u64, u64) {
    let fnv = |text: &str| {
        text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    };
    let (mut text, mut masked) = (String::new(), String::new());
    for frame in frames {
        if frame.status == 0x7F && frame.payload == [6] {
            continue;
        }
        write!(text, " {:02x}/{:02x}/", frame.reply_id, frame.status).unwrap();
        write!(masked, " {:02x}/{:02x}/", frame.reply_id, frame.status).unwrap();
        let timer = frame.payload.len() == 40;
        for (index, byte) in frame.payload.iter().enumerate() {
            write!(text, "{byte:02x}").unwrap();
            let byte = if timer && (index == 34 || index == 35) { 0 } else { *byte };
            write!(masked, "{byte:02x}").unwrap();
        }
    }
    (fnv(&text), fnv(&masked))
}

#[test]
fn the_reference_read_gets_the_golden_answers() {
    let mut sim = SimulatedInstrument::new();
    let mut golden = REPLAY.lines().filter(|line| !line.starts_with('#')).map(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let hash = |word: &str| u64::from_str_radix(word, 16).unwrap();
        (
            words[0].parse::<u32>().unwrap(),
            words[1].to_owned(),
            words[2].parse::<u128>().unwrap(),
            hash(words[3]),
            hash(words[4]),
        )
    });
    let mut compared = 0;
    let mut timer_only = Vec::new();
    for line in first_page() {
        let (number, mnemonic, frame, stream) = match line {
            Line::Wait(duration) => {
                sim.sleep(duration);
                continue;
            }
            Line::Command { number, mnemonic, frame, stream } => (number, mnemonic, frame, stream),
        };
        let frames = exchange(&mut sim, &frame, stream);
        let (golden_number, golden_mnemonic, golden_time_us, golden_full, golden_masked) =
            golden.next().unwrap();
        assert_eq!((number, mnemonic.as_str()), (golden_number, golden_mnemonic.as_str()));
        // Every frame comes when the golden clock says (to the microsecond: the golden
        // clock adds floating-point milliseconds).
        assert!(sim.now().as_micros().abs_diff(golden_time_us) <= 1, "{number} {mnemonic}");
        assert!(
            frames.iter().all(|frame| frame.status == 0 || frame.status == 0x7F),
            "{number} {mnemonic}: {frames:?}"
        );
        let (full, masked) = hashes(&frames);
        match (number, mnemonic.as_str()) {
            // Deliberate differences: VI 0 is the unit's boot string (the golden answers
            // have the firmware string for every VI); GG counts the lamp's seconds on
            // (constant in the golden answers).
            (3, "VI") | (_, "GG") => {}
            // The golden lamp timer is a sum of floating-point seconds, sometimes a unit
            // low after truncation; everything else must be the same.
            (_, "CS") if full != golden_full => {
                assert_eq!(masked, golden_masked, "{number} {mnemonic}");
                timer_only.push(number);
            }
            _ => assert_eq!(full, golden_full, "{number} {mnemonic}"),
        }
        compared += 1;
    }
    assert_eq!(compared, 194);
    assert_eq!(timer_only, [95, 97, 112]);
    assert!(golden.next().is_none());
    assert!(sim.violations().is_empty(), "{:?}", sim.violations());
    assert!(sim.breaches_of_guards().is_empty(), "{:?}", sim.breaches_of_guards());
    let state = sim.state();
    assert_eq!((state.rollers, state.lamp_on), (Rollers::Open, false));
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

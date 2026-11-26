//! Tests of the calibration layer: the command sequences against the scripted transport
//! and virtual clock, and the streams saved from the unit against the golden numerics.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "test data and expectations built with casts of small, known values"
)]

mod constants;
mod full;
mod golden;
mod stream;
mod update;

use std::time::Duration;

use super::{CalibrationConstants, PageCalibration};
use crate::options::Options;
use crate::protocol::command::MeasurementRecord;
use crate::spectral::PerBand;
use crate::test_support::{
    Script, TestInstrument, event, flat_spectral_constants, frame, position, unit_scale,
};
use crate::units::{Band, HeadSpeed};

/// The row head speed of the Letter sheet read in `letter-sequence.txt`.
fn row_speed() -> HeadSpeed {
    HeadSpeed::new(599).unwrap()
}

/// Hand-made constants: the unit's scale and [`flat_spectral_constants`].
fn flat_constants() -> CalibrationConstants {
    CalibrationConstants::new(unit_scale(), flat_spectral_constants())
}

fn page(instrument: &mut TestInstrument, options: &Options) -> PageCalibration {
    PageCalibration::start(instrument, &flat_constants(), options)
}

/// A reading record: 16 channel counts, the side sensor, the lamp timer, X and Y.
fn reading(
    counts: PerBand<i16>,
    side_sensor: u16,
    timer: u16,
    x: i16,
    y: i16,
) -> MeasurementRecord {
    let mut record = [0_u8; 40];
    for (slot, count) in record.as_chunks_mut::<2>().0.iter_mut().zip(counts.values()) {
        *slot = count.to_be_bytes();
    }
    record[32..34].copy_from_slice(&side_sensor.to_be_bytes());
    record[34..36].copy_from_slice(&timer.to_be_bytes());
    record[36..38].copy_from_slice(&x.to_be_bytes());
    record[38..40].copy_from_slice(&y.to_be_bytes());
    record
}

/// A header record with the lamp temperature in sixteenths of a degree.
fn header(temperature_sixteenths: u16) -> MeasurementRecord {
    reading(PerBand::new([-5; 16]), 0, temperature_sixteenths, 0, 274)
}

/// 30.06 C, the header temperature of a cool lamp.
const COOL_HEADER: u16 = 481;

/// Queues a stream as the unit sends it: event 1, one data frame per record, event 2,
/// then event 6.
fn queue_stream(script: &Script, records: &[MeasurementRecord]) {
    let mut bytes = event(0x06, 1);
    for record in records {
        bytes.extend(frame(0x06, 0, record));
    }
    bytes.extend(event(0x06, 2));
    bytes.extend(event(0xFF, 6));
    script.bytes(&bytes);
}

/// Queues an `XY` reply.
fn queue_position(script: &Script, x: i16, y: i16) {
    script.ok(&position(x, y));
}

/// A command as `letter-sequence.txt` writes it ("MH 50 0", "FS 400", "GC 0 1280") in the
/// form [`Script::sent`] gives: the mnemonic and the payload bytes in hex.
fn wire(line: &str) -> String {
    let mut parts = line.split_whitespace();
    let mnemonic = parts.next().unwrap();
    let values: Vec<i64> = parts.map(|value| value.parse().unwrap()).collect();
    let widths: &[usize] = match (mnemonic, values.len()) {
        (_, 0) => &[],
        ("MH" | "MS", _) => &[4, 4],
        ("GC", _) => &[2, 2],
        ("AS", _) => &[2, 2, 1, 1],
        ("FS" | "LC" | "LW" | "HS" | "SR" | "CS", _) => &[2],
        _ => &[1],
    };
    let mut bytes = Vec::new();
    for (&value, &width) in values.iter().zip(widths) {
        bytes.extend_from_slice(&value.to_be_bytes()[8 - width..]);
    }
    if bytes.is_empty() {
        mnemonic.to_owned()
    } else {
        let hex: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        format!("{mnemonic} {}", hex.join(" "))
    }
}

fn wire_all(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| wire(line)).collect()
}

/// What the scripted unit reads in a full calibration or an update: flat counts per
/// stream, the timer of each stream's first reading, the factory replies.
#[derive(Debug, Clone)]
struct FakeUnit {
    /// The lamp-off dark `F`, counts.
    dark_offset: i16,
    /// The lamp-on dark `BR` above the dark offset, in percent of the white above it, in
    /// every channel.
    dark_reference_percent: f64,
    /// The white, counts, in every channel but those of `white_overrides`.
    white: i16,
    /// Channels of the white that read otherwise: (channel, counts).
    white_overrides: Vec<(Band, i16)>,
    /// The 540 nm count at the backer check location.
    backer_540: i16,
    /// The raw lamp timer of the first `CS 1` (`t1`) and of the one at the plaque (`t2`).
    timer_start: u16,
    timer_plaque: u16,
    /// `SS`, `GG 00`, `UR 00`, `UR 01`.
    factory_white_560: u16,
    lamp_usage: u32,
    uv_references: (u32, u32),
    /// The header temperature of every stream, sixteenths of a degree.
    temperature: u16,
    /// An event that comes in front of the `LM 1` reply (a button press, token 3).
    event_before_lamp_on: Option<u8>,
}

impl Default for FakeUnit {
    fn default() -> Self {
        // The unit's factory replies (SS 15961 and GG 4562 in letter-sequence.txt, UR in
        // frame-05.log), a white of 13500 counts above a dark offset of 10, a dark
        // reference at 1 % of white, and an R400/R700 of about 0.13 and a backer reading
        // of 16347 at ML 03 as measured on the unit. The lamp has been on long enough for
        // no warm-up (t1 2000 is 10 s).
        Self {
            dark_offset: 10,
            dark_reference_percent: 1.0,
            white: 13_510,
            white_overrides: vec![(Band::ALL[0], 10 + 1_755)],
            backer_540: 16_347,
            timer_start: 2_000,
            timer_plaque: 2_400,
            factory_white_560: 15_961,
            lamp_usage: 4_562,
            uv_references: (3_616_069, 2_219_724),
            temperature: COOL_HEADER,
            event_before_lamp_on: None,
        }
    }
}

impl FakeUnit {
    fn dark_reference_counts(&self) -> PerBand<i16> {
        self.white_counts().map(|white| {
            let above = f64::from(white - self.dark_offset) * self.dark_reference_percent / 100.0;
            self.dark_offset + above.round() as i16
        })
    }

    fn white_counts(&self) -> PerBand<i16> {
        let mut counts = PerBand::new([self.white; 16]);
        for &(band, value) in &self.white_overrides {
            counts[band] = value;
        }
        counts
    }

    /// A stream's records: the header, then `count` readings of `counts` at `x`, side
    /// sensor `side`, the timer rising by 2 per reading from `timer`.
    fn records(
        &self,
        count: u16,
        counts: PerBand<i16>,
        side: u16,
        timer: u16,
        x: i16,
    ) -> Vec<MeasurementRecord> {
        let mut records = vec![header(self.temperature)];
        records
            .extend((0..count).map(|i| reading(counts, side, timer.wrapping_add(2 * i), x, 274)));
        records
    }

    /// Queues the replies of a full calibration on a fresh instrument record (nothing
    /// known) with the head at X 0, up to the backer's `CS 1`; then `HS` for the row speed.
    fn queue_full_calibration(&self, script: &Script) {
        self.queue_full_calibration_until(script, Step::RowSpeed);
    }

    fn queue_full_calibration_until(&self, script: &Script, last: Step) {
        let lamp_on = 53_400;
        let white = self.white_counts();
        script.ok(&[]); // MR
        script.ok(&[]); // SR 100
        let first = PerBand::new([10; 16]);
        queue_stream(script, &self.records(1, first, 490, self.timer_start, 0)); // CS 1
        script.ok(&[]); // HS 1000
        queue_position(script, 0, 274); // XY
        script.ok(&[]); // MH 50 0
        script.ok(&[]); // ML 2
        script.ok(&[]); // LM 0
        let lamp_off = PerBand::new([self.dark_offset; 16]);
        queue_stream(script, &self.records(25, lamp_off, 490, 100, -2)); // F
        if let Some(token) = self.event_before_lamp_on {
            script.bytes(&event(0xFF, token));
        }
        script.ok(&[]); // LM 1
        let dark_reference = self.dark_reference_counts();
        queue_stream(script, &self.records(25, dark_reference, lamp_on, 62, -2)); // BR
        if last == Step::DarkReads {
            return;
        }
        queue_position(script, -2, 274); // XY
        script.ok(&[]); // MH 52 0
        script.ok(&[]); // ML 1
        queue_stream(script, &self.records(1, white, lamp_on, self.timer_plaque, 32)); // CS 1
        if let Some(count) =
            crate::spectral::warmup_reading_count(self.timer_start, self.timer_plaque)
        {
            let timer = self.timer_plaque.wrapping_add(10);
            queue_stream(script, &self.records(count.get(), white, lamp_on, timer, 32));
        }
        let timer = self.timer_plaque.wrapping_add(1_100);
        queue_stream(script, &self.records(25, white, lamp_on, timer, 32)); // W0
        let timer = self.timer_plaque.wrapping_add(1_400);
        let second = white.map(|count| count - 100);
        queue_stream(script, &self.records(25, second, lamp_on - 100, timer, 32)); // W1
        script.ok(&self.factory_white_560.to_be_bytes()); // SS
        script.ok(&self.lamp_usage.to_be_bytes()); // GG 0
        if last == Step::Health {
            return;
        }
        script.ok(&self.uv_references.0.to_be_bytes()); // UR 0
        script.ok(&self.uv_references.1.to_be_bytes()); // UR 1
        let timer = self.timer_plaque.wrapping_add(1_500);
        queue_stream(script, &self.records(1, second, lamp_on, timer, 32)); // CS 1 plaque
        queue_position(script, 32, 274); // XY
        script.ok(&[]); // MH 18 0
        script.ok(&[]); // ML 3
        let mut backer = second;
        backer[Band::ALIGNMENT] = self.backer_540;
        let timer = self.timer_plaque.wrapping_add(1_510);
        queue_stream(script, &self.records(1, backer, lamp_on, timer, 86)); // CS 1 backer
        if last == Step::RowSpeed {
            script.ok(&[]); // HS 599
        }
    }

    /// Queues the replies of a mid-page update with the head at `x` (the row end): `MR`,
    /// `HS 1000`, `XY`, `MH`, `ML 2`, `CS 25`, `XY`, `MH 52 0`, `ML 1`, `SR 100`,
    /// `CS 25`, `SS`, `GG 00`, then `HS` for the row speed.
    fn queue_update(&self, script: &Script, x: i16, timer: u16) {
        let lamp_on = 53_400;
        script.ok(&[]); // MR
        script.ok(&[]); // HS 1000
        queue_position(script, x, 300); // XY
        script.ok(&[]); // MH
        script.ok(&[]); // ML 2
        queue_stream(script, &self.records(25, self.dark_reference_counts(), lamp_on, timer, -2));
        queue_position(script, -2, 300); // XY
        script.ok(&[]); // MH 52 0
        script.ok(&[]); // ML 1
        script.ok(&[]); // SR 100
        let white = self.white_counts();
        queue_stream(script, &self.records(25, white, lamp_on, timer.wrapping_add(200), 32));
        script.ok(&self.factory_white_560.to_be_bytes()); // SS
        script.ok(&self.lamp_usage.to_be_bytes()); // GG 0
        script.ok(&[]); // HS 599
    }
}

/// How far [`FakeUnit::queue_full_calibration_until`] queues replies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Up to the lamp-on dark `CS 25`.
    DarkReads,
    /// Up to `GG 00`.
    Health,
    /// Up to the backer's `CS 1`.
    Backer,
    /// Up to the row speed's `HS`.
    RowSpeed,
}

/// Queues the replies of a full calibration whose streams are the unit's saved reads: the
/// lamp-off dark `f`, the lamp-on dark `br`, and the whites `w0` and `w1`.
fn queue_saved_full_calibration(
    script: &Script,
    f: &[MeasurementRecord],
    br: &[MeasurementRecord],
    w0: &[MeasurementRecord],
    w1: &[MeasurementRecord],
) {
    let replies = constants::unit_replies();
    script.ok(&[]); // MR
    script.ok(&[]); // SR 100
    queue_stream(script, &[f[0], f[1]]); // CS 1 (t1, the lamp off)
    script.ok(&[]); // HS 1000
    queue_position(script, 0, 274);
    script.ok(&[]); // MH 50 0
    script.ok(&[]); // ML 2
    script.ok(&[]); // LM 0
    queue_stream(script, f);
    script.ok(&[]); // LM 1
    queue_stream(script, br);
    queue_position(script, -2, 274);
    script.ok(&[]); // MH 52 0
    script.ok(&[]); // ML 1
    queue_stream(script, &[w0[0], w0[1]]); // CS 1 (t2)
    queue_stream(script, w0);
    queue_stream(script, w1);
    script.ok(&15_961_u16.to_be_bytes()); // SS (the unit's reply, letter-sequence.txt)
    script.ok(&replies["GG 0"]);
    script.ok(&replies["UR 0"]);
    script.ok(&replies["UR 1"]);
    let last_white = *w1.last().unwrap();
    queue_stream(script, &[w1[0], last_white]); // CS 1 at the plaque
    queue_position(script, 32, 274);
    script.ok(&[]); // MH 18 0
    script.ok(&[]); // ML 3
    // The backer: no reading was saved; the dark reference's counts with the white's
    // other words stand in for a black backer.
    let mut backer = last_white;
    backer[..32].copy_from_slice(&br[1][..32]);
    queue_stream(script, &[w1[0], backer]);
    script.ok(&[]); // HS 659
}

/// The full calibration of `letter-sequence.txt` (lines 87 to 113, after `ML 0`): the
/// commands of a full calibration on the unit, with the row speed `HS 599` after it.
const FULL_CALIBRATION_SEQUENCE: &[&str] = &[
    "MR", "SR 100", "CS 1", "HS 1000", "XY", "MH 50 0", "ML 2", "LM 0", "CS 25", "LM 1", "CS 25",
    "XY", "MH 52 0", "ML 1", "CS 1", "CS 25", "CS 25", "SS", "GG 0", "UR 0", "UR 1", "CS 1", "XY",
    "MH 18 0", "ML 3", "CS 1", "HS 599",
];

/// The waits of `letter-sequence.txt`'s full calibration: 50 ms after `ML 2`, `ML 1` and
/// `ML 3`, 1000 ms between the whites.
const FULL_CALIBRATION_WAITS: Duration = Duration::from_millis(50 + 50 + 1000 + 50);

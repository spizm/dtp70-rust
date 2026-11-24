//! Streams saved from the unit, replayed through the calibration and the conversion.
//!
//! The fixtures in `tests/fixtures/` are copies of the C project's `logs/`:
//!
//! - `cal-*.bin`: the Letter calibration sheet read on the unit (a row scan, the dark and
//!   white of two calibrations, the six rows), which `test_dtp70.c` `test_real()` replays;
//! - `drift-cold-*.bin`: the full calibration's four reads and three of the 31 row scans
//!   of the lamp drift measurement (NOTES.md "Drift after one calibration", 2026-11-21),
//!   which `driver/test/run.sh --drift drift-cold` converts;
//! - `frame-05.log`, `frame-06.log`: the unit's replies to the constants queries, from
//!   which the C test takes the factory constants.
//!
//! Expected numbers are the C test's checks, and the values it prints (the C binary was
//! built from the C project's sources at commit 8b4e3df and run on these files).

use super::constants::{unit_loaded, unit_replies};
use super::{AbortAt, queue_position, queue_stream, start};
use crate::calibration::stream::StampedStream;
use crate::calibration::{CalibrationConstants, PageCalibration};
use crate::options::{Backer, Options, UvIndex};
use crate::protocol::command::{MEASUREMENT_RECORD_BYTES, MeasurementRecord, ReadingCount};
use crate::spectral::{
    DarkReference, LampIndicator, LampTimer, MeasurementStream, Sample, ScanAverage,
    ScanCalibration, SpectralConstants, UvDetection,
};
use crate::test_support::Script;
use crate::units::{Band, HeadSpeed};

/// The unit's X scale, mm per tick (`SF` 8198 / 32768).
const SFX: f64 = 8_198.0 / 32_768.0;

fn records(bytes: &[u8]) -> Vec<MeasurementRecord> {
    let (records, rest) = bytes.as_chunks::<MEASUREMENT_RECORD_BYTES>();
    assert_eq!(rest, &[] as &[u8]);
    records.to_vec()
}

/// A saved file's streams: files hold streams back to back, and every record with side
/// sensor 0 is a header (`test_dtp70.c` `load()`).
fn streams(bytes: &[u8]) -> Vec<MeasurementStream> {
    let mut groups: Vec<Vec<MeasurementRecord>> = Vec::new();
    for record in records(bytes) {
        let is_header = record[32..34] == [0, 0];
        match groups.last_mut() {
            Some(group) if !is_header => group.push(record),
            _ => groups.push(vec![record]),
        }
    }
    groups.iter().map(|group| MeasurementStream::from_records(group).unwrap()).collect()
}

/// A saved file of one stream, its readings stamped by `timer` in file order.
fn load(bytes: &[u8], timer: &mut LampTimer) -> StampedStream {
    let mut all = streams(bytes);
    assert_eq!(all.len(), 1);
    let stream = all.remove(0);
    StampedStream { header: stream.header, samples: timer.stamp_all(&stream.readings) }
}

fn average(stream: &StampedStream) -> ScanAverage {
    ScanAverage::of_samples(&stream.samples).unwrap()
}

/// The saved streams of the Letter calibration sheet read, in time order on one lamp
/// timer (`test_dtp70.c` `test_real()`).
struct LetterRead {
    timer: LampTimer,
    dark2: StampedStream,
    white2: StampedStream,
    rows: Vec<StampedStream>,
    white3: StampedStream,
}

fn letter_read() -> LetterRead {
    let mut timer = LampTimer::new();
    let _row_b = load(include_bytes!("../../../tests/fixtures/cal-B-row.bin"), &mut timer);
    let dark2 = load(include_bytes!("../../../tests/fixtures/cal-cal2-dark.bin"), &mut timer);
    let white2 = load(include_bytes!("../../../tests/fixtures/cal-cal2-white.bin"), &mut timer);
    let rows = [
        &include_bytes!("../../../tests/fixtures/cal-C-row0.bin")[..],
        include_bytes!("../../../tests/fixtures/cal-C-row1.bin"),
        include_bytes!("../../../tests/fixtures/cal-C-row2.bin"),
        include_bytes!("../../../tests/fixtures/cal-C-row3.bin"),
        include_bytes!("../../../tests/fixtures/cal-C-row4.bin"),
        include_bytes!("../../../tests/fixtures/cal-C-row5.bin"),
    ]
    .into_iter()
    .map(|bytes| load(bytes, &mut timer))
    .collect();
    let _dark3 = load(include_bytes!("../../../tests/fixtures/cal-cal3-dark.bin"), &mut timer);
    let white3 = load(include_bytes!("../../../tests/fixtures/cal-cal3-white.bin"), &mut timer);
    LetterRead { timer, dark2, white2, rows, white3 }
}

fn unit_constants() -> CalibrationConstants {
    unit_loaded().usable().unwrap()
}

/// `test_dtp70.c` `test_real()`'s calibration: cal2 as the full calibration and cal3 as an
/// update after the rows, so the lamp model is fitted across them. The lamp-off dark is
/// the dark stream's header (its dark offsets), the dark reference the cal2 dark.
fn letter_calibration(read: &LetterRead) -> ScanCalibration {
    let dark_offsets = read.dark2.header.dark_offsets.map(f64::from);
    let lamp_off_dark = ScanAverage {
        counts: dark_offsets,
        side_sensor: 0.0,
        lamp_time: crate::spectral::LampTime::from_units(0.0),
    };
    let state = ScanCalibration::from_full_calibration(
        &lamp_off_dark,
        &average(&read.dark2),
        &average(&read.white2),
        &average(&read.white3),
    );
    // The C test puts the model on the side sensor if 5 ms x W3.t < 40 s, as an update
    // would; from_full_calibration always does. W3 was read 38.6 s into the lamp epoch.
    assert!(5.0 * average(&read.white3).lamp_time.units() < 40_000.0);
    state
}

#[test]
fn the_saved_read_keeps_one_lamp_timer() {
    // test_dtp70.c test_real: "lamp timer restarted %d times" must be 0 over the eleven
    // files in time order.
    let read = letter_read();
    assert_eq!(read.timer.unexpected_restarts(), 0);
}

#[test]
fn the_saved_calibration_fits_the_lamp_model_and_passes_its_checks() {
    // test_dtp70.c test_real prints: "lamp model on the side sensor, LC[8] 1.3818 (factory
    // 0.9938), dark reference 0.77 % (band 420 nm)" and "R400/R700 0.1271 -> index 1",
    // and checks that the dark reference passes.
    let read = letter_read();
    let constants = unit_constants();
    let state = letter_calibration(&read);
    let model = state.lamp_model();
    assert_eq!(model.indicator(), LampIndicator::SideSensor);
    assert!((model.compensation()[Band::WHITE_BASELINE] - 1.3818).abs() <= 5e-5);
    let dark = DarkReference::measure(&state, constants.spectral(), &read.dark2.samples).unwrap();
    assert!((dark.max_percent - 0.77).abs() <= 0.005, "{}", dark.max_percent);
    assert_eq!(dark.band.wavelength_nm(), 420);
    assert_eq!(dark.check(), Ok(dark));
    let references = unit_loaded().uv_references.unwrap();
    let uv = UvDetection::of_white(&state.oldest_white().counts, &references);
    assert!((uv.ratio - 0.1271).abs() <= 5e-5, "{}", uv.ratio);
    assert_eq!(uv.index, UvIndex::One);
}

// ---------------------------------------------------------------------------------------
// The patch cutting of the C driver (dtp70_scan.c cut_row(), find_patch_windows(),
// accumulate_patch()), here only to compare the conversion with the C test's numbers.

/// The Letter sheet's grid: 14 columns of 10 mm from 215.9 / 2 - 70 mm.
const LETTER_COLUMNS: usize = 14;
const LETTER_LEFT_MM: f64 = 215.9 / 2.0 - 70.0;
const LETTER_PITCH_MM: f64 = 10.0;
const APERTURE_MM: f64 = 3.4;
/// `test_dtp70.c` `vendor_cut()`: chart x = carriage x - 20.95 mm, HS 200 at SR 100.
const CUT_X_OFFSET_MM: f64 = 20.95;
const READING_STEP_MM: f64 = SFX * 200.0 / 100.0;

fn samples_differ(sample: &[f64; 16], neighbour: &[f64; 16]) -> bool {
    sample.iter().zip(neighbour).any(|(s, n)| {
        let ratio = s / n;
        ratio < 0.9 || ratio > 1.1
    })
}

/// One row cut into the Letter sheet's columns: each column's reflectance and the
/// readings averaged.
fn cut_row(
    state: &ScanCalibration,
    spectral: &SpectralConstants,
    samples: &[Sample],
) -> Vec<([f64; 16], usize)> {
    let reflectances: Vec<[f64; 16]> =
        samples.iter().map(|sample| state.reflectance(spectral, sample).into_array()).collect();
    let x_mm: Vec<f64> = samples
        .iter()
        .map(|sample| f64::from(sample.reading.head_x.get()) * SFX - CUT_X_OFFSET_MM)
        .collect();
    let count = x_mm.len();
    let forward = count > 1 && x_mm[count - 1] > x_mm[0];
    let (mut search_begin, mut search_end) = (0, count);
    let mut weights = vec![0.0; count];
    let mut lo = LETTER_LEFT_MM + APERTURE_MM / 2.0 + READING_STEP_MM / 2.0;
    let mut hi = LETTER_LEFT_MM + LETTER_PITCH_MM - APERTURE_MM / 2.0 - READING_STEP_MM / 2.0;
    let mut patches = Vec::new();
    for _ in 0..LETTER_COLUMNS {
        let centre = f64::midpoint(lo, hi);
        let half_width = 0.5 * (hi - lo);
        let inside = |x: f64| lo < x && x < hi;
        let begin = (search_begin..search_end).find(|&i| inside(x_mm[i]));
        if let Some(begin) = begin {
            let end = (begin + 1..search_end).find(|&i| !inside(x_mm[i])).unwrap_or(search_end);
            for i in begin..end {
                weights[i] = half_width - (x_mm[i] - centre).abs();
            }
            patches.push(accumulate(&reflectances, &weights, begin, end));
            if forward {
                search_begin = end;
            } else {
                search_end = begin;
            }
        } else {
            patches.push(([0.0; 16], 0));
        }
        lo += LETTER_PITCH_MM;
        hi += LETTER_PITCH_MM;
    }
    patches
}

fn accumulate(
    reflectances: &[[f64; 16]],
    weights: &[f64],
    begin: usize,
    end: usize,
) -> ([f64; 16], usize) {
    let (mut begin, mut end) = (begin, end);
    let mut trimmed = 0;
    while begin + 1 != end && samples_differ(&reflectances[begin], &reflectances[begin + 1]) {
        begin += 1;
        trimmed += 1;
    }
    if begin + 1 == end {
        let shift = trimmed / 2;
        begin -= shift;
        end -= shift;
    } else {
        let (mut j, mut k) = (end - 2, end - 1);
        while j != begin && samples_differ(&reflectances[j], &reflectances[k]) {
            j -= 1;
            k -= 1;
        }
        end = k + 1;
    }
    let mut sum = [0.0; 16];
    let mut weight_sum = 0.0;
    for i in begin..end {
        for (total, value) in sum.iter_mut().zip(reflectances[i]) {
            *total += value * weights[i];
        }
        weight_sum += weights[i];
    }
    (sum.map(|total| if weight_sum == 0.0 { 0.0 } else { total / weight_sum }), end - begin)
}

/// 560 nm of the Letter sheet's patches by `probe/analyze_calsheet.rb` (+-2.3 mm cut,
/// printed to 0.1), `test_dtp70.c` `ref560`.
const REFERENCE_560: [[f64; 14]; 6] = [
    [75.6, 70.7, 61.6, 53.4, 43.5, 37.6, 33.0, 27.5, 22.0, 17.5, 14.5, 10.0, 6.9, 3.5],
    [4.1, 7.9, 11.3, 14.9, 18.3, 23.3, 28.1, 32.8, 37.5, 44.6, 53.0, 61.0, 69.5, 74.6],
    [15.4, 13.5, 25.9, 29.0, 4.3, 13.4, 14.6, 3.4, 4.7, 26.5, 17.6, 2.4, 2.3, 5.4],
    [15.0, 11.8, 15.2, 72.6, 48.6, 2.6, 20.9, 22.9, 15.4, 4.1, 11.5, 18.4, 16.2, 4.2],
    [20.5, 3.8, 11.7, 3.2, 3.6, 2.7, 30.7, 2.3, 2.7, 16.6, 3.0, 10.1, 1.9, 37.2],
    [6.4, 36.9, 2.5, 39.3, 31.9, 3.0, 2.1, 2.9, 11.9, 55.1, 2.9, 44.9, 1.6, 8.5],
];

/// The 560 nm values the C test prints for the same rows ("row r R560 vendor:", %5.2f).
const C_DRIVER_560: [[f64; 14]; 6] = [
    [
        75.59, 70.77, 61.71, 53.59, 43.77, 37.92, 33.38, 27.95, 22.49, 17.95, 14.94, 10.62, 7.48,
        4.07,
    ],
    [
        4.72, 8.43, 11.87, 15.40, 18.81, 23.71, 28.60, 33.14, 37.90, 44.97, 53.27, 61.14, 69.50,
        74.63,
    ],
    [16.08, 14.97, 27.29, 30.09, 4.68, 14.71, 15.86, 4.06, 5.08, 27.41, 17.86, 3.01, 2.58, 6.06],
    [15.35, 13.32, 16.81, 73.09, 49.29, 2.90, 22.50, 24.24, 16.90, 4.80, 12.69, 19.96, 17.75, 4.62],
    [22.01, 4.47, 11.82, 3.31, 3.75, 3.04, 31.65, 2.92, 3.31, 16.63, 3.40, 11.39, 2.45, 37.96],
    [7.24, 37.02, 2.92, 39.91, 33.22, 3.66, 2.67, 3.37, 13.36, 55.68, 3.09, 45.95, 2.06, 9.67],
];

#[test]
fn the_saved_rows_convert_as_the_c_driver_converts_them() {
    // test_dtp70.c test_real: the vendor conversion of the six rows against
    // analyze_calsheet.rb at 560 nm, max < 3.0 reflectance points (the C test prints max
    // 1.613, mean 0.647, 11 to 12 samples per patch); and each patch against the value the
    // C test prints, to its two decimals.
    let read = letter_read();
    let constants = unit_constants();
    let state = letter_calibration(&read);
    let (mut largest, mut total) = (0.0_f64, 0.0);
    let (mut fewest, mut most) = (usize::MAX, 0);
    for (row, stream) in read.rows.iter().enumerate() {
        let patches = cut_row(&state, constants.spectral(), &stream.samples);
        for (column, (reflectance, used)) in patches.iter().enumerate() {
            let percent = reflectance[Band::WHITE_BASELINE.index()] * 100.0;
            let difference = (percent - REFERENCE_560[row][column]).abs();
            largest = largest.max(difference);
            total += difference;
            fewest = fewest.min(*used);
            most = most.max(*used);
            let printed = C_DRIVER_560[row][column];
            assert!(
                (percent - printed).abs() <= 0.005 + 1e-9,
                "row {row} column {column}: {percent:.4} against the C driver's {printed}"
            );
        }
    }
    let mean = total / 84.0;
    assert!(largest < 3.0, "{largest}");
    assert!((largest - 1.613).abs() <= 5e-4 && (mean - 0.647).abs() <= 5e-4, "{largest} {mean}");
    assert_eq!((fewest, most), (11, 12));
}

// ---------------------------------------------------------------------------------------
// A full calibration through the driver, on the streams the unit sent.

/// The values `run.sh --drift drift-cold` prints for the scans kept as fixtures: the
/// mean 560 nm reflectance over the middle 80 % of each scan (printed %.5f), and
/// its change from scan 0 in percent (%+.3f).
const C_DRIFT: [(usize, f64, f64); 3] =
    [(0, 0.24616, 0.0), (1, 0.24488, -0.520), (28, 0.24695, 0.324)];

fn middle_mean_560(calibration: &crate::calibration::Calibration, samples: &[Sample]) -> f64 {
    let x = |sample: &Sample| f64::from(sample.reading.head_x.get());
    let hi = samples.iter().map(x).fold(x(&samples[0]), f64::max);
    let lo = samples.iter().map(x).fold(x(&samples[0]), f64::min);
    let kept: Vec<f64> = samples
        .iter()
        .filter(|sample| !(x(sample) < lo + (hi - lo) / 10.0 || x(sample) > hi - (hi - lo) / 10.0))
        .map(|sample| calibration.reflectance(sample)[Band::WHITE_BASELINE])
        .collect();
    kept.iter().sum::<f64>() / kept.len() as f64
}

/// Queues the replies of a full calibration whose streams are the unit's saved reads.
pub(super) fn queue_saved_full_calibration(
    script: &Script,
    f: &[MeasurementRecord],
    br: &[MeasurementRecord],
    w0: &[MeasurementRecord],
    w1: &[MeasurementRecord],
) {
    let replies = unit_replies();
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
    script.ok(&15_961_u16.to_be_bytes()); // SS (letter-sequence.txt: as the real unit)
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

#[test]
fn a_full_calibration_on_the_saved_reads_converts_the_drift_scans_as_the_c_driver() {
    // run.sh --drift drift-cold (test_dtp70.c analyze_drift()) builds the full
    // calibration from drift-cold-F, -BR, -W0 and -W1 as dtp70_calibrate_full() stores it
    // and converts the row scans: here the same reads go through the driver's own full
    // calibration, and the scans through the same lamp clock. NOTES.md: "the same scans
    // stayed within -0.52 % to +0.32 % of the first".
    let f = records(include_bytes!("../../../tests/fixtures/drift-cold-F.bin"));
    let br = records(include_bytes!("../../../tests/fixtures/drift-cold-BR.bin"));
    let w0 = records(include_bytes!("../../../tests/fixtures/drift-cold-W0.bin"));
    let w1 = records(include_bytes!("../../../tests/fixtures/drift-cold-W1.bin"));
    let scans = [
        records(include_bytes!("../../../tests/fixtures/drift-cold-scan-00.bin")),
        records(include_bytes!("../../../tests/fixtures/drift-cold-scan-01.bin")),
        records(include_bytes!("../../../tests/fixtures/drift-cold-scan-28.bin")),
    ];
    let (script, mut instrument) = start();
    let mut page = PageCalibration::start(&mut instrument, &unit_constants(), &Options::default());
    let mut operator = AbortAt::default();
    queue_saved_full_calibration(&script, &f, &br, &w0, &w1);
    let calibration =
        page.calibrate_full(&mut instrument, &mut operator, HeadSpeed::DEFAULT_ROW_MAX).unwrap();
    assert_eq!(script.unread(), 0);
    let info = page.info();
    assert_eq!(info.warmup_readings, None);
    assert_eq!(info.backer.unwrap().backer, Backer::Black);
    assert_eq!(calibration.state().lamp_model().indicator(), LampIndicator::SideSensor);
    assert!(info.health.clone().unwrap().verdict.is_ok());

    let mut first = None;
    for ((scan, value, change), records) in C_DRIFT.into_iter().zip(&scans) {
        queue_stream(&script, records);
        let readings = u16::try_from(records.len() - 1).unwrap();
        let stream = page
            .scan_stationary(&mut instrument, &mut operator, ReadingCount::new(readings).unwrap())
            .unwrap();
        let mean = middle_mean_560(&calibration, &stream.samples);
        let base = *first.get_or_insert(mean);
        let percent = 100.0 * (mean - base) / base;
        assert!((mean - value).abs() <= 5e-6 + 1e-12, "scan {scan}: {mean:.6} against {value}");
        assert!(
            (percent - change).abs() <= 5e-4 + 1e-9,
            "scan {scan}: {percent:+.4} % against {change}"
        );
    }
    assert_eq!(page.unexpected_restarts(), 0);
    // The header of every saved stream is the instrument's; a hot one would have parked
    // the head.
    assert_eq!(page.info().cooldown_waits, 0);
}

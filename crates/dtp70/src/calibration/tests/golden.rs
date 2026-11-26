//! The calibration and the conversion on the streams saved from the unit against the golden
//! numerics (`tests/fixtures/golden-numerics.txt`; see [`crate::test_support::golden`]).
//! Bit for bit: the factory constants, the stream
//! averages, the whites, the lamp model (`q` and `LC`), the dark reference and UV filter
//! checks. Within a tolerance, since they go through the 16 x 16 solve: the plaque reference
//! `acw`, every band of every sample of a row and of a drift scan and of the first, middle
//! and last samples of the others, and the drift scans' means.

use super::constants::unit_loaded;
use super::{queue_saved_full_calibration, queue_stream};
use crate::calibration::PageCalibration;
use crate::mechanism::SheetAtStart;
use crate::options::{Backer, Options};
use crate::protocol::command::{ReadingCount, UvRatioIndex};
use crate::spectral::{
    DarkReference, LampIndicator, LampTimer, Sample, ScanAverage, ScanCalibration,
    SpectralConstants, Spectrum, UvDetection, UvReferences,
};
use crate::test_support::golden::{GOLDEN, assert_bits, assert_close, load, records, saved_letter};
use crate::test_support::{ScriptedOperator, start};
use crate::units::{Band, HeadSpeed};

fn check(name: &str, actual: &[f64]) {
    assert_bits(name, actual, &GOLDEN.values(name));
}

/// The same for a value computed through the 16 x 16 solve: within its tolerance.
fn check_after_solve(name: &str, actual: &[f64]) {
    assert_close(name, actual, &GOLDEN.values(name));
}

fn check_average(prefix: &str, average: &ScanAverage) {
    check(&format!("{prefix}.counts"), average.counts.as_array());
    check(&format!("{prefix}.side_sensor"), &[average.side_sensor]);
    check(&format!("{prefix}.lamp_time"), &[average.lamp_time.units()]);
}

/// The whites (dark subtracted), `q`, `LC` and `acw` of a calibration.
fn check_state(prefix: &str, state: &ScanCalibration, spectral: &SpectralConstants) {
    assert_eq!(state.whites().count(), 2);
    assert_eq!(state.lamp_model().indicator(), LampIndicator::SideSensor);
    check(&format!("{prefix}.white0.counts"), state.whites().oldest().counts.as_array());
    check(&format!("{prefix}.white1.counts"), state.whites().newest().counts.as_array());
    check(&format!("{prefix}.q"), &[state.lamp_model().ratio()]);
    check(&format!("{prefix}.lc"), state.lamp_model().compensation().as_array());
    check_after_solve(&format!("{prefix}.acw"), spectral.plaque_channel_reference().as_array());
}

fn check_dark_reference(prefix: &str, dark: DarkReference) {
    check(&format!("{prefix}.dark_reference.max_percent"), &[dark.max_percent]);
    let band = GOLDEN.integer(&format!("{prefix}.dark_reference.band"));
    assert_eq!(dark.band.index() as i64, band, "{prefix}: the band of the largest mean");
}

fn check_uv(prefix: &str, uv: UvDetection) {
    check(&format!("{prefix}.uv.ratio"), &[uv.ratio]);
    let index = match uv.index {
        UvRatioIndex::Zero => 0,
        UvRatioIndex::One => 1,
    };
    assert_eq!(index, GOLDEN.integer(&format!("{prefix}.uv.index")), "{prefix}: UV index");
}

fn uv_references() -> UvReferences {
    let raw = GOLDEN.integers("constants.ur_raw");
    UvReferences::from_raw(u32::try_from(raw[0]).unwrap(), u32::try_from(raw[1]).unwrap())
}

/// Compares the samples the golden numerics have under `prefix.<index>`, every band, and
/// checks how many it had.
fn check_samples(prefix: &str, samples: &[Sample], reflectance: impl Fn(&Sample) -> Spectrum) {
    let mut compared = 0;
    for (index, sample) in samples.iter().enumerate() {
        let name = format!("{prefix}.{index}");
        if GOLDEN.has(&name) {
            check_after_solve(&name, reflectance(sample).fractions().as_array());
            compared += 1;
        }
    }
    let expected = if prefix.ends_with("row0.sample") || prefix.ends_with("scan00.sample") {
        samples.len()
    } else {
        3
    };
    assert_eq!(compared, expected, "{prefix}: samples compared");
}

/// The drift measure of the golden numerics: the mean 560 nm reflectance of the
/// samples in the middle 80 % of the scan's X range, in time order.
fn middle_mean_560(samples: &[Sample], reflectance: impl Fn(&Sample) -> Spectrum) -> f64 {
    let x = |sample: &Sample| f64::from(sample.reading.head.x.get());
    let hi = samples.iter().map(x).fold(x(&samples[0]), f64::max);
    let lo = samples.iter().map(x).fold(x(&samples[0]), f64::min);
    let mut sum = 0.0;
    let mut count = 0;
    for sample in samples {
        if x(sample) < lo + (hi - lo) / 10.0 || x(sample) > hi - (hi - lo) / 10.0 {
            continue;
        }
        sum += reflectance(sample)[Band::WHITE_BASELINE];
        count += 1;
    }
    sum / f64::from(count)
}

#[test]
fn the_factory_constants_are_golden() {
    // The constants the driver loads from the unit's replies (frame-05.log,
    // frame-06.log), and the plaque reference it derives from them.
    let loaded = unit_loaded();
    let spectral = *loaded.usable().unwrap().spectral();
    assert_eq!(spectral, GOLDEN.spectral_constants());
    check("constants.fs", spectral.wavelengths().as_array());
    check("constants.lw", spectral.plaque().as_array());
    let cross_talk: Vec<f64> = Band::ALL
        .into_iter()
        .flat_map(|output| Band::ALL.map(|input| spectral.cross_talk().coefficient(output, input)))
        .collect();
    check("constants.ct", &cross_talk);
    let references = loaded.uv_references.unwrap();
    assert_eq!(references, uv_references());
    check("constants.ur", &[references.zero, references.one]);
    check_after_solve("letter.acw", spectral.plaque_channel_reference().as_array());
}

#[test]
fn the_letter_calibration_is_golden() {
    // The averages of the cal2 dark and white and the cal3 white, the calibration fitted
    // across the rows, its dark reference and UV checks.
    let read = saved_letter();
    let spectral = GOLDEN.spectral_constants();
    assert_eq!(
        i64::from(read.timer.unexpected_restarts()),
        GOLDEN.integer("letter.unexpected_restarts")
    );
    check("letter.F.counts", read.lamp_off_dark().counts.as_array());
    check_average("letter.BR", &ScanAverage::of_samples(&read.dark.1).unwrap());
    check_average("letter.W2", &ScanAverage::of_samples(&read.white).unwrap());
    let later_white = ScanAverage::of_samples(&read.later_white).unwrap();
    check_average("letter.W3", &later_white);
    // The golden calibration takes the cal3 white as a full calibration's second white,
    // which always puts the lamp model on the side sensor; an update does so only if
    // 5 ms x W3.t < 40 s. W3 was read 38.6 s into the lamp epoch, so the two agree here.
    assert!(5.0 * later_white.lamp_time.units() < 40_000.0);
    let state = read.calibration();
    check_state("letter", &state, &spectral);
    let dark = DarkReference::measure(&state, &spectral, &read.dark.1).unwrap();
    check_dark_reference("letter", dark);
    assert_eq!(dark.check(), Ok(dark), "the dark reference passes");
    check_uv("letter", UvDetection::of_white(&state.oldest_white().counts, &uv_references()));
}

#[test]
fn the_letter_rows_convert_to_the_golden_values() {
    // Every sample of row 0, and the first, middle and last of rows 1 to 5, every band.
    let read = saved_letter();
    let spectral = GOLDEN.spectral_constants();
    let state = read.calibration();
    for (row, samples) in read.rows.iter().enumerate() {
        check_samples(&format!("letter.row{row}.sample"), samples, |sample| {
            state.reflectance(&spectral, sample)
        });
    }
}

/// The drift reads as the golden numerics load them: one lamp timer, a new epoch at the
/// lamp-on dark.
struct SavedDrift {
    timer: LampTimer,
    lamp_off: Vec<Sample>,
    dark: Vec<Sample>,
    whites: [Vec<Sample>; 2],
}

fn saved_drift() -> SavedDrift {
    let mut timer = LampTimer::new();
    let lamp_off = load(include_bytes!("../../../tests/fixtures/drift-cold-F.bin"), &mut timer).1;
    timer.begin_epoch();
    let dark = load(include_bytes!("../../../tests/fixtures/drift-cold-BR.bin"), &mut timer).1;
    let white0 = load(include_bytes!("../../../tests/fixtures/drift-cold-W0.bin"), &mut timer).1;
    let white1 = load(include_bytes!("../../../tests/fixtures/drift-cold-W1.bin"), &mut timer).1;
    SavedDrift { timer, lamp_off, dark, whites: [white0, white1] }
}

const DRIFT_SCANS: [(usize, &[u8]); 3] = [
    (0, include_bytes!("../../../tests/fixtures/drift-cold-scan-00.bin")),
    (1, include_bytes!("../../../tests/fixtures/drift-cold-scan-01.bin")),
    (28, include_bytes!("../../../tests/fixtures/drift-cold-scan-28.bin")),
];

#[test]
fn the_drift_calibration_is_golden() {
    // The full calibration rebuilt from drift-cold-F, -BR, -W0 and -W1 as a full
    // calibration stores it, its checks, and the scans converted with it.
    let SavedDrift { mut timer, lamp_off, dark, whites } = saved_drift();
    let spectral = GOLDEN.spectral_constants();
    let averages = [&lamp_off, &dark, &whites[0], &whites[1]]
        .map(|samples| ScanAverage::of_samples(samples).unwrap());
    for (name, average) in
        ["drift.F", "drift.BR", "drift.W0", "drift.W1"].into_iter().zip(&averages)
    {
        check_average(name, average);
    }
    let state = ScanCalibration::from_full_calibration(
        &averages[0],
        &averages[1],
        &averages[2],
        &averages[3],
    );
    check_state("drift", &state, &spectral);
    check_dark_reference("drift", DarkReference::measure(&state, &spectral, &dark).unwrap());
    check_uv("drift", UvDetection::of_white(&state.oldest_white().counts, &uv_references()));

    for (scan, bytes) in DRIFT_SCANS {
        let samples = load(bytes, &mut timer).1;
        let reflectance = |sample: &Sample| state.reflectance(&spectral, sample);
        check_after_solve(
            &format!("drift.scan{scan:02}.middle_mean_560"),
            &[middle_mean_560(&samples, reflectance)],
        );
        check_samples(&format!("drift.scan{scan:02}.sample"), &samples, reflectance);
    }
}

#[test]
fn the_drift_calibration_through_the_driver_is_golden() {
    // The same reads through the driver's own full calibration
    // ([`queue_saved_full_calibration`]), and the scans through the page's lamp clock.
    let f = records(include_bytes!("../../../tests/fixtures/drift-cold-F.bin"));
    let br = records(include_bytes!("../../../tests/fixtures/drift-cold-BR.bin"));
    let w0 = records(include_bytes!("../../../tests/fixtures/drift-cold-W0.bin"));
    let w1 = records(include_bytes!("../../../tests/fixtures/drift-cold-W1.bin"));
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let constants = unit_loaded().usable().unwrap();
    let mut page = PageCalibration::start(&mut instrument, &constants, &Options::default());
    let mut operator = ScriptedOperator::default();
    queue_saved_full_calibration(&script, &f, &br, &w0, &w1);
    let calibration =
        page.calibrate_full(&mut instrument, &mut operator, HeadSpeed::DEFAULT_ROW_MAX).unwrap();
    assert_eq!(script.unread(), 0);
    check_state("drift", calibration.state(), constants.spectral());
    let info = page.info();
    check_dark_reference("drift", info.dark_reference.unwrap());
    check_uv("drift", info.uv_filter.unwrap().detection);
    assert_eq!(info.warmup_readings, None);
    assert_eq!(info.backer.unwrap().backer, Backer::Black);
    assert!(info.health.clone().unwrap().verdict.is_ok());

    for (scan, bytes) in DRIFT_SCANS {
        let scan_records = records(bytes);
        queue_stream(&script, &scan_records);
        let readings = u16::try_from(scan_records.len() - 1).unwrap();
        let stream = page
            .scan_stationary(&mut instrument, &mut operator, ReadingCount::new(readings).unwrap())
            .unwrap();
        let reflectance = |sample: &Sample| calibration.reflectance(sample);
        check_after_solve(
            &format!("drift.scan{scan:02}.middle_mean_560"),
            &[middle_mean_560(&stream.samples, reflectance)],
        );
        check_samples(&format!("drift.scan{scan:02}.sample"), &stream.samples, reflectance);
    }
    assert_eq!(page.unexpected_restarts(), 0);
    // The header of every saved stream is the instrument's; a hot one would have parked
    // the head.
    assert_eq!(page.info().cooldown_waits, 0);
}

//! The golden numerics: the driver's calibration, conversion and patch cut on the streams
//! recorded from the unit, every double exact, for comparison bit for bit or, after the
//! 16 x 16 solve, within [`SOLVE_EPSILONS`].
//!
//! `tests/fixtures/golden-numerics.txt` holds them (its header says what was computed):
//! the Letter calibration sheet read (`cal-*.bin`) and the drift reads (`drift-cold-*.bin`),
//! with the factory constants of `frame-05.log` and `frame-06.log`, and the patch windows
//! of the cut for a list of row geometries. The values were computed with every operation
//! rounded as written (no fused multiply-add), as Rust computes.
//!
//! The solve of the conversion (`spectral::interpolate::solve`, `nalgebra`'s LU
//! decomposition) rounds differently from the elimination the golden values were computed
//! with: its result, the plaque reference `acw`, and every reflectance made with it are
//! compared with [`assert_close`]. Everything before the solve, and the geometry of the
//! cut, is compared with [`assert_bits`].

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    reason = "tests"
)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

use crate::protocol::command::{MEASUREMENT_RECORD_BYTES, MeasurementRecord};
use crate::spectral::{
    ChannelWavelengths, CrossTalk, LampTime, LampTimer, MeasurementStream, PlaqueReflectance,
    Sample, ScanAverage, ScanCalibration, SpectralConstants, StreamHeader,
};

/// The golden values, by name.
pub(crate) struct Golden(HashMap<&'static str, Vec<&'static str>>);

/// The fixture, parsed once.
pub(crate) static GOLDEN: LazyLock<Golden> = LazyLock::new(|| {
    let text = include_str!("../../tests/fixtures/golden-numerics.txt");
    let mut lines = HashMap::new();
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let mut fields = line.split_whitespace();
        let name = fields.next().unwrap();
        assert!(lines.insert(name, fields.collect()).is_none(), "{name} twice");
    }
    Golden(lines)
});

impl Golden {
    fn fields(&self, name: &str) -> &[&'static str] {
        self.0.get(name).unwrap_or_else(|| panic!("{name} is not in golden-numerics.txt"))
    }

    /// Whether the fixture has a line `name`.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    /// The doubles of line `name`.
    pub(crate) fn values(&self, name: &str) -> Vec<f64> {
        self.fields(name).iter().map(|field| parse_hex_float(field)).collect()
    }

    /// The integers of line `name`.
    pub(crate) fn integers(&self, name: &str) -> Vec<i64> {
        self.fields(name).iter().map(|field| field.parse().unwrap()).collect()
    }

    /// The one integer of line `name`.
    pub(crate) fn integer(&self, name: &str) -> i64 {
        let values = self.integers(name);
        assert_eq!(values.len(), 1, "{name}");
        values[0]
    }

    /// The unit's spectral constants from the raw words the unit sent (`FS`, `LW`, the
    /// cross-talk matrix of the `GC` blob).
    pub(crate) fn spectral_constants(&self) -> SpectralConstants {
        let fs = self.integers("constants.fs_raw");
        let lw = self.integers("constants.lw_raw");
        let ct = self.integers("constants.ct_raw");
        SpectralConstants::new(
            ChannelWavelengths::from_raw(std::array::from_fn(|i| u32::try_from(fs[i]).unwrap()))
                .unwrap(),
            PlaqueReflectance::from_raw(std::array::from_fn(|i| i32::try_from(lw[i]).unwrap()))
                .unwrap(),
            CrossTalk::from_raw(std::array::from_fn(|i| {
                std::array::from_fn(|j| i32::try_from(ct[16 * i + j]).unwrap())
            }))
            .unwrap(),
        )
        .unwrap()
    }
}

/// A double printed as C99's `%a`: `[-]0x<h>[.<hhh>]p<exponent>`, normal or zero.
pub(crate) fn parse_hex_float(text: &str) -> f64 {
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let hex = unsigned.strip_prefix("0x").unwrap_or_else(|| panic!("not %a: {text}"));
    let (mantissa, exponent) = hex.split_once('p').unwrap_or_else(|| panic!("not %a: {text}"));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let significand = u64::from_str_radix(&format!("{whole}{fraction}"), 16).unwrap();
    assert!(significand < 1 << 53, "not a double: {text}");
    let exponent = exponent.parse::<i32>().unwrap() - 4 * fraction.len() as i32;
    let magnitude = if significand == 0 {
        0.0
    } else {
        let scale_exponent = exponent + 1023;
        assert!((1..=2046).contains(&scale_exponent), "out of range: {text}");
        // Both factors and the product are exact: the product is the printed double.
        let value = significand as f64 * f64::from_bits((scale_exponent as u64) << 52);
        assert!(value.is_normal(), "subnormal: {text}");
        value
    };
    if negative { -magnitude } else { magnitude }
}

/// The distance of two doubles in units in the last place.
pub(crate) fn ulps(a: f64, b: f64) -> u64 {
    let ordered = |x: f64| {
        let bits = x.to_bits() as i64;
        if bits < 0 { i64::MIN - bits } else { bits }
    };
    ordered(a).abs_diff(ordered(b))
}

/// How far a value computed through the solve may be from the golden one, in machine epsilons of
/// its scale: its magnitude, or 1 for a smaller one, since a reflectance near 0 carries the
/// rounding of the fractions it was summed from. The most seen on the saved streams is 1.5.
pub(crate) const SOLVE_EPSILONS: f64 = 8.0;

/// Asserts that every value of `actual` is within [`SOLVE_EPSILONS`] of the golden
/// `expected`, listing every one that is not.
pub(crate) fn assert_close(name: &str, actual: &[f64], expected: &[f64]) {
    let close = |a: f64, e: f64| (a - e).abs() <= SOLVE_EPSILONS * f64::EPSILON * e.abs().max(1.0);
    assert_each(name, actual, expected, close, &format!(" by more than {SOLVE_EPSILONS} epsilon"));
}

/// Asserts that `actual` has the bits of the golden `expected`, value by value, listing
/// every difference.
pub(crate) fn assert_bits(name: &str, actual: &[f64], expected: &[f64]) {
    assert_each(name, actual, expected, |a, e| a.to_bits() == e.to_bits(), "");
}

/// Asserts that `agrees` holds for every value of `actual` and `expected`, listing every
/// one for which it does not; `how` ends the message.
fn assert_each(
    name: &str,
    actual: &[f64],
    expected: &[f64],
    agrees: impl Fn(f64, f64) -> bool,
    how: &str,
) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "{name}: {} values, golden {}",
        actual.len(),
        expected.len()
    );
    let mut report = String::new();
    for (index, (&a, &e)) in actual.iter().zip(expected).enumerate() {
        if !agrees(a, e) {
            let _ = writeln!(report, "  [{index}] {a:e}, golden {e:e}: {} ulp", ulps(a, e));
        }
    }
    assert!(report.is_empty(), "{name} differs from the golden value{how}:\n{report}");
}

/// The records of a saved file.
pub(crate) fn records(bytes: &[u8]) -> Vec<MeasurementRecord> {
    let (records, rest) = bytes.as_chunks::<MEASUREMENT_RECORD_BYTES>();
    assert_eq!(rest, &[] as &[u8], "a partial record");
    records.to_vec()
}

/// A saved file of one stream, its readings stamped by `timer` in file order: the header
/// and the samples.
pub(crate) fn load(bytes: &[u8], timer: &mut LampTimer) -> (StreamHeader, Vec<Sample>) {
    let stream = MeasurementStream::from_records(&records(bytes)).unwrap();
    (stream.header, timer.stamp_all(&stream.readings))
}

/// The saved Letter calibration sheet read, in time order on one lamp timer, as the
/// golden numerics load it.
pub(crate) struct SavedLetter {
    /// The lamp timer after all eleven files.
    pub(crate) timer: LampTimer,
    /// The cal2 dark (lamp on, at the dark reference): header and samples.
    pub(crate) dark: (StreamHeader, Vec<Sample>),
    /// The cal2 white.
    pub(crate) white: Vec<Sample>,
    /// The six rows.
    pub(crate) rows: Vec<Vec<Sample>>,
    /// The cal3 white.
    pub(crate) later_white: Vec<Sample>,
}

/// Loads the Letter read.
pub(crate) fn saved_letter() -> SavedLetter {
    let mut timer = LampTimer::new();
    let _row_b = load(include_bytes!("../../tests/fixtures/cal-B-row.bin"), &mut timer);
    let dark = load(include_bytes!("../../tests/fixtures/cal-cal2-dark.bin"), &mut timer);
    let white = load(include_bytes!("../../tests/fixtures/cal-cal2-white.bin"), &mut timer).1;
    let rows = [
        &include_bytes!("../../tests/fixtures/cal-C-row0.bin")[..],
        include_bytes!("../../tests/fixtures/cal-C-row1.bin"),
        include_bytes!("../../tests/fixtures/cal-C-row2.bin"),
        include_bytes!("../../tests/fixtures/cal-C-row3.bin"),
        include_bytes!("../../tests/fixtures/cal-C-row4.bin"),
        include_bytes!("../../tests/fixtures/cal-C-row5.bin"),
    ]
    .into_iter()
    .map(|bytes| load(bytes, &mut timer).1)
    .collect();
    let _dark3 = load(include_bytes!("../../tests/fixtures/cal-cal3-dark.bin"), &mut timer);
    let later_white = load(include_bytes!("../../tests/fixtures/cal-cal3-white.bin"), &mut timer).1;
    SavedLetter { timer, dark, white, rows, later_white }
}

impl SavedLetter {
    /// The golden lamp-off dark: the cal2 dark stream's header (its dark
    /// offsets), side sensor and lamp time 0.
    pub(crate) fn lamp_off_dark(&self) -> ScanAverage {
        ScanAverage {
            counts: self.dark.0.dark_offsets.map(f64::from),
            side_sensor: 0.0,
            lamp_time: LampTime::from_units(0.0),
        }
    }

    /// The golden calibration: cal2 as the full calibration and the cal3 white
    /// as the second white, so that the lamp model is fitted across the rows.
    pub(crate) fn calibration(&self) -> ScanCalibration {
        ScanCalibration::from_full_calibration(
            &self.lamp_off_dark(),
            &ScanAverage::of_samples(&self.dark.1).unwrap(),
            &ScanAverage::of_samples(&self.white).unwrap(),
            &ScanAverage::of_samples(&self.later_white).unwrap(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_floats_parse_to_their_bits() {
        // Hand-made: printf("%a") of these doubles.
        assert_eq!(parse_hex_float("0x1p+0"), 1.0);
        assert_eq!(parse_hex_float("0x1.8p+1"), 3.0);
        assert_eq!(parse_hex_float("-0x1.4p-2"), -0.3125);
        assert_eq!(parse_hex_float("0x0p+0").to_bits(), 0);
        assert_eq!(parse_hex_float("-0x0p+0").to_bits(), (-0.0_f64).to_bits());
        assert_eq!(parse_hex_float("0x1.999999999999ap-4"), 0.1);
        assert_eq!(parse_hex_float("0x1.fffffffffffffp+1023"), f64::MAX);
        assert_eq!(parse_hex_float("0x1p-1022"), f64::MIN_POSITIVE);
        assert_eq!(ulps(1.0, 1.0 + f64::EPSILON), 1);
        assert_eq!(ulps(-0.0, 0.0), 0);
        assert_eq!(ulps(-f64::MIN_POSITIVE, f64::MIN_POSITIVE), 2 << 52);
    }
}

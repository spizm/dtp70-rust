//! The patch cut against the golden numerics (`tests/fixtures/golden-numerics.txt`; see
//! [`crate::test_support::golden`]), bit for bit except the patch spectra, which go through
//! the 16 x 16 solve and are compared within its tolerance: the six rows of the Letter
//! calibration sheet read, converted and cut, and the windows of the cut for a list of row
//! geometries. The golden windows were found by bisection on the window function itself;
//! the windows here are found the same way on [`find_runs`]. The Letter patches at 560 nm
//! are also compared with an independent reference, [`REFERENCE_560`].

use std::ops::Range;
use std::sync::LazyLock;

use super::super::cut::{RowSample, RowWindows, Run, cut_row, find_runs};
use super::super::row::reading_step;
use crate::align::ChartMapping;
use crate::chart::ChartPoint;
use crate::mechanism::Setting;
use crate::protocol::command::SampleRate;
use crate::spectral::Spectrum;
use crate::test_support::golden::{GOLDEN, assert_bits, assert_close, saved_letter};
use crate::test_support::unit_scale;
use crate::units::{Angle, Band, HeadSpeed, Millimetres};

/// A golden row geometry: the windows (with the forward offset of a left to right
/// row), the generated row's phase, its first sample's distance past the left bar's
/// centre, and the golden windows of its columns.
pub(super) struct Geometry {
    pub(super) windows: RowWindows,
    pub(super) phase_mm: f64,
    /// Each column's golden window on a left to right row.
    forward: GoldenWindows,
    /// The same on a right to left row.
    backward: GoldenWindows,
}

/// The golden windows of a geometry's columns on a row in one direction: a sample is in a
/// column's run if `lo < x < hi`.
pub(super) struct GoldenWindows {
    pub(super) lo: Vec<f64>,
    pub(super) hi: Vec<f64>,
}

impl Geometry {
    /// The golden windows on a left to right (`forward`) or right to left row.
    pub(super) fn golden_windows(&self, forward: bool) -> &GoldenWindows {
        if forward { &self.forward } else { &self.backward }
    }
}

/// The golden row geometries, in their order, parsed once: the property tests look up a
/// window thousands of times.
pub(super) static GEOMETRIES: LazyLock<Vec<Geometry>> = LazyLock::new(|| {
    let count = GOLDEN.integer("windows.count");
    (0..count)
        .map(|index| {
            let values = GOLDEN.values(&format!("windows.{index}.geometry"));
            let [columns, grid_left_mm, pitch_mm, reading_step_mm, exclusion, offset, phase_mm] =
                values[..]
            else {
                panic!("windows.{index}.geometry: {values:?}");
            };
            let golden_windows = |forward| {
                let prefix = format!("windows.{index}.{}", direction(forward));
                GoldenWindows {
                    lo: GOLDEN.values(&format!("{prefix}.lo")),
                    hi: GOLDEN.values(&format!("{prefix}.hi")),
                }
            };
            Geometry {
                windows: RowWindows {
                    grid_left: Millimetres::new(grid_left_mm),
                    pitch: Millimetres::new(pitch_mm),
                    columns: columns as usize,
                    reading_step: Millimetres::new(reading_step_mm),
                    patch_exclusion: Millimetres::new(exclusion),
                    forward_offset: Millimetres::new(offset),
                },
                phase_mm,
                forward: golden_windows(true),
                backward: golden_windows(false),
            }
        })
        .collect()
});

fn direction(forward: bool) -> &'static str {
    if forward { "forward" } else { "backward" }
}

/// The golden window of `column` in geometry `index`, on a left to right (`forward`) or right
/// to left row: a sample is in the column's run if `lo < x < hi`.
pub(super) fn golden_window(index: usize, column: usize, forward: bool) -> (f64, f64) {
    let windows = GEOMETRIES[index].golden_windows(forward);
    (windows.lo[column], windows.hi[column])
}

/// The sample positions of a generated row, left to right, as the golden windows were
/// generated: the first `phase_mm` past the left bar's centre, then one every reading step
/// while left of the right bar's centre.
pub(super) fn generated_positions(windows: &RowWindows, phase_mm: f64) -> Vec<Millimetres> {
    let start = windows.grid_left - windows.pitch / 2.0 + Millimetres::new(phase_mm);
    let end = windows.grid_left + windows.pitch * (windows.columns as f64 + 0.5);
    let mut positions = Vec::new();
    let mut x = start;
    while x < end {
        positions.push(x);
        x += windows.reading_step;
    }
    positions
}

/// Doubles in order as integers, and back.
fn ordered(x: f64) -> i64 {
    let bits = x.to_bits() as i64;
    if bits < 0 { i64::MIN - bits } else { bits }
}

fn unordered(i: i64) -> f64 {
    f64::from_bits((if i < 0 { i64::MIN - i } else { i }) as u64)
}

/// Whether the cut puts a sample at `x` in `column`'s run.
fn inside(windows: &RowWindows, column: usize, forward: bool, x: f64) -> bool {
    let (x, far) = (Millimetres::new(x), Millimetres::new(1e9));
    let xs: &[Millimetres] = if forward { &[x, far] } else { &[x] };
    find_runs(windows, xs)[column].as_ref().is_some_and(|run| run.samples == (0..1))
}

/// The boundary between `out` (not inside) and `in_` (inside): the last x not inside
/// below a window, or the first above it.
fn boundary(windows: &RowWindows, column: usize, forward: bool, out: f64, in_: f64) -> f64 {
    assert!(!inside(windows, column, forward, out) && inside(windows, column, forward, in_));
    let (mut a, mut b) = (ordered(out), ordered(in_));
    while a.abs_diff(b) > 1 {
        let middle = a.midpoint(b);
        if inside(windows, column, forward, unordered(middle)) {
            b = middle;
        } else {
            a = middle;
        }
    }
    unordered(a)
}

#[test]
fn the_windows_are_golden() {
    // For every geometry, both directions: each column's window lo and hi, and on the
    // generated row each column's run and the weights of its first and last sample.
    assert_eq!(GEOMETRIES.len(), 48);
    for (index, geometry) in GEOMETRIES.iter().enumerate() {
        let Geometry { windows, phase_mm, .. } = geometry;
        for forward in [true, false] {
            let prefix = format!("windows.{index}.{}", direction(forward));
            let shift = if forward { windows.forward_offset.get() } else { 0.0 };
            let pitch = windows.pitch.get();
            let (mut lo, mut hi) = (Vec::new(), Vec::new());
            for column in 0..windows.columns {
                let left = windows.grid_left.get() + column as f64 * pitch + shift;
                let centre = left + pitch / 2.0;
                lo.push(boundary(windows, column, forward, left, centre));
                hi.push(boundary(windows, column, forward, left + pitch, centre));
            }
            let golden = geometry.golden_windows(forward);
            assert_bits(&format!("{prefix}.lo"), &lo, &golden.lo);
            assert_bits(&format!("{prefix}.hi"), &hi, &golden.hi);

            let mut positions = generated_positions(windows, *phase_mm);
            if !forward {
                positions.reverse();
            }
            assert_eq!(positions.len() as i64, GOLDEN.integer(&format!("{prefix}.samples")));
            let runs = find_runs(windows, &positions);
            let begin: Vec<i64> = runs
                .iter()
                .map(|run| run.as_ref().map_or(0, |run| run.samples.start as i64))
                .collect();
            let end: Vec<i64> = runs
                .iter()
                .map(|run| run.as_ref().map_or(0, |run| run.samples.end as i64))
                .collect();
            assert_eq!(begin, GOLDEN.integers(&format!("{prefix}.run_begin")), "{prefix}");
            assert_eq!(end, GOLDEN.integers(&format!("{prefix}.run_end")), "{prefix}");
            let weight = |run: &Option<Run>, pick: fn(&Range<usize>) -> usize| {
                run.as_ref().map_or(0.0, |run| run.weight(positions[pick(&run.samples)]))
            };
            let first: Vec<f64> =
                runs.iter().map(|run| weight(run, |samples| samples.start)).collect();
            let last: Vec<f64> =
                runs.iter().map(|run| weight(run, |samples| samples.end - 1)).collect();
            assert_bits(
                &format!("{prefix}.first_weight"),
                &first,
                &GOLDEN.values(&format!("{prefix}.first_weight")),
            );
            assert_bits(
                &format!("{prefix}.last_weight"),
                &last,
                &GOLDEN.values(&format!("{prefix}.last_weight")),
            );
        }
    }
}

/// An independent reference: the 560 nm reflectance of the Letter sheet's patches in
/// percent, measured from the unit's streams with a +-2.3 mm cut, to 0.1. It does not come
/// from the implementation the golden values were generated with.
const REFERENCE_560: [[f64; 14]; 6] = [
    [75.6, 70.7, 61.6, 53.4, 43.5, 37.6, 33.0, 27.5, 22.0, 17.5, 14.5, 10.0, 6.9, 3.5],
    [4.1, 7.9, 11.3, 14.9, 18.3, 23.3, 28.1, 32.8, 37.5, 44.6, 53.0, 61.0, 69.5, 74.6],
    [15.4, 13.5, 25.9, 29.0, 4.3, 13.4, 14.6, 3.4, 4.7, 26.5, 17.6, 2.4, 2.3, 5.4],
    [15.0, 11.8, 15.2, 72.6, 48.6, 2.6, 20.9, 22.9, 15.4, 4.1, 11.5, 18.4, 16.2, 4.2],
    [20.5, 3.8, 11.7, 3.2, 3.6, 2.7, 30.7, 2.3, 2.7, 16.6, 3.0, 10.1, 1.9, 37.2],
    [6.4, 36.9, 2.5, 39.3, 31.9, 3.0, 2.1, 2.9, 11.9, 55.1, 2.9, 44.9, 1.6, 8.5],
];

#[test]
fn the_letter_rows_cut_to_the_golden_values() {
    // Chart x = carriage x - 20.95 mm, no rotation, HS 200 at SR 100, no PatchExclusion,
    // no forward offset; each sample converted with the golden calibration and placed
    // with the chart mapping as the page read does.
    // Every band of every patch, the samples used and trimmed; for row 0 also every
    // sample's chart x, each column's run and every weight. Every patch at 560 nm also
    // against the independent [`REFERENCE_560`]: within 3.0 reflectance points, with the
    // largest and mean differences of the golden patches (1.613 and 0.647).
    let read = saved_letter();
    let spectral = GOLDEN.spectral_constants();
    let state = read.calibration();
    let scale = unit_scale();
    let mapping = ChartMapping::new(ChartPoint::new(-20.95, 0.0), Angle::ZERO, scale);
    let windows = RowWindows {
        grid_left: Millimetres::new(215.9 / 2.0 - 70.0),
        pitch: Millimetres::new(10.0),
        columns: 14,
        reading_step: reading_step(
            &scale,
            Setting::Known(HeadSpeed::new(200).unwrap()),
            Setting::Known(SampleRate::PerSecond100),
        ),
        patch_exclusion: Millimetres::new(0.0),
        forward_offset: Millimetres::new(0.0),
    };
    let (mut largest, mut total) = (0.0_f64, 0.0);
    for (row, stream) in read.rows.iter().enumerate() {
        let samples: Vec<RowSample> = stream
            .iter()
            .map(|sample| RowSample {
                x: mapping.to_chart(sample.reading.head).x,
                reflectance: state.reflectance(&spectral, sample),
            })
            .collect();
        let patches = cut_row(&windows, &samples);
        for (column, patch) in patches.iter().enumerate() {
            let name = format!("letter.row{row}.patch.{column}");
            let spectrum = patch.map_or_else(Spectrum::default, |patch| patch.spectrum);
            assert_close(&name, spectrum.fractions().as_array(), &GOLDEN.values(&name));
            let percent = spectrum[Band::WHITE_BASELINE] * 100.0;
            let difference = (percent - REFERENCE_560[row][column]).abs();
            largest = largest.max(difference);
            total += difference;
        }
        let used: Vec<i64> =
            patches.iter().map(|patch| patch.map_or(0, |patch| i64::from(patch.used))).collect();
        let trimmed: Vec<i64> =
            patches.iter().map(|patch| patch.map_or(0, |patch| i64::from(patch.trimmed))).collect();
        assert_eq!(used, GOLDEN.integers(&format!("letter.row{row}.used")), "row {row}");
        assert_eq!(trimmed, GOLDEN.integers(&format!("letter.row{row}.trimmed")), "row {row}");

        if row == 0 {
            let x: Vec<Millimetres> = samples.iter().map(|sample| sample.x).collect();
            let x_mm: Vec<f64> = x.iter().map(|x| x.get()).collect();
            assert_bits("letter.row0.x", &x_mm, &GOLDEN.values("letter.row0.x"));
            let runs = find_runs(&windows, &x);
            let begin: Vec<i64> =
                runs.iter().map(|run| run.as_ref().unwrap().samples.start as i64).collect();
            let end: Vec<i64> =
                runs.iter().map(|run| run.as_ref().unwrap().samples.end as i64).collect();
            assert_eq!(begin, GOLDEN.integers("letter.row0.run_begin"));
            assert_eq!(end, GOLDEN.integers("letter.row0.run_end"));
            for (column, run) in runs.iter().enumerate() {
                let run = run.as_ref().unwrap();
                let weights: Vec<f64> =
                    x[run.samples.clone()].iter().map(|&x| run.weight(x)).collect();
                let name = format!("letter.row0.weights.{column}");
                assert_bits(&name, &weights, &GOLDEN.values(&name));
            }
        }
    }
    let mean = total / 84.0;
    assert!(largest < 3.0, "{largest}");
    assert!((largest - 1.613).abs() <= 5e-4 && (mean - 0.647).abs() <= 5e-4, "{largest} {mean}");
}

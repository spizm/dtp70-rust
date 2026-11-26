//! The patch cut against the C driver's (`tests/fixtures/numeric-oracle.txt`, made by
//! `numeric_oracle.c`; see [`crate::test_support::oracle`]), bit for bit except the patch
//! spectra, which go through the 16 x 16 solve and are compared within its tolerance: the six
//! rows of the Letter calibration sheet read, converted and cut as `test_dtp70.c`
//! `test_real()` cuts them, and the windows of the cut for a list of row geometries. The
//! C's windows were found by bisection on its `find_patch_windows()`; the Rust's are found
//! here the same way on [`find_runs`], so both sides are the functions themselves.

use std::ops::Range;

use super::super::cut::{RowSample, RowWindows, Run, cut_row, find_runs};
use crate::align::{ChartMapping, InstrumentPoint};
use crate::chart::ChartPoint;
use crate::test_support::oracle::{ORACLE, assert_bits, assert_close, saved_letter};
use crate::units::{Band, ScaleFactors};

/// A row geometry of the oracle: the windows (with the forward offset of a left to right
/// row) and the generated row's phase, its first sample's distance past the left bar's
/// centre.
pub(super) struct Geometry {
    pub(super) windows: RowWindows,
    pub(super) phase_mm: f64,
}

/// The oracle's row geometries, in its order.
pub(super) fn geometries() -> Vec<Geometry> {
    let count = ORACLE.integer("windows.count");
    (0..count)
        .map(|index| {
            let values = ORACLE.values(&format!("windows.{index}.geometry"));
            let [columns, grid_left_mm, pitch_mm, reading_step_mm, exclusion, offset, phase_mm] =
                values[..]
            else {
                panic!("windows.{index}.geometry: {values:?}");
            };
            Geometry {
                windows: RowWindows {
                    grid_left_mm,
                    pitch_mm,
                    columns: columns as usize,
                    reading_step_mm,
                    patch_exclusion_mm: exclusion,
                    forward_offset_mm: offset,
                },
                phase_mm,
            }
        })
        .collect()
}

fn direction(forward: bool) -> &'static str {
    if forward { "forward" } else { "backward" }
}

/// The C's window of `column` in geometry `index`, on a left to right (`forward`) or right
/// to left row: a sample is in the column's run if `lo < x < hi`.
pub(super) fn c_window(index: usize, column: usize, forward: bool) -> (f64, f64) {
    let prefix = format!("windows.{index}.{}", direction(forward));
    (ORACLE.values(&format!("{prefix}.lo"))[column], ORACLE.values(&format!("{prefix}.hi"))[column])
}

/// The sample positions of a generated row, left to right (the C oracle's
/// `generated_positions()`): the first `phase_mm` past the left bar's centre, then one
/// every reading step while left of the right bar's centre.
pub(super) fn generated_positions(windows: &RowWindows, phase_mm: f64) -> Vec<f64> {
    let start_mm = windows.grid_left_mm - windows.pitch_mm / 2.0 + phase_mm;
    let end_mm = windows.grid_left_mm + (windows.columns as f64 + 0.5) * windows.pitch_mm;
    let mut positions = Vec::new();
    let mut x_mm = start_mm;
    while x_mm < end_mm {
        positions.push(x_mm);
        x_mm += windows.reading_step_mm;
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
    let xs: &[f64] = if forward { &[x, 1e9] } else { &[x] };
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
fn the_windows_are_the_c_drivers() {
    // For every geometry, both directions: each column's window lo and hi, and on the
    // generated row each column's run and the weights of its first and last sample.
    let geometries = geometries();
    assert_eq!(geometries.len(), 48);
    for (index, Geometry { windows, phase_mm }) in geometries.iter().enumerate() {
        for forward in [true, false] {
            let prefix = format!("windows.{index}.{}", direction(forward));
            let shift = if forward { windows.forward_offset_mm } else { 0.0 };
            let (mut lo, mut hi) = (Vec::new(), Vec::new());
            for column in 0..windows.columns {
                let left = windows.grid_left_mm + column as f64 * windows.pitch_mm + shift;
                let centre = left + windows.pitch_mm / 2.0;
                lo.push(boundary(windows, column, forward, left, centre));
                hi.push(boundary(windows, column, forward, left + windows.pitch_mm, centre));
            }
            assert_bits(&format!("{prefix}.lo"), &lo, &ORACLE.values(&format!("{prefix}.lo")));
            assert_bits(&format!("{prefix}.hi"), &hi, &ORACLE.values(&format!("{prefix}.hi")));

            let mut positions = generated_positions(windows, *phase_mm);
            if !forward {
                positions.reverse();
            }
            assert_eq!(positions.len() as i64, ORACLE.integer(&format!("{prefix}.samples")));
            let runs = find_runs(windows, &positions);
            let begin: Vec<i64> = runs
                .iter()
                .map(|run| run.as_ref().map_or(0, |run| run.samples.start as i64))
                .collect();
            let end: Vec<i64> = runs
                .iter()
                .map(|run| run.as_ref().map_or(0, |run| run.samples.end as i64))
                .collect();
            assert_eq!(begin, ORACLE.integers(&format!("{prefix}.run_begin")), "{prefix}");
            assert_eq!(end, ORACLE.integers(&format!("{prefix}.run_end")), "{prefix}");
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
                &ORACLE.values(&format!("{prefix}.first_weight")),
            );
            assert_bits(
                &format!("{prefix}.last_weight"),
                &last,
                &ORACLE.values(&format!("{prefix}.last_weight")),
            );
        }
    }
}

/// The unit's scale factors (`SF` 8198 and 3459).
fn unit_scale() -> ScaleFactors {
    ScaleFactors::from_raw(8_198, 3_459).unwrap()
}

#[test]
fn the_letter_rows_cut_as_the_c_driver_cuts_them() {
    // test_dtp70.c vendor_cut(): chart x = carriage x - 20.95 mm, no rotation, HS 200 at
    // SR 100, no PatchExclusion, no forward offset; each sample converted with the
    // calibration of test_real() and placed with the chart mapping as the page read does.
    // Every band of every patch, the samples used and trimmed; for row 0 also every
    // sample's chart x, each column's run and every weight.
    let read = saved_letter();
    let spectral = ORACLE.spectral_constants();
    let state = read.calibration();
    let scale = unit_scale();
    let mapping = ChartMapping::new(ChartPoint::new(-20.95, 0.0), 0.0, scale);
    let windows = RowWindows {
        grid_left_mm: 215.9 / 2.0 - 70.0,
        pitch_mm: 10.0,
        columns: 14,
        reading_step_mm: scale.x_mm_per_tick() * f64::from(200_u16) / f64::from(100_u8),
        patch_exclusion_mm: 0.0,
        forward_offset_mm: 0.0,
    };
    for (row, stream) in read.rows.iter().enumerate() {
        let samples: Vec<RowSample> = stream
            .iter()
            .map(|sample| RowSample {
                x_mm: mapping
                    .instrument_to_chart(InstrumentPoint {
                        x_ticks: f64::from(sample.reading.head_x.get()),
                        y_ticks: f64::from(sample.reading.head_y.get()),
                    })
                    .x
                    .get(),
                reflectance: state.reflectance(&spectral, sample),
            })
            .collect();
        let patches = cut_row(&windows, &samples);
        for (column, patch) in patches.iter().enumerate() {
            let name = format!("letter.row{row}.patch.{column}");
            let spectrum = patch.map_or([0.0; Band::COUNT], |patch| *patch.spectrum.as_array());
            assert_close(&name, &spectrum, &ORACLE.values(&name));
        }
        let used: Vec<i64> =
            patches.iter().map(|patch| patch.map_or(0, |patch| i64::from(patch.used))).collect();
        let trimmed: Vec<i64> =
            patches.iter().map(|patch| patch.map_or(0, |patch| i64::from(patch.trimmed))).collect();
        assert_eq!(used, ORACLE.integers(&format!("letter.row{row}.used")), "row {row}");
        assert_eq!(trimmed, ORACLE.integers(&format!("letter.row{row}.trimmed")), "row {row}");

        if row == 0 {
            let x_mm: Vec<f64> = samples.iter().map(|sample| sample.x_mm).collect();
            assert_bits("letter.row0.x", &x_mm, &ORACLE.values("letter.row0.x"));
            let runs = find_runs(&windows, &x_mm);
            let begin: Vec<i64> =
                runs.iter().map(|run| run.as_ref().unwrap().samples.start as i64).collect();
            let end: Vec<i64> =
                runs.iter().map(|run| run.as_ref().unwrap().samples.end as i64).collect();
            assert_eq!(begin, ORACLE.integers("letter.row0.run_begin"));
            assert_eq!(end, ORACLE.integers("letter.row0.run_end"));
            for (column, run) in runs.iter().enumerate() {
                let run = run.as_ref().unwrap();
                let weights: Vec<f64> =
                    x_mm[run.samples.clone()].iter().map(|&x| run.weight(x)).collect();
                let name = format!("letter.row0.weights.{column}");
                assert_bits(&name, &weights, &ORACLE.values(&name));
            }
        }
    }
}

//! Cutting one row's samples into patches. Pure: no transport, no clock.
//!
//! One row scan (`MS`) gives the row's samples in time order, each with the chart x it
//! was read at and its reflectance. Each column gets a window in chart x: the patch,
//! shrunk on each side by half the measuring spot and its margin, 3.2 + 0.2 mm (so that
//! the spot lies wholly on the patch), by half the head travel from one reading to the
//! next (a reading is taken while the head moves) and by half the `PatchExclusion`
//! tolerance. On a left to right row the windows are shifted by the forward offset the
//! page alignment measured. The samples strictly inside a window are the column's run.
//!
//! Each sample of a run is weighted by a triangle, `h - |x - c|` (`c` the window's
//! centre, `h` its half width): largest at the patch centre and 0 at the window's edges.
//! The run is trimmed of samples at its ends that differ from their neighbour (they still
//! see some of a neighbouring patch or the bar), and the patch is the weighted mean of
//! what is left, with no minimum number of samples.

use std::ops::Range;

use crate::chart::{APERTURE, APERTURE_MARGIN};
use crate::spectral::{PerBand, Spectrum};
use crate::units::{Band, Millimetres};

/// Two samples differ if the ratio of any band, sample over neighbour, is below this.
const SAMPLE_RATIO_MIN: f64 = 0.9;

/// Two samples differ if the ratio of any band, sample over neighbour, is above this.
pub(crate) const SAMPLE_RATIO_MAX: f64 = 1.1;

/// What the cut needs to know about the row's columns, all in chart mm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RowWindows {
    /// The grid's left edge, chart x.
    pub(crate) grid_left: Millimetres,
    /// The column pitch, which is also the patch width (the grid has no gaps).
    pub(crate) pitch: Millimetres,
    /// Columns in the row.
    pub(crate) columns: usize,
    /// The head travel from one reading to the next: mm per X tick x head speed /
    /// sample rate.
    pub(crate) reading_step: Millimetres,
    /// The `PatchExclusion` tolerance.
    pub(crate) patch_exclusion: Millimetres,
    /// The shift of the windows on a left to right row.
    pub(crate) forward_offset: Millimetres,
}

/// One sample of a row: where it was read and what it read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RowSample {
    /// Chart x of the head when the sample was read.
    pub(crate) x: Millimetres,
    /// The sample's reflectance.
    pub(crate) reflectance: Spectrum,
}

/// The patch cut from a column's run of samples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CutPatch {
    /// The weighted mean of the samples kept.
    pub(crate) spectrum: Spectrum,
    /// Samples averaged (at least 1).
    pub(crate) used: u32,
    /// Samples trimmed from the run's ends.
    pub(crate) trimmed: u32,
}

/// A column's run: the samples inside its window, and the window's centre and half
/// width, which weight them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Run {
    /// The samples, as indices into the row, in time order; never empty.
    pub(crate) samples: Range<usize>,
    /// The window's centre, chart x.
    pub(crate) centre: Millimetres,
    /// Half the window's width.
    pub(crate) half_width: Millimetres,
}

impl Run {
    /// The triangular weight of a sample at chart x `x`: mm from the window's edge.
    pub(crate) fn weight(&self, x: Millimetres) -> f64 {
        (self.half_width - (x - self.centre).abs()).get()
    }
}

/// Whether two samples differ: the ratio of a band, `sample / neighbour`, lies outside
/// [`SAMPLE_RATIO_MIN`] to [`SAMPLE_RATIO_MAX`]. A 0/0 ratio is NaN, compares false and so
/// counts as the same.
#[must_use]
pub(crate) fn samples_differ(sample: &Spectrum, neighbour: &Spectrum) -> bool {
    Band::ALL.into_iter().any(|band| {
        let ratio = sample[band] / neighbour[band];
        ratio < SAMPLE_RATIO_MIN || ratio > SAMPLE_RATIO_MAX
    })
}

/// Finds each column's run of samples. The row ran left to right if its last sample lies
/// right of its first; once a column is found, later columns are searched only in the
/// part of the row it has not used. A column whose window holds no sample has no run and
/// keeps its place, so it does not shift the later columns.
#[must_use]
pub(crate) fn find_runs(windows: &RowWindows, sample_x: &[Millimetres]) -> Vec<Option<Run>> {
    let half_spot_and_margin = (APERTURE + APERTURE_MARGIN) * 0.5;
    let mut search = 0..sample_x.len();
    let forward_row = match (sample_x.first(), sample_x.last()) {
        (Some(first), Some(last)) if sample_x.len() > 1 => last > first,
        _ => false,
    };
    let mut window_lo = windows.grid_left
        + half_spot_and_margin
        + windows.reading_step / 2.0
        + windows.patch_exclusion / 2.0;
    let mut window_hi = windows.grid_left + windows.pitch
        - half_spot_and_margin
        - windows.reading_step / 2.0
        - windows.patch_exclusion / 2.0;
    if forward_row {
        window_lo += windows.forward_offset;
        window_hi += windows.forward_offset;
    }

    let mut runs = Vec::with_capacity(windows.columns);
    for _ in 0..windows.columns {
        let (lo, hi) = (window_lo, window_hi);
        let inside = |index: usize| sample_x.get(index).is_some_and(|&x| lo < x && x < hi);
        let run = search.clone().find(|&index| inside(index)).map(|begin| {
            let end = (begin + 1..search.end).find(|&index| !inside(index)).unwrap_or(search.end);
            Run {
                samples: begin..end,
                centre: Millimetres::new(f64::midpoint(lo.get(), hi.get())),
                half_width: (hi - lo) * 0.5,
            }
        });
        if let Some(run) = &run {
            if forward_row {
                search.start = run.samples.end;
            } else {
                search.end = run.samples.start;
            }
        }
        runs.push(run);
        window_lo += windows.pitch;
        window_hi += windows.pitch;
    }
    runs
}

/// Trims a run and averages it. From the head of the run, samples that differ from their
/// successor are dropped until two neighbours agree; then, from the tail, samples that
/// differ from their predecessor, never past that agreeing pair. If no two neighbours
/// agree, the single sample in the middle of the run is kept. The patch is the weighted
/// mean of what is left (0 in every band if the weights sum to 0).
fn accumulate(samples: &[RowSample], run: &Run) -> CutPatch {
    let differ = |a: usize, b: usize| match (samples.get(a), samples.get(b)) {
        (Some(a), Some(b)) => samples_differ(&a.reflectance, &b.reflectance),
        _ => false,
    };
    let (mut begin, mut end) = (run.samples.start, run.samples.end);
    let mut trimmed: usize = 0;

    // The head.
    while begin + 1 < end && differ(begin, begin + 1) {
        begin += 1;
        trimmed += 1;
    }
    if begin + 1 >= end {
        // No two neighbours agree: back to the middle of the run.
        let middle_shift = trimmed / 2;
        begin -= middle_shift;
        end -= middle_shift;
    } else {
        // The tail: the pairs (j, k) from the end inward, never past the agreeing pair.
        let (mut j, mut k) = (end - 2, end - 1);
        while j != begin && differ(j, k) {
            j -= 1;
            k -= 1;
            trimmed += 1;
        }
        end = k + 1;
    }

    let mut weighted_sum = PerBand::<f64>::default();
    let mut weight_sum = 0.0;
    for sample in samples.get(begin..end).unwrap_or_default() {
        let weight = run.weight(sample.x);
        for (band, value) in sample.reflectance.by_band() {
            weighted_sum[band] += value * weight;
        }
        weight_sum += weight;
    }
    let mean = weighted_sum.map(|sum| if weight_sum == 0.0 { 0.0 } else { sum / weight_sum });
    CutPatch {
        spectrum: Spectrum::from(mean),
        used: u32::try_from(end - begin).unwrap_or(u32::MAX),
        trimmed: u32::try_from(trimmed).unwrap_or(u32::MAX),
    }
}

/// Cuts a row's samples into the chart's columns: each column's run ([`find_runs`]),
/// trimmed and averaged. A column with no sample in its window is `None` (it keeps its
/// place); whether that matters is the caller's decision (padding cells do not count).
#[must_use]
pub(crate) fn cut_row(windows: &RowWindows, samples: &[RowSample]) -> Vec<Option<CutPatch>> {
    let sample_x: Vec<Millimetres> = samples.iter().map(|sample| sample.x).collect();
    find_runs(windows, &sample_x)
        .iter()
        .map(|run| run.as_ref().map(|run| accumulate(samples, run)))
        .collect()
}

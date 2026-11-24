//! What a page read returns: the patches and the read's diagnostics.

use std::time::Duration;

use crate::calibration::CalibrationInfo;
use crate::chart::{Chart, ChartPoint};
use crate::spectral::Spectrum;
use crate::units::{HeadSpeed, Millimetres, XTicks};

/// How many readings a patch was averaged from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PatchReadings {
    /// Readings averaged: at least 1, and at least `MinReads`.
    pub used: u32,
    /// Readings trimmed from the ends of the patch's run because they differed from
    /// their neighbour (they saw part of the next patch or the bar).
    pub trimmed: u32,
}

/// One real patch of a chart, as read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Patch {
    /// Its row (step), from 0 at the top.
    pub row: usize,
    /// Its column (pass), from 0 at the left.
    pub col: usize,
    /// Its reflectance, 16 bands at 400 to 700 nm, as fractions.
    pub spectrum: Spectrum,
    /// The readings it was averaged from.
    pub readings: PatchReadings,
}

/// The patches of one sheet, and the diagnostics of its read.
///
/// The grid has `rows` x `cols` cells; the first [`patch_count`](Self::patch_count) of
/// them in pass-major order (column by column, each column top to bottom) are real
/// patches, the rest pad a part-filled last column and have no spectrum.
#[derive(Debug, Clone, PartialEq)]
pub struct SheetReading {
    rows: usize,
    cols: usize,
    patches: Vec<Patch>,
    info: ReadInfo,
}

impl SheetReading {
    /// A reading of `chart` from its real patches, in pass-major order.
    pub(crate) fn new(chart: &Chart, patches: Vec<Patch>, info: ReadInfo) -> Self {
        Self { rows: chart.rows(), cols: chart.cols(), patches, info }
    }

    /// Rows (steps) of the grid.
    #[must_use]
    pub const fn rows(&self) -> usize {
        self.rows
    }

    /// Columns (passes) of the grid.
    #[must_use]
    pub const fn cols(&self) -> usize {
        self.cols
    }

    /// The number of real patches.
    #[must_use]
    pub fn patch_count(&self) -> usize {
        self.patches.len()
    }

    /// The pass-major index of the real patch in `row` and `col`, or `None` for a padding
    /// cell or a cell outside the grid.
    fn index(&self, row: usize, col: usize) -> Option<usize> {
        if row >= self.rows || col >= self.cols {
            return None;
        }
        col.checked_mul(self.rows)
            .and_then(|start| start.checked_add(row))
            .filter(|&index| index < self.patches.len())
    }

    /// The patch in `row` and `col`; `None` for a padding cell or outside the grid.
    #[must_use]
    pub fn get(&self, row: usize, col: usize) -> Option<&Patch> {
        self.index(row, col).and_then(|index| self.patches.get(index))
    }

    /// The reflectance of the patch in `row` and `col`; `None` for a padding cell or
    /// outside the grid.
    #[must_use]
    pub fn spectrum(&self, row: usize, col: usize) -> Option<&Spectrum> {
        self.get(row, col).map(|patch| &patch.spectrum)
    }

    /// Whether the cell in `row` and `col` is padding (or outside the grid).
    #[must_use]
    pub fn is_padding(&self, row: usize, col: usize) -> bool {
        self.index(row, col).is_none()
    }

    /// The real patches in pass-major order (the order of a chart's patch list).
    pub fn patches(&self) -> impl ExactSizeIterator<Item = &Patch> {
        self.patches.iter()
    }

    /// The reflectances of the real patches in pass-major order.
    pub fn spectra(&self) -> impl ExactSizeIterator<Item = &Spectrum> {
        self.patches.iter().map(|patch| &patch.spectrum)
    }

    /// The diagnostics of the read.
    #[must_use]
    pub const fn info(&self) -> &ReadInfo {
        &self.info
    }

    /// The patches in pass-major order, and the diagnostics.
    #[must_use]
    pub fn into_parts(self) -> (Vec<Patch>, ReadInfo) {
        (self.patches, self.info)
    }
}

/// Where the page alignment found the chart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChartFound {
    /// The chart point at instrument (0, 0): `chart = R(rotation) . instrument + offset`,
    /// with instrument positions in mm (ticks times the scale factors).
    pub offset: ChartPoint,
    /// The sheet's rotation, degrees.
    pub rotation_deg: f64,
    /// How much further right a left to right scan sees an edge than a right to left one
    /// (about 0.8 mm on the unit); the patch windows of left to right rows are shifted by
    /// it.
    pub forward_offset: Millimetres,
    /// The run-out the forward offset scans used left of their window: 61 ticks, or less
    /// where the X travel ends.
    pub forward_offset_runout: XTicks,
    /// The alignment scans sent to find the left and the right mark's top edge.
    pub top_edge_scans: [u32; 2],
}

/// The second scan of a row that had a patch without readings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowRescan {
    /// Its head speed, slower than the row's.
    pub head_speed: HeadSpeed,
    /// Readings missing from it, estimated from the gaps between readings.
    pub readings_missing: u32,
    /// Patches of the row taken from it (those averaged from more readings, or as many
    /// with fewer trimmed).
    pub patches_taken: usize,
}

/// What happened in one row.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RowInfo {
    /// The Y offset added to the chart mapping before the row (rows 1 and on); after a
    /// failed alignment, the offset found beyond its limit.
    pub offset_y: Option<Millimetres>,
    /// The X offset added before the row (even rows from row 2); after a failed
    /// alignment, the offset found beyond its limit.
    pub offset_x: Option<Millimetres>,
    /// Instrument Y where the row's scan started, mm.
    pub scan_start_y: Option<Millimetres>,
    /// Whether the X travel limit shortened the row's run-up (left to right rows).
    pub runup_shortened: bool,
    /// Readings missing from the row's first scan, estimated from the gaps between
    /// readings.
    pub readings_missing: u32,
    /// The row's second scan, if it had one.
    pub rescan: Option<RowRescan>,
}

/// How many readings the patches of a read were averaged from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReadingsPerPatch {
    /// The fewest of any real patch.
    pub min: u32,
    /// The most.
    pub max: u32,
    /// The mean over the real patches.
    pub mean: f64,
}

/// The diagnostics of a page read. Filled in as the read goes on, so after a failed read
/// it holds what was found up to the failure.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReadInfo {
    /// Rows (steps) of the chart read.
    pub rows: usize,
    /// Columns (passes) of the chart read.
    pub cols: usize,
    /// `AF`: alignment scan record positions are in 1/AF tick.
    pub alignment_divisor: Option<u8>,
    /// The nominal X offset before the alignment: -(plaque X in mm + 122 mm).
    pub nominal_offset_x: Option<Millimetres>,
    /// Where the page alignment found the chart.
    pub chart_found: Option<ChartFound>,
    /// The alignment scans sent to find the left and the right mark's top edge: also
    /// after an alignment that failed (as [`ChartFound::top_edge_scans`] once found).
    pub top_edge_scans: [u32; 2],
    /// The run-out of the forward-offset scans, once they were started: also after an
    /// alignment that failed there.
    pub forward_offset_runout: Option<XTicks>,
    /// The rows' head speed; `None` before it is set, or if the instrument reported an
    /// `HS` outside 50..=1000 ticks/s after a row's scan.
    pub head_speed: Option<HeadSpeed>,
    /// Each row started, in order.
    pub row_info: Vec<RowInfo>,
    /// How many readings the patches were averaged from (a read that succeeded).
    pub readings: Option<ReadingsPerPatch>,
    /// What the calibrations found.
    pub calibration: CalibrationInfo,
    /// How long the read took, on the driver's clock, from the start of the page read
    /// (after the grip) to its end (before the sheet's release).
    pub duration: Duration,
}

impl ReadInfo {
    /// The diagnostics of a read of `chart` that has not started.
    pub(crate) fn new(chart: &Chart) -> Self {
        Self { rows: chart.rows(), cols: chart.cols(), ..Self::default() }
    }

    /// Rows scanned a second time.
    #[must_use]
    pub fn rows_rescanned(&self) -> usize {
        self.row_info.iter().filter(|row| row.rescan.is_some()).count()
    }

    /// Rows whose first scan had readings missing.
    #[must_use]
    pub fn rows_with_gaps(&self) -> usize {
        self.row_info.iter().filter(|row| row.readings_missing > 0).count()
    }

    /// Rescans with readings missing.
    #[must_use]
    pub fn rescans_with_gaps(&self) -> usize {
        self.row_info
            .iter()
            .filter(|row| row.rescan.is_some_and(|rescan| rescan.readings_missing > 0))
            .count()
    }

    /// Left to right rows whose run-up the X travel limit shortened.
    #[must_use]
    pub fn runups_shortened(&self) -> usize {
        self.row_info.iter().filter(|row| row.runup_shortened).count()
    }

    /// The head speed of the last rescan.
    #[must_use]
    pub fn rescan_head_speed(&self) -> Option<HeadSpeed> {
        self.row_info.iter().rev().find_map(|row| row.rescan.map(|rescan| rescan.head_speed))
    }
}

impl ReadingsPerPatch {
    /// The summary over `patches`, `None` for none.
    pub(crate) fn of(patches: &[Patch]) -> Option<Self> {
        let used = patches.iter().map(|patch| patch.readings.used);
        let min = used.clone().min()?;
        let max = used.clone().max()?;
        let sum: f64 = used.map(f64::from).sum();
        Some(Self { min, max, mean: sum / patches.len() as f64 })
    }
}

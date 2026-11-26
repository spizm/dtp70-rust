//! Sheets: how a chart's patches are split over pages, and the grid each
//! page is read with.

use dtp70::ChartGrid;

/// One sheet (one page) of a chart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sheet {
    /// Passes (columns) on the sheet.
    pub pass_count: usize,
    /// Real patches on the sheet.
    pub patch_count: usize,
    /// Position in the chart's reading order of the sheet's first patch.
    pub first_patch: usize,
    /// Chart-wide index of the sheet's first pass.
    pub first_pass: usize,
    /// The grid the sheet is read with, as the driver is asked to read it: its
    /// passes and steps, its real patches (`passes * steps`, fewer on a
    /// part-filled last sheet) and the chart's origin and increments. Patch `i`
    /// of a sheet is the cell of row `i % steps` and column `i / steps` (pass
    /// major). The passes are not staggered: the pass offset is zero.
    pub grid: ChartGrid,
}

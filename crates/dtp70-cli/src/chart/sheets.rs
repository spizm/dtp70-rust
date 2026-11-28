//! Sheets: how a chart's patches are split over pages, and the grid each
//! page is read with.

use dtp70::{ChartAlignment, ChartGrid, Tolerances};

/// One sheet (one page) of a chart.
#[derive(Debug, Clone, PartialEq)]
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
    /// What is printed beside the grid: bars, or for a chart without them
    /// (`DTP70_ALIGNMENT "PATCHES"`) the levels and margins the driver
    /// chooses its alignment from.
    pub alignment: ChartAlignment,
}

impl Sheet {
    /// The sheet's part of a chart's reading order (`first_patch` on,
    /// `patch_count` of them): its patch indexes in its cell order. Empty if
    /// `order` is too short.
    #[must_use]
    pub fn patches_in<'a>(&self, order: &'a [usize]) -> &'a [usize] {
        order.get(self.first_patch..self.first_patch + self.patch_count).unwrap_or_default()
    }

    /// The driver's check of the sheet's grid and alignment with
    /// `tolerances`, before the instrument is opened. Sends nothing.
    ///
    /// # Errors
    ///
    /// The first check that fails.
    pub fn check(&self, tolerances: &Tolerances) -> Result<dtp70::Chart, dtp70::ChartError> {
        dtp70::Chart::check(&self.grid, &self.alignment, tolerances)
    }

    /// Whether the sheet is printed with alignment bars.
    #[must_use]
    pub fn has_bars(&self) -> bool {
        matches!(self.alignment, ChartAlignment::Bars)
    }
}

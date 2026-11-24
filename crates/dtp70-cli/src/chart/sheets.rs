//! Sheets: how a chart's patches are split over pages, and the grid each
//! page is read with.

use dtp70::{ChartGrid, ChartPoint};

/// The grid of one sheet, as the instrument is asked to read it: a plain
/// description of passes (columns across the feed), steps (rows along it) and
/// where the first patch is.
///
/// All lengths are in mm in the device frame of `docs/chart-format.md`: `x`
/// from the centre line of the sheet as fed (positive to the right), `y` from
/// the leading edge. Patch `i` of a sheet is the cell of row `i % steps` and
/// column `i / steps` (pass major).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SheetGrid {
    /// Passes (columns) on the sheet.
    pub passes: usize,
    /// Steps (rows) in every pass.
    pub steps: usize,
    /// Real patches: `passes * steps`, fewer on a part-filled last sheet. The
    /// cells after them are padding.
    pub patch_count: usize,
    /// Centre of the first patch (pass 0, step 0), x, mm.
    pub origin_x_mm: f64,
    /// Centre of the first patch, y, mm.
    pub origin_y_mm: f64,
    /// Displacement from one pass to the next, x, mm.
    pub pass_increment_x_mm: f64,
    /// Displacement from one pass to the next, y, mm.
    pub pass_increment_y_mm: f64,
    /// Displacement from one step to the next, x, mm.
    pub step_increment_x_mm: f64,
    /// Displacement from one step to the next, y, mm.
    pub step_increment_y_mm: f64,
}

#[cfg(test)]
impl SheetGrid {
    /// The pass and step of the `index`th patch of the sheet. `None` if the
    /// grid has no steps. For tests of the cell order.
    pub(crate) fn cell_of(&self, index: usize) -> Option<GridCell> {
        (self.steps > 0).then(|| GridCell { pass: index / self.steps, step: index % self.steps })
    }
}

impl From<&SheetGrid> for ChartGrid {
    /// The grid as the driver is asked to read it. The passes are not
    /// staggered, so the pass offset is zero, as `chartread` passes it.
    fn from(grid: &SheetGrid) -> Self {
        Self {
            passes: grid.passes,
            steps: grid.steps,
            patch_count: grid.patch_count,
            origin: ChartPoint::new(grid.origin_x_mm, grid.origin_y_mm),
            pass_increment: ChartPoint::new(grid.pass_increment_x_mm, grid.pass_increment_y_mm),
            pass_offset: ChartPoint::new(0.0, 0.0),
            step_increment: ChartPoint::new(grid.step_increment_x_mm, grid.step_increment_y_mm),
        }
    }
}

impl From<SheetGrid> for ChartGrid {
    fn from(grid: SheetGrid) -> Self {
        Self::from(&grid)
    }
}

/// A cell of a sheet's grid, for tests of the cell order.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GridCell {
    /// The pass (column), counted from 0.
    pub(crate) pass: usize,
    /// The step (row), counted from 0.
    pub(crate) step: usize,
}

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
    /// The grid the sheet is read with.
    pub grid: SheetGrid,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_grid_converts_to_the_drivers_grid() {
        let grid = SheetGrid {
            passes: 14,
            steps: 6,
            patch_count: 84,
            origin_x_mm: -65.0,
            origin_y_mm: 165.0,
            pass_increment_x_mm: 10.0,
            pass_increment_y_mm: 0.5,
            step_increment_x_mm: 0.25,
            step_increment_y_mm: 10.0,
        };
        let driver = ChartGrid::from(&grid);
        assert_eq!((driver.passes, driver.steps, driver.patch_count), (14, 6, 84));
        let point = |point: ChartPoint| (point.x.get(), point.y.get());
        assert_eq!(point(driver.origin), (-65.0, 165.0));
        assert_eq!(point(driver.pass_increment), (10.0, 0.5));
        assert_eq!(point(driver.step_increment), (0.25, 10.0));
        assert_eq!(point(driver.pass_offset), (0.0, 0.0));
        assert_eq!(ChartGrid::from(grid), driver);
    }
}

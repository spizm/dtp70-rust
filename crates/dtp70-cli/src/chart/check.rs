//! The wrong-sheet check.
//!
//! All pages of a chart have the same layout, so the instrument cannot tell
//! them apart. After a sheet of a multi-sheet chart has been read, its
//! measured L* is correlated with the `.ti2`'s expected L* of every page at
//! the same positions, and compared with the pages already read, as
//! `chartread` does.
//!
//! Every sheet, of one page or many, is also checked for a misregistration:
//! its measured L* is correlated with the expected L* of the cell it was
//! read as, and of the cells one row and one column away. If a shifted
//! assignment fits clearly better, the sheet was likely read a row or a
//! column off, and a warning says so. The expected values of a chart made
//! from a `targen` patch set are rough (a correct read correlates 0.7 to
//! 0.99 with them), so the check compares assignments rather than judge one
//! correlation.

use super::Chart;
use crate::colorimetry::Xyz;

/// Pages with fewer patches in common than this give no verdict.
const MIN_PATCHES: usize = 10;

/// Another page has to correlate better by this much to be flagged.
const MARGIN: f64 = 0.05;

/// A mean |dL*| below this is the same page again.
const SAME_PAGE_MEAN_DL: f64 = 1.0;

/// A shifted assignment has to correlate better by this much to be flagged.
/// Read one row off, a chart's shifted correlation is near 1 and its own
/// near 0 or below; read correctly, the shifted ones stay far below the own.
const SHIFT_MARGIN: f64 = 0.2;

/// The shifts the misregistration check tries, (rows, columns): the
/// readings of cell (r, c) compared with the expected values of cell
/// (r + rows, c + columns).
const SHIFTS: [(isize, isize); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

/// The sheet's readings fit the expected values of the cells a row or a
/// column away better than those of the cells they were read as.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ShiftedSheet {
    /// Rows from the cells read as to the cells that fit best (positive:
    /// toward the trailing edge).
    pub(crate) rows: isize,
    /// Columns likewise (positive: to the right).
    pub(crate) columns: isize,
    /// L* correlation with the cells read as.
    pub(crate) own_correlation: f64,
    /// L* correlation with the shifted cells.
    pub(crate) shifted_correlation: f64,
}

impl std::fmt::Display for ShiftedSheet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let direction = match (self.rows, self.columns) {
            (1, _) => "one row toward the trailing edge",
            (-1, _) => "one row toward the leading edge",
            (_, 1) => "one column to the right",
            _ => "one column to the left",
        };
        write!(
            f,
            "the readings fit the chart's expected lightness {direction} (L* correlation \
             {:.3}) better than where they were read ({:.3}): the sheet may have been read one \
             row or column off - check how it was fed and where the chart puts its grid",
            self.shifted_correlation, self.own_correlation
        )
    }
}

/// The sheet correlates better with another page than with its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct OtherPage {
    /// The 0-based page the sheet looks like.
    pub(crate) page: usize,
    /// L* correlation with the page the sheet should be.
    pub(crate) own_correlation: f64,
    /// L* correlation with the best other page.
    pub(crate) best_correlation: f64,
}

/// The sheet repeats an earlier one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RepeatedSheet {
    /// The 0-based earlier sheet it repeats.
    pub(crate) sheet: usize,
    /// Mean |dL*| against that sheet.
    pub(crate) mean_delta_l: f64,
}

/// What [`Chart::check_sheet`] found.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct SheetCheck {
    /// Set if the sheet looks like another page.
    pub(crate) other_page: Option<OtherPage>,
    /// Set if the sheet repeats an earlier one.
    pub(crate) repeated_sheet: Option<RepeatedSheet>,
    /// Set if the sheet looks read a row or a column off. Only warned
    /// about: it does not make the check unclear.
    pub(crate) shifted: Option<ShiftedSheet>,
}

impl SheetCheck {
    /// Whether nothing is wrong with the sheet.
    #[must_use]
    pub(crate) fn is_clear(&self) -> bool {
        self.other_page.is_none() && self.repeated_sheet.is_none()
    }
}

/// Sums of a page's patches in common with the sheet.
#[derive(Default)]
struct Sums {
    count: usize,
    measured: f64,
    expected: f64,
    measured_squared: f64,
    expected_squared: f64,
    product: f64,
    delta_l: f64,
    repeated_count: usize,
}

impl Sums {
    /// Adds a pair of measured and expected L*.
    fn add(&mut self, measured: f64, expected: f64) {
        self.measured += measured;
        self.expected += expected;
        self.measured_squared += measured * measured;
        self.expected_squared += expected * expected;
        self.product += measured * expected;
        self.count += 1;
    }

    /// The correlation of measured and expected L*.
    fn correlation(&self) -> f64 {
        let n = self.count as f64;
        let denominator = ((self.measured_squared - self.measured * self.measured / n)
            * (self.expected_squared - self.expected * self.expected / n))
            .sqrt();
        if denominator > 0.0 {
            (self.product - self.measured * self.expected / n) / denominator
        } else {
            0.0
        }
    }
}

impl Chart {
    /// `chartread`'s wrong-sheet check for a sheet just read.
    ///
    /// The sheet's measured L* is correlated with the expected L* (from the
    /// `.ti2`'s XYZ) of every page at the same positions, and compared with
    /// the pages read before it. The sheet looks like another page if that
    /// page correlates better by 0.05 or more; it repeats an earlier page if
    /// their mean |dL*| is below 1 over at least 10 patches. Pages with fewer
    /// than 10 patches in common give no verdict.
    ///
    /// `measured` is the XYZ (percent) of the sheet's patches in the sheet's
    /// cell order. `earlier` gives the XYZ already read for a patch (by chart
    /// patch index), `None` if it has none.
    ///
    /// Nothing is flagged for a chart without expected XYZ or a sheet that
    /// does not exist, and no other page or repeat for a chart of one sheet.
    /// The misregistration check (see the module) runs on every sheet.
    #[must_use]
    pub(crate) fn check_sheet(
        &self,
        sheet: usize,
        measured: &[Xyz],
        earlier: impl Fn(usize) -> Option<Xyz>,
    ) -> SheetCheck {
        if !self.has_expected_xyz() || sheet >= self.sheets().len() {
            return SheetCheck::default();
        }
        let shifted = self.check_shift(sheet, measured);
        if self.sheets().len() < 2 {
            return SheetCheck { shifted, ..SheetCheck::default() };
        }
        let sheet_patch_count = self.sheets().get(sheet).map_or(0, |s| s.patch_count);
        let mut own_correlation = None;
        let mut best: Option<(usize, f64)> = None;
        let mut repeated: Option<RepeatedSheet> = None;
        for (page, page_sheet) in self.sheets().iter().enumerate() {
            let mut sums = Sums::default();
            let page_order = self.reading_order().get(page_sheet.first_patch..).unwrap_or_default();
            for (m, &patch_index) in measured.iter().take(sheet_patch_count).zip(page_order) {
                let Some(expected) = self.patches().get(patch_index).and_then(|p| p.expected_xyz)
                else {
                    continue;
                };
                let (m, e) = (m.lightness(), expected.lightness());
                sums.add(m, e);
                if page < sheet
                    && let Some(read) = earlier(patch_index)
                {
                    sums.delta_l += (m - read.lightness()).abs();
                    sums.repeated_count += 1;
                }
            }
            if sums.repeated_count >= MIN_PATCHES {
                let mean = sums.delta_l / sums.repeated_count as f64;
                if mean < SAME_PAGE_MEAN_DL && repeated.is_none_or(|r| mean < r.mean_delta_l) {
                    repeated = Some(RepeatedSheet { sheet: page, mean_delta_l: mean });
                }
            }
            if sums.count < MIN_PATCHES {
                continue;
            }
            let correlation = sums.correlation();
            if page == sheet {
                own_correlation = Some(correlation);
            }
            if best.is_none_or(|(_, b)| correlation > b) {
                best = Some((page, correlation));
            }
        }
        let other_page = match (own_correlation, best) {
            (Some(own), Some((page, best_correlation)))
                if page != sheet && best_correlation - own >= MARGIN =>
            {
                Some(OtherPage { page, own_correlation: own, best_correlation })
            }
            _ => None,
        };
        SheetCheck { other_page, repeated_sheet: repeated, shifted }
    }

    /// The misregistration check of sheet `sheet`, `measured` in the
    /// sheet's cell order: the shift whose L* correlation beats the own by
    /// [`SHIFT_MARGIN`] or more, the best of them, if any. A shift with
    /// fewer than [`MIN_PATCHES`] cells in common gives no verdict.
    fn check_shift(&self, sheet: usize, measured: &[Xyz]) -> Option<ShiftedSheet> {
        let steps = self.steps();
        let order = self.sheet_patch_indexes(sheet);
        let cells = order.len().min(measured.len());
        // L* once per cell: each is used by up to five correlations.
        let measured: Vec<f64> = measured.iter().take(cells).map(|xyz| xyz.lightness()).collect();
        let expected: Vec<Option<f64>> = order
            .iter()
            .take(cells)
            .map(|&index| self.patches().get(index)?.expected_xyz.map(Xyz::lightness))
            .collect();
        let correlation = |rows: isize, columns: isize| -> Option<f64> {
            let mut sums = Sums::default();
            for (cell, &reading) in measured.iter().enumerate() {
                let (row, column) = (cell % steps, cell / steps);
                let Some(row) = row.checked_add_signed(rows).filter(|&row| row < steps) else {
                    continue;
                };
                let Some(other) = column
                    .checked_add_signed(columns)
                    .and_then(|column| column.checked_mul(steps))
                    .and_then(|start| start.checked_add(row))
                    .filter(|&other| other < cells)
                else {
                    continue;
                };
                if let Some(&Some(expected)) = expected.get(other) {
                    sums.add(reading, expected);
                }
            }
            (sums.count >= MIN_PATCHES).then(|| sums.correlation())
        };
        let own_correlation = correlation(0, 0)?;
        SHIFTS
            .iter()
            .filter_map(|&(rows, columns)| {
                let shifted_correlation = correlation(rows, columns)?;
                (shifted_correlation - own_correlation >= SHIFT_MARGIN).then_some(ShiftedSheet {
                    rows,
                    columns,
                    own_correlation,
                    shifted_correlation,
                })
            })
            .max_by(|a, b| a.shifted_correlation.total_cmp(&b.shifted_correlation))
    }
}

//! The wrong-sheet check.
//!
//! All pages of a chart have the same layout, so the instrument cannot tell
//! them apart. After a sheet of a multi-sheet chart has been read, its
//! measured L* is correlated with the `.ti2`'s expected L* of every page at
//! the same positions, and compared with the pages already read, as
//! `chartread` does.

use super::Chart;
use crate::colorimetry::Xyz;

/// Pages with fewer patches in common than this give no verdict.
const MIN_PATCHES: usize = 10;

/// Another page has to correlate better by this much to be flagged.
const MARGIN: f64 = 0.05;

/// A mean |dL*| below this is the same page again.
const SAME_PAGE_MEAN_DL: f64 = 1.0;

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
    /// Nothing is flagged for a chart of one sheet, a chart without expected
    /// XYZ, or a sheet that does not exist.
    #[must_use]
    pub(crate) fn check_sheet(
        &self,
        sheet: usize,
        measured: &[Xyz],
        earlier: impl Fn(usize) -> Option<Xyz>,
    ) -> SheetCheck {
        if self.sheets().len() < 2 || !self.has_expected_xyz() || sheet >= self.sheets().len() {
            return SheetCheck::default();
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
                sums.measured += m;
                sums.expected += e;
                sums.measured_squared += m * m;
                sums.expected_squared += e * e;
                sums.product += m * e;
                sums.count += 1;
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
        SheetCheck { other_page, repeated_sheet: repeated }
    }
}

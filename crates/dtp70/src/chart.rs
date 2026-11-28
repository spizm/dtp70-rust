//! Chart geometry and its checks.
//!
//! A caller describes the chart of a sheet as a [`ChartGrid`], as the `XY_ORIGIN`,
//! `XY_PASS_INCREMENT` and `XY_STEP_INCREMENT` keywords of a `.ti2` made for the DTP70
//! give it. [`Chart`] is the geometry once it has passed the eleven checks; it can be
//! made in no other way.
//!
//! All lengths are mm in [`ChartFrame`]. A pass is a column of patches along the feed, a
//! step a row across it.
//!
//! The layout: a gapless grid of `cols` x `rows` patches, each the pitch's x wide and its
//! y high; an alignment bar one patch wide touching the grid on each side and spanning
//! every row, black beside even rows (0, 2, ...) and plain paper beside odd rows; a
//! leader of at least 30.5 mm above the grid and a trailer of at least 6.5 mm below it.
//! The first (black) segment of each bar is the mark the alignment looks for. The bars
//! are patch alignment columns: black and white patches alternating, the top one black,
//! each one grid row high, on both sides of the grid.
//!
//! The caller also says what is printed beside the grid ([`ChartAlignment`]). A chart
//! without bars has the same grid, leader and trailer; the alignment then uses edges of
//! the grid and between its patches, chosen from the levels the caller expects them to
//! read ([`PatchLayout`], module `patches`) in a twelfth check. Its checks 9 and 10 are
//! about the grid's own left and right edges. Either way the alignment reads the chart's
//! marks from module `marks`.
//!
//! Pure: no I/O.

mod marks;
mod patches;

#[cfg(test)]
pub(crate) use marks::bar_probes;
pub(crate) use marks::{FitAt, TopEdgeRule, XCheck};
pub use patches::{DARK_LEVEL, LEVEL_FLOOR, PatchLayout, ROW_EDGE_RATIO};
pub(crate) use patches::{PatchPlan, RowEdges};

use crate::error::{ChartError, PrintedEdges};
use crate::geometry::{ChartFrame, Offset, Point};
use crate::mechanism::{X_MAX, X_MIN};
use crate::options::Tolerances;
use crate::protocol::command::PLAQUE_NOMINAL_X;
use crate::units::{AxisY, Millimetres, ScaleFactors, XSubTicks, XTicks, YTicks};

/// Most rows (steps) of a chart.
pub const MAX_ROWS: usize = 300;

/// Most columns (passes) of a chart.
pub const MAX_COLS: usize = 300;

// The grid size check's message gives one limit for both.
const _: () = assert!(MAX_ROWS == MAX_COLS);

/// Smallest patch pitch on either axis, mm: the vendor's minimum patch width and height.
/// The vendor also asks for 10 mm patches to scan without per-row alignment marks; this
/// driver always aligns each row on the patch alignment columns, so 6 mm is accepted.
pub const MIN_PITCH: Millimetres = Millimetres::new(6.0);

/// Largest patch pitch on either axis, mm. A driver rule: the vendor documents no
/// largest patch size, and nothing in the driver's numerics depends on 20 mm.
pub const MAX_PITCH: Millimetres = Millimetres::new(20.0);

/// Smallest grid top y, the leader, mm: the vendor's minimum top margin (it recommends
/// 32 mm). The instrument keeps its grip on the sheet only while the paper reaches this
/// far, which the first row's scan needs.
pub const MIN_LEADER: Millimetres = Millimetres::new(30.5);

/// Paper the layout guarantees after the last row, mm. The Y ceiling of a read is the
/// grid bottom plus this. A driver rule: the vendor documents a bottom margin of 6.35 mm,
/// and this is 0.15 mm more.
pub const MIN_TRAILER: Millimetres = Millimetres::new(6.5);

/// Farthest from the leading edge the grid bottom plus the trailer may be, mm: the
/// longest sheet the instrument is documented to take (sheets are 139.7 to 381 mm long;
/// the vendor's lower 320 mm figure is for a target aligned once on a bar and scanned
/// without alignment of each row, which this driver never does). A guard: the sheet
/// length is not known to the driver, and without a limit a mistyped origin would make it
/// feed paper far beyond any sheet. Sheets longer than A4 (297 mm) have not been read on
/// the unit by this driver.
pub const MAX_SHEET_LENGTH: Millimetres = Millimetres::new(381.0);

/// Farthest a bar's outer edge may be from the centre line, mm: half the widest sheet
/// the instrument takes, 225 mm (the vendor's maximum sheet width; the minimum is
/// 88.9 mm). The sheet's real width is not known to the driver.
pub const MAX_HALF_WIDTH: Millimetres = Millimetres::new(112.5);

/// Tolerance of the zero and unit tests on the grid's arguments, mm.
const GEOMETRY_EPSILON: Millimetres = Millimetres::new(1e-3);

/// Diameter of the measuring spot, mm: a reading averages what lies within it.
pub(crate) const APERTURE: Millimetres = Millimetres::new(3.2);

/// Margin added to the measuring spot in the patch windows and the limits of the alignment
/// offsets, mm: a choice of the driver, not a property of the instrument (spot and margin
/// together 3.4 mm).
pub(crate) const APERTURE_MARGIN: Millimetres = Millimetres::new(0.2);

/// How far right of the white plaque the centre line of a sheet lies, mm (the instrument
/// feeds sheets centred; holds to about 0.5 mm on the unit).
pub(crate) const PLAQUE_TO_CENTRE: Millimetres = Millimetres::new(122.0);

/// A point in [`ChartFrame`].
pub type ChartPoint = Point<ChartFrame>;

/// A displacement in [`ChartFrame`], from one point to another.
pub type ChartOffset = Offset<ChartFrame>;

/// The chart of a sheet as a caller describes it (the short names the check messages use
/// in brackets). Nothing is checked until [`Chart::check`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChartGrid {
    /// Passes (columns) on the sheet, 1 to [`MAX_COLS`] (`pis`).
    pub passes: usize,
    /// Steps per pass (rows), 1 to [`MAX_ROWS`] (`sip`).
    pub steps: usize,
    /// Real patches, 1 to passes x steps, pass major: the cell of column `col` and row
    /// `row` is real if `col * steps + row < patch_count` (`npatch`). The others pad a
    /// part-filled last column and are left as paper.
    pub patch_count: usize,
    /// Centre of the first patch, pass 0 and step 0 (`ox`, `oy`).
    pub origin: ChartPoint,
    /// From one pass to the next: (the patch width, 6 to 20 mm; 0) (`ax`, `ay`).
    pub pass_increment: ChartOffset,
    /// Offset of odd patches of a staggered grid: must be (0, 0) (`aax`, `aay`).
    pub pass_offset: ChartOffset,
    /// From one step to the next: (0; the patch height, 6 to 20 mm) (`px`, `py`).
    pub step_increment: ChartOffset,
}

impl ChartGrid {
    /// Whether this is the unit grid, the placeholder for a chart without DTP70 geometry:
    /// origin (0, 0), pass increment (1, 0) and step increment (0, 1), each within
    /// [`GEOMETRY_EPSILON`].
    #[must_use]
    fn is_unit_grid(&self) -> bool {
        let near = |value: Millimetres, target: f64| {
            (value - Millimetres::new(target)).abs() < GEOMETRY_EPSILON
        };
        near(self.origin.x, 0.0)
            && near(self.origin.y, 0.0)
            && near(self.pass_increment.x, 1.0)
            && near(self.pass_increment.y, 0.0)
            && near(self.step_increment.x, 0.0)
            && near(self.step_increment.y, 1.0)
    }
}

/// The patch window of a row scan: the patch width less the measuring spot and its margin
/// and the `HeadSlowdown` and `PatchExclusion` tolerances. A chart whose window is not
/// above 0 cannot be read (check 11), and the row head speed is set from it.
#[must_use]
pub(crate) fn patch_window(patch_width: Millimetres, tolerances: &Tolerances) -> Millimetres {
    patch_width
        - (APERTURE + APERTURE_MARGIN)
        - tolerances.head_slowdown()
        - tolerances.patch_exclusion()
}

/// The error for a patch width that leaves no window for the readings.
pub(crate) const fn no_patch_window(patch_width: Millimetres, window: Millimetres) -> ChartError {
    ChartError::NoPatchWindow { patch_width, window, aperture: APERTURE, margin: APERTURE_MARGIN }
}

/// The nominal x of the sheet's centre line in instrument mm: the white plaque's head X
/// plus [`PLAQUE_TO_CENTRE`].
#[must_use]
pub(crate) fn nominal_centre_line_x(plaque_x: XTicks, scale: &ScaleFactors) -> Millimetres {
    scale.to_mm(plaque_x) + PLAQUE_TO_CENTRE
}

/// The cells of a chart's grid and which of them are real patches: `rows` x `cols`
/// cells, of which the first `patch_count` in pass-major order (column by column, each
/// column top to bottom) are real patches; the rest pad a part-filled last column and are
/// left as paper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PatchGrid {
    rows: usize,
    cols: usize,
    patch_count: usize,
}

impl PatchGrid {
    /// `rows` x `cols` cells, the first `patch_count` of them real. Not checked.
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn new(rows: usize, cols: usize, patch_count: usize) -> Self {
        Self { rows, cols, patch_count }
    }

    /// Rows (steps).
    #[must_use]
    pub const fn rows(self) -> usize {
        self.rows
    }

    /// Columns (passes).
    #[must_use]
    pub const fn cols(self) -> usize {
        self.cols
    }

    /// Real patches.
    #[must_use]
    pub const fn patch_count(self) -> usize {
        self.patch_count
    }

    /// The pass-major index of the real patch in `row` and `col` (`col * rows + row`),
    /// or `None` for a padding cell or a cell outside the grid.
    #[must_use]
    pub fn index(self, row: usize, col: usize) -> Option<usize> {
        if row >= self.rows || col >= self.cols {
            return None;
        }
        col.checked_mul(self.rows)
            .and_then(|start| start.checked_add(row))
            .filter(|&index| index < self.patch_count)
    }

    /// Whether the cell in `row` and `col` is padding (or outside the grid).
    #[must_use]
    pub fn is_padding(self, row: usize, col: usize) -> bool {
        self.index(row, col).is_none()
    }

    /// The cells of the real patches as (row, col), in pass-major order: the cell of
    /// patch `i` is the `i`th.
    pub fn patch_cells(self) -> impl Iterator<Item = (usize, usize)> {
        (0..self.cols)
            .flat_map(move |col| (0..self.rows).map(move |row| (row, col)))
            .take(self.patch_count)
    }
}

/// What is printed beside a chart's grid, as the caller describes it.
#[derive(Debug, Clone, PartialEq)]
pub enum ChartAlignment {
    /// An alignment bar on each side of the grid, as `dtp70 chart` lays it out.
    Bars,
    /// No bars: edges of the grid and between its patches stand in for them, chosen from
    /// this layout (check 12).
    Patches(PatchLayout),
}

/// What the alignment finds a checked chart by.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Alignment {
    /// An alignment bar on each side of the grid.
    Bars,
    /// No bars: the edges [`patches::plan`] chose.
    Patches(Box<PatchPlan>),
}

impl Alignment {
    /// What checks 9 and 10 take as the chart's outermost edges.
    const fn printed_edges(&self) -> PrintedEdges {
        match self {
            Self::Bars => PrintedEdges::Bars,
            Self::Patches(_) => PrintedEdges::Grid,
        }
    }
}

/// A chart geometry that passed the checks.
///
/// The layout has no gaps, so a patch is as wide as the pass pitch, and each alignment
/// bar is as wide as a patch: the pitch's x is the bar width too. A chart without bars
/// has the same geometry with the bars left out: its rows still start and end half a
/// pitch outside the grid.
#[derive(Debug, Clone, PartialEq)]
pub struct Chart {
    grid: PatchGrid,
    /// The pitch across the feed (x) and along it (y).
    pitch: ChartOffset,
    /// The grid's top-left corner.
    top_left: ChartPoint,
    /// Bars, or the patch edges that stand in for them.
    alignment: Alignment,
}

impl Chart {
    /// Checks a grid, with what is printed beside it, before the instrument is
    /// initialised: the unit grid, then checks 1 to 9 and 11 in order (check 10 needs the
    /// scale factors and is skipped), then check 12 for a chart without bars: the choice
    /// of the edges that stand in for the bars (see [`PatchLayout`]). Sends nothing.
    ///
    /// # Errors
    ///
    /// [`ChartError::NoGeometry`] for the placeholder unit grid; otherwise the first check
    /// that fails; for check 12 [`ChartError::PatchLayoutSize`],
    /// [`ChartError::NoTopEdgePatch`], [`ChartError::NoXOrigin`] or
    /// [`ChartError::NoRowEdge`].
    pub fn check(
        grid: &ChartGrid,
        alignment: &ChartAlignment,
        tolerances: &Tolerances,
    ) -> Result<Self, ChartError> {
        Self::validate(grid, alignment, tolerances, None)
    }

    /// [`Chart::check`] for a read with the instrument's scale factors: checks 1 to 12 in
    /// order. Sends nothing.
    ///
    /// # Errors
    ///
    /// As [`Chart::check`], and check 10's.
    pub fn check_for_instrument(
        grid: &ChartGrid,
        alignment: &ChartAlignment,
        tolerances: &Tolerances,
        scale: &ScaleFactors,
    ) -> Result<Self, ChartError> {
        Self::validate(grid, alignment, tolerances, Some(scale))
    }

    /// The unit grid, then checks 1 to 11 in order (check 10 only with `scale`), then
    /// check 12 for a chart without bars. Check 1 comes first so that no later comparison
    /// sees a NaN or an infinity. The patch plan of check 12 is made first, so that the
    /// chart is made with its alignment; its error is reported after the other checks.
    pub(crate) fn validate(
        grid: &ChartGrid,
        alignment: &ChartAlignment,
        tolerances: &Tolerances,
        scale: Option<&ScaleFactors>,
    ) -> Result<Self, ChartError> {
        if grid.is_unit_grid() {
            return Err(ChartError::NoGeometry);
        }
        let patch_grid =
            PatchGrid { rows: grid.steps, cols: grid.passes, patch_count: grid.patch_count };
        // The plan only reads the layout against the grid's sizes: it needs no other check
        // passed first. A chart whose plan failed is never returned, so the empty plan it
        // is made with in that case is never read.
        let (alignment, plan_error) = match alignment {
            ChartAlignment::Bars => (Alignment::Bars, None),
            ChartAlignment::Patches(layout) => {
                match patches::plan(patch_grid, grid.pass_increment.x, layout) {
                    Ok(plan) => (Alignment::Patches(Box::new(plan)), None),
                    Err(error) => (Alignment::Patches(Box::default()), Some(error)),
                }
            }
        };
        let chart = Self {
            grid: patch_grid,
            pitch: ChartOffset::from_xy(grid.pass_increment.x, grid.step_increment.y),
            top_left: ChartPoint::from_xy(
                grid.origin.x - grid.pass_increment.x / 2.0,
                grid.origin.y - grid.step_increment.y / 2.0,
            ),
            alignment,
        };

        // 1. Every length finite.
        let lengths = [
            grid.origin.x,
            grid.origin.y,
            grid.pass_increment.x,
            grid.pass_increment.y,
            grid.pass_offset.x,
            grid.pass_offset.y,
            grid.step_increment.x,
            grid.step_increment.y,
        ];
        if !lengths.iter().all(|length| length.get().is_finite()) {
            return Err(ChartError::NotFinite);
        }

        // 2. No rotation, no staggered (hexagonal) grid.
        let off_zero = |length: Millimetres| length.abs() > GEOMETRY_EPSILON;
        if off_zero(grid.pass_increment.y)
            || off_zero(grid.step_increment.x)
            || off_zero(grid.pass_offset.x)
            || off_zero(grid.pass_offset.y)
        {
            return Err(ChartError::RotatedOrStaggered);
        }

        // 3. Columns and rows.
        if !(1..=MAX_COLS).contains(&grid.passes) || !(1..=MAX_ROWS).contains(&grid.steps) {
            return Err(ChartError::GridSize {
                passes: grid.passes,
                steps: grid.steps,
                max: MAX_COLS,
            });
        }

        // 4. Real patches (passes x steps is at most 90000 after check 3).
        let cells = grid.passes.saturating_mul(grid.steps);
        if !(1..=cells).contains(&grid.patch_count) {
            return Err(ChartError::PatchCount { patch_count: grid.patch_count, cells });
        }

        // 5. and 6. Patch pitch across and along the feed.
        let pitch_in_range = |pitch: Millimetres| (MIN_PITCH..=MAX_PITCH).contains(&pitch);
        if !pitch_in_range(grid.pass_increment.x) {
            return Err(ChartError::PassPitch {
                pitch: grid.pass_increment.x,
                min: MIN_PITCH,
                max: MAX_PITCH,
            });
        }
        if !pitch_in_range(grid.step_increment.y) {
            return Err(ChartError::StepPitch {
                pitch: grid.step_increment.y,
                min: MIN_PITCH,
                max: MAX_PITCH,
            });
        }

        // 7. Leader.
        if chart.top_y() < MIN_LEADER {
            return Err(ChartError::LeaderTooShort { top: chart.top_y(), min: MIN_LEADER });
        }

        // 8. Grid bottom plus trailer within the longest sheet (the sum the Y ceiling is
        // taken from).
        if chart.bottom_with_trailer() > MAX_SHEET_LENGTH {
            return Err(ChartError::LongerThanSheet {
                end: chart.bottom_with_trailer(),
                trailer: MIN_TRAILER,
                max: MAX_SHEET_LENGTH,
            });
        }

        // 9. Both bars' outer edges (without bars, the grid's edges) within half the
        // widest sheet.
        let (left, right) = chart.outer_edges_from(Millimetres::new(0.0));
        if left < -MAX_HALF_WIDTH || right > MAX_HALF_WIDTH {
            let edges = chart.alignment.printed_edges();
            return Err(ChartError::WiderThanSheet { edges, left, right, max: MAX_HALF_WIDTH });
        }

        // 10. and 11.
        chart.check_with(tolerances, scale)?;

        // 12. Without bars: the edges that stand in for them.
        match plan_error {
            Some(error) => Err(error),
            None => Ok(chart),
        }
    }

    /// Checks 10 (only with `scale`) and 11 again, for a chart checked earlier: with the
    /// instrument's scale factors and the tolerances in force when it is read. Sends
    /// nothing.
    ///
    /// # Errors
    ///
    /// [`ChartError::OutsideHeadTravel`] or [`ChartError::NoPatchWindow`].
    pub fn check_with(
        &self,
        tolerances: &Tolerances,
        scale: Option<&ScaleFactors>,
    ) -> Result<(), ChartError> {
        // 10. The bars' outer edges (without bars, the grid's edges), at the nominal
        // position (centre line at the plaque's X plus 122 mm, the plaque at its nominal
        // X), within the head's X range.
        if let Some(scale) = scale {
            let centre_line = nominal_centre_line_x(PLAQUE_NOMINAL_X, scale);
            let (left, right) = self.outer_edges_from(centre_line);
            let left: XSubTicks = scale.to_ticks(left);
            let right: XSubTicks = scale.to_ticks(right);
            if left < XSubTicks::from(X_MIN) || right > XSubTicks::from(X_MAX) {
                return Err(ChartError::OutsideHeadTravel {
                    edges: self.alignment.printed_edges(),
                    left,
                    right,
                    min_x: X_MIN,
                    max_x: X_MAX,
                });
            }
        }

        // 11. The patch leaves a window for the readings.
        let window = patch_window(self.pitch_x(), tolerances);
        if window.get() <= 0.0 {
            return Err(no_patch_window(self.pitch_x(), window));
        }
        Ok(())
    }

    /// Whether the chart has alignment bars: checked with [`ChartAlignment::Bars`].
    #[must_use]
    pub const fn has_bars(&self) -> bool {
        matches!(self.alignment, Alignment::Bars)
    }

    /// The centre of column `col`, chart x.
    #[must_use]
    fn column_centre_x(&self, col: usize) -> Millimetres {
        self.left_x() + self.pitch_x() * col as f64 + self.pitch_x() / 2.0
    }

    /// The edge the X origin and the X checks before rows are taken from: the left bar's
    /// outer edge, or without bars the grid's left edge.
    #[must_use]
    fn x_reference_edge(&self) -> Millimetres {
        match self.alignment {
            Alignment::Bars => self.left_bar_outer_x(),
            Alignment::Patches(_) => self.left_x(),
        }
    }

    /// The cells of the grid and which of them are real patches.
    #[must_use]
    pub const fn grid(&self) -> PatchGrid {
        self.grid
    }

    /// Columns (passes).
    #[must_use]
    pub const fn cols(&self) -> usize {
        self.grid.cols
    }

    /// Rows (steps).
    #[must_use]
    pub const fn rows(&self) -> usize {
        self.grid.rows
    }

    /// Real patches: the cells of a part-filled last column beyond it are padding.
    #[must_use]
    pub const fn patch_count(&self) -> usize {
        self.grid.patch_count
    }

    /// The pitch: x across the feed (the patch width and the bar width), y along it (the
    /// patch height).
    #[must_use]
    pub const fn pitch(&self) -> ChartOffset {
        self.pitch
    }

    /// Pitch across the feed: the patch width and the bar width.
    #[must_use]
    pub const fn pitch_x(&self) -> Millimetres {
        self.pitch.x
    }

    /// Pitch along the feed: the patch height.
    #[must_use]
    pub const fn pitch_y(&self) -> Millimetres {
        self.pitch.y
    }

    /// The grid's top-left corner: x its left edge, y its top edge.
    #[must_use]
    pub const fn top_left(&self) -> ChartPoint {
        self.top_left
    }

    /// The grid's left edge, x.
    #[must_use]
    pub const fn left_x(&self) -> Millimetres {
        self.top_left.x
    }

    /// The grid's top edge, y: where both marks start.
    #[must_use]
    pub const fn top_y(&self) -> Millimetres {
        self.top_left.y
    }

    // The bar layout across the feed. Each bar is one pitch wide and touches the grid.
    // `origin_x` is the x of the sheet's centre line in the frame of the result: 0 for
    // chart mm, the nominal head X in mm for check 10. The sums are kept in this order so
    // that the checks and the page read compute the same values.

    fn left_bar_outer_x_from(&self, origin_x: Millimetres) -> Millimetres {
        origin_x + self.left_x() - self.pitch_x()
    }

    fn right_bar_inner_x_from(&self, origin_x: Millimetres) -> Millimetres {
        origin_x + self.left_x() + self.pitch_x() * self.grid.cols as f64
    }

    fn right_bar_outer_x_from(&self, origin_x: Millimetres) -> Millimetres {
        self.right_bar_inner_x_from(origin_x) + self.pitch_x()
    }

    /// The left and right edges of what is printed across the feed: the bars' outer
    /// edges, or without bars the grid's edges.
    fn outer_edges_from(&self, origin_x: Millimetres) -> (Millimetres, Millimetres) {
        match self.alignment.printed_edges() {
            PrintedEdges::Bars => {
                (self.left_bar_outer_x_from(origin_x), self.right_bar_outer_x_from(origin_x))
            }
            PrintedEdges::Grid => (origin_x + self.left_x(), self.right_bar_inner_x_from(origin_x)),
        }
    }

    /// The left bar's outer (left) edge: the left mark's left edge.
    #[must_use]
    pub fn left_bar_outer_x(&self) -> Millimetres {
        self.left_bar_outer_x_from(Millimetres::new(0.0))
    }

    /// The right bar's inner (left) edge, where the grid ends: the right mark's left
    /// edge.
    #[must_use]
    pub fn right_bar_inner_x(&self) -> Millimetres {
        self.right_bar_inner_x_from(Millimetres::new(0.0))
    }

    /// The left bar's centre, where row 0 starts.
    #[must_use]
    pub fn left_bar_centre_x(&self) -> Millimetres {
        self.left_x() - self.pitch_x() / 2.0
    }

    /// From the left bar's centre to the right bar's: a row's length.
    #[must_use]
    pub fn bar_centre_spacing(&self) -> Millimetres {
        self.pitch_x() * self.grid.cols as f64 + self.pitch_x()
    }

    /// How far from the leading edge the chart's paper must reach: the grid bottom plus
    /// the [`MIN_TRAILER`] trailer. At most [`MAX_SHEET_LENGTH`] (check 8).
    #[must_use]
    pub fn bottom_with_trailer(&self) -> Millimetres {
        self.top_y() + self.pitch_y() * self.grid.rows as f64 + MIN_TRAILER
    }

    /// The Y ceiling of a read of this chart: [`Self::bottom_with_trailer`] in whole Y
    /// ticks, rounded down. No move or scan may end beyond it. Instrument Y reads 0.8 to
    /// 2.3 mm more than paper y, so it stays 4 mm or more inside the paper. At most 3609
    /// ticks with the unit's scale, and at most 7216 with the smallest accepted.
    #[must_use]
    pub fn y_ceiling(&self, scale: &ScaleFactors) -> YTicks {
        let ticks = scale.to_ticks::<AxisY>(self.bottom_with_trailer()).get().floor();
        // Check 8 keeps the sum at most 381 mm, and the smallest accepted Y scale is raw
        // 1730 (1730 / 32768 mm per tick, the first whole raw value at or above half the
        // nominal 0.10556), so the count is at most 381 * 32768 / 1730 = 7216.6, floored
        // to 7216. That fits an i32; the cast saturates in any case.
        #[expect(
            clippy::cast_possible_truncation,
            reason = "at most 7216 by check 8 and the smallest accepted Y scale"
        )]
        YTicks::new(ticks as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::Tolerance;
    use crate::test_support::{letter_grid, unit_scale};
    use crate::units::XTicks;

    /// A grid from its eleven numbers, in the order of the fields.
    #[expect(clippy::too_many_arguments, reason = "the grid's numbers, for the tables")]
    fn grid(
        passes: usize,
        steps: usize,
        patch_count: usize,
        ox: f64,
        oy: f64,
        ax: f64,
        ay: f64,
        aax: f64,
        aay: f64,
        px: f64,
        py: f64,
    ) -> ChartGrid {
        ChartGrid {
            passes,
            steps,
            patch_count,
            origin: ChartPoint::new(ox, oy),
            pass_increment: ChartOffset::new(ax, ay),
            pass_offset: ChartOffset::new(aax, aay),
            step_increment: ChartOffset::new(px, py),
        }
    }

    fn check(grid: &ChartGrid) -> Result<Chart, ChartError> {
        Chart::check_for_instrument(
            grid,
            &ChartAlignment::Bars,
            &Tolerances::default(),
            &unit_scale(),
        )
    }

    #[test]
    fn the_letter_calibration_sheet() {
        // The geometry that follows from the grid.
        let chart = check(&letter_grid()).unwrap();
        assert_eq!((chart.cols(), chart.rows(), chart.patch_count()), (14, 6, 84));
        assert_eq!(chart.top_left(), ChartPoint::new(-70.0, 160.0));
        assert_eq!(chart.pitch(), ChartOffset::new(10.0, 10.0));
        assert_eq!(chart.left_bar_outer_x(), Millimetres::new(-80.0));
        assert_eq!(chart.right_bar_inner_x(), Millimetres::new(70.0));
        assert_eq!(chart.right_bar_outer_x_from(Millimetres::new(0.0)), Millimetres::new(80.0));
        assert_eq!(chart.left_bar_centre_x(), Millimetres::new(-75.0));
        assert_eq!(chart.bar_centre_spacing(), Millimetres::new(150.0));
        assert_eq!(chart.bottom_with_trailer(), Millimetres::new(226.5));
        // floor((160 + 6 x 10 + 6.5) / 0.10556) = 2145 ticks.
        assert_eq!(chart.y_ceiling(&unit_scale()), YTicks::new(2145));
        // The outer edges at the nominal position: 199.9 and 839.4 ticks.
        let centre = nominal_centre_line_x(XTicks::new(32), &unit_scale()).get();
        assert!((centre - 130.006).abs() < 0.001);
        let scale = unit_scale();
        assert!(((centre - 80.0) / scale.x_mm_per_tick() - 199.9).abs() < 0.05);
        assert!(((centre + 80.0) / scale.x_mm_per_tick() - 839.4).abs() < 0.05);
        // Without the scale (before the initialisation) the same chart passes.
        assert_eq!(
            Chart::check(&letter_grid(), &ChartAlignment::Bars, &Tolerances::default()).unwrap(),
            chart
        );
    }

    #[test]
    fn the_printed_layouts_are_accepted() {
        // Printed layouts (patch 10 mm unless stated), among them the charts read on the
        // unit, with their Y ceilings at the unit's scale.
        for (what, grid, ceiling) in [
            (
                "Letter 17 x 22",
                grid(17, 22, 374, -82.95, 47.7, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                2550,
            ),
            ("A4 17 x 24", grid(17, 24, 408, -80.0, 46.5, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0), 2728),
            ("Letter -a 2", grid(7, 11, 77, -60.0, 52.7, 20.0, 0.0, 0.0, 0.0, 0.0, 20.0), 2550),
            (
                "Letter 16 x 22",
                grid(16, 22, 352, -81.475, 47.7, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                2550,
            ),
            (
                "its 3 pass sheet",
                grid(3, 22, 48, -81.475, 47.7, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                2550,
            ),
            ("7 pass 20 mm", grid(7, 11, 77, -63.975, 52.7, 20.0, 0.0, 0.0, 0.0, 0.0, 20.0), 2550),
            ("8 pass Letter", grid(8, 22, 176, -82.95, 47.7, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0), 2550),
            ("calibration sheet", letter_grid(), 2145),
        ] {
            let chart = check(&grid).unwrap_or_else(|error| panic!("{what}: {error}"));
            assert_eq!(chart.y_ceiling(&unit_scale()), YTicks::new(ceiling), "{what}");
        }
        // Letter 17 x 22: bars -97.95 .. -87.95 and 82.05 .. 92.05.
        let chart =
            check(&grid(17, 22, 374, -82.95, 47.7, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0)).unwrap();
        assert!((chart.left_bar_outer_x().get() + 97.95).abs() < 1e-9);
        assert!((chart.right_bar_inner_x().get() - 82.05).abs() < 1e-9);
        assert!((chart.right_bar_outer_x_from(Millimetres::new(0.0)).get() - 92.05).abs() < 1e-9);
    }

    #[test]
    fn the_unit_grid_has_no_geometry() {
        // The unit grid: origin (0, 0), increments of 1 mm.
        let unit = grid(14, 6, 84, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0);
        assert_eq!(check(&unit), Err(ChartError::NoGeometry));
        assert_eq!(
            Chart::check(&unit, &ChartAlignment::Bars, &Tolerances::default()),
            Err(ChartError::NoGeometry)
        );
        assert_eq!(
            ChartError::NoGeometry.to_string(),
            "The chart file has no DTP70 geometry: use a chart made for the DTP70"
        );
        // Within 0.001 mm; the pass offset is not part of the test.
        let near = grid(14, 6, 84, 0.0009, -0.0009, 1.0009, 0.0, 5.0, 0.0, 0.0, 0.9991);
        assert_eq!(check(&near), Err(ChartError::NoGeometry));
        let off = grid(14, 6, 84, 0.0011, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0);
        assert_ne!(check(&off), Err(ChartError::NoGeometry));
    }

    /// The reason text of a check, the part after the common prefix.
    fn reason(error: &ChartError) -> String {
        let text = error.to_string();
        let prefix = "DTP70 chart geometry invalid or doesn't fit the instrument: ";
        assert!(text.starts_with(prefix), "{text}");
        text[prefix.len()..].to_owned()
    }

    const LONGER_THAN_SHEET: &str = "the grid bottom plus the 6.5 mm trailer is more than \
                                     381 mm from the leading edge (longer than the longest \
                                     sheet the DTP70 takes)";

    #[test]
    #[expect(clippy::too_many_lines, reason = "one case for every check, in order")]
    fn every_check_refuses() {
        // A grid each check refuses, and the start of its reason text.
        let nan = f64::NAN;
        let inf = f64::INFINITY;
        let cases: [(&str, ChartGrid, &str); 23] = [
            (
                "pitch 5 mm",
                grid(14, 6, 84, -62.5, 162.5, 5.0, 0.0, 0.0, 0.0, 0.0, 5.0),
                "the pass pitch (patch width) must be 6..20 mm",
            ),
            (
                "step pitch 21 mm",
                grid(14, 6, 84, -65.0, 170.5, 10.0, 0.0, 0.0, 0.0, 0.0, 21.0),
                "the step pitch (patch height) must be 6..20 mm",
            ),
            (
                "leader 25 mm",
                grid(14, 6, 84, -65.0, 30.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                "the leader (grid top) must be at least 30.5 mm",
            ),
            (
                "left bar beyond 112.5 mm",
                grid(14, 6, 84, -110.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                "an alignment bar's outer edge is more than 112.5 mm from the sheet's centre line",
            ),
            (
                "right bar beyond 112.5 mm",
                grid(14, 6, 84, -20.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                "an alignment bar's outer edge is more than 112.5 mm from the sheet's centre line",
            ),
            (
                "right bar beyond head X 940",
                grid(14, 6, 84, -35.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                "the alignment bars lie outside the head's X range (-10 .. 940 ticks)",
            ),
            (
                "rotated (ay)",
                grid(14, 6, 84, -65.0, 165.0, 10.0, 0.2, 0.0, 0.0, 0.0, 10.0),
                "the grid is rotated or staggered (ay, px, aax and aay must be 0)",
            ),
            (
                "rotated (px)",
                grid(14, 6, 84, -65.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.2, 10.0),
                "the grid is rotated or staggered (ay, px, aax and aay must be 0)",
            ),
            (
                "hex (aax, aay)",
                grid(14, 6, 84, -65.0, 165.0, 10.0, 0.0, 5.0, 5.0, 0.0, 10.0),
                "the grid is rotated or staggered (ay, px, aax and aay must be 0)",
            ),
            (
                "npatch 85 > 84",
                grid(14, 6, 85, -65.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                "npatch must be 1..passes * steps",
            ),
            (
                "npatch 0",
                grid(14, 6, 0, -65.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                "npatch must be 1..passes * steps",
            ),
            (
                "301 steps",
                grid(14, 301, 84, -65.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                "passes and steps must be 1..300",
            ),
            (
                "ox NaN",
                grid(14, 6, 84, nan, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                "a grid argument is not a finite number (NaN or infinite)",
            ),
            (
                "oy +Inf",
                grid(14, 6, 84, -65.0, inf, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                "a grid argument is not a finite number (NaN or infinite)",
            ),
            (
                "ax NaN",
                grid(14, 6, 84, -65.0, 165.0, nan, 0.0, 0.0, 0.0, 0.0, 10.0),
                "a grid argument is not a finite number (NaN or infinite)",
            ),
            (
                "ay NaN",
                grid(14, 6, 84, -65.0, 165.0, 10.0, nan, 0.0, 0.0, 0.0, 10.0),
                "a grid argument is not a finite number (NaN or infinite)",
            ),
            (
                "aax -Inf",
                grid(14, 6, 84, -65.0, 165.0, 10.0, 0.0, -inf, 0.0, 0.0, 10.0),
                "a grid argument is not a finite number (NaN or infinite)",
            ),
            (
                "aay NaN",
                grid(14, 6, 84, -65.0, 165.0, 10.0, 0.0, 0.0, nan, 0.0, 10.0),
                "a grid argument is not a finite number (NaN or infinite)",
            ),
            (
                "px NaN",
                grid(14, 6, 84, -65.0, 165.0, 10.0, 0.0, 0.0, 0.0, nan, 10.0),
                "a grid argument is not a finite number (NaN or infinite)",
            ),
            (
                "py +Inf",
                grid(14, 6, 84, -65.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, inf),
                "a grid argument is not a finite number (NaN or infinite)",
            ),
            (
                "grid bottom + 6.5 mm at 381.5 mm",
                grid(14, 6, 84, -65.0, 320.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                LONGER_THAN_SHEET,
            ),
            (
                "XY_ORIGIN y typed 1650",
                grid(14, 6, 84, -65.0, 1650.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                LONGER_THAN_SHEET,
            ),
            (
                "40 rows of 10 mm from 30.5 mm",
                grid(14, 40, 84, -65.0, 35.5, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0),
                LONGER_THAN_SHEET,
            ),
        ];
        for (what, grid, expected) in cases {
            let error = check(&grid).unwrap_err();
            assert!(reason(&error).starts_with(expected), "{what}: {error}");
            assert_ne!(error, ChartError::NoGeometry, "{what}");
        }
        // 301 passes, and a 5 mm pass pitch named in the reason.
        let mut wide = letter_grid();
        wide.passes = MAX_COLS + 1;
        assert_eq!(check(&wide), Err(ChartError::GridSize { passes: 301, steps: 6, max: 300 }));
        let mut narrow = letter_grid();
        narrow.pass_increment.x = Millimetres::new(5.0);
        assert!(reason(&check(&narrow).unwrap_err()).contains("pass pitch"));
    }

    #[test]
    fn refusals_name_the_values() {
        assert_eq!(
            check(&grid(14, 6, 84, -65.0, 30.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0))
                .unwrap_err()
                .to_string(),
            "DTP70 chart geometry invalid or doesn't fit the instrument: the leader (grid \
             top) must be at least 30.5 mm (the grid starts 25.0 mm from the leading edge)"
        );
        let error =
            check(&grid(14, 6, 84, -35.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0)).unwrap_err();
        let ChartError::OutsideHeadTravel { left, right, .. } = error else {
            panic!("{error:?}");
        };
        assert!(left.get() > -10.0 && right.get() > 940.0);
        assert!(error.to_string().ends_with("they reach 320 .. 959 ticks"), "{error}");
    }

    #[test]
    fn the_checks_run_in_order() {
        // Check 1 before any other: a NaN with every other check failing too.
        let all_bad = grid(301, 0, 0, f64::NAN, 10.0, 5.0, 1.0, 1.0, 1.0, 1.0, 5.0);
        assert_eq!(check(&all_bad), Err(ChartError::NotFinite));
        // Check 2 before 3, 3 before 4, 4 before 5.
        assert_eq!(
            check(&grid(301, 6, 0, -65.0, 165.0, 5.0, 1.0, 0.0, 0.0, 0.0, 10.0)),
            Err(ChartError::RotatedOrStaggered)
        );
        assert!(matches!(
            check(&grid(301, 6, 0, -65.0, 165.0, 5.0, 0.0, 0.0, 0.0, 0.0, 10.0)),
            Err(ChartError::GridSize { .. })
        ));
        assert!(matches!(
            check(&grid(14, 6, 0, -65.0, 165.0, 5.0, 0.0, 0.0, 0.0, 0.0, 10.0)),
            Err(ChartError::PatchCount { .. })
        ));
        // Check 9 before 10: both bars out of the head's range and beyond 112.5 mm.
        assert!(matches!(
            check(&grid(14, 6, 84, -20.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0)),
            Err(ChartError::WiderThanSheet { .. })
        ));
        // Check 10 before 11, and only with the scale.
        let mut tolerances = Tolerances::default();
        tolerances.set(Tolerance::HeadSlowdown, 3.0).unwrap();
        // 6 mm patches, the right bar's outer edge at 110 mm (959 ticks nominal).
        let narrow_far_right = grid(14, 6, 84, 23.0, 165.0, 6.0, 0.0, 0.0, 0.0, 0.0, 10.0);
        assert!(matches!(
            Chart::check_for_instrument(
                &narrow_far_right,
                &ChartAlignment::Bars,
                &tolerances,
                &unit_scale()
            ),
            Err(ChartError::OutsideHeadTravel { .. })
        ));
        assert!(matches!(
            Chart::check(&narrow_far_right, &ChartAlignment::Bars, &tolerances),
            Err(ChartError::NoPatchWindow { .. })
        ));
        // Check 12 after the others although its plan is made first: a chart without bars
        // whose layout does not fit its grid, with a leader too short, reports the leader;
        // with the leader right, the layout. Without bars, check 9 names the grid's edges.
        let short_leader = grid(14, 6, 84, -65.0, 30.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0);
        let wrong_size = ChartAlignment::Patches(PatchLayout::new(vec![Some(0.1); 3], vec![]));
        assert!(matches!(
            Chart::check(&short_leader, &wrong_size, &Tolerances::default()),
            Err(ChartError::LeaderTooShort { .. })
        ));
        assert!(matches!(
            Chart::check(&letter_grid(), &wrong_size, &Tolerances::default()),
            Err(ChartError::PatchLayoutSize { levels: 3, margins: 0, cells: 84, rows: 6 })
        ));
        let too_wide = grid(14, 6, 84, -20.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0);
        assert!(matches!(
            Chart::check(&too_wide, &wrong_size, &Tolerances::default()),
            Err(ChartError::WiderThanSheet { edges: PrintedEdges::Grid, .. })
        ));
    }

    #[test]
    fn check_10_needs_the_scale() {
        // The bars beyond head X 940 at the nominal position: refused only with SF.
        let far_right = grid(14, 6, 84, -35.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0);
        assert!(Chart::check(&far_right, &ChartAlignment::Bars, &Tolerances::default()).is_ok());
        assert!(matches!(check(&far_right), Err(ChartError::OutsideHeadTravel { .. })));
        // The right bar's outer edge at 105 mm is (130.006 + 105) / 0.25018 = 939.3
        // ticks, inside; at 105.3 mm it is 940.5, outside. (With check 9 passed the left
        // bar is always inside: the centre line is at least 126 mm right of X 0.)
        let inside = grid(14, 6, 84, -40.0, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0);
        assert!(check(&inside).is_ok());
        let outside = grid(14, 6, 84, -39.7, 165.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0);
        assert!(matches!(
            check(&outside),
            Err(ChartError::OutsideHeadTravel { right, .. }) if right.get() > 940.0
        ));
    }

    #[test]
    fn check_11_the_patch_window() {
        // 6 mm patches with HeadSlowdown 3 leave no window.
        let mut tolerances = Tolerances::default();
        tolerances.set(Tolerance::HeadSlowdown, 3.0).unwrap();
        let mut six = letter_grid();
        six.pass_increment.x = Millimetres::new(6.0);
        six.origin.x = Millimetres::new(-67.0);
        let error =
            Chart::check_for_instrument(&six, &ChartAlignment::Bars, &tolerances, &unit_scale())
                .unwrap_err();
        assert!(matches!(error, ChartError::NoPatchWindow { .. }));
        assert!(reason(&error).starts_with(
            "the patch width leaves no window for readings with the HeadSlowdown and \
             PatchExclusion tolerances (patch width - 3.2 mm spot - 0.2 mm margin - both must be \
             above 0)"
        ));
        // 10 mm patches leave 3.6 mm; with PatchExclusion as well, nothing.
        assert!(Chart::check(&letter_grid(), &ChartAlignment::Bars, &tolerances).is_ok());
        assert!((patch_window(Millimetres::new(10.0), &tolerances).get() - 3.6).abs() < 1e-12);
        tolerances.set(Tolerance::PatchExclusion, 3.6).unwrap();
        assert!(matches!(
            Chart::check(&letter_grid(), &ChartAlignment::Bars, &tolerances),
            Err(ChartError::NoPatchWindow { .. })
        ));
        // With the defaults every pitch check 5 accepts leaves a window.
        assert!(patch_window(MIN_PITCH, &Tolerances::default()).get() > 0.0);
    }

    #[test]
    fn the_sheet_length_limit() {
        // Grid bottom + 6.5 mm = 381.0 mm, the longest sheet the instrument takes, passes;
        // 381.1 mm is refused.
        let mut at_limit = letter_grid();
        at_limit.origin.y = Millimetres::new(319.5);
        let chart = check(&at_limit).unwrap();
        assert_eq!(chart.bottom_with_trailer(), Millimetres::new(381.0));
        // The ceiling at the limit: 381 / (3459 / 32768) = 3609.3 ticks.
        assert_eq!(chart.y_ceiling(&unit_scale()), YTicks::new(3609));
        // About 7220 with the smallest Y scale accepted: 381 / (1730 / 32768) = 7216.6.
        let smallest = ScaleFactors::from_raw(0x2006, 1730).unwrap();
        assert_eq!(chart.y_ceiling(&smallest), YTicks::new(7216));
        at_limit.origin.y = Millimetres::new(319.6);
        assert!(matches!(check(&at_limit), Err(ChartError::LongerThanSheet { .. })));
        // Just under and just over by a hundredth of a millimetre.
        at_limit.origin.y = Millimetres::new(319.49);
        assert!(check(&at_limit).is_ok());
        at_limit.origin.y = Millimetres::new(319.51);
        assert!(matches!(check(&at_limit), Err(ChartError::LongerThanSheet { .. })));
    }

    #[test]
    fn longer_than_a4_is_accepted() {
        // A chart whose paper must reach past A4 (297 mm) and Letter: the A4 layout of 17
        // passes with 33 rows instead of 25, grid top 32 mm, bottom plus trailer 368.5 mm.
        let long = grid(17, 33, 17 * 33, -80.0, 37.0, 10.0, 0.0, 0.0, 0.0, 0.0, 10.0);
        let chart = check(&long).unwrap();
        assert_eq!(chart.bottom_with_trailer(), Millimetres::new(368.5));
        // 368.5 / (3459 / 32768) = 3490.9 ticks, beyond an A4 sheet's 2813.
        assert_eq!(chart.y_ceiling(&unit_scale()), YTicks::new(3490));
    }

    #[test]
    fn padding_cells() {
        // A part-filled last column: 79 patches of 14 x 6, the last column holds row 0 only.
        let mut part = letter_grid();
        part.patch_count = 79;
        let grid = check(&part).unwrap().grid();
        assert_eq!(grid.index(0, 13), Some(78));
        assert!(!grid.is_padding(0, 13));
        assert!(grid.is_padding(1, 13));
        assert_eq!(grid.index(5, 12), Some(77));
        assert_eq!(grid.index(6, 0), None);
        assert_eq!(grid.index(0, 14), None);
        assert_eq!(grid.index(2, 1), Some(8));
        // The cells of the real patches, in pass-major order, are the inverse.
        let cells: Vec<(usize, usize)> = grid.patch_cells().collect();
        assert_eq!(cells.len(), 79);
        for (index, &(row, col)) in cells.iter().enumerate() {
            assert_eq!(grid.index(row, col), Some(index));
        }
        assert_eq!(cells[78], (0, 13));
    }
}

//! A chart without alignment bars: which edges of the grid and between its patches stand
//! in for the bars' marks.
//!
//! The caller gives each cell the level it expects the patch to read near 540 nm, the
//! alignment scans' wavelength, as reflectance relative to the paper (1 for paper, 0 for
//! a perfect black), and how much clear paper lies left of the grid beside each row
//! ([`PatchLayout`]). From them [`plan`] chooses, before anything is sent:
//!
//! - the **top-edge probes**: the centres of the cells of row 0 that are dark and whose
//!   cell in row 1 is clearly lighter, up to 8 in each half of the row, outermost first.
//!   The top edges of two of them give the rotation and translation, as the two marks do.
//!   The lighter cell below is what makes a probe safe: a top-edge scan must start
//!   brighter than its threshold (the edge rule `FallingFromBright`), and one
//!   that starts inside row 0, short of the paper above the grid, starts on the dark cell
//!   with only lighter cells after it, so it finds no edge rather than the boundary
//!   between rows 0 and 1 (which a darker cell below would give, the whole chart then
//!   read a row off);
//! - the **X origin**: the grid's left edge at row 0's centre line, scanned as the left
//!   mark's outer edge is. It needs the cells of row 0 within the scan's reach dark and
//!   the paper left of the grid clear over the scan's reach;
//! - for each row from row 1 on, the column whose boundary between the row and the one
//!   before it the **Y check** crosses: the column nearest the end the previous row
//!   finished at whose two cells differ enough;
//! - for each even row, whether the **X check** at the grid's left edge can be made: its
//!   first cell dark and the paper left of it clear for the spot.
//!
//! The levels are expectations, typically a chart's nominal values, so the rules keep a
//! margin from what the edge rule needs (a threshold halfway between the darkest and the
//! brightest record, and the darkest at most 2/3 of the brightest). Pure: no I/O.

use crate::chart::{APERTURE, APERTURE_MARGIN, PatchGrid};
use crate::error::{ChartError, ChartSide};
use crate::options::Tolerance;
use crate::units::Millimetres;

/// Highest level of a cell the alignment takes as dark against the paper. With the paper
/// in a scan, the edge threshold lies at least halfway between the darkest record and
/// the paper's level, 0.5 or more, so 0.4 leaves a margin of 0.1. A driver rule.
pub const DARK_LEVEL: f64 = 0.4;

/// A row boundary is used for the Y check if (lower + [`LEVEL_FLOOR`]) / (higher +
/// [`LEVEL_FLOOR`]) of its two cells' levels is at most this: twice the contrast the
/// edge rule needs (2/3). A driver rule.
pub const ROW_EDGE_RATIO: f64 = 0.5;

/// Added to both levels of a row boundary before their ratio is taken: the counts of a
/// black are not 0 (dark counts, gloss), so two dark cells differ less in counts than in
/// reflectance. A driver rule.
pub const LEVEL_FLOOR: f64 = 0.05;

/// Most top-edge probes in each half of row 0: the number of X positions the bar layout's
/// search tries per pass.
pub(crate) const MAX_PROBES: usize = 8;

/// What a caller knows about a chart without alignment bars beyond its grid.
#[derive(Debug, Clone, PartialEq)]
pub struct PatchLayout {
    /// Pass major, one per cell (the cell of column `col` and row `row` is
    /// `col * rows + row`): the level expected near 540 nm relative to the paper, `None`
    /// if not known. A cell without a level is never used for the alignment.
    levels: Vec<Option<f64>>,
    /// Per row: the clear paper left of the grid beside the row, mm.
    left_margins: Vec<Millimetres>,
}

impl PatchLayout {
    /// The layout from the cells' levels (pass major, `rows x cols` of them) and the clear
    /// paper left of the grid beside each row (`rows` of them). Checked against the grid
    /// by [`Chart::check_patches`](crate::Chart::check_patches).
    #[must_use]
    pub const fn new(levels: Vec<Option<f64>>, left_margins: Vec<Millimetres>) -> Self {
        Self { levels, left_margins }
    }

    /// The level of the cell at `row`, `col` of `grid`, if known and finite.
    fn level(&self, grid: PatchGrid, row: usize, col: usize) -> Option<f64> {
        let index = col.checked_mul(grid.rows())?.checked_add(row)?;
        self.levels.get(index).copied().flatten().filter(|level| level.is_finite())
    }

    /// Whether the cell at `row`, `col` is known to be dark.
    fn is_dark(&self, grid: PatchGrid, row: usize, col: usize) -> bool {
        self.level(grid, row, col).is_some_and(|level| level <= DARK_LEVEL)
    }

    /// The clear paper left of the grid beside `row`; none for a row outside the grid.
    fn left_margin(&self, row: usize) -> Millimetres {
        self.left_margins.get(row).copied().unwrap_or(Millimetres::new(0.0))
    }
}

/// The alignment of a chart without bars, as [`plan`] chose it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PatchPlan {
    /// The top-edge probes of the left half of row 0, outermost first: column centres,
    /// chart x.
    pub(crate) left_probes: Vec<Millimetres>,
    /// The top-edge probes of the right half, outermost first.
    pub(crate) right_probes: Vec<Millimetres>,
    /// The checks before row 1, 2, ...: entry `r - 1` for row `r`.
    pub(crate) rows: Vec<RowEdges>,
}

/// The alignment before a row of a chart without bars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RowEdges {
    /// The column whose boundary with the row before the Y check crosses.
    pub(crate) y_column: usize,
    /// Whether the X check at the grid's left edge is made (even rows only).
    pub(crate) x_check: bool,
}

/// Whether two levels differ enough for a row edge.
fn row_edge(a: f64, b: f64) -> bool {
    let (lower, higher) = if a <= b { (a, b) } else { (b, a) };
    (lower + LEVEL_FLOOR) <= ROW_EDGE_RATIO * (higher + LEVEL_FLOOR)
}

/// How far the X origin's scans reach on each side of the grid's left edge: half the
/// widest window `PatchOffset` allows plus half the spot. The plan holds for every
/// `PatchOffset` the driver accepts.
pub(crate) fn x_origin_reach() -> Millimetres {
    Millimetres::new(Tolerance::PatchOffset.range().1) + APERTURE / 2.0
}

/// Chooses the alignment of a barless chart of `grid` with `pitch_x` wide columns from
/// `layout`. Pure.
///
/// # Errors
///
/// [`ChartError::PatchLayoutSize`] if the layout does not have one level per cell and
/// one margin per row; [`ChartError::NoTopEdgePatch`] if a half of row 0 has no dark
/// cell with a clearly lighter cell below it; [`ChartError::NoXOrigin`] if the grid's left edge at row 0 cannot be scanned;
/// [`ChartError::NoRowEdge`] for the first row with no usable boundary.
pub(crate) fn plan(
    grid: PatchGrid,
    pitch_x: Millimetres,
    left_x: Millimetres,
    layout: &PatchLayout,
) -> Result<PatchPlan, ChartError> {
    let (rows, cols) = (grid.rows(), grid.cols());
    let cells = rows.saturating_mul(cols);
    if layout.levels.len() != cells || layout.left_margins.len() != rows {
        return Err(ChartError::PatchLayoutSize {
            levels: layout.levels.len(),
            margins: layout.left_margins.len(),
            cells,
            rows,
        });
    }
    let centre_x = |col: usize| left_x + pitch_x * col as f64 + pitch_x / 2.0;

    // The top-edge probes: dark cells of row 0 with a clearly lighter cell below (any dark
    // cell on a chart of one row), outermost first, in each half.
    let probe_cell = |col: usize| {
        layout.is_dark(grid, 0, col)
            && (rows < 2
                || matches!(
                    (layout.level(grid, 0, col), layout.level(grid, 1, col)),
                    (Some(top), Some(below)) if below > top && row_edge(top, below)
                ))
    };
    let half = cols / 2;
    let probes = |columns: &mut dyn Iterator<Item = usize>| -> Vec<Millimetres> {
        columns.filter(|&col| probe_cell(col)).take(MAX_PROBES).map(centre_x).collect()
    };
    let left_probes = probes(&mut (0..half));
    let right_probes = probes(&mut (half..cols).rev());
    for (side, found) in [(ChartSide::Left, &left_probes), (ChartSide::Right, &right_probes)] {
        if found.is_empty() {
            return Err(ChartError::NoTopEdgePatch { side, max_level: DARK_LEVEL });
        }
    }

    // The X origin: the cells of row 0 within reach of the left edge dark, the paper left
    // of it clear over the reach.
    let reach = x_origin_reach();
    let cells_in_reach = (reach.get() / pitch_x.get()).ceil();
    let all_dark = (0..cols)
        .take_while(|&col| (col as f64) < cells_in_reach)
        .all(|col| layout.is_dark(grid, 0, col));
    if !all_dark || layout.left_margin(0) < reach {
        return Err(ChartError::NoXOrigin { reach, max_level: DARK_LEVEL });
    }

    // Before each later row: the Y check's column, nearest the end the previous row
    // finished at (rows alternate, row 0 left to right); on even rows the X check if its
    // first cell is dark and the margin clear for the spot and its margin.
    let x_margin = APERTURE + APERTURE_MARGIN;
    let mut row_edges = Vec::with_capacity(rows.saturating_sub(1));
    for row in 1..rows {
        let previous = row - 1;
        let usable = |&col: &usize| match (
            layout.level(grid, previous, col),
            layout.level(grid, row, col),
        ) {
            (Some(above), Some(below)) => row_edge(above, below),
            _ => false,
        };
        let y_column = if previous.is_multiple_of(2) {
            (0..cols).rev().find(usable)
        } else {
            (0..cols).find(usable)
        };
        let Some(y_column) = y_column else {
            return Err(ChartError::NoRowEdge { row, ratio: ROW_EDGE_RATIO });
        };
        let x_check = row.is_multiple_of(2)
            && layout.is_dark(grid, row, 0)
            && layout.left_margin(row) >= x_margin;
        row_edges.push(RowEdges { y_column, x_check });
    }
    Ok(PatchPlan { left_probes, right_probes, rows: row_edges })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(rows: usize, cols: usize) -> PatchGrid {
        PatchGrid::new(rows, cols, rows * cols)
    }

    /// A layout of `rows` x `cols` cells from a level per (row, col), every margin `margin`.
    fn layout(
        rows: usize,
        cols: usize,
        margin: f64,
        level: impl Fn(usize, usize) -> f64,
    ) -> PatchLayout {
        PatchLayout::new(
            (0..cols)
                .flat_map(|col| (0..rows).map(move |row| (row, col)))
                .map(|(row, col)| Some(level(row, col)))
                .collect(),
            vec![Millimetres::new(margin); rows],
        )
    }

    fn mm(value: f64) -> Millimetres {
        Millimetres::new(value)
    }

    #[test]
    fn the_rules_margins() {
        // A row edge: 0.05 + 0.05 against 0.5 x (0.16 + 0.05), either order; not 0.14.
        assert!(row_edge(0.05, 0.16) && row_edge(0.16, 0.05));
        assert!(!row_edge(0.05, 0.14));
        assert!(row_edge(0.4, 0.9) && !row_edge(0.45, 0.85));
        // The X origin reaches the largest PatchOffset, 10 mm, plus half the 3.2 mm spot.
        assert!((x_origin_reach().get() - 11.6).abs() < 1e-12);
    }

    #[test]
    fn a_light_cell_near_the_left_edge_refuses_the_x_origin() {
        // Dark (0.1) and light (0.8) alternating, the first column dark on even rows.
        let checker =
            |row: usize, col: usize| if (row + col).is_multiple_of(2) { 0.1 } else { 0.8 };
        let layout = layout(6, 4, 20.0, checker);
        // Row 0's dark cells: columns 0 and 2; the halves are 0..2 and 2..4.
        let plan = plan(grid(6, 4), mm(10.0), mm(-20.0), &layout);
        // Column 1 of row 0 is light and lies within 11.6 mm of the left edge.
        assert_eq!(plan, Err(ChartError::NoXOrigin { reach: x_origin_reach(), max_level: 0.4 }));
    }

    #[test]
    fn probes_edges_and_x_checks() {
        // Row 0 dark in columns 0, 1, 3; column 2 light in rows 0 and 1.
        let level = |row: usize, col: usize| match (row, col) {
            (0 | 1, 2) => 0.7,
            (0, _) => 0.1,
            // Row 1: columns 1 and 3 clearly lighter than row 0 (0.6 against 0.1).
            (1, 1 | 3) => 0.6,
            (1, _) => 0.12,
            // Row 2 differs from row 1 everywhere; its first cell light.
            (2, 0) => 0.9,
            (2, _) => 0.02,
            _ => unreachable!(),
        };
        let layout = layout(3, 4, 12.0, level);
        let plan = plan(grid(3, 4), mm(10.0), mm(-20.0), &layout).unwrap();
        // Probes where row 1 is clearly lighter: in the left half 0..2 column 1 at x -5
        // (column 0, dark over 0.12, is not one); from the right, column 3 at 15.
        assert_eq!(plan.left_probes, [mm(-5.0)]);
        assert_eq!(plan.right_probes, [mm(15.0)]);
        // Row 1 after the left to right row 0: from the right, column 3 is the first edge.
        // Row 2 after the right to left row 1: from the left, column 0 (0.12 / 0.9). No X
        // check: its first cell is light.
        assert_eq!(
            plan.rows,
            [RowEdges { y_column: 3, x_check: false }, RowEdges { y_column: 0, x_check: false }]
        );
    }

    #[test]
    fn what_refuses_a_chart() {
        let dark = |_: usize, _: usize| 0.1;
        // No level per cell.
        let short = PatchLayout::new(vec![Some(0.1); 5], vec![mm(20.0); 2]);
        assert_eq!(
            plan(grid(2, 3), mm(10.0), mm(0.0), &short),
            Err(ChartError::PatchLayoutSize { levels: 5, margins: 2, cells: 6, rows: 2 })
        );
        // Every cell dark: no top-edge probe, as no cell of row 1 is lighter.
        assert_eq!(
            plan(grid(2, 3), mm(10.0), mm(0.0), &layout(2, 3, 20.0, dark)),
            Err(ChartError::NoTopEdgePatch { side: ChartSide::Left, max_level: 0.4 })
        );
        // Rows 1 and 2 alike: no row edge before row 2.
        let two_alike = |row: usize, _: usize| if row == 0 { 0.1 } else { 0.9 };
        assert_eq!(
            plan(grid(3, 3), mm(10.0), mm(0.0), &layout(3, 3, 20.0, two_alike)),
            Err(ChartError::NoRowEdge { row: 2, ratio: 0.5 })
        );
        // A dark cell over a darker one is no probe: a scan starting inside row 0 would
        // find the boundary between the rows.
        let darker_below = |row: usize, _: usize| if row == 0 { 0.3 } else { 0.02 };
        assert!(matches!(
            plan(grid(2, 3), mm(10.0), mm(0.0), &layout(2, 3, 20.0, darker_below)),
            Err(ChartError::NoTopEdgePatch { .. })
        ));
        // A chart of one row takes any dark cell.
        assert!(plan(grid(1, 3), mm(10.0), mm(0.0), &layout(1, 3, 20.0, dark)).is_ok());
        // A margin narrower than the X origin's reach.
        let rows = |row: usize, _: usize| if row == 0 { 0.1 } else { 0.9 };
        assert!(plan(grid(2, 3), mm(10.0), mm(0.0), &layout(2, 3, 20.0, rows)).is_ok());
        assert!(matches!(
            plan(grid(2, 3), mm(10.0), mm(0.0), &layout(2, 3, 11.5, rows)),
            Err(ChartError::NoXOrigin { .. })
        ));
        // One column: its right half has the only cell, the left half none.
        assert_eq!(
            plan(grid(2, 1), mm(10.0), mm(0.0), &layout(2, 1, 20.0, rows)),
            Err(ChartError::NoTopEdgePatch { side: ChartSide::Left, max_level: 0.4 })
        );
        // An unknown level is never dark.
        let mut unknown = layout(2, 3, 20.0, rows);
        unknown.levels[2] = None;
        unknown.levels[4] = None;
        assert!(matches!(
            plan(grid(2, 3), mm(10.0), mm(0.0), &unknown),
            Err(ChartError::NoTopEdgePatch { side: ChartSide::Right, .. })
        ));
    }
}

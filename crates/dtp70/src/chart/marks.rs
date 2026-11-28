//! The marks a chart is aligned by: where the page alignment looks for them and how, and
//! where the checks before each row are made. The bar layout and the patch plan of a
//! chart without bars (module `patches`) both come out as these, so the alignment reads
//! one description whatever the chart has printed beside its grid. Pure.

use super::patches::RowEdges;
use super::{Alignment, Chart, ChartPoint};
use crate::units::Millimetres;

/// The X positions the top-edge search for a bar's mark tries, in probe steps from the
/// mark's centre.
const TOP_EDGE_PROBE_MULTIPLES: [f64; 8] = [0.0, 1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 4.0];

/// The X positions the top-edge search for a bar's mark tries, in order: `centre_x + k
/// probe_step`, k = 0, +1, -1, +2, -2, +3, -3, +4.
pub(crate) fn bar_probes(centre_x: Millimetres, probe_step: Millimetres) -> Vec<Millimetres> {
    TOP_EDGE_PROBE_MULTIPLES.iter().map(|&multiple| centre_x + probe_step * multiple).collect()
}

/// Which crossing of a top-edge scan is the top edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TopEdgeRule {
    /// The first crossing either way: a bar's black mark against the paper above it.
    FirstCrossing,
    /// The first bright to dark crossing of a scan that starts bright, none otherwise.
    /// Safe on a chart without bars because every probe's cell has a clearly lighter cell
    /// below it: a scan that starts inside the grid starts dark with only lighter cells
    /// after it, and finds no edge rather than the boundary between two rows.
    FromBright,
}

/// Where the rigid fit puts the two top edges along the top line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum FitAt {
    /// At the centres of the two marks, chart x (left, right), wherever the probe was.
    MarkCentres(Millimetres, Millimetres),
    /// At the probe each edge was found at.
    Probes,
}

/// Where the page alignment looks for a chart's marks, and how.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PageMarks {
    /// The top-edge probes of the left and the right mark, chart x, in the order tried.
    pub(crate) probes: [Vec<Millimetres>; 2],
    /// Which crossing of a top-edge scan is the edge.
    pub(crate) top_edge: TopEdgeRule,
    /// Where the fit puts the top edges.
    pub(crate) fit_at: FitAt,
    /// Where the X origin's edge is expected: the left mark's outer edge at its vertical
    /// middle, or the grid's left edge at row 0's centre line.
    pub(crate) x_edge: ChartPoint,
    /// What the marks are, for the log: empty for bars.
    pub(crate) description: &'static str,
}

/// Where the checks before a row are made.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RowMarks {
    /// Where the Y check starts: on the previous row's centre line, at the bar centre
    /// where it ended or at the centre of the chosen column.
    pub(crate) y_start: ChartPoint,
    /// The X check, if made.
    pub(crate) x_check: Option<XCheck>,
    /// What the Y check crosses, for the log.
    pub(crate) y_mark: &'static str,
}

/// The X check before a row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct XCheck {
    /// Where to move first: `None` to scan from where the Y check left the head (the bar
    /// centre, or the first column's centre), else the centre of the row's first cell.
    pub(crate) start: Option<ChartPoint>,
    /// Where the edge should be, chart x.
    pub(crate) expected_x: Millimetres,
}

impl Chart {
    /// The page alignment's marks: the first segments of the two bars, or the patches of
    /// the first row the plan chose.
    #[must_use]
    pub(crate) fn page_marks(&self) -> PageMarks {
        let mark_width = self.pitch_x();
        let x_edge =
            ChartPoint::from_xy(self.x_reference_edge(), self.top_y() + self.pitch_y() / 2.0);
        match &self.alignment {
            Alignment::Bars => {
                let left_centre = self.left_bar_outer_x() + mark_width / 2.0;
                let right_centre = self.right_bar_inner_x() + mark_width / 2.0;
                // The first probe of each mark moves toward the grid.
                PageMarks {
                    probes: [
                        bar_probes(left_centre, mark_width / 2.0),
                        bar_probes(right_centre, -mark_width / 2.0),
                    ],
                    top_edge: TopEdgeRule::FirstCrossing,
                    fit_at: FitAt::MarkCentres(left_centre, right_centre),
                    x_edge,
                    description: "",
                }
            }
            Alignment::Patches(plan) => {
                let at = |columns: &[usize]| -> Vec<Millimetres> {
                    columns.iter().map(|&col| self.column_centre_x(col)).collect()
                };
                PageMarks {
                    probes: [at(&plan.left_probes), at(&plan.right_probes)],
                    top_edge: TopEdgeRule::FromBright,
                    fit_at: FitAt::Probes,
                    x_edge,
                    description: " (no bars: patch edges)",
                }
            }
        }
    }

    /// The checks before row `row` (1 or more), the previous row having ended at
    /// `row_end` (a bar centre on its centre line). With bars: the Y check from the bar
    /// where the previous row ended, and on even rows the X check at the left bar's
    /// outer edge from where the Y check left the head. Without bars: the Y check in the
    /// plan's column, and where the plan says so the X check at the grid's left edge,
    /// from the centre of the row's first cell.
    #[must_use]
    pub(crate) fn row_marks(&self, row: usize, row_end: ChartPoint) -> RowMarks {
        let expected_x = self.x_reference_edge();
        match &self.alignment {
            Alignment::Bars => RowMarks {
                y_start: row_end,
                x_check: row.is_multiple_of(2).then_some(XCheck { start: None, expected_x }),
                y_mark: "bar",
            },
            Alignment::Patches(plan) => {
                // The plan has an entry for every row from row 1; the fallback, the first
                // column without an X check, is never taken.
                let edges = row
                    .checked_sub(1)
                    .and_then(|index| plan.rows.get(index))
                    .copied()
                    .unwrap_or(RowEdges { y_column: 0, x_check: false });
                let y_start = ChartPoint::from_xy(self.column_centre_x(edges.y_column), row_end.y);
                let x_check = edges.x_check.then(|| XCheck {
                    start: (edges.y_column != 0).then(|| {
                        ChartPoint::from_xy(self.column_centre_x(0), row_end.y + self.pitch_y())
                    }),
                    expected_x,
                });
                RowMarks { y_start, x_check, y_mark: "patch boundary" }
            }
        }
    }
}

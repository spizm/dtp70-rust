//! The printed sheet: paper, chart grid, alignment bars, other printed areas (labels,
//! titles, or a target mounted on a carrier sheet), and where it lies in the feeder.
//!
//! Chart geometry is given in the driver's [`ChartFrame`](crate::geometry::ChartFrame).
//! The rendering works in [`PaperFrame`], which the placement maps
//! [`InstrumentFrame`] into through [`PivotFrame`].

use crate::chart::{ChartOffset, ChartPoint};
use crate::geometry::{Frame, InstrumentFrame, Offset, Point, Rigid, sealed};
use crate::spectral::PerBand;
use crate::units::{Angle, Band, Millimetres};

/// A reflectance factor (0 to 1) per band.
pub type Reflectance = PerBand<f64>;

/// The simulated sheet's frame: x in mm from the sheet's left edge, y in mm from its
/// leading edge, positive into the sheet. The chart frame moved by half the sheet's width
/// ([`Sheet::chart_to_paper`]).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct PaperFrame;

/// The frame a placement turns about: the instrument's axes in mm, its origin at the
/// placement's pivot `c` ([`Placement`]).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct PivotFrame;

impl sealed::Sealed for PaperFrame {}
impl sealed::Sealed for PivotFrame {}

impl Frame for PaperFrame {
    const NAME: &'static str = "paper";
}

impl Frame for PivotFrame {
    const NAME: &'static str = "pivot";
}

/// Reflectance of the black segments of the alignment bars, every band.
const BAR_REFLECTANCE: f64 = 0.03;

/// Width of US Letter paper.
const LETTER_WIDTH: Millimetres = Millimetres::new(215.9);

/// Length of US Letter paper.
const LETTER_LENGTH: Millimetres = Millimetres::new(279.4);

/// Width of A4 paper.
pub const A4_WIDTH: Millimetres = Millimetres::new(210.0);

/// Length of A4 paper.
const A4_LENGTH: Millimetres = Millimetres::new(297.0);

/// The paper colour of the default sheet: 0.82 x (0.95 + 0.1 band / 15), a slightly
/// warm white.
#[must_use]
fn default_paper() -> Reflectance {
    PerBand::from_fn(|band| 0.82 * (0.95 + 0.1 * band.index() as f64 / 15.0))
}

/// The synthetic patch at `row`, `column`: one of eleven grey levels 0.05 + 0.06 k,
/// k = (5 row + 3 column + shift) mod 11, tilted by 0.9 + 0.2 band / 15. `shift` tells
/// pages apart.
#[must_use]
pub fn synthetic_patch(row: usize, column: usize, shift: i64) -> Reflectance {
    let row = i64::try_from(row).unwrap_or(i64::MAX / 16);
    let column = i64::try_from(column).unwrap_or(i64::MAX / 16);
    // The remainder keeps the sign of the sum (`%`, not `rem_euclid`): a negative shift
    // gives the levels of the reference configuration.
    let level =
        row.saturating_mul(5).saturating_add(column.saturating_mul(3)).saturating_add(shift) % 11;
    let base = 0.05 + 0.06 * level as f64;
    PerBand::from_fn(|band| base * (0.9 + 0.2 * band.index() as f64 / 15.0))
}

/// Where a sheet lies in the instrument once gripped.
///
/// The point `i` of [`InstrumentFrame`] sees the paper point
/// `R(rotation) . ((i - corner) - c) + c`, in mm from the sheet's left and leading edges,
/// where `c` is the centre of the chart grid (the sheet's centre without a chart) in the
/// same mm. So with no rotation the sheet's left edge is at carriage `corner.x` and its leading edge at
/// instrument Y `corner.y`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// Where the sheet's left and leading edges would meet without the rotation: x the
    /// carriage position of the left edge (X 0 is the park position), y the instrument Y
    /// of the leading edge.
    pub corner: Point<InstrumentFrame>,
    /// Rotation of the instrument frame into the paper frame, about the chart centre.
    pub rotation: Angle,
}

impl Placement {
    /// The placement of the reference read (`tests/fixtures/letter-sequence.txt`):
    /// the left edge at carriage 21.2 mm, the leading edge at instrument Y 1.4 mm, square.
    const REFERENCE: Self = Self { corner: Point::new(21.2, 1.4), rotation: Angle::ZERO };
}

impl Default for Placement {
    fn default() -> Self {
        Self::REFERENCE
    }
}

/// A chart printed on a sheet, in the DTP70 layout: patches without gaps, a column of
/// alignment bars touching the grid on each side (black beside even rows, paper beside
/// odd rows), each as wide as a patch.
#[derive(Debug, Clone, PartialEq)]
pub struct PrintedChart {
    columns: usize,
    rows: usize,
    patch_count: usize,
    pitch: ChartOffset,
    top_left: ChartPoint,
    bars: bool,
    /// Pass (column) major: patch `column * rows + row`.
    patches: Vec<Reflectance>,
}

impl PrintedChart {
    /// A grid of `columns` x `rows` patches of 10 mm, its top-left corner at x -70 mm,
    /// y 160 mm, every cell a real patch with the synthetic levels of shift 0, and bars.
    #[must_use]
    pub fn grid(columns: usize, rows: usize) -> Self {
        let mut chart = Self {
            columns,
            rows,
            patch_count: columns.saturating_mul(rows),
            pitch: ChartOffset::new(10.0, 10.0),
            top_left: ChartPoint::new(-70.0, 160.0),
            bars: true,
            patches: Vec::new(),
        };
        chart.set_synthetic(0);
        chart
    }

    /// The Letter calibration sheet's grid: 14 x 6 patches of 10 mm, left edge 70 mm left
    /// of the centre line, top edge 160 mm.
    #[must_use]
    pub fn letter_calibration() -> Self {
        Self::grid(14, 6)
    }

    /// The patch pitch across (x) and along (y) the feed. The bars are x wide.
    #[must_use]
    pub const fn pitch(mut self, pitch: ChartOffset) -> Self {
        self.pitch = pitch;
        self
    }

    /// The grid's top-left corner on the chart: x its left edge from the centre line, y
    /// its top edge from the leading edge.
    #[must_use]
    pub const fn top_left_at(mut self, corner: ChartPoint) -> Self {
        self.top_left = corner;
        self
    }

    /// The number of real patches, pass major; the cells after them are plain paper.
    #[must_use]
    pub fn patch_count(mut self, count: usize) -> Self {
        self.patch_count = count.min(self.columns.saturating_mul(self.rows));
        self
    }

    /// The synthetic patch levels with `shift` added ([`synthetic_patch`]).
    #[must_use]
    pub fn synthetic_patches(mut self, shift: i64) -> Self {
        self.set_synthetic(shift);
        self
    }

    /// Patch spectra from a function of (row, column).
    #[must_use]
    pub fn patches_from_fn(mut self, patch: impl Fn(usize, usize) -> Reflectance) -> Self {
        self.patches = (0..self.columns)
            .flat_map(|column| (0..self.rows).map(move |row| (row, column)))
            .map(|(row, column)| patch(row, column))
            .collect();
        self
    }

    /// No alignment bars: the alignment finds no edge.
    #[must_use]
    pub const fn without_bars(mut self) -> Self {
        self.bars = false;
        self
    }

    fn set_synthetic(&mut self, shift: i64) {
        let rows = self.rows;
        self.patches = (0..self.columns)
            .flat_map(|column| (0..rows).map(move |row| (row, column)))
            .map(|(row, column)| synthetic_patch(row, column, shift))
            .collect();
    }

    /// Patches per row (passes).
    #[must_use]
    pub const fn columns(&self) -> usize {
        self.columns
    }

    /// Rows (steps per pass).
    #[must_use]
    pub const fn rows(&self) -> usize {
        self.rows
    }

    /// Pitch across the feed.
    #[must_use]
    pub const fn pitch_x(&self) -> Millimetres {
        self.pitch.x
    }

    /// Pitch along the feed.
    #[must_use]
    pub const fn pitch_y(&self) -> Millimetres {
        self.pitch.y
    }

    /// The grid's top-left corner on the chart: x its left edge from the centre line, y
    /// its top edge from the leading edge.
    #[must_use]
    pub const fn top_left(&self) -> ChartPoint {
        self.top_left
    }

    /// The printed spectrum of the cell at `row`, `column`: `None` outside the grid and
    /// for a padding cell after the real patches (which is plain paper).
    #[must_use]
    pub fn patch(&self, row: usize, column: usize) -> Option<&Reflectance> {
        if row >= self.rows || column >= self.columns {
            return None;
        }
        let index = column.checked_mul(self.rows)?.checked_add(row)?;
        if index >= self.patch_count {
            return None;
        }
        self.patches.get(index)
    }
}

/// A rectangle printed on a sheet outside the chart's grid, square to the sheet: a label,
/// a title, or the paper of a target mounted on the sheet.
#[derive(Debug, Clone, PartialEq)]
pub struct PrintedArea {
    /// The top-left corner on the chart: x from the centre line, y from the leading edge.
    pub top_left: ChartPoint,
    /// Width (x) and height (y).
    pub size: ChartOffset,
    /// What it reflects.
    pub reflectance: Reflectance,
}

impl PrintedArea {
    /// Whether chart point (`x`, `y`) lies on it.
    fn contains(&self, x: Millimetres, y: Millimetres) -> bool {
        let Point { x: left, y: top, .. } = self.top_left;
        x >= left && x < left + self.size.x && y >= top && y < top + self.size.y
    }
}

/// A sheet of paper, with or without a printed chart, and where it lies in the feeder.
#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    width: Millimetres,
    length: Millimetres,
    paper: Reflectance,
    chart: Option<PrintedChart>,
    /// Printed areas outside the grid; a later one covers an earlier one.
    areas: Vec<PrintedArea>,
    placement: Placement,
}

impl Sheet {
    /// A blank sheet of `width` by `length` in the default paper colour, at the reference
    /// placement.
    #[must_use]
    pub fn new(width: Millimetres, length: Millimetres) -> Self {
        Self {
            width,
            length,
            paper: default_paper(),
            chart: None,
            areas: Vec::new(),
            placement: Placement::REFERENCE,
        }
    }

    /// A blank US Letter sheet.
    #[must_use]
    pub fn letter() -> Self {
        Self::new(LETTER_WIDTH, LETTER_LENGTH)
    }

    /// A blank A4 sheet.
    #[must_use]
    pub fn a4() -> Self {
        Self::new(A4_WIDTH, A4_LENGTH)
    }

    /// The Letter calibration sheet at the reference placement: the sheet of
    /// `tests/fixtures/letter-sequence.txt`.
    #[must_use]
    pub fn letter_calibration() -> Self {
        Self::letter().with_chart(PrintedChart::letter_calibration())
    }

    /// The sheet with `chart` printed on it.
    #[must_use]
    pub fn with_chart(mut self, chart: PrintedChart) -> Self {
        self.chart = Some(chart);
        self
    }

    /// The sheet with `area` printed on it, over the paper and earlier areas but not over
    /// the chart's grid or bars.
    #[must_use]
    pub fn with_area(mut self, area: PrintedArea) -> Self {
        self.areas.push(area);
        self
    }

    /// The sheet with `paper` as its paper colour.
    #[must_use]
    pub fn with_paper(mut self, paper: Reflectance) -> Self {
        self.paper = paper;
        self
    }

    /// The sheet placed as `placement` says.
    #[must_use]
    pub const fn placed(mut self, placement: Placement) -> Self {
        self.placement = placement;
        self
    }

    /// Width.
    #[must_use]
    pub const fn width(&self) -> Millimetres {
        self.width
    }

    /// Length.
    #[must_use]
    pub const fn length(&self) -> Millimetres {
        self.length
    }

    /// The paper colour.
    #[must_use]
    pub const fn paper(&self) -> &Reflectance {
        &self.paper
    }

    /// The printed chart.
    #[must_use]
    pub const fn chart(&self) -> Option<&PrintedChart> {
        self.chart.as_ref()
    }

    /// The placement.
    #[must_use]
    pub const fn placement(&self) -> Placement {
        self.placement
    }

    /// Moves the sheet along the feed by `by` (a slip: positive moves the printed page
    /// further back, so features are seen later).
    pub(crate) fn slip(&mut self, by: Millimetres) {
        self.placement.corner.y += by;
    }

    /// A chart point on this sheet's paper: x plus half the sheet's width.
    pub(crate) fn chart_to_paper(&self, point: ChartPoint) -> Point<PaperFrame> {
        Point::from_xy(point.x + self.width / 2.0, point.y)
    }

    /// A paper point on this sheet's chart: x less half the sheet's width.
    pub(crate) fn paper_to_chart(&self, point: Point<PaperFrame>) -> ChartPoint {
        ChartPoint::from_xy(point.x - self.width / 2.0, point.y)
    }

    /// The sheet as rendered: the placement resolved into the centre it turns about and
    /// the turn.
    pub(crate) fn view(&self) -> SheetView<'_> {
        let centre: Point<PaperFrame> = match &self.chart {
            Some(chart) => {
                self.chart_to_paper(chart.top_left)
                    + Offset::from_xy(
                        chart.pitch.x * chart.columns as f64 / 2.0,
                        chart.pitch.y * chart.rows as f64 / 2.0,
                    )
            }
            None => Point::from_xy(self.width / 2.0, self.length / 2.0),
        };
        SheetView {
            sheet: self,
            centre_from_corner: Offset::from_xy(centre.x, centre.y),
            turn: Rigid::new(self.placement.rotation, centre),
        }
    }
}

/// What a sample point of the measuring spot sees on the sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Surface {
    /// Off the sheet: the surface behind it.
    Beyond,
    /// Plain paper (also padding cells and the paper segments of the bars).
    Paper,
    /// A black bar segment.
    Bar,
    /// The patch with this pass-major index.
    Patch(usize),
    /// The printed area with this index.
    Area(usize),
}

/// A sheet with its placement resolved.
///
/// The placement is a rotation about the centre `c` (the chart centre, the sheet's centre
/// without a chart): an instrument point is taken into [`PivotFrame`] (its offset from
/// the placement's corner, then from `c`, in that order), and the rigid transform `turn`
/// (the placement's rotation, its origin at `c` in paper mm) takes it to the paper.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SheetView<'a> {
    sheet: &'a Sheet,
    /// The centre the sheet turns about, from the placement's corner along the
    /// instrument's axes.
    centre_from_corner: Offset<InstrumentFrame>,
    /// The turn: the placement's rotation, then the centre in paper mm.
    turn: Rigid<PivotFrame, PaperFrame>,
}

impl SheetView<'_> {
    /// Instrument point `instrument` in the pivot frame: `(instrument - corner) - c`.
    fn in_pivot_frame(&self, instrument: Point<InstrumentFrame>) -> Point<PivotFrame> {
        let Offset { x, y, .. } =
            (instrument - self.sheet.placement.corner) - self.centre_from_corner;
        Point::from_xy(x, y)
    }

    /// The paper point under instrument point `instrument`.
    pub(crate) fn paper_point(&self, instrument: Point<InstrumentFrame>) -> Point<PaperFrame> {
        self.turn.apply(self.in_pivot_frame(instrument))
    }

    /// What lies at paper point `point`.
    pub(crate) fn surface(&self, point: Point<PaperFrame>) -> Surface {
        let sheet = self.sheet;
        let Point { x, y, .. } = point;
        let zero = Millimetres::new(0.0);
        if x < zero || x > sheet.width || y < zero || y > sheet.length {
            return Surface::Beyond;
        }
        match self.chart_surface(point) {
            Surface::Paper => {
                let on_chart = sheet.paper_to_chart(point);
                sheet
                    .areas
                    .iter()
                    .rposition(|area| area.contains(on_chart.x, on_chart.y))
                    .map_or(Surface::Paper, Surface::Area)
            }
            surface => surface,
        }
    }

    /// What the chart puts at paper point `point` on the sheet: paper outside its grid and
    /// bars.
    fn chart_surface(&self, point: Point<PaperFrame>) -> Surface {
        let sheet = self.sheet;
        let Point { x, y, .. } = point;
        let Some(chart) = &sheet.chart else {
            return Surface::Paper;
        };
        let Point { x: left, y: top, .. } = sheet.chart_to_paper(chart.top_left);
        let right = left + chart.pitch.x * chart.columns as f64;
        let bottom = top + chart.pitch.y * chart.rows as f64;
        if y < top || y >= bottom {
            return Surface::Paper;
        }
        let row = cell_index((y - top).get() / chart.pitch.y.get());
        if chart.bars
            && ((x >= left - chart.pitch.x && x < left)
                || (x >= right && x < right + chart.pitch.x))
        {
            return if row.is_multiple_of(2) { Surface::Bar } else { Surface::Paper };
        }
        if x >= left && x < right {
            let column = cell_index((x - left).get() / chart.pitch.x.get());
            let index = column.saturating_mul(chart.rows).saturating_add(row);
            if index < chart.patch_count && index < chart.patches.len() {
                return Surface::Patch(index);
            }
        }
        Surface::Paper
    }

    /// The reflectance of a surface in a band. `beyond` is what is seen off the sheet.
    pub(crate) fn reflectance(&self, surface: Surface, band: Band, beyond: f64) -> f64 {
        match surface {
            Surface::Beyond => beyond,
            Surface::Bar => BAR_REFLECTANCE,
            Surface::Paper => self.sheet.paper[band],
            Surface::Area(index) => self
                .sheet
                .areas
                .get(index)
                .map_or(self.sheet.paper[band], |area| area.reflectance[band]),
            Surface::Patch(index) => self
                .sheet
                .chart
                .as_ref()
                .and_then(|chart| chart.patches.get(index))
                .map_or(0.0, |patch| patch[band]),
        }
    }
}

/// The cell a non-negative coordinate in pitches falls in.
fn cell_index(pitches: f64) -> usize {
    let floor = pitches.floor();
    if floor.is_finite() && floor >= 0.0 && floor < usize::MAX as f64 {
        // Range checked just above; the value is a whole number.
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "checked")]
        let index = floor as usize;
        index
    } else {
        usize::MAX
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_levels_follow_their_formula() {
        // The formula of `synthetic_patch`: row 1, column 2: (5 + 6) % 11 = 0 -> 0.05.
        let (first, last) = (Band::ALL[0], Band::ALL[15]);
        assert!((synthetic_patch(1, 2, 0)[first] - 0.05 * 0.9).abs() < 1e-15);
        assert!((synthetic_patch(0, 1, 0)[last] - 0.23 * 1.1).abs() < 1e-15);
        assert!((default_paper()[last] - 0.82 * 1.05).abs() < 1e-15);
    }

    /// The paper point (`x`, `y`) mm.
    fn paper(x: f64, y: f64) -> Point<PaperFrame> {
        Point::new(x, y)
    }

    #[test]
    fn the_letter_chart_is_where_the_reference_configuration_puts_it() {
        let sheet = Sheet::letter_calibration()
            .placed(Placement { corner: Point::new(0.0, 0.0), rotation: Angle::ZERO });
        let view = sheet.view();
        // Grid left at 215.9 / 2 - 70 = 37.95 mm from the left edge, top 160 mm.
        assert_eq!(view.surface(paper(37.96, 160.01)), Surface::Patch(0));
        assert_eq!(view.surface(paper(37.94, 160.01)), Surface::Bar);
        assert_eq!(view.surface(paper(37.94, 170.01)), Surface::Paper);
        assert_eq!(view.surface(paper(37.96 + 10.0, 170.01)), Surface::Patch(7));
        assert_eq!(view.surface(paper(37.95 + 140.0 + 1.0, 160.0)), Surface::Bar);
        assert_eq!(view.surface(paper(37.95 + 150.0 + 1.0, 160.0)), Surface::Paper);
        assert_eq!(view.surface(paper(100.0, 100.0)), Surface::Paper);
        assert_eq!(view.surface(paper(-0.1, 100.0)), Surface::Beyond);
        assert_eq!(view.surface(paper(100.0, 279.5)), Surface::Beyond);
        let chart = sheet.chart().unwrap();
        assert_eq!(chart.patch(1, 2), Some(&synthetic_patch(1, 2, 0)));
        assert_eq!(chart.patch(6, 0), None);
        let part = PrintedChart::grid(2, 3).patch_count(4);
        assert!(part.patch(0, 1).is_some() && part.patch(1, 1).is_none());
        assert!(!PrintedChart::grid(2, 2).without_bars().bars);
    }

    #[test]
    fn areas_lie_over_the_paper_and_under_the_grid() {
        let grey = PerBand::from_fn(|_| 0.5);
        let black = PerBand::from_fn(|_| 0.02);
        let sheet = Sheet::letter_calibration()
            .placed(Placement { corner: Point::new(0.0, 0.0), rotation: Angle::ZERO })
            // Over the whole sheet, then a label left of the grid's first row.
            .with_area(PrintedArea {
                top_left: ChartPoint::new(-107.95, 0.0),
                size: ChartOffset::new(215.9, 279.4),
                reflectance: grey,
            })
            .with_area(PrintedArea {
                top_left: ChartPoint::new(-90.0, 162.0),
                size: ChartOffset::new(3.0, 4.0),
                reflectance: black,
            });
        let view = sheet.view();
        // The grid and the bars stay on top; elsewhere the last area that covers a point.
        assert_eq!(view.surface(paper(37.96, 160.01)), Surface::Patch(0));
        assert_eq!(view.surface(paper(37.94, 160.01)), Surface::Bar);
        assert_eq!(view.surface(paper(37.94, 170.01)), Surface::Area(0));
        assert_eq!(view.surface(paper(107.95 - 89.0, 163.0)), Surface::Area(1));
        assert_eq!(view.surface(paper(107.95 - 86.9, 163.0)), Surface::Area(0));
        assert_eq!(view.surface(paper(-0.1, 100.0)), Surface::Beyond);
        assert!((view.reflectance(Surface::Area(1), Band::ALL[3], 0.0) - 0.02).abs() < 1e-15);
    }

    #[test]
    fn placement_offsets_and_rotates() {
        let near = |point: Point<PaperFrame>, x: f64, y: f64, tolerance: f64| {
            (point.x.get() - x).abs() < tolerance && (point.y.get() - y).abs() < tolerance
        };
        let sheet = Sheet::letter_calibration();
        let view = sheet.view();
        let point = view.paper_point(Point::new(21.2 + 10.0, 1.4 + 20.0));
        assert!(near(point, 10.0, 20.0, 1e-12), "{point:?}");
        let turned = Sheet::letter_calibration().placed(Placement {
            corner: Point::new(0.0, 0.0),
            rotation: Angle::from_degrees(90.0),
        });
        let view = turned.view();
        // The grid centre (107.95 - 70 + 70, 190) is fixed by the rotation.
        let point = view.paper_point(Point::new(107.95, 190.0));
        assert!(near(point, 107.95, 190.0, 1e-9), "{point:?}");
        let point = view.paper_point(Point::new(117.95, 190.0));
        assert!(near(point, 107.95, 200.0, 1e-9), "{point:?}");
    }
}

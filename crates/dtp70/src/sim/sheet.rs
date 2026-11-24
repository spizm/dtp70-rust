//! The printed sheet: paper, chart grid, alignment bars, and where it lies in the feeder.
//!
//! Chart geometry is in the driver's chart frame: x in mm from the sheet's centre line,
//! positive to the right, y in mm from the leading (top) edge. Internally the rendering
//! works in paper coordinates from the sheet's left edge, the frame the placement and the
//! rotation are defined in.

use crate::units::Band;

/// A reflectance factor (0 to 1) per band, band `i` at 400 + 20 i nm.
pub type Reflectance = [f64; Band::COUNT];

/// Reflectance of the black segments of the alignment bars, every band.
pub const BAR_REFLECTANCE: f64 = 0.03;

/// Width of US Letter paper, mm.
pub const LETTER_WIDTH_MM: f64 = 215.9;

/// Length of US Letter paper, mm.
pub const LETTER_LENGTH_MM: f64 = 279.4;

/// Width of A4 paper, mm.
pub const A4_WIDTH_MM: f64 = 210.0;

/// Length of A4 paper, mm.
pub const A4_LENGTH_MM: f64 = 297.0;

/// The paper colour of the default sheet: 0.82 x (0.95 + 0.1 band / 15), a slightly
/// warm white.
#[must_use]
pub fn default_paper() -> Reflectance {
    std::array::from_fn(|band| 0.82 * (0.95 + 0.1 * band as f64 / 15.0))
}

/// The synthetic patch at `row`, `column`: one of eleven grey levels 0.05 + 0.06 k,
/// k = (5 row + 3 column + shift) mod 11, tilted by 0.9 + 0.2 band / 15. `shift` tells
/// pages apart.
#[must_use]
pub fn synthetic_patch(row: usize, column: usize, shift: i64) -> Reflectance {
    let row = i64::try_from(row).unwrap_or(i64::MAX / 16);
    let column = i64::try_from(column).unwrap_or(i64::MAX / 16);
    // Remainder as C computes it (negative for a negative sum), so that a negative shift
    // gives the same levels as the specification's mock.
    let level =
        row.saturating_mul(5).saturating_add(column.saturating_mul(3)).saturating_add(shift) % 11;
    let base = 0.05 + 0.06 * level as f64;
    std::array::from_fn(|band| base * (0.9 + 0.2 * band as f64 / 15.0))
}

/// Where a sheet lies in the instrument once gripped.
///
/// A point of the instrument at (`ix`, `iy`) mm (head X and paper Y in ticks times the
/// mm per tick) sees the paper point `R(rotation) . (i - offset - c) + c`, in paper mm
/// from the sheet's left and leading edges, where `c` is the centre of the chart grid
/// (the sheet's centre without a chart). So with no rotation the sheet's left edge is at
/// carriage `x_mm` and its leading edge at instrument Y `y_mm`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// Carriage position of the sheet's left edge, mm (X 0 is the park position).
    pub x_mm: f64,
    /// Instrument Y of the sheet's leading edge, mm.
    pub y_mm: f64,
    /// Rotation of the instrument frame into the paper frame, degrees, about the chart
    /// centre.
    pub rotation_deg: f64,
}

impl Placement {
    /// The placement of the reference read (`../dtp70/driver/test/letter-sequence.txt`):
    /// the left edge at carriage 21.2 mm, the leading edge at instrument Y 1.4 mm, square.
    pub const REFERENCE: Self = Self { x_mm: 21.2, y_mm: 1.4, rotation_deg: 0.0 };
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
    pitch_x_mm: f64,
    pitch_y_mm: f64,
    left_x_mm: f64,
    top_y_mm: f64,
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
            pitch_x_mm: 10.0,
            pitch_y_mm: 10.0,
            left_x_mm: -70.0,
            top_y_mm: 160.0,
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

    /// The patch pitch across (x) and along (y) the feed, mm. The bars are `x` wide.
    #[must_use]
    pub fn pitch_mm(mut self, x: f64, y: f64) -> Self {
        self.pitch_x_mm = x;
        self.pitch_y_mm = y;
        self
    }

    /// The grid's left edge (x from the centre line) and top edge (y from the leading
    /// edge), mm.
    #[must_use]
    pub const fn top_left_mm(mut self, left_x: f64, top_y: f64) -> Self {
        self.left_x_mm = left_x;
        self.top_y_mm = top_y;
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

    /// Real patches, pass major.
    #[must_use]
    pub const fn real_patches(&self) -> usize {
        self.patch_count
    }

    /// Pitch across the feed, mm.
    #[must_use]
    pub const fn pitch_x_mm(&self) -> f64 {
        self.pitch_x_mm
    }

    /// Pitch along the feed, mm.
    #[must_use]
    pub const fn pitch_y_mm(&self) -> f64 {
        self.pitch_y_mm
    }

    /// The grid's left edge, mm from the centre line.
    #[must_use]
    pub const fn left_x_mm(&self) -> f64 {
        self.left_x_mm
    }

    /// The grid's top edge, mm from the leading edge.
    #[must_use]
    pub const fn top_y_mm(&self) -> f64 {
        self.top_y_mm
    }

    /// Whether the bars are printed.
    #[must_use]
    pub const fn has_bars(&self) -> bool {
        self.bars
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

/// A sheet of paper, with or without a printed chart, and where it lies in the feeder.
#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    width_mm: f64,
    length_mm: f64,
    paper: Reflectance,
    chart: Option<PrintedChart>,
    placement: Placement,
}

impl Sheet {
    /// A blank sheet of `width_mm` by `length_mm` in the default paper colour, at the
    /// reference placement.
    #[must_use]
    pub fn new(width_mm: f64, length_mm: f64) -> Self {
        Self {
            width_mm,
            length_mm,
            paper: default_paper(),
            chart: None,
            placement: Placement::REFERENCE,
        }
    }

    /// A blank US Letter sheet.
    #[must_use]
    pub fn letter() -> Self {
        Self::new(LETTER_WIDTH_MM, LETTER_LENGTH_MM)
    }

    /// A blank A4 sheet.
    #[must_use]
    pub fn a4() -> Self {
        Self::new(A4_WIDTH_MM, A4_LENGTH_MM)
    }

    /// The Letter calibration sheet at the reference placement: the sheet of
    /// `../dtp70/driver/test/letter-sequence.txt`.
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

    /// The sheet in another paper colour.
    #[must_use]
    pub const fn with_paper(mut self, paper: Reflectance) -> Self {
        self.paper = paper;
        self
    }

    /// The sheet placed as `placement` says.
    #[must_use]
    pub const fn placed(mut self, placement: Placement) -> Self {
        self.placement = placement;
        self
    }

    /// Width, mm.
    #[must_use]
    pub const fn width_mm(&self) -> f64 {
        self.width_mm
    }

    /// Length, mm.
    #[must_use]
    pub const fn length_mm(&self) -> f64 {
        self.length_mm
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

    /// Moves the sheet along the feed by `mm` (a slip: positive moves the printed page
    /// further back, so features are seen later).
    pub(crate) fn slip(&mut self, mm: f64) {
        self.placement.y_mm += mm;
    }

    /// The sheet as rendered: placement resolved into the rotation's sine, cosine and
    /// centre.
    pub(crate) fn view(&self) -> SheetView<'_> {
        let theta = self.placement.rotation_deg.to_radians();
        let (centre_x, centre_y) = match &self.chart {
            Some(chart) => (
                chart.left_x_mm
                    + self.width_mm / 2.0
                    + chart.columns as f64 * chart.pitch_x_mm / 2.0,
                chart.top_y_mm + chart.rows as f64 * chart.pitch_y_mm / 2.0,
            ),
            None => (self.width_mm / 2.0, self.length_mm / 2.0),
        };
        SheetView { sheet: self, cos: theta.cos(), sin: theta.sin(), centre_x, centre_y }
    }
}

/// What an aperture sample point sees on the sheet.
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
}

/// A sheet with its placement resolved.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SheetView<'a> {
    sheet: &'a Sheet,
    cos: f64,
    sin: f64,
    centre_x: f64,
    centre_y: f64,
}

impl SheetView<'_> {
    /// The paper point (from the left and leading edges, mm) under instrument (`ix`, `iy`)
    /// mm.
    pub(crate) fn paper_point(&self, ix: f64, iy: f64) -> (f64, f64) {
        let placement = self.sheet.placement;
        let vx = ix - placement.x_mm - self.centre_x;
        let vy = iy - placement.y_mm - self.centre_y;
        (
            self.cos * vx - self.sin * vy + self.centre_x,
            self.sin * vx + self.cos * vy + self.centre_y,
        )
    }

    /// What lies at paper point (`x`, `y`), mm from the left and leading edges.
    pub(crate) fn surface(&self, x: f64, y: f64) -> Surface {
        let sheet = self.sheet;
        if x < 0.0 || x > sheet.width_mm || y < 0.0 || y > sheet.length_mm {
            return Surface::Beyond;
        }
        let Some(chart) = &sheet.chart else {
            return Surface::Paper;
        };
        let left = chart.left_x_mm + sheet.width_mm / 2.0;
        let right = left + chart.columns as f64 * chart.pitch_x_mm;
        let bottom = chart.top_y_mm + chart.rows as f64 * chart.pitch_y_mm;
        if y < chart.top_y_mm || y >= bottom {
            return Surface::Paper;
        }
        let row = cell_index((y - chart.top_y_mm) / chart.pitch_y_mm);
        if chart.bars
            && ((x >= left - chart.pitch_x_mm && x < left)
                || (x >= right && x < right + chart.pitch_x_mm))
        {
            return if row.is_multiple_of(2) { Surface::Bar } else { Surface::Paper };
        }
        if x >= left && x < right {
            let column = cell_index((x - left) / chart.pitch_x_mm);
            let index = column.saturating_mul(chart.rows).saturating_add(row);
            if index < chart.patch_count && index < chart.patches.len() {
                return Surface::Patch(index);
            }
        }
        Surface::Paper
    }

    /// The reflectance of a surface in a band. `beyond` is what is seen off the sheet.
    pub(crate) fn reflectance(&self, surface: Surface, band: usize, beyond: f64) -> f64 {
        match surface {
            Surface::Beyond => beyond,
            Surface::Bar => BAR_REFLECTANCE,
            Surface::Paper => self.sheet.paper.get(band).copied().unwrap_or(0.0),
            Surface::Patch(index) => self
                .sheet
                .chart
                .as_ref()
                .and_then(|chart| chart.patches.get(index))
                .and_then(|patch| patch.get(band))
                .copied()
                .unwrap_or(0.0),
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
#[allow(clippy::unwrap_used, clippy::float_cmp, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn synthetic_levels_follow_the_specification() {
        // dtp70_mock.c patch_val(): row 1, column 2: (5 + 6) % 11 = 0 -> 0.05.
        assert!((synthetic_patch(1, 2, 0)[0] - 0.05 * 0.9).abs() < 1e-15);
        assert!((synthetic_patch(0, 1, 0)[15] - 0.23 * 1.1).abs() < 1e-15);
        assert!((default_paper()[15] - 0.82 * 1.05).abs() < 1e-15);
    }

    #[test]
    fn the_letter_chart_is_where_the_specification_puts_it() {
        let sheet = Sheet::letter_calibration().placed(Placement {
            x_mm: 0.0,
            y_mm: 0.0,
            rotation_deg: 0.0,
        });
        let view = sheet.view();
        // Grid left at 215.9 / 2 - 70 = 37.95 mm from the left edge, top 160 mm.
        assert_eq!(view.surface(37.96, 160.01), Surface::Patch(0));
        assert_eq!(view.surface(37.94, 160.01), Surface::Bar);
        assert_eq!(view.surface(37.94, 170.01), Surface::Paper);
        assert_eq!(view.surface(37.96 + 10.0, 170.01), Surface::Patch(7));
        assert_eq!(view.surface(37.95 + 140.0 + 1.0, 160.0), Surface::Bar);
        assert_eq!(view.surface(37.95 + 150.0 + 1.0, 160.0), Surface::Paper);
        assert_eq!(view.surface(100.0, 100.0), Surface::Paper);
        assert_eq!(view.surface(-0.1, 100.0), Surface::Beyond);
        assert_eq!(view.surface(100.0, 279.5), Surface::Beyond);
        let chart = sheet.chart().unwrap();
        assert_eq!(chart.patch(1, 2), Some(&synthetic_patch(1, 2, 0)));
        assert_eq!(chart.patch(6, 0), None);
        let part = PrintedChart::grid(2, 3).patch_count(4);
        assert!(part.patch(0, 1).is_some() && part.patch(1, 1).is_none());
        assert!(!PrintedChart::grid(2, 2).without_bars().has_bars());
    }

    #[test]
    fn placement_offsets_and_rotates() {
        let sheet = Sheet::letter_calibration();
        let view = sheet.view();
        let (x, y) = view.paper_point(21.2 + 10.0, 1.4 + 20.0);
        assert!((x - 10.0).abs() < 1e-12 && (y - 20.0).abs() < 1e-12);
        let turned = Sheet::letter_calibration().placed(Placement {
            x_mm: 0.0,
            y_mm: 0.0,
            rotation_deg: 90.0,
        });
        let view = turned.view();
        // The grid centre (107.95 - 70 + 70, 190) is fixed by the rotation.
        let (x, y) = view.paper_point(107.95, 190.0);
        assert!((x - 107.95).abs() < 1e-9 && (y - 190.0).abs() < 1e-9);
        let (x, y) = view.paper_point(117.95, 190.0);
        assert!((x - 107.95).abs() < 1e-9 && (y - 200.0).abs() < 1e-9);
    }
}

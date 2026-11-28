//! A chart, such as `dtp70 chart` makes, read from its `.ti2`.
//!
//! The `.ti2` lists the patches (id, location name, device values and the
//! expected XYZ) and the keywords that say how they lie on paper: the steps
//! of a pass, the passes on each sheet and the `XY_` geometry in mm. From
//! them [`Chart`] derives what a read needs:
//!
//! - the patches in **reading order**: sorted by location (pass, then step)
//!   as `chartread` sorts them, or in the file's order when a location
//!   cannot be spelled and the chart has no `RANDOM_START`;
//! - the **sheets**: each takes the next `passes x steps` patches of that
//!   order, so the last sheet may be part filled. Patch `i` of a sheet is
//!   the grid cell of row `i % steps`, column `i / steps`;
//! - the [`ChartGrid`] each sheet is read with: one origin and increments
//!   serve every sheet, so a short last sheet keeps the others' left
//!   position.
//!
//! `XY_ORIGIN` is the centre of the first patch in reading order. A negative
//! `XY_STEP_INCREMENT` y means the steps run toward the leading edge, a
//! negative `XY_PASS_INCREMENT` x that the passes run right to left: the
//! reading order is then put in the order of the cells on the sheet (row 0
//! at the leading edge, column 0 at the left), and the grid flipped to
//! match, so that patch `i` of a sheet is still the cell of row `i % steps`
//! and column `i / steps`. Every sheet of such a chart must be full.
//!
//! A chart printed without alignment bars says so with
//! `DTP70_ALIGNMENT "PATCHES"` and gives with `DTP70_LEFT_MARGIN` the clear
//! paper left of the grid beside each row (one number for every row, or one
//! per row from the leading edge), mm. The driver chooses the patch edges it
//! aligns on from each patch's expected level near 540 nm, the green of
//! linear RGB from its expected XYZ ([`Xyz::linear_srgb_green`]), relative to
//! the paper's Y
//! (`APPROX_WHITE_POINT`'s Y, else [`DEFAULT_PAPER_Y`]), so such a chart
//! needs the `XYZ_` fields.
//!
//! A chart that cannot be read is refused with a [`ChartError`] that says
//! which keyword or patch is at fault.

mod check;
mod pattern;
mod sheets;

pub(crate) use check::SheetCheck;
use dtp70::{ChartAlignment, ChartGrid, ChartOffset, ChartPoint, Millimetres, PatchLayout};
use pattern::{IndexOrder, IndexPattern, LocationScheme};
pub use sheets::Sheet;
use thiserror::Error;

use crate::cgats::{self, Cell, Document, Keyword, ParseError, Table};
use crate::colorimetry::Xyz;

/// Index pattern of the passes when the `.ti2` gives none.
pub(crate) const DEFAULT_PASS_PATTERN: &str = "A-Z, A-Z";

/// Index pattern of the steps when the `.ti2` gives none.
pub(crate) const DEFAULT_STEP_PATTERN: &str = "0-9,@-9,@-9;1-999";

/// Most sheets one chart may have: a sanity limit, well above any real chart.
const MAX_SHEETS: usize = 1000;

/// Most passes one sheet may have: a sanity limit that is the driver's own
/// limit of patch columns.
const MAX_PASSES_PER_SHEET: usize = 300;

/// Most steps in a pass: a sanity limit that keeps the arithmetic far from
/// overflow; the driver's own geometry checks are stricter.
const MAX_STEPS: usize = 1_000_000;

/// The identifier line of a `.ti2`.
pub(crate) const TI2_IDENTIFIER: &str = "CTI2";

/// The value of `TARGET_INSTRUMENT` of a chart made for this instrument.
pub(crate) const TARGET_INSTRUMENT: &str = "X-Rite DTP70";

/// Another spelling of the instrument that Argyll versions have written.
const TARGET_INSTRUMENT_ALTERNATIVE: &str = "Xrite DTP70";

/// The paper's Y (percent) the levels of a chart without bars are taken
/// against when it has no `APPROX_WHITE_POINT`: a typical uncoated paper.
/// Lower than most papers, so that a patch looks lighter, never darker, than
/// it is.
pub const DEFAULT_PAPER_Y: f64 = 90.0;

/// The `SAMPLE_ID` of a padding patch, which `chartread` leaves out of the
/// `.ti3`.
pub(crate) const PADDING_ID: &str = "0";

/// The keywords of a chart that `chartread` carries into the `.ti3`, in its
/// order.
const CARRIED_KEYWORDS: [&str; 8] = [
    "SINGLE_DIM_STEPS",
    "COMP_GREY_STEPS",
    "MULTI_DIM_STEPS",
    "FULL_SPREAD_PATCHES",
    "TOTAL_INK_LIMIT",
    "FINAL_TOTAL_INK_LIMIT",
    "TEXT_SPACER_TOTAL_INK_LIMIT",
    "FINAL_TEXT_SPACER_TOTAL_INK_LIMIT",
];

/// A chart that cannot be used. Every message names the keyword or patch
/// at fault.
#[derive(Debug, Clone, PartialEq, Error)]
#[non_exhaustive]
pub enum ChartError {
    /// The text is not a CGATS file.
    #[error("the chart is not a readable CGATS file: {0}")]
    Syntax(#[from] ParseError),
    /// The first table has no patches (or there is no table).
    #[error("the chart has no patches")]
    NoPatches,
    /// A field every chart needs is missing.
    #[error("the chart has no {field} field")]
    MissingField {
        /// The field name.
        field: &'static str,
    },
    /// `COLOR_REP` is missing.
    #[error("the chart has no COLOR_REP keyword")]
    NoColorRep,
    /// A device or `XYZ_` value is not a number.
    #[error("patch {patch}: the value of {field} is not a number")]
    NotANumber {
        /// The 1-based position of the patch in the file.
        patch: usize,
        /// The field.
        field: String,
    },
    /// `STEPS_IN_PASS` is missing or not a whole number from 1.
    #[error("the chart has no STEPS_IN_PASS keyword, or it is not a whole number from 1")]
    BadSteps,
    /// Neither `PASSES_IN_STRIPS2` nor `PASSES_IN_STRIPS` is present.
    #[error("the chart has no PASSES_IN_STRIPS2 (or PASSES_IN_STRIPS) keyword")]
    NoPasses,
    /// `PASSES_IN_STRIPS2` holds something that is not a list of numbers.
    #[error("PASSES_IN_STRIPS2 \"{value}\" is not a list of numbers")]
    PassesNotNumbers {
        /// The keyword's value.
        value: String,
    },
    /// The passes keyword lists no sheets, or too many.
    #[error("the chart's {keyword} keyword lists {count} sheets")]
    BadSheetCount {
        /// The keyword used.
        keyword: &'static str,
        /// The number of sheets it lists.
        count: usize,
    },
    /// A sheet's pass count is not a whole number from 1.
    #[error(
        "sheet {sheet} of the chart has no passes, or not a whole number of them ({keyword} keyword)"
    )]
    BadPassCount {
        /// The 1-based sheet.
        sheet: usize,
        /// The keyword used.
        keyword: &'static str,
    },
    /// The passes of the sheets do not cover the patches.
    #[error(
        "the sheets have {total} passes of {steps} steps ({keyword} keyword), but the {patches} patches need {needed}"
    )]
    PassesDoNotCoverPatches {
        /// Passes the sheets add up to.
        total: usize,
        /// Steps per pass.
        steps: usize,
        /// The keyword used.
        keyword: &'static str,
        /// Patches in the chart.
        patches: usize,
        /// Passes the patches need.
        needed: usize,
    },
    /// An `XY_` keyword is missing: the chart was not laid out for the DTP70.
    #[error("the chart has no {keyword} keyword: it is not a chart made with dtp70 chart")]
    MissingXyKeyword {
        /// The keyword.
        keyword: &'static str,
    },
    /// An `XY_` keyword is not two numbers.
    #[error(
        "the chart's keyword {keyword} has a malformed value '{value}': two numbers in mm are expected"
    )]
    BadXyKeyword {
        /// The keyword.
        keyword: &'static str,
        /// Its value.
        value: String,
    },
    /// An index pattern does not parse.
    #[error("the {keyword} '{pattern}' does not parse")]
    BadIndexPattern {
        /// `STRIP_INDEX_PATTERN` or `PATCH_INDEX_PATTERN`.
        keyword: &'static str,
        /// The pattern.
        pattern: String,
    },
    /// A chart with `RANDOM_START` has a location the patterns do not spell.
    #[error("bad location field value '{location}' on patch {patch}")]
    BadLocation {
        /// The 1-based position of the patch in the file.
        patch: usize,
        /// Its `SAMPLE_LOC`.
        location: String,
    },
    /// Two patches have the same location.
    #[error("patches {first} and {second} have the same location '{location}'")]
    DuplicateLocation {
        /// The 1-based position of the first patch in the file.
        first: usize,
        /// The 1-based position of the second.
        second: usize,
        /// The location.
        location: String,
    },
    /// `DTP70_ALIGNMENT` is neither `BARS` nor `PATCHES`.
    #[error("DTP70_ALIGNMENT \"{value}\" is neither BARS nor PATCHES")]
    BadAlignment {
        /// The keyword's value.
        value: String,
    },
    /// A chart without bars has no `DTP70_LEFT_MARGIN`.
    #[error(
        "the chart has DTP70_ALIGNMENT \"PATCHES\" but no DTP70_LEFT_MARGIN keyword (the clear \
         paper left of the grid, mm)"
    )]
    NoLeftMargin,
    /// `DTP70_LEFT_MARGIN` is not one number, or one per row, each 0 or more.
    #[error(
        "DTP70_LEFT_MARGIN \"{value}\" is not one number of mm, or {rows} (one per row), each 0 \
         or more"
    )]
    BadLeftMargin {
        /// The keyword's value.
        value: String,
        /// Rows of the chart.
        rows: usize,
    },
    /// A chart without bars has no expected XYZ, which its alignment is
    /// chosen from.
    #[error(
        "the chart has DTP70_ALIGNMENT \"PATCHES\" but not the XYZ_X, XYZ_Y and XYZ_Z fields \
         its alignment is chosen from"
    )]
    PatchesNeedXyz,
    /// A chart with a negative increment has a sheet that is not full.
    #[error(
        "sheet {sheet} of the chart is not full, which a chart with a negative XY_PASS_INCREMENT \
         x or XY_STEP_INCREMENT y needs"
    )]
    ReversedPartSheet {
        /// The 1-based sheet.
        sheet: usize,
    },
}

/// Something about a chart that is not wrong enough to refuse it, but that
/// the user should be told.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChartWarning {
    /// The chart was made for another instrument.
    OtherInstrument {
        /// Its `TARGET_INSTRUMENT`.
        target_instrument: String,
    },
    /// The file has more than one table. Only the first (the patches) is
    /// used; a calibration table is not carried into the result.
    ExtraTables {
        /// How many tables the file has.
        table_count: usize,
    },
}

impl std::fmt::Display for ChartWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OtherInstrument { target_instrument } => {
                write!(f, "the chart was made for the {target_instrument}, not the DTP70")
            }
            Self::ExtraTables { table_count } => write!(
                f,
                "the chart has {table_count} tables; only the first (the patches) is used, \
                 a calibration table is not carried into the result"
            ),
        }
    }
}

/// One patch of a chart.
#[derive(Debug, Clone, PartialEq)]
pub struct Patch {
    /// `SAMPLE_ID`. `"0"` marks a padding patch.
    pub id: String,
    /// `SAMPLE_LOC`: the name of the patch's place on the sheet, such as `L2`.
    pub location: String,
    /// The values of the chart's device fields (`RGB_R`, `CMYK_C`, ...), in
    /// the order of [`Chart::device_fields`].
    pub device_values: Vec<f64>,
    /// The expected XYZ the `.ti2` holds (percent), if it has the `XYZ_X`,
    /// `XYZ_Y` and `XYZ_Z` fields. The wrong-sheet check uses it.
    pub expected_xyz: Option<Xyz>,
}

impl Patch {
    /// Whether this is a padding patch, which `chartread` leaves out of the
    /// `.ti3`.
    #[must_use]
    pub(crate) fn is_padding(&self) -> bool {
        self.id == PADDING_ID
    }
}

/// A chart: its patches, geometry and sheets.
#[derive(Debug, Clone, PartialEq)]
pub struct Chart {
    patches: Vec<Patch>,
    device_fields: Vec<String>,
    color_rep: String,
    carried_keywords: Vec<Keyword>,
    steps: usize,
    sheets: Vec<Sheet>,
    reading_order: Vec<usize>,
    sorted_by_location: bool,
    warnings: Vec<ChartWarning>,
}

/// The text of a cell that names something: an id or a location.
fn name_of(cell: &Cell) -> String {
    match cell.as_text() {
        Some(text) => text.into_owned(),
        None => cell.as_number().and_then(|n| cgats::format_real(n).ok()).unwrap_or_default(),
    }
}

/// The name of a device field? Not `SAMPLE_ID`, `SAMPLE_LOC`, `XYZ_*`, `LAB_*`.
pub(crate) fn is_device_field(name: &str) -> bool {
    !(name == "SAMPLE_ID"
        || name == "SAMPLE_LOC"
        || name.starts_with("XYZ_")
        || name.starts_with("LAB_"))
}

/// A whole number from 1 to `limit`, or `None`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is checked to be a whole number from 1 to `limit` first"
)]
fn whole_number(value: f64, limit: usize) -> Option<usize> {
    (value.fract() == 0.0 && value >= 1.0 && value <= limit as f64).then_some(value as usize)
}

/// The value of a count keyword: one whole number of at least 1.
pub(crate) fn count_keyword(table: &Table, name: &str, limit: usize) -> Option<usize> {
    let numbers = cgats::parse_numbers(table.keyword(name)?).ok()?;
    let [number] = numbers.as_slice() else { return None };
    whole_number(*number, limit)
}

/// A position or displacement in the sheet's plane, mm.
#[derive(Clone, Copy)]
struct XyMm {
    x_mm: f64,
    y_mm: f64,
}

/// The two numbers of an `XY_` keyword.
fn xy_keyword(table: &Table, keyword: &'static str) -> Result<XyMm, ChartError> {
    let value = table.keyword(keyword).ok_or(ChartError::MissingXyKeyword { keyword })?;
    match cgats::parse_numbers(value).as_deref() {
        Ok(&[x_mm, y_mm]) => Ok(XyMm { x_mm, y_mm }),
        _ => Err(ChartError::BadXyKeyword { keyword, value: value.to_owned() }),
    }
}

/// The passes of each sheet: `PASSES_IN_STRIPS` (one base 62 digit per
/// sheet) if present, as `chartread` prefers it, else `PASSES_IN_STRIPS2`.
fn passes_per_sheet(table: &Table) -> Result<(&'static str, Vec<usize>), ChartError> {
    let (keyword, counts): (&'static str, Vec<Option<usize>>) = if let Some(digits) =
        table.keyword("PASSES_IN_STRIPS")
    {
        let counts = digits
            .chars()
            .map(|c| match c {
                '0'..='9' => c.to_digit(10).map(|d| d as usize),
                'A'..='Z' => Some(c as usize - 'A' as usize + 10),
                'a'..='z' => Some(c as usize - 'a' as usize + 36),
                _ => None,
            })
            .collect();
        ("PASSES_IN_STRIPS", counts)
    } else if let Some(value) = table.keyword("PASSES_IN_STRIPS2") {
        let numbers = cgats::parse_numbers(value)
            .map_err(|_| ChartError::PassesNotNumbers { value: value.to_owned() })?;
        let counts = numbers.into_iter().map(|n| whole_number(n, MAX_PASSES_PER_SHEET)).collect();
        ("PASSES_IN_STRIPS2", counts)
    } else {
        return Err(ChartError::NoPasses);
    };
    if counts.is_empty() || counts.len() > MAX_SHEETS {
        return Err(ChartError::BadSheetCount { keyword, count: counts.len() });
    }
    let passes = counts
        .iter()
        .enumerate()
        .map(|(sheet, count)| match count {
            Some(count) if (1..=MAX_PASSES_PER_SHEET).contains(count) => Ok(*count),
            _ => Err(ChartError::BadPassCount { sheet: sheet + 1, keyword }),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((keyword, passes))
}

/// An index pattern keyword, or its default.
fn pattern_keyword(
    table: &Table,
    keyword: &'static str,
    default: &str,
) -> Result<IndexPattern, ChartError> {
    let pattern = table.keyword(keyword).unwrap_or(default);
    IndexPattern::parse(pattern)
        .map_err(|_| ChartError::BadIndexPattern { keyword, pattern: pattern.to_owned() })
}

/// The location scheme of a table: its `STRIP_INDEX_PATTERN`,
/// `PATCH_INDEX_PATTERN` and `INDEX_ORDER`, or their defaults.
pub(crate) fn location_scheme(table: &Table) -> Result<LocationScheme, ChartError> {
    Ok(LocationScheme {
        pass: pattern_keyword(table, "STRIP_INDEX_PATTERN", DEFAULT_PASS_PATTERN)?,
        step: pattern_keyword(table, "PATCH_INDEX_PATTERN", DEFAULT_STEP_PATTERN)?,
        order: if table.keyword("INDEX_ORDER") == Some("PATCH_THEN_STRIP") {
            IndexOrder::StepThenPass
        } else {
            IndexOrder::PassThenStep
        },
    })
}

/// The patches in reading order: by location if every location parses and
/// none repeats, else in the file's order (an error with `RANDOM_START`), as
/// `chartread` does. Returns the order and whether it is by location.
fn reading_order(table: &Table, patches: &[Patch]) -> Result<(Vec<usize>, bool), ChartError> {
    let scheme = location_scheme(table)?;
    let keys: Vec<Option<u64>> = patches.iter().map(|p| scheme.sort_key(&p.location)).collect();
    let in_file_order = || (0..patches.len()).collect::<Vec<_>>();
    if let Some(bad) = keys.iter().position(Option::is_none) {
        if table.keyword("RANDOM_START").is_some() {
            let location = patches.get(bad).map_or_default(|p| p.location.clone());
            return Err(ChartError::BadLocation { patch: bad + 1, location });
        }
        return Ok((in_file_order(), false));
    }
    let mut keyed: Vec<(u64, usize)> =
        keys.into_iter().flatten().enumerate().map(|(index, key)| (key, index)).collect();
    keyed.sort_unstable();
    for pair in keyed.windows(2) {
        if let [(first_key, first), (second_key, second)] = *pair
            && first_key == second_key
        {
            let location = patches.get(second).map_or_default(|p| p.location.clone());
            return Err(ChartError::DuplicateLocation {
                first: first + 1,
                second: second + 1,
                location,
            });
        }
    }
    Ok((keyed.into_iter().map(|(_, index)| index).collect(), true))
}

/// The `XY_` keywords of a chart.
struct Geometry {
    origin: XyMm,
    pass_increment: XyMm,
    step_increment: XyMm,
}

impl Geometry {
    /// Whether the steps run toward the leading edge.
    fn steps_reversed(&self) -> bool {
        self.step_increment.y_mm < 0.0
    }

    /// Whether the passes run right to left.
    fn passes_reversed(&self) -> bool {
        self.pass_increment.x_mm < 0.0
    }

    /// The grid of a sheet of `pass_count` passes of `steps` steps with
    /// `patch_count` real patches: the origin moved to row 0, column 0 and
    /// the increments made positive where they are negative.
    fn grid(&self, pass_count: usize, steps: usize, patch_count: usize) -> ChartGrid {
        let XyMm { x_mm: mut ox, y_mm: mut oy } = self.origin;
        let XyMm { x_mm: mut ax, y_mm: ay } = self.pass_increment;
        let XyMm { x_mm: px, y_mm: mut py } = self.step_increment;
        if self.passes_reversed() {
            ox += ax * pass_count.saturating_sub(1) as f64;
            ax = -ax;
        }
        if self.steps_reversed() {
            oy += py * steps.saturating_sub(1) as f64;
            py = -py;
        }
        ChartGrid {
            passes: pass_count,
            steps,
            patch_count,
            origin: ChartPoint::new(ox, oy),
            pass_increment: ChartOffset::new(ax, ay),
            pass_offset: ChartOffset::new(0.0, 0.0),
            step_increment: ChartOffset::new(px, py),
        }
    }
}

/// `DTP70_ALIGNMENT`: whether the chart is printed with alignment bars.
fn has_bars(table: &Table) -> Result<bool, ChartError> {
    match table.keyword("DTP70_ALIGNMENT") {
        None | Some("BARS") => Ok(true),
        Some("PATCHES") => Ok(false),
        Some(value) => Err(ChartError::BadAlignment { value: value.to_owned() }),
    }
}

/// `DTP70_LEFT_MARGIN`: the clear paper left of the grid beside each of the
/// `rows` rows, from the leading edge.
fn left_margins(table: &Table, rows: usize) -> Result<Vec<Millimetres>, ChartError> {
    let value = table.keyword("DTP70_LEFT_MARGIN").ok_or(ChartError::NoLeftMargin)?;
    let bad = || ChartError::BadLeftMargin { value: value.to_owned(), rows };
    let numbers = cgats::parse_numbers(value).map_err(|_| bad())?;
    if !numbers.iter().all(|margin| margin.is_finite() && *margin >= 0.0) {
        return Err(bad());
    }
    match numbers.as_slice() {
        [margin] => Ok(vec![Millimetres::new(*margin); rows]),
        margins if margins.len() == rows => {
            Ok(margins.iter().map(|&margin| Millimetres::new(margin)).collect())
        }
        _ => Err(bad()),
    }
}

/// The paper's Y the levels of a chart without bars are taken against:
/// `APPROX_WHITE_POINT`'s Y if it is a positive number, else
/// [`DEFAULT_PAPER_Y`].
fn paper_y(table: &Table) -> f64 {
    table
        .keyword("APPROX_WHITE_POINT")
        .and_then(|value| cgats::parse_numbers(value).ok())
        .and_then(|numbers| numbers.get(1).copied())
        .filter(|y| y.is_finite() && *y > 0.0)
        .unwrap_or(DEFAULT_PAPER_Y)
}

/// The reading order put in the order of the cells on each sheet: within a
/// full sheet, cell (row, col) takes the patch of step `steps - 1 - row` if
/// the steps are reversed and of pass `passes - 1 - col` if the passes are.
fn order_by_cells(
    reading_order: &[usize],
    sheets: &[Sheet],
    steps: usize,
    geometry: &Geometry,
) -> Result<Vec<usize>, ChartError> {
    let mut ordered = Vec::with_capacity(reading_order.len());
    for (number, sheet) in sheets.iter().enumerate() {
        if sheet.patch_count != sheet.pass_count * steps {
            return Err(ChartError::ReversedPartSheet { sheet: number + 1 });
        }
        let patches = sheet.patches_in(reading_order);
        for col in 0..sheet.pass_count {
            let pass = if geometry.passes_reversed() { sheet.pass_count - 1 - col } else { col };
            for row in 0..steps {
                let step = if geometry.steps_reversed() { steps - 1 - row } else { row };
                ordered.extend(patches.get(pass * steps + step));
            }
        }
    }
    Ok(ordered)
}

/// The levels of a sheet's cells for a chart without bars: the
/// [`Xyz::linear_srgb_green`] of each real patch's expected XYZ relative to
/// `paper_y`; `None` for a padding patch and an empty cell.
fn sheet_levels(
    chart_patches: &[Patch],
    cells: &[usize],
    cell_count: usize,
    paper_y: f64,
) -> Vec<Option<f64>> {
    (0..cell_count)
        .map(|cell| {
            let patch = cells.get(cell).and_then(|&index| chart_patches.get(index))?;
            if patch.is_padding() {
                return None;
            }
            patch.expected_xyz.map(|xyz| xyz.linear_srgb_green() / paper_y)
        })
        .collect()
}

/// The patches of the first table, in file order, and the names of the
/// device fields.
fn read_patches(table: &Table) -> Result<(Vec<Patch>, Vec<String>), ChartError> {
    let id_field =
        table.field_index("SAMPLE_ID").ok_or(ChartError::MissingField { field: "SAMPLE_ID" })?;
    let location_field =
        table.field_index("SAMPLE_LOC").ok_or(ChartError::MissingField { field: "SAMPLE_LOC" })?;
    let (device_fields, device_columns): (Vec<String>, Vec<usize>) = table
        .fields()
        .iter()
        .enumerate()
        .filter(|(_, name)| is_device_field(name))
        .map(|(column, name)| (name.clone(), column))
        .unzip();
    let xyz_columns: Option<[usize; 3]> = {
        let find = |name| table.field_index(name);
        find("XYZ_X").zip(find("XYZ_Y")).zip(find("XYZ_Z")).map(|((x, y), z)| [x, y, z])
    };
    let mut patches = Vec::with_capacity(table.rows().len());
    for (number, row) in table.rows().iter().enumerate() {
        let number_at = |column: usize| -> Result<f64, ChartError> {
            row.get(column).and_then(Cell::as_number).ok_or_else(|| ChartError::NotANumber {
                patch: number + 1,
                field: table.fields().get(column).cloned().unwrap_or_default(),
            })
        };
        let device_values =
            device_columns.iter().map(|&c| number_at(c)).collect::<Result<Vec<_>, _>>()?;
        let expected_xyz = xyz_columns
            .map(|[x, y, z]| {
                Ok::<_, ChartError>(Xyz { x: number_at(x)?, y: number_at(y)?, z: number_at(z)? })
            })
            .transpose()?;
        patches.push(Patch {
            id: row.get(id_field).map_or_default(name_of),
            location: row.get(location_field).map_or_default(name_of),
            device_values,
            expected_xyz,
        });
    }
    Ok((patches, device_fields))
}

/// The sheets: each takes the next `passes x steps` patches of the reading
/// order, the last what is left. One grid origin and increments serve every
/// sheet, so a short last sheet keeps the others' left position (unless the
/// passes are reversed: then each sheet's first column is its last pass).
fn derive_sheets(
    passes: &[usize],
    steps: usize,
    patch_count: usize,
    geometry: &Geometry,
) -> Vec<Sheet> {
    let mut sheets = Vec::with_capacity(passes.len());
    let (mut next_patch, mut next_pass) = (0, 0);
    for &pass_count in passes {
        let sheet_patches = (pass_count * steps).min(patch_count - next_patch);
        sheets.push(Sheet {
            pass_count,
            patch_count: sheet_patches,
            first_patch: next_patch,
            first_pass: next_pass,
            grid: geometry.grid(pass_count, steps, sheet_patches),
            alignment: ChartAlignment::Bars,
        });
        next_patch += sheet_patches;
        next_pass += pass_count;
    }
    sheets
}

impl Chart {
    /// Reads a chart from the text of a `.ti2`.
    ///
    /// # Errors
    ///
    /// [`ChartError::Syntax`] if the text is not CGATS; the other variants
    /// say what the chart lacks. See `Chart::from_document`.
    pub fn parse(text: &str) -> Result<Self, ChartError> {
        Self::from_document(&Document::parse(text)?)
    }

    /// Derives a chart from a parsed `.ti2`.
    ///
    /// The file must have `COLOR_REP`, `SAMPLE_ID` and `SAMPLE_LOC`;
    /// `STEPS_IN_PASS`; `PASSES_IN_STRIPS` or `PASSES_IN_STRIPS2` whose
    /// passes add up to what the patches need; the three `XY_` keywords with
    /// two numbers each; index patterns that parse; and, whenever the
    /// patches can be sorted, no two patches at one location.
    ///
    /// # Errors
    ///
    /// A [`ChartError`] naming the keyword, field or patch at fault.
    pub(crate) fn from_document(document: &Document) -> Result<Self, ChartError> {
        let table = document.first_table().filter(|t| !t.rows().is_empty());
        let table = table.ok_or(ChartError::NoPatches)?;
        let color_rep = table.keyword("COLOR_REP").ok_or(ChartError::NoColorRep)?.to_owned();
        let steps = count_keyword(table, "STEPS_IN_PASS", MAX_STEPS).ok_or(ChartError::BadSteps)?;
        let (passes_keyword, passes) = passes_per_sheet(table)?;
        let patch_count = table.rows().len();
        let needed = patch_count.div_ceil(steps);
        let total: usize = passes.iter().sum();
        if total != needed {
            return Err(ChartError::PassesDoNotCoverPatches {
                total,
                steps,
                keyword: passes_keyword,
                patches: patch_count,
                needed,
            });
        }
        let geometry = Geometry {
            origin: xy_keyword(table, "XY_ORIGIN")?,
            pass_increment: xy_keyword(table, "XY_PASS_INCREMENT")?,
            step_increment: xy_keyword(table, "XY_STEP_INCREMENT")?,
        };
        let (patches, device_fields) = read_patches(table)?;
        let (mut reading_order, sorted_by_location) = reading_order(table, &patches)?;
        let mut sheets = derive_sheets(&passes, steps, patch_count, &geometry);
        if geometry.steps_reversed() || geometry.passes_reversed() {
            reading_order = order_by_cells(&reading_order, &sheets, steps, &geometry)?;
        }
        if !has_bars(table)? {
            let margins = left_margins(table, steps)?;
            if !patches.iter().all(|patch| patch.expected_xyz.is_some()) {
                return Err(ChartError::PatchesNeedXyz);
            }
            let paper_y = paper_y(table);
            for sheet in &mut sheets {
                let cells = sheet.patches_in(&reading_order);
                let levels = sheet_levels(&patches, cells, sheet.pass_count * steps, paper_y);
                sheet.alignment =
                    ChartAlignment::Patches(PatchLayout::new(levels, margins.clone()));
            }
        }

        let carried_keywords = CARRIED_KEYWORDS
            .iter()
            .filter_map(|name| {
                table
                    .keyword(name)
                    .map(|value| Keyword { name: (*name).to_owned(), value: value.to_owned() })
            })
            .collect();
        let mut warnings = Vec::new();
        if document.tables.len() > 1 {
            warnings.push(ChartWarning::ExtraTables { table_count: document.tables.len() });
        }
        if let Some(target) = table.keyword("TARGET_INSTRUMENT")
            && target != TARGET_INSTRUMENT
            && target != TARGET_INSTRUMENT_ALTERNATIVE
        {
            warnings.push(ChartWarning::OtherInstrument { target_instrument: target.to_owned() });
        }
        Ok(Self {
            patches,
            device_fields,
            color_rep,
            carried_keywords,
            steps,
            sheets,
            reading_order,
            sorted_by_location,
            warnings,
        })
    }

    /// The patches in the order of the `.ti2`. Patch indexes everywhere else
    /// refer to this order.
    #[must_use]
    pub fn patches(&self) -> &[Patch] {
        &self.patches
    }

    /// The names of the device fields (`RGB_R`, ...), in file order.
    #[must_use]
    pub fn device_fields(&self) -> &[String] {
        &self.device_fields
    }

    /// `COLOR_REP`, for example `iRGB` or `CMYK`.
    #[must_use]
    pub fn color_rep(&self) -> &str {
        &self.color_rep
    }

    /// The keywords a result file carries over from the chart
    /// (`SINGLE_DIM_STEPS`, `TOTAL_INK_LIMIT`, ...), in `chartread`'s order.
    #[must_use]
    pub fn carried_keywords(&self) -> &[Keyword] {
        &self.carried_keywords
    }

    /// Steps (rows) in every pass.
    #[must_use]
    pub fn steps(&self) -> usize {
        self.steps
    }

    /// The sheets in reading order.
    #[must_use]
    pub fn sheets(&self) -> &[Sheet] {
        &self.sheets
    }

    /// The patch indexes in reading order: sheet after sheet, on each sheet
    /// pass after pass and step after step, in the order of the cells on the
    /// sheet (row 0 at the leading edge, column 0 at the left). For a chart
    /// with a negative `XY_` increment that is the reverse of the order of
    /// its locations along that index.
    #[must_use]
    pub fn reading_order(&self) -> &[usize] {
        &self.reading_order
    }

    /// Whether the reading order is the sort by location; `false` when a
    /// location could not be spelled and the file's order is used.
    #[must_use]
    pub fn is_sorted_by_location(&self) -> bool {
        self.sorted_by_location
    }

    /// The patch indexes of a sheet, in the sheet's cell order (patch `i` is
    /// row `i % steps`, column `i / steps`). Empty for a sheet that does not
    /// exist.
    #[must_use]
    pub fn sheet_patch_indexes(&self, sheet: usize) -> &[usize] {
        self.sheets.get(sheet).map_or_default(|s| s.patches_in(&self.reading_order))
    }

    /// The patches of a sheet in the sheet's cell order.
    pub fn sheet_patches(&self, sheet: usize) -> impl Iterator<Item = &Patch> {
        self.sheet_patch_indexes(sheet).iter().filter_map(|&index| self.patches.get(index))
    }

    /// The driver's check of every sheet (see [`Sheet::check`]) with
    /// `tolerances`, before anything is read. Sends nothing.
    ///
    /// # Errors
    ///
    /// The first sheet that fails, numbered from 1, with its error.
    pub fn check_sheets(
        &self,
        tolerances: &dtp70::Tolerances,
    ) -> Result<Vec<dtp70::Chart>, (usize, dtp70::ChartError)> {
        (1..)
            .zip(&self.sheets)
            .map(|(number, sheet)| sheet.check(tolerances).map_err(|error| (number, error)))
            .collect()
    }

    /// Whether every patch has an expected XYZ, which the wrong-sheet check
    /// needs.
    #[must_use]
    pub fn has_expected_xyz(&self) -> bool {
        self.patches.iter().all(|p| p.expected_xyz.is_some())
    }

    /// What the user should be told about the chart.
    #[must_use]
    pub fn warnings(&self) -> &[ChartWarning] {
        &self.warnings
    }
}

#[cfg(test)]
mod tests;

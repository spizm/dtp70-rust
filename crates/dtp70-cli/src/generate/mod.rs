//! `dtp70 chart`: making a chart for the instrument.
//!
//! The patches come from a `.ti1` (`ArgyllCMS`'s `targen` writes it). Two
//! files are made from it:
//!
//! - the **`.ti2`** `dtp70 read` (and `chartread`) reads the chart with: the
//!   patches in the `.ti1`'s order, each with the name of its place on the
//!   paper, and the keywords that say how the grid lies on the sheet
//!   (`XY_ORIGIN`, `XY_PASS_INCREMENT`, `XY_STEP_INCREMENT`, `STEPS_IN_PASS`,
//!   `PASSES_IN_STRIPS2`);
//! - the **PDF** to print: a page per sheet with the patches, the alignment
//!   bars beside them and the labels below ([`layout`] says where).
//!
//! The patches are placed in a random order unless asked otherwise, so that
//! the sheets of a chart do not look alike to a read's wrong-sheet check and
//! a printer's drift along the page does not line up with the patch set's
//! own order. Sheet after sheet is filled pass by pass; a last sheet has only
//! the passes it needs, in the same place as the others' first passes, and
//! the cells left in its last pass stay paper.
//!
//! Before anything is written the `.ti2` is read back as a read would read it
//! and every sheet's grid is put through the driver's checks, so a chart that
//! is written is one `dtp70 read` accepts.
//!
//! No instrument is involved: nothing here opens USB.

pub mod layout;
pub(crate) mod patches;
pub(crate) mod pdf;

use std::fmt::Write as _;
use std::path::Path;

use dtp70::{ChartGrid, Tolerances};
use thiserror::Error;

use self::layout::{LABEL_LINE_MM, PageLayout};
use self::patches::{PatchSet, TargetPatch, XYZ_FIELDS};
use self::pdf::Page;
use crate::cgats::{Cell, Document, Keyword, Table};
use crate::chart::{
    Chart, DEFAULT_PASS_PATTERN, DEFAULT_STEP_PATTERN, TARGET_INSTRUMENT, TI2_IDENTIFIER,
};
use crate::cli::ChartArgs;
use crate::console::Console;
use crate::error::{CliError, InputError};
use crate::files::{self, same_file};
use crate::output::{ORIGINATOR, Timestamp};

/// `DESCRIPTOR` of a `.ti2`, as `printtarg` writes it.
const DESCRIPTOR: &str = "Argyll Calibration Target chart information 2";

/// Letters a pass name is spelled with.
const PASS_LETTERS: usize = 26;

/// Most passes a chart may have: what the pass names (`A` to `Z`, then `AA`
/// to `ZZ`) can spell.
pub(crate) const MAX_PASSES: usize = PASS_LETTERS * (PASS_LETTERS + 1);

/// Largest number a random order is made from: `RANDOM_START` is read as a
/// signed 32-bit number by `ArgyllCMS`.
pub(crate) const MAX_SEED: u32 = i32::MAX.cast_unsigned();

/// Size of the labels' type, mm.
const LABEL_SIZE_MM: f64 = 3.0;

/// How far below the top of its line a label's baseline is, mm.
const LABEL_BASELINE_MM: f64 = 3.2;

/// More passes than can be named.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error(
    "the {patches} patches need {passes} passes of {steps} steps, and a chart has {MAX_PASSES} \
     passes at most: use larger paper, smaller patches or fewer patches"
)]
pub struct TooManyPasses {
    /// Patches of the `.ti1`.
    pub(crate) patches: usize,
    /// Passes they need.
    pub(crate) passes: usize,
    /// Steps in a pass.
    pub(crate) steps: usize,
}

/// A chart that could not be made.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum GenerateError {
    /// The patches do not fit a chart: for the user to change.
    #[error(transparent)]
    TooManyPasses(#[from] TooManyPasses),
    /// The chart made is not one a read accepts: a fault of this program.
    #[error("the chart made cannot be read back: {0}")]
    Unreadable(String),
}

/// The order the patches are placed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PatchOrder {
    /// The order of the `.ti1`: its first patch is `A1`.
    AsListed,
    /// A random order made from this number: the same number gives the same
    /// chart.
    Random {
        /// The `RANDOM_START` of the `.ti2`.
        seed: u32,
    },
}

/// A chart, made: the texts of its two files and what it holds.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GeneratedChart {
    /// The text of the `.ti2`.
    pub(crate) ti2: String,
    /// The bytes of the PDF.
    pub(crate) pdf: Vec<u8>,
    /// The chart as a read derives it from the `.ti2`.
    pub(crate) chart: Chart,
}

/// A sequence of numbers that depends only on its seed (`SplitMix64`), for a
/// shuffle that is the same on every machine.
struct Shuffler(u64);

impl Shuffler {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number below `bound` (which is not 0).
    fn below(&mut self, bound: usize) -> usize {
        let bound = u64::try_from(bound).unwrap_or(u64::MAX).max(1);
        usize::try_from(self.next() % bound).unwrap_or(0)
    }
}

/// Which patch (an index into the `.ti1`'s order) lies at each place of the
/// chart, the places counted sheet after sheet, pass after pass, step after
/// step.
fn placement(patch_count: usize, order: PatchOrder) -> Vec<usize> {
    let mut placement: Vec<usize> = (0..patch_count).collect();
    if let PatchOrder::Random { seed } = order {
        let mut shuffler = Shuffler(u64::from(seed));
        for last in (1..patch_count).rev() {
            placement.swap(last, shuffler.below(last + 1));
        }
    }
    placement
}

/// The name of a pass: `A` to `Z`, then `AA` to `ZZ`, as the pass pattern
/// `A-Z, A-Z` spells them. `None` beyond [`MAX_PASSES`].
fn pass_name(pass: usize) -> Option<String> {
    let letter = |index: usize| (b'A'..=b'Z').nth(index).map(char::from);
    let mut name = String::with_capacity(2);
    if let Some(high) = (pass / PASS_LETTERS).checked_sub(1) {
        name.push(letter(high)?);
    }
    name.push(letter(pass % PASS_LETTERS)?);
    Some(name)
}

/// The passes on each sheet: full sheets, then what the rest needs.
fn passes_per_sheet(total_passes: usize, layout: &PageLayout) -> Vec<usize> {
    let full = total_passes / layout.passes();
    let rest = total_passes % layout.passes();
    let mut sheets = vec![layout.passes(); full];
    if rest > 0 {
        sheets.push(rest);
    }
    sheets
}

/// Two lengths as an `XY_` keyword holds them.
fn xy(x_mm: f64, y_mm: f64) -> String {
    format!("{x_mm:.6} {y_mm:.6}")
}

/// The text of the `.ti2`.
fn ti2_text(
    set: &PatchSet,
    layout: &PageLayout,
    order: PatchOrder,
    placement: &[usize],
    sheets: &[usize],
    created: Timestamp,
) -> Result<String, GenerateError> {
    let internal = |error: &dyn std::fmt::Display| GenerateError::Unreadable(error.to_string());
    let paper = layout.paper();
    let origin_mm = layout.origin_mm();

    let mut keywords = vec![
        Keyword::new("DESCRIPTOR", DESCRIPTOR),
        Keyword::new("ORIGINATOR", ORIGINATOR),
        Keyword::new("CREATED", created.to_string()),
        Keyword::new("TARGET_INSTRUMENT", TARGET_INSTRUMENT),
    ];
    keywords.extend(set.carried_keywords().iter().cloned());
    keywords.push(Keyword::new("COLOR_REP", set.color_rep()));
    keywords
        .push(Keyword::new("PAPER_SIZE", format!("{:.1}x{:.1}", paper.width_mm, paper.length_mm)));
    if let PatchOrder::Random { seed } = order {
        keywords.push(Keyword::new("RANDOM_START", seed.to_string()));
    }
    let passes: Vec<String> = sheets.iter().map(ToString::to_string).collect();
    keywords.extend([
        Keyword::new("XY_ORIGIN", xy(origin_mm.0, origin_mm.1)),
        Keyword::new("XY_PASS_INCREMENT", xy(layout.patch_mm(), 0.0)),
        Keyword::new("XY_STEP_INCREMENT", xy(0.0, layout.patch_mm())),
        Keyword::new("XY_SHEET_SIZE", xy(paper.width_mm, paper.length_mm)),
        Keyword::new("STEPS_IN_PASS", layout.steps().to_string()),
        Keyword::new("PASSES_IN_STRIPS2", passes.join(",")),
        Keyword::new("STRIP_INDEX_PATTERN", DEFAULT_PASS_PATTERN),
        Keyword::new("PATCH_INDEX_PATTERN", DEFAULT_STEP_PATTERN),
        Keyword::new("INDEX_ORDER", "STRIP_THEN_PATCH"),
    ]);

    let mut fields = vec!["SAMPLE_ID".to_owned(), "SAMPLE_LOC".to_owned()];
    fields.extend(set.model().fields().iter().map(|&field| field.to_owned()));
    if set.has_expected_xyz() {
        fields.extend(XYZ_FIELDS.map(str::to_owned));
    }
    let mut table = Table::new(keywords, fields).map_err(|error| internal(&error))?;

    // The place of every patch, then the rows in the .ti1's order.
    let mut locations = vec![String::new(); placement.len()];
    for (place, &patch) in placement.iter().enumerate() {
        let name = pass_name(place / layout.steps())
            .ok_or_else(|| internal(&"a pass beyond the names"))?;
        if let Some(location) = locations.get_mut(patch) {
            *location = format!("{name}{}", place % layout.steps() + 1);
        }
    }
    for (patch, location) in set.patches().iter().zip(locations) {
        let TargetPatch { id, device, expected_xyz } = patch;
        let mut row = vec![id.clone(), Cell::Quoted(location)];
        row.extend(device.iter().copied().map(Cell::Real));
        if let Some(xyz) = expected_xyz {
            row.extend([xyz.x, xyz.y, xyz.z].map(Cell::Real));
        }
        table.push_row(row).map_err(|error| internal(&error))?;
    }
    Document { identifier: TI2_IDENTIFIER.to_owned(), tables: vec![table] }
        .to_text()
        .map_err(|error| internal(&error))
}

/// What every sheet's label ends with: the random start, if any, and the date.
fn label_tail(order: PatchOrder, created: Timestamp) -> String {
    match order {
        PatchOrder::Random { seed } => format!(" - random start {seed} - {created}"),
        PatchOrder::AsListed => format!(" - {created}"),
    }
}

/// How many characters of a label fit in `room_mm`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the quotient is finite, not negative and a few hundred at most"
)]
fn label_capacity(room_mm: f64) -> usize {
    (room_mm / (pdf::COURIER_ADVANCE * LABEL_SIZE_MM)).floor().max(0.0) as usize
}

/// The label under the grid of a sheet, cut to `capacity` characters.
fn page_label(name: &str, sheet: usize, sheet_count: usize, tail: &str, capacity: usize) -> String {
    format!("{name} {sheet}/{sheet_count} - print at 100%, feed this side up, top edge first{tail}")
        .chars()
        .take(capacity)
        .collect()
}

/// The pages of the print file: one per sheet of the chart.
fn pages(
    set: &PatchSet,
    layout: &PageLayout,
    chart: &Chart,
    name: &str,
    label_tail: &str,
) -> Vec<Page> {
    let paper = layout.paper();
    let patch_mm = layout.patch_mm();
    let mark = set.mark();
    let label_left_mm = layout.lane_mm() - 0.5 * paper.width_mm;
    let label_capacity = label_capacity(-2.0 * label_left_mm);
    let pass_baseline_mm = layout.grid_bottom_mm() + LABEL_BASELINE_MM;

    let mut pages = Vec::with_capacity(chart.sheets().len());
    for (index, sheet) in chart.sheets().iter().enumerate() {
        let mut page = Page::new(paper);
        for (place, &patch) in chart.sheet_patch_indexes(index).iter().enumerate() {
            let Some(patch) = set.patches().get(patch) else { continue };
            page.rectangle(
                set.model().fill(&patch.device),
                layout.pass_left_mm(place / layout.steps()),
                layout.step_top_mm(place % layout.steps()),
                patch_mm,
                patch_mm,
            );
        }
        // The bars: black beside the even steps, the first included, paper beside
        // the odd ones; the right bar after this sheet's last pass.
        let bars_left_mm =
            [layout.grid_left_mm() - patch_mm, layout.pass_left_mm(sheet.pass_count)];
        for step in (0..layout.steps()).step_by(2) {
            for left_mm in bars_left_mm {
                page.rectangle(mark, left_mm, layout.step_top_mm(step), patch_mm, patch_mm);
            }
        }
        for pass in 0..sheet.pass_count {
            if let Some(name) = pass_name(sheet.first_pass + pass) {
                let centre_mm = layout.pass_left_mm(pass) + 0.5 * patch_mm;
                page.centred_text(mark, centre_mm, pass_baseline_mm, LABEL_SIZE_MM, &name);
            }
        }
        let label = page_label(name, index + 1, chart.sheets().len(), label_tail, label_capacity);
        page.text(mark, label_left_mm, pass_baseline_mm + LABEL_LINE_MM, LABEL_SIZE_MM, &label);
        pages.push(page);
    }
    pages
}

/// Makes the chart of a patch set: the `.ti2` and the PDF.
///
/// `name` is the chart's name on the page labels and in the PDF's title;
/// `created` goes into the `.ti2`'s `CREATED` and onto the labels.
///
/// # Errors
///
/// [`GenerateError::TooManyPasses`] if the patches need more passes than can
/// be named; [`GenerateError::Unreadable`] if the chart made does not read
/// back as it was laid out, or a sheet's grid fails the driver's checks (a
/// fault of this program: nothing should be written).
pub(crate) fn generate(
    set: &PatchSet,
    layout: &PageLayout,
    order: PatchOrder,
    name: &str,
    created: Timestamp,
) -> Result<GeneratedChart, GenerateError> {
    let patch_count = set.patches().len();
    let total_passes = patch_count.div_ceil(layout.steps());
    if total_passes > MAX_PASSES {
        return Err(TooManyPasses {
            patches: patch_count,
            passes: total_passes,
            steps: layout.steps(),
        }
        .into());
    }
    let placement = placement(patch_count, order);
    let sheets = passes_per_sheet(total_passes, layout);
    let ti2 = ti2_text(set, layout, order, &placement, &sheets, created)?;

    // Read it back as a read does.
    let chart = Chart::parse(&ti2).map_err(|error| GenerateError::Unreadable(error.to_string()))?;
    if chart.reading_order() != placement {
        return Err(GenerateError::Unreadable(
            "the patches do not come off the sheets in the order they were placed in".to_owned(),
        ));
    }
    for (index, sheet) in chart.sheets().iter().enumerate() {
        dtp70::Chart::check(&ChartGrid::from(&sheet.grid), &Tolerances::default())
            .map_err(|error| GenerateError::Unreadable(format!("sheet {}: {error}", index + 1)))?;
    }

    let producer = concat!("dtp70 ", env!("CARGO_PKG_VERSION"));
    let pages = pages(set, layout, &chart, name, &label_tail(order, created));
    let pdf = pdf::document(name, producer, &pages);
    Ok(GeneratedChart { ti2, pdf, chart })
}

/// A number made from a time, for a random order nobody chose.
fn seed_from(created: Timestamp) -> u32 {
    // FNV-1a over the time's text, kept within MAX_SEED.
    created
        .to_iso8601()
        .bytes()
        .fold(0x811C_9DC5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193))
        & MAX_SEED
}

/// What `dtp70 chart` prints once the files are written.
fn summary(
    set: &PatchSet,
    layout: &PageLayout,
    order: PatchOrder,
    chart: &Chart,
    chart_path: &Path,
    pdf_path: &Path,
) -> String {
    let sheets = chart.sheets();
    let passes: Vec<String> = sheets.iter().map(|sheet| sheet.pass_count.to_string()).collect();
    let mut text = format!(
        "{} patches ({}, printed as {}) on paper of {}:\n  {} mm patches, {} passes x {} steps \
         on a full sheet, {} sheet{} (passes: {})\n",
        set.patches().len(),
        set.color_rep(),
        set.model().print_space(),
        layout.paper(),
        layout.patch_mm(),
        layout.passes(),
        layout.steps(),
        sheets.len(),
        if sheets.len() == 1 { "" } else { "s" },
        passes.join(", "),
    );
    // Writing to a String cannot fail.
    let _ = match order {
        PatchOrder::Random { seed } => {
            writeln!(text, "  patches in random order (--seed {seed} makes this chart again)")
        }
        PatchOrder::AsListed => writeln!(text, "  patches in the order of the .ti1"),
    };
    let _ = write!(
        text,
        "Wrote {} and {}.\n\
         Print the PDF at exactly 100% (no \"fit to page\") with colour management off, on paper \
         of {}.\n\
         Then read it with: dtp70 read {} RESULT.ti3\n",
        chart_path.display(),
        pdf_path.display(),
        layout.paper(),
        chart_path.display(),
    );
    text
}

/// `dtp70 chart`: reads the `.ti1`, makes the chart and writes the `.ti2` and
/// the PDF, both to temporary files first and then renamed. Opens no
/// instrument and **sends** nothing.
///
/// # Errors
///
/// [`CliError::Usage`] for a paper, patch size or margin no chart can be
/// laid out with; [`CliError::Input`] if the `.ti1` cannot be read or used,
/// the patches need more passes than a chart has, or an output path is the
/// `.ti1`, the other output, not a file, or exists without `--force`;
/// [`CliError::NotWritten`] if a file
/// cannot be written; [`CliError::Internal`] if the chart made fails its own
/// check.
pub(crate) fn chart<K: Console>(
    args: &ChartArgs,
    console: &mut K,
    now: fn() -> Timestamp,
) -> Result<(), CliError> {
    let layout = PageLayout::new(args.paper, args.patch_size, args.margin)
        .map_err(|error| CliError::Usage(error.to_string()))?;
    let chart_path = &args.chart;
    let pdf_path = &args.pdf.clone().unwrap_or_else(|| chart_path.with_extension("pdf"));
    for (first, second) in
        [(&args.patches, chart_path), (&args.patches, pdf_path), (chart_path, pdf_path)]
    {
        if same_file(first, second) {
            return Err(
                InputError::SameFile { first: first.clone(), second: second.clone() }.into()
            );
        }
    }
    for output in [chart_path, pdf_path] {
        if files::is_other_than_file(output) {
            return Err(InputError::OutputNotAFile { output: output.clone() }.into());
        }
        // A chart made again has another order (or another layout): sheets printed
        // from the one replaced would be read as the wrong patches.
        if !args.force && files::exists(output) {
            return Err(InputError::OutputExists { path: output.clone() }.into());
        }
    }

    let text = files::read_text(&args.patches).map_err(InputError::File)?;
    let set = PatchSet::parse(&text)
        .map_err(|error| InputError::Patches { path: args.patches.clone(), error })?;
    if !set.has_expected_xyz() {
        log::warn!(
            "{} has no XYZ_X, XYZ_Y and XYZ_Z fields: a read of this chart cannot tell when the \
             wrong sheet is in the feeder",
            args.patches.display()
        );
    }

    let created = now();
    let order = if args.no_random {
        PatchOrder::AsListed
    } else {
        PatchOrder::Random { seed: args.seed.unwrap_or_else(|| seed_from(created)) }
    };
    let name = chart_path.file_stem().map_or_default(|stem| stem.to_string_lossy().into_owned());
    let made = generate(&set, &layout, order, &name, created).map_err(|error| match error {
        GenerateError::TooManyPasses(error) => {
            InputError::ChartTooLarge { path: args.patches.clone(), error }.into()
        }
        GenerateError::Unreadable(_) => CliError::Internal(error.to_string()),
    })?;

    // Both or neither: a .ti2 and a PDF of two different charts must not be left
    // side by side.
    files::write_together(&[(pdf_path, &made.pdf), (chart_path, made.ti2.as_bytes())])
        .map_err(CliError::NotWritten)?;
    console.say(&summary(&set, &layout, order, &made.chart, chart_path, pdf_path));
    Ok(())
}

#[cfg(test)]
mod tests;

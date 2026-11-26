//! `dtp70 chart`: the command around [`crate::generate`], which makes the
//! chart: the checks of the paths, the `.ti1` read, the two files written and
//! the summary printed.

use std::fmt::Write as _;
use std::path::Path;

use crate::chart::Chart;
use crate::cli::ChartArgs;
use crate::console::Console;
use crate::error::{CliError, InputError};
use crate::files::{self, same_file};
use crate::generate::layout::PageLayout;
use crate::generate::patches::PatchSet;
use crate::generate::{GenerateError, MAX_SEED, PatchOrder, generate};
use crate::output::Timestamp;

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
        layout.patch().get(),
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

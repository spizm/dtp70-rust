//! `dtp70 target`: the command around [`crate::target`]: the paths, the
//! source `.ti2` read, the chart checked as `dtp70 read` will check it, and
//! the file written.

use dtp70::Tolerances;

use crate::cgats::Document;
use crate::chart::Chart;
use crate::cli::TargetArgs;
use crate::console::Console;
use crate::error::{CliError, InputError};
use crate::files::{self, same_file};
use crate::target::Mounting;

/// `dtp70 target`: reads the target's `.ti2`, makes its DTP70 chart, checks
/// every sheet as `dtp70 read` does before it opens the instrument, and
/// writes the chart (to a temporary file first, then renamed). Opens no
/// instrument and **sends** nothing.
///
/// # Errors
///
/// [`CliError::Input`] if the source cannot be read or is not the target's
/// `.ti2`, the chart is the source, not a file or exists without `--force`,
/// or the chart made fails the driver's check (the mounting puts the grid
/// where it cannot be read); [`CliError::NotWritten`] if it cannot be
/// written; [`CliError::Internal`] if the chart made cannot be written as
/// text.
pub(crate) fn target<K: Console>(args: &TargetArgs, console: &mut K) -> Result<(), CliError> {
    let chart_path = &args.chart;
    if same_file(&args.source, chart_path) {
        return Err(InputError::SameFile {
            first: args.source.clone(),
            second: chart_path.clone(),
        }
        .into());
    }
    if files::is_other_than_file(chart_path) {
        return Err(InputError::OutputNotAFile { output: chart_path.clone() }.into());
    }
    if !args.force && files::exists(chart_path) {
        return Err(InputError::OutputExists { path: chart_path.clone() }.into());
    }

    let text = files::read_text(&args.source).map_err(InputError::File)?;
    let source = Document::parse(&text)
        .map_err(|error| InputError::Chart { path: args.source.clone(), error: error.into() })?;
    let mounting = Mounting { grid_top: args.grid_top, grid_left: args.grid_left };
    let document = args
        .target
        .chart(&source, mounting)
        .map_err(|error| InputError::Target { path: args.source.clone(), error })?;
    let ti2 = document.to_text().map_err(|error| CliError::Internal(error.to_string()))?;

    // The checks `dtp70 read` makes before it opens the instrument.
    let chart = Chart::parse(&ti2)
        .map_err(|error| InputError::Chart { path: chart_path.clone(), error })?;
    for (index, sheet) in chart.sheets().iter().enumerate() {
        sheet.check(&Tolerances::default()).map_err(|error| InputError::Sheet {
            path: chart_path.clone(),
            sheet: index + 1,
            error,
        })?;
    }

    files::write_atomically(chart_path, ti2.as_bytes()).map_err(CliError::NotWritten)?;
    console.say(&format!(
        "Wrote {chart} ({patches} patches of the {name}, read without alignment bars).\n\
         Feed the target R end first, printed side up, on a carrier sheet: its grid's top \
         {top:.1} mm from the carrier's leading edge, its left edge {left:.1} mm from the \
         carrier's centre line, square to the carrier.\n\
         Then read it with: dtp70 read {chart} RESULT.ti3\n",
        chart = chart_path.display(),
        patches = chart.patches().len(),
        name = args.target.name(),
        top = args.grid_top.get(),
        left = args.grid_left.get(),
    ));
    Ok(())
}

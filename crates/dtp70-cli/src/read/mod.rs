//! `dtp70 read`: a chart, sheet by sheet, into a result file.
//!
//! The order of a read, which is the order in which things can go wrong
//! cheaply:
//!
//! 1. The chart is read and its sheets derived; `--resume` takes the sheets
//!    already in hand from `OUTPUT.partial`; `--sheet` chooses where to
//!    start; the output path is tried; every sheet's grid is checked by the
//!    driver. A failure here ends the command with the instrument untouched
//!    ([`CliError::Input`]).
//! 2. The instrument is opened and a session started
//!    ([`CliError::NoInstrument`]); the grids are checked again, now with
//!    the instrument's scale constants.
//! 3. The sheets are read (the sheet loop in `session`). However that ends, the session is
//!    closed: the lamp off, a gripped sheet ejected, the LED idle.
//! 4. The result is written: `OUTPUT` if every sheet is in hand, else the
//!    complete sheets to `OUTPUT.partial`.

mod prompts;
mod session;

use std::path::{Path, PathBuf};

use dtp70::usb::DeviceSelector;
use dtp70::{Options, TriggerMode};

use self::session::{LoopEnd, Reading};
use crate::cgats::Document;
use crate::chart::{Chart, ChartError};
use crate::cli::{ReadArgs, output_format};
use crate::colorimetry::CalibrationStandard;
use crate::commands::close_session as close;
use crate::connect::Connect;
use crate::console::Console;
use crate::error::{CliError, InputError, OutputFailure};
use crate::files;
use crate::output::{Measurement, OutputFormat, Provenance, Timestamp, partial};

/// The identifier of a `.ti2`.
const TI2_IDENTIFIER: &str = "CTI2";

/// The environment variable that gives the calibration standard, as in
/// `ArgyllCMS`.
pub const STANDARD_VARIABLE: &str = "ARGYLL_XCALSTD";

/// Everything a read needs to know, from the command line and the
/// environment.
#[derive(Debug, Clone)]
pub struct ReadPlan {
    /// The `.ti2`.
    pub chart: PathBuf,
    /// The result file.
    pub output: PathBuf,
    /// How the result is written.
    pub format: OutputFormat,
    /// The calibration standard of the result.
    pub standard: CalibrationStandard,
    /// The 1-based sheet to start at, if given.
    pub first_sheet: Option<usize>,
    /// Whether to take the sheets in `OUTPUT.partial`.
    pub resume: bool,
    /// The driver's options.
    pub options: Options,
    /// Which instrument.
    pub selector: DeviceSelector,
}

impl ReadPlan {
    /// The plan for the arguments of `dtp70 read` and the value of
    /// `ARGYLL_XCALSTD`, if set.
    ///
    /// The calibration standard is `--calstd`, else the variable if it is
    /// exactly `XRDI`, `XRGA` or `GMDI` (anything else is ignored with a
    /// warning, as Argyll's driver ignores it), else XRDI.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a value the driver refuses or an output that
    /// is the chart.
    pub fn new(args: &ReadArgs, environment_standard: Option<&str>) -> Result<Self, CliError> {
        let options = args.driver.options(TriggerMode::OperatorOrButton)?;
        let standard = match (args.calstd, environment_standard) {
            (Some(standard), _) => standard.into(),
            (None, Some(name)) => match name.parse::<CalibrationStandard>() {
                Ok(standard) if standard.as_str() == name => standard,
                _ => {
                    log::warn!("{STANDARD_VARIABLE}='{name}' ignored: expected XRDI, XRGA or GMDI");
                    CalibrationStandard::default()
                }
            },
            (None, None) => CalibrationStandard::default(),
        };
        if same_file(&args.chart, &args.output) {
            return Err(InputError::OutputIsChart.into());
        }
        Ok(Self {
            chart: args.chart.clone(),
            output: args.output.clone(),
            format: output_format(args.format, &args.output),
            standard,
            first_sheet: args.sheet.map(|sheet| sheet as usize),
            resume: args.resume,
            options,
            selector: args.device.selector(),
        })
    }

    /// The partial file of this read.
    #[must_use]
    pub fn partial_path(&self) -> PathBuf {
        files::partial_path(&self.output)
    }
}

/// Whether two paths name the same file: the same path, or the same file once
/// both exist.
fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// Reads and checks the chart.
fn load_chart(path: &Path) -> Result<Chart, InputError> {
    let text = files::read_text(path)?;
    let chart_error = |error| InputError::Chart { path: path.to_owned(), error };
    let document = Document::parse(&text).map_err(|e| chart_error(ChartError::Syntax(e)))?;
    if document.identifier != TI2_IDENTIFIER {
        return Err(InputError::NotTi2 { path: path.to_owned(), found: document.identifier });
    }
    let chart = Chart::from_document(&document).map_err(chart_error)?;
    for warning in chart.warnings() {
        log::warn!("{}: {warning}", path.display());
    }
    Ok(chart)
}

/// What a verbose read says about the chart.
fn describe(chart: &Chart) {
    log::info!("Steps in each pass = {}", chart.steps());
    let passes: Vec<String> =
        chart.sheets().iter().map(|sheet| sheet.pass_count.to_string()).collect();
    log::info!("Passes in each sheet = {}", passes.join(", "));
    if let Some(sheet) = chart.sheets().first() {
        let grid = &sheet.grid;
        log::info!(
            "XY layout origin {:.6} {:.6}, pass increment {:.6} {:.6}, step increment {:.6} {:.6} mm",
            grid.origin_x_mm,
            grid.origin_y_mm,
            grid.pass_increment_x_mm,
            grid.pass_increment_y_mm,
            grid.step_increment_x_mm,
            grid.step_increment_y_mm
        );
    }
    if !chart.is_sorted_by_location() {
        log::info!(
            "The locations do not follow the index patterns: the patches are read in the order of the .ti2"
        );
    }
    if chart.sheets().len() > 1 && !chart.has_expected_xyz() {
        log::info!("The .ti2 has no XYZ_ fields: the wrong-sheet check is off");
    }
}

/// Which sheets this run reads: from `--sheet` on, else (without `--sheet`)
/// those the partial file did not hold complete.
fn sheets_to_read(
    plan: &ReadPlan,
    chart: &Chart,
    measurement: &Measurement,
) -> Result<Vec<bool>, InputError> {
    let count = chart.sheets().len();
    if let Some(first) = plan.first_sheet
        && first > count
    {
        return Err(InputError::NoSuchSheet { sheet: first, count });
    }
    let first_index = plan.first_sheet.map_or(0, |first| first - 1);
    Ok((0..count)
        .map(|sheet| {
            sheet >= first_index
                && (plan.first_sheet.is_some() || !measurement.is_sheet_complete(chart, sheet))
        })
        .collect())
}

/// Writes a file of the result.
fn write_result(
    path: &Path,
    text: Result<String, crate::output::OutputError>,
) -> Result<(), CliError> {
    let output_error = |error: OutputFailure| CliError::Output { path: path.to_owned(), error };
    let text = text.map_err(|error| output_error(error.into()))?;
    files::write_atomically(path, text.as_bytes()).map_err(|error| output_error(error.into()))
}

/// Reads the chart of `plan` on the instrument `connect` gives.
///
/// See the module documentation for the order. `now` gives the time written
/// to the file's `CREATED`.
///
/// **Sends**, once the instrument is open: a session start (queries, then
/// `EP`, which moves the paper if a sheet is gripped), for each sheet the
/// hold (`GP`, which moves the paper), the read (head and paper move, lamp
/// on) and the eject, and a session close.
///
/// # Errors
///
/// A [`CliError`]: [`CliError::Input`] before the instrument is touched;
/// [`CliError::NoInstrument`] if it cannot be opened; [`CliError::GaveUp`]
/// or [`CliError::Incomplete`] when the chart is not complete (the sheets
/// read are in the partial file); [`CliError::Output`] if the result cannot
/// be written.
pub fn read<C: Connect, K: Console>(
    plan: &ReadPlan,
    connect: &mut C,
    console: &mut K,
    now: impl Fn() -> Timestamp,
) -> Result<(), CliError> {
    let chart = load_chart(&plan.chart)?;
    describe(&chart);
    let partial_path = plan.partial_path();
    let mut measurement = Measurement::new(&chart, plan.standard);
    if plan.resume {
        let text = files::read_text(&partial_path).map_err(InputError::PartialFile)?;
        let resumed = partial::resume(&chart, &text, plan.standard)
            .map_err(|error| InputError::Partial { path: partial_path.clone(), error })?;
        console.say(&format!(
            "Resuming: {} of {} sheets taken from {}\n",
            resumed.sheets_kept,
            resumed.sheets_total,
            partial_path.display()
        ));
        measurement = resumed.measurement;
    }
    let to_read = sheets_to_read(plan, &chart, &measurement)?;
    if !to_read.contains(&true) {
        console.say(&format!("Every sheet is in {}: nothing to read.\n", partial_path.display()));
        return finish(plan, &chart, &measurement, 0, LoopEnd::Done, console, &now);
    }
    files::check_writable(&plan.output)
        .map_err(|error| InputError::OutputNotWritable { output: plan.output.clone(), error })?;
    check_grids(plan, &chart, &to_read, |grid| {
        dtp70::Chart::check(grid, &plan.options.tolerances)
    })?;

    connect.prepare(&chart);
    let mut dtp70 = connect.start(&plan.selector, plan.options).map_err(CliError::NoInstrument)?;
    // Now the scale constants are known, check 10 (the head's X range) runs too.
    let grids = match check_grids(plan, &chart, &to_read, |grid| dtp70.check_chart(grid)) {
        Ok(grids) => grids,
        Err(error) => {
            close(console, dtp70);
            return Err(error.into());
        }
    };

    let (end, sheets_read) = {
        let mut reading = Reading::new(&chart, &grids, &mut measurement, plan.standard, console);
        let end = reading.read_sheets(&mut dtp70);
        (end, reading.sheets_read)
    };
    if matches!(end, LoopEnd::Done) && sheets_read > 0 {
        console.say("\nPlease remove the last sheet from the instrument\n");
    }
    close(console, dtp70);
    finish(plan, &chart, &measurement, sheets_read, end, console, &now)
}

/// The driver's check of every sheet to read.
fn check_grids(
    plan: &ReadPlan,
    chart: &Chart,
    to_read: &[bool],
    check: impl Fn(&dtp70::ChartGrid) -> Result<dtp70::Chart, dtp70::ChartError>,
) -> Result<Vec<Option<dtp70::Chart>>, InputError> {
    chart
        .sheets()
        .iter()
        .zip(to_read)
        .enumerate()
        .map(|(index, (sheet, &wanted))| {
            if !wanted {
                return Ok(None);
            }
            check(&dtp70::ChartGrid::from(&sheet.grid)).map(Some).map_err(|error| {
                InputError::Sheet { path: plan.chart.clone(), sheet: index + 1, error }
            })
        })
        .collect()
}

/// Writes the result: `OUTPUT` if every sheet is in hand, else the complete
/// sheets to the partial file, and says how the read ended.
///
/// `end` says whether the operator gave up, and after which error.
fn finish<K: Console>(
    plan: &ReadPlan,
    chart: &Chart,
    measurement: &Measurement,
    sheets_read: usize,
    end: LoopEnd,
    console: &mut K,
    now: &impl Fn() -> Timestamp,
) -> Result<(), CliError> {
    let provenance = Provenance::new(now());
    let missing: Vec<usize> = (0..chart.sheets().len())
        .filter(|&sheet| !measurement.is_sheet_complete(chart, sheet))
        .collect();
    if missing.is_empty() {
        write_result(&plan.output, plan.format.render(chart, measurement, &provenance))?;
        // A stale partial file is of no use now; it may not exist.
        let _ = std::fs::remove_file(plan.partial_path());
        console.say(&format!(
            "Wrote {} ({} patches)\n",
            plan.output.display(),
            measurement.written_patches(chart).count()
        ));
        return Ok(());
    }
    let numbers: Vec<String> = missing.iter().map(|sheet| (sheet + 1).to_string()).collect();
    console.say(&format!(
        "The chart is not complete: sheet{} {} of {} not read. {} was not written.\n",
        if missing.len() > 1 { "s" } else { "" },
        numbers.join(" "),
        chart.sheets().len(),
        plan.output.display()
    ));
    if sheets_read > 0 {
        let partial_path = plan.partial_path();
        write_result(&partial_path, partial::render(chart, measurement, &provenance))?;
        console.say(&format!(
            "The sheets read are kept in {}: run again with --resume to read the others.\n",
            partial_path.display()
        ));
    }
    Err(match end {
        LoopEnd::GaveUp(cause) => CliError::GaveUp { cause },
        LoopEnd::Done => CliError::Incomplete,
    })
}

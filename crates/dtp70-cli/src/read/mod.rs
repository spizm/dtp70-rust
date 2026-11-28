//! `dtp70 read`: a chart, sheet by sheet, into a result file.
//!
//! The order of a read, which is the order in which things can go wrong
//! cheaply:
//!
//! 1. The chart is read and its sheets derived; `--resume` takes the sheets
//!    already in hand from `OUTPUT.partial` (without it, an existing
//!    `OUTPUT.partial` is refused unless `--discard-partial` says to delete
//!    it); `--sheet` chooses where to start; the output path is tried; every
//!    sheet's grid is checked by the driver. A failure here ends the command
//!    with the instrument untouched ([`CliError::Input`]).
//! 2. The instrument is opened and a session started
//!    ([`CliError::NoInstrument`]); the grids are checked again, now with
//!    the instrument's scale constants (a failure is [`CliError::Input`]
//!    too, but the session has started).
//! 3. The sheets are read (the sheet loop in `session`). However that ends, the session is
//!    closed: the lamp off, a gripped sheet ejected, the LED idle.
//! 4. The result is written: `OUTPUT` if every sheet is in hand, else the
//!    complete sheets to `OUTPUT.partial`. If `OUTPUT` cannot be written the
//!    readings go to `OUTPUT.partial`, and if that cannot be written either,
//!    to a new file in the rescue directory (`ReadPlan::rescue_dir`).

mod prompts;
mod session;

use std::fmt;
use std::num::{NonZeroU32, TryFromIntError};
use std::path::{Path, PathBuf};

use dtp70::usb::DeviceSelector;
use dtp70::{Options, TriggerMode};

use self::session::{LoopEnd, Reading};
use crate::cgats::Document;
use crate::chart::{Chart, ChartError, Sheet, TI2_IDENTIFIER};
use crate::cli::{ReadArgs, output_format};
use crate::colorimetry::CalibrationStandard;
use crate::connect::Connect;
use crate::console::Console;
use crate::error::{CliError, InputError, OutputFailure, SavedTo};
use crate::files::{self, same_file};
use crate::output::{Measurement, OutputFormat, Provenance, Timestamp, partial};
use crate::session::{close_session, open_session, warn_on_close_error};

/// The environment variable that gives the calibration standard, as in
/// `ArgyllCMS`.
pub(crate) const STANDARD_VARIABLE: &str = "ARGYLL_XCALSTD";

/// A sheet of a chart as the user numbers it (`--sheet`): the
/// first sheet is 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SheetNumber(NonZeroU32);

impl SheetNumber {
    /// The number, 1 for the first sheet.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0.get()
    }

    /// Where the sheet is in the chart's sheets: 0 for the first.
    #[must_use]
    pub fn index(self) -> usize {
        // A number beyond `usize` is beyond the sheets of any chart as well.
        usize::try_from(self.0.get() - 1).unwrap_or(usize::MAX)
    }
}

impl TryFrom<u32> for SheetNumber {
    type Error = TryFromIntError;

    /// The sheet numbered `number`; 0 is none.
    fn try_from(number: u32) -> Result<Self, Self::Error> {
        NonZeroU32::try_from(number).map(Self)
    }
}

impl fmt::Display for SheetNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Everything a read needs to know, from the command line and the
/// environment.
#[derive(Debug, Clone)]
pub struct ReadPlan {
    /// The `.ti2`.
    pub(crate) chart: PathBuf,
    /// The result file.
    pub(crate) output: PathBuf,
    /// How the result is written.
    pub format: OutputFormat,
    /// The calibration standard of the result.
    pub standard: CalibrationStandard,
    /// The sheet to start at, if given.
    pub first_sheet: Option<SheetNumber>,
    /// Whether to take the sheets in `OUTPUT.partial`.
    pub(crate) resume: bool,
    /// Whether to delete an existing `OUTPUT.partial` instead of refusing
    /// to start.
    pub(crate) discard_partial: bool,
    /// Where the readings go when neither `OUTPUT` nor `OUTPUT.partial` can
    /// be written.
    pub(crate) rescue_dir: PathBuf,
    /// The driver's options.
    pub options: Options,
    /// Which instrument.
    pub(crate) selector: DeviceSelector,
}

impl ReadPlan {
    /// The plan for the arguments of `dtp70 read`, the value of
    /// `ARGYLL_XCALSTD`, if set, and the directory for rescued readings.
    ///
    /// The calibration standard is `--calstd`, else the variable if it is
    /// exactly `XRDI`, `XRGA` or `GMDI` (anything else is ignored with a
    /// warning), else XRDI.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a value the driver refuses or an output that
    /// is the chart.
    pub fn new(
        args: &ReadArgs,
        environment_standard: Option<&str>,
        rescue_dir: PathBuf,
    ) -> Result<Self, CliError> {
        let options = args.driver.options(TriggerMode::OperatorOrButton)?;
        let standard = match (args.calstd, environment_standard) {
            (Some(standard), _) => standard,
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
            first_sheet: args.sheet,
            resume: args.resume,
            discard_partial: args.discard_partial,
            rescue_dir,
            options,
            selector: args.device.selector(),
        })
    }

    /// The partial file of this read.
    #[must_use]
    pub(crate) fn partial_path(&self) -> PathBuf {
        files::partial_path(&self.output)
    }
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
            grid.origin.x.get(),
            grid.origin.y.get(),
            grid.pass_increment.x.get(),
            grid.pass_increment.y.get(),
            grid.step_increment.x.get(),
            grid.step_increment.y.get()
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
    let first_index = plan.first_sheet.map_or(0, SheetNumber::index);
    if let Some(sheet) = plan.first_sheet
        && first_index >= count
    {
        return Err(InputError::NoSuchSheet { sheet, count });
    }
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
) -> Result<(), OutputFailure> {
    files::write_atomically(path, text?.as_bytes())?;
    Ok(())
}

/// The checks of the files before anything is opened: an existing partial
/// file without `--resume`, and an output that cannot be written.
fn check_files(plan: &ReadPlan) -> Result<(), InputError> {
    let partial_path = plan.partial_path();
    if !plan.resume && !plan.discard_partial && files::exists(&partial_path) {
        return Err(InputError::PartialExists { path: partial_path });
    }
    if files::is_other_than_file(&plan.output) {
        return Err(InputError::OutputNotAFile { output: plan.output.clone() });
    }
    files::check_writable(&plan.output)
        .map_err(|error| InputError::OutputNotWritable { output: plan.output.clone(), error })
}

/// Deletes the partial file `--discard-partial` names, if there is one.
fn discard_partial<K: Console>(plan: &ReadPlan, console: &mut K) -> Result<(), InputError> {
    let partial_path = plan.partial_path();
    if files::remove_if_present(&partial_path).map_err(InputError::PartialFile)? {
        console.say(&format!("Deleted {} (--discard-partial).\n", partial_path.display()));
    }
    Ok(())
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
/// A [`CliError`]: [`CliError::Input`] before the instrument is touched
/// (or, for a sheet too wide for the head, once the session has started);
/// [`CliError::Interrupted`] if the program is interrupted before the
/// session has started; [`CliError::NoInstrument`] if it cannot be opened;
/// [`CliError::GaveUp`] or [`CliError::Incomplete`] when the chart is not
/// complete (the sheets read are in the partial file);
/// [`CliError::Internal`] if a sheet's readings do not fit the chart;
/// [`CliError::Output`] if the result or the partial file cannot be
/// written.
pub(crate) fn read<C: Connect, K: Console>(
    plan: &ReadPlan,
    connect: &mut C,
    console: &mut K,
    now: fn() -> Timestamp,
) -> Result<(), CliError> {
    let chart = load_chart(&plan.chart)?;
    describe(&chart);
    let partial_path = plan.partial_path();
    let mut measurement = Measurement::new(&chart, plan.standard);
    if plan.resume {
        let text = files::read_text(&partial_path).map_err(InputError::PartialFile)?;
        let resumed = partial::resume(&chart, &text, plan.standard).map_err(|error| {
            InputError::Partial { path: partial_path.clone(), error: Box::new(error) }
        })?;
        console.say(&format!(
            "Resuming: {} of {} sheets taken from {}\n",
            resumed.sheets_kept,
            chart.sheets().len(),
            partial_path.display()
        ));
        measurement = resumed.measurement;
    }
    let to_read = sheets_to_read(plan, &chart, &measurement)?;
    if !to_read.contains(&true) {
        console.say(&format!("Every sheet is in {}: nothing to read.\n", partial_path.display()));
        return finish(plan, &chart, &measurement, 0, LoopEnd::Done, console, now);
    }
    check_files(plan)?;
    check_grids(plan, &chart, &to_read, |sheet| sheet.check(&plan.options.tolerances))?;
    if plan.discard_partial {
        discard_partial(plan, console)?;
    }

    let sheets: Vec<usize> =
        to_read.iter().enumerate().filter(|&(_, &wanted)| wanted).map(|(sheet, _)| sheet).collect();
    connect.prepare(&chart, &sheets);
    let mut session = open_session(connect, console, &plan.selector, plan.options)?;
    // Now the scale constants are known, check 10 (the head's X range) runs too.
    let checked = |sheet: &Sheet| match &sheet.layout {
        None => session.dtp70.check_chart(&sheet.grid),
        Some(layout) => session.dtp70.check_patch_chart(&sheet.grid, layout),
    };
    let grids = match check_grids(plan, &chart, &to_read, checked) {
        Ok(grids) => grids,
        Err(error) => {
            warn_on_close_error(close_session(session));
            return Err(error.into());
        }
    };

    let (end, sheets_read) = {
        let mut reading = Reading::new(&chart, &grids, &mut measurement, plan.standard, console);
        let end = reading.read_sheets(&mut session.dtp70);
        (end, reading.sheets_read)
    };
    if matches!(end, LoopEnd::Done) && sheets_read > 0 {
        console.say("\nPlease remove the last sheet from the instrument\n");
    }
    warn_on_close_error(close_session(session));
    finish(plan, &chart, &measurement, sheets_read, end, console, now)
}

/// The driver's check of every sheet to read.
fn check_grids(
    plan: &ReadPlan,
    chart: &Chart,
    to_read: &[bool],
    check: impl Fn(&Sheet) -> Result<dtp70::Chart, dtp70::ChartError>,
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
            check(sheet).map(Some).map_err(|error| InputError::Sheet {
                path: plan.chart.clone(),
                sheet: index + 1,
                error,
            })
        })
        .collect()
}

/// Readings that could be kept neither in `OUTPUT.partial` nor elsewhere,
/// or only elsewhere.
struct NotInPartialFile {
    /// The partial file.
    path: PathBuf,
    /// Why it could not be written.
    error: OutputFailure,
    /// The file in the rescue directory that holds the readings instead.
    rescued: Option<PathBuf>,
}

/// Keeps readings that could not go to their file: the complete sheets to
/// `OUTPUT.partial`, or, if that fails, to a new file in the rescue
/// directory. Returns the partial file written.
fn save_readings(
    plan: &ReadPlan,
    chart: &Chart,
    measurement: &Measurement,
    provenance: &Provenance,
) -> Result<PathBuf, NotInPartialFile> {
    let path = plan.partial_path();
    let text = match partial::render(chart, measurement, provenance) {
        Ok(text) => text,
        Err(error) => return Err(NotInPartialFile { path, error: error.into(), rescued: None }),
    };
    let error = match files::write_atomically(&path, text.as_bytes()) {
        Ok(()) => return Ok(path),
        Err(error) => error,
    };
    let stem = plan.output.file_name().map_or_else(
        || "dtp70.rescued".to_owned(),
        |name| format!("{}.rescued", name.to_string_lossy()),
    );
    let rescued = files::write_new(&plan.rescue_dir, &stem, "ti3", text.as_bytes())
        .inspect_err(|rescue_error| log::warn!("{rescue_error}"))
        .ok();
    Err(NotInPartialFile { path, error: error.into(), rescued })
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
    now: fn() -> Timestamp,
) -> Result<(), CliError> {
    let provenance = Provenance::new(now());
    let missing: Vec<usize> = (0..chart.sheets().len())
        .filter(|&sheet| !measurement.is_sheet_complete(chart, sheet))
        .collect();
    if missing.is_empty() {
        let rendered = plan.format.render(chart, measurement, &provenance);
        if let Err(error) = write_result(&plan.output, rendered) {
            // The chart is in hand: keep it where `--resume` finds it.
            let saved = match save_readings(plan, chart, measurement, &provenance) {
                Ok(path) => Some(SavedTo::Partial(path)),
                Err(unsaved) => {
                    log::warn!(
                        "{} could not be written: {}",
                        unsaved.path.display(),
                        unsaved.error
                    );
                    unsaved.rescued.map(SavedTo::Elsewhere)
                }
            };
            return Err(CliError::Output { path: plan.output.clone(), error, saved });
        }
        // A stale partial file is of no use now; it may not exist.
        let _ = files::remove_if_present(&plan.partial_path());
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
        match save_readings(plan, chart, measurement, &provenance) {
            Ok(path) => console.say(&format!(
                "The sheets read are kept in {}: run again with --resume to read the others.\n",
                path.display()
            )),
            Err(NotInPartialFile { path, error, rescued }) => {
                return Err(CliError::Output {
                    path,
                    error,
                    saved: rescued.map(SavedTo::Elsewhere),
                });
            }
        }
    }
    Err(end.into_error())
}

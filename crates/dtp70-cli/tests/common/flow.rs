//! Helpers of the flow tests: a command run against the simulated
//! instrument and a scripted console, and charts made to order.

#![allow(dead_code, reason = "each test file uses some of the helpers")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "test helpers"
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use clap::Parser;
use dtp70::sim::{Sheet, SimulatedInstrument};
use dtp70_cli::app::{App, run};
use dtp70_cli::chart::Chart;
use dtp70_cli::cli::Cli;
use dtp70_cli::connect::{SimConnect, printed_sheet};
use dtp70_cli::console::ScriptedConsole;
use dtp70_cli::error::CliError;
use dtp70_cli::output::Timestamp;

/// The time every run writes to `CREATED`.
pub(crate) fn fixed_now() -> Timestamp {
    Timestamp::new(2026, 11, 24, 12, 0, 0).unwrap()
}

/// What a run left behind.
pub(crate) struct Run {
    /// How the command ended.
    pub(crate) result: Result<(), CliError>,
    /// The console, with its transcript.
    pub(crate) console: ScriptedConsole,
    /// The connection, to ask how often it was used.
    pub(crate) connect: SimConnect,
}

impl Run {
    /// The dialogue on standard output.
    pub(crate) fn said(&self) -> String {
        self.console.said()
    }

    /// The error that ended the command.
    pub(crate) fn error(&self) -> &CliError {
        self.result.as_ref().expect_err("the command should have failed")
    }

    /// The commands the simulated instrument received, as the log writes them.
    pub(crate) fn commands(&self) -> Vec<String> {
        self.connect.instrument().recording().command_texts()
    }
}

/// Runs `dtp70 ARGS...`.
pub(crate) fn run_command(args: &[&str], connect: SimConnect, console: ScriptedConsole) -> Run {
    run_with_environment(args, None, connect, console)
}

/// Runs `dtp70 ARGS...` with `ARGYLL_XCALSTD` set to `standard`.
pub(crate) fn run_with_environment(
    args: &[&str],
    standard: Option<&str>,
    connect: SimConnect,
    console: ScriptedConsole,
) -> Run {
    run_configured(args, connect, console, |app| {
        app.standard_variable = standard.map(str::to_owned);
    })
}

/// Runs `dtp70 ARGS...` with an app `configure` has changed (after the fixed
/// time and a rescue directory that does not exist are set).
pub(crate) fn run_configured(
    args: &[&str],
    connect: SimConnect,
    console: ScriptedConsole,
    configure: impl FnOnce(&mut App<SimConnect, ScriptedConsole>),
) -> Run {
    let cli = Cli::try_parse_from(std::iter::once("dtp70").chain(args.iter().copied()))
        .unwrap_or_else(|error| panic!("{error}"));
    let mut app = App::new(connect, console);
    app.now = fixed_now;
    // A test that wants rescued readings says where; none goes to the crate's directory.
    app.rescue_dir = PathBuf::from("/nonexistent-dtp70-rescue-directory");
    configure(&mut app);
    let result = run(&cli, &mut app);
    Run { result, console: app.console, connect: app.connect }
}

/// A directory for a test's files, removed with it.
pub(crate) struct Work {
    dir: tempfile::TempDir,
}

impl Work {
    pub(crate) fn new() -> Self {
        Self { dir: tempfile::tempdir().unwrap() }
    }

    /// A path in the directory.
    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// A path in the directory, as the text of an argument.
    pub(crate) fn arg(&self, name: &str) -> String {
        self.path(name).to_str().unwrap().to_owned()
    }

    /// Writes a file in the directory.
    pub(crate) fn write(&self, name: &str, text: &str) -> String {
        std::fs::write(self.path(name), text).unwrap();
        self.arg(name)
    }

    /// The text of a file in the directory.
    pub(crate) fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap()
    }

    /// Whether a file exists.
    pub(crate) fn exists(&self, name: &str) -> bool {
        self.path(name).exists()
    }

    /// The files in the directory, sorted.
    pub(crate) fn listing(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// Whether a temporary file (`NAME.XXXXXX.tmp`) is left in the directory.
    pub(crate) fn has_temporary(&self) -> bool {
        self.listing()
            .iter()
            .any(|name| std::path::Path::new(name).extension().is_some_and(|ext| ext == "tmp"))
    }
}

/// The Letter calibration chart: 14 passes of 6 patches, the fixture `calsheet.ti2`.
pub(crate) fn calsheet_text() -> String {
    super::read("calsheet.ti2")
}

/// A chart made to order: `passes` per sheet of `steps` patches, `patches`
/// in all, laid out as the calibration sheet is (10 mm patches, origin
/// -65 165). Patch `i` is the cell `i % steps` of pass `i / steps`, named
/// `A1`, `A2`, ..., and expected to be a grey of lightness `Y = 10 + (37 i)
/// mod 80` percent, so that no two sheets look alike.
pub(crate) fn chart_text(passes: &[usize], steps: usize, patches: usize) -> String {
    let passes_list: Vec<String> = passes.iter().map(ToString::to_string).collect();
    let mut text = format!(
        "CTI2   \n\nDESCRIPTOR \"test chart\"\nORIGINATOR \"dtp70 tests\"\n\
         CREATED \"Tue Nov 24 12:00:00 2026\"\nTARGET_INSTRUMENT \"X-Rite DTP70\"\n\
         COLOR_REP \"iRGB\"\nXY_ORIGIN \"-65.000000 165.000000\"\n\
         XY_PASS_INCREMENT \"10.000000 0.000000\"\nXY_STEP_INCREMENT \"0.000000 10.000000\"\n\
         STEPS_IN_PASS \"{steps}\"\nPASSES_IN_STRIPS2 \"{}\"\n\
         STRIP_INDEX_PATTERN \"A-Z, A-Z\"\nPATCH_INDEX_PATTERN \"0-9,@-9,@-9;1-999\"\n\
         INDEX_ORDER \"STRIP_THEN_PATCH\"\n\nNUMBER_OF_FIELDS 8\nBEGIN_DATA_FORMAT\n\
         SAMPLE_ID SAMPLE_LOC RGB_R RGB_G RGB_B XYZ_X XYZ_Y XYZ_Z \nEND_DATA_FORMAT\n\n\
         NUMBER_OF_SETS {patches}\nBEGIN_DATA\n",
        passes_list.join(",")
    );
    for index in 0..patches {
        let (pass, step) = (index / steps, index % steps);
        let letter = char::from(b'A' + u8::try_from(pass).unwrap());
        let y = 10.0 + f64::from(u32::try_from((index * 37) % 80).unwrap());
        writeln!(
            text,
            "{} \"{letter}{}\" {y:.4} {y:.4} {y:.4} {:.5} {y:.4} {:.4} ",
            index + 1,
            step + 1,
            y * 0.9642,
            y * 0.8249
        )
        .unwrap();
    }
    text.push_str("END_DATA\n");
    text
}

/// The sheets the simulated instrument prints for `pages` (0-based) of a chart.
pub(crate) fn pages(chart: &Chart, pages: &[usize]) -> Vec<Sheet> {
    pages.iter().map(|&page| printed_sheet(chart, page).unwrap()).collect()
}

/// A connection to a simulated instrument whose feeder holds these sheets.
pub(crate) fn feeder(sheets: Vec<Sheet>) -> SimConnect {
    SimConnect::with_instrument(SimulatedInstrument::builder().feeder(sheets).build())
}

/// A connection to a simulated instrument that prints the chart's pages in order.
pub(crate) fn printing(chart_text: &str) -> SimConnect {
    let chart = Chart::parse(chart_text).unwrap();
    let all: Vec<usize> = (0..chart.sheets().len()).collect();
    feeder(pages(&chart, &all))
}

/// The reflectance, as a fraction, the simulated instrument prints for a patch
/// that the chart expects at `expected_y` percent.
pub(crate) fn printed_fraction(expected_y: f64) -> f64 {
    (expected_y / 100.0).clamp(0.02, 0.95)
}

/// A directory entry of a path, for messages.
pub(crate) fn name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

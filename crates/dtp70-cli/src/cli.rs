//! The command line: what `dtp70 --help` shows and what the arguments mean.
//!
//! [`Cli`] is only the parsed arguments; it touches no file and no
//! instrument. `DriverArgs::options` and [`ReadArgs`] turn them into the
//! driver's [`Options`] and the plan of a read, where the values the driver
//! refuses become usage errors.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use clap::builder::TypedValueParser as _;
use clap::{Args, Parser, Subcommand};
use dtp70::usb::DeviceSelector;
use dtp70::{HeadSpeed, Millimetres, Options, Tolerance, TriggerMode};

use crate::colorimetry::CalibrationStandard;
use crate::error::{CliError, ExitStatus};
use crate::generate::MAX_SEED;
use crate::generate::layout::{DEFAULT_MARGIN, DEFAULT_PATCH, Paper};
use crate::output::OutputFormat;
use crate::read::SheetNumber;
use crate::target::{Mounting, TargetKind};

/// What `--version` prints after the name.
const LONG_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    "\nCopyright 2026, Michael Spiz.\n",
    "Licence: GNU General Public License version 2 or later. There is NO WARRANTY.\n",
    "Used on macOS; Linux and Windows have not been tried."
);

/// The examples the long help ends with, before the exit statuses.
const EXAMPLES: &str = "\
Examples:
  dtp70 list                              see whether the instrument is attached
  dtp70 info                              identity, calibration constants, settings
  dtp70 chart set.ti1 chart.ti2           lay a targen patch set out: chart.ti2, chart.pdf
  dtp70 target i1-scan-1.4 i1_RGB_Scan_1.4.ti2 i1.ti2
                                          the i1 Scan Target 1.4, read without bars
  dtp70 read chart.ti2 chart.ti3          read a chart, one prompt per sheet
  dtp70 read chart.ti2 chart.json         the same, as JSON
  dtp70 read -v chart.ti2 chart.ti3       also show what the instrument is doing
  dtp70 read --resume chart.ti2 chart.ti3 continue a read that stopped
  dtp70 eject                             clear a sheet an earlier run left gripped
  dtp70 head clean                        head to the optics cleaning position
  dtp70 head park                         head back home after the cleaning";

/// What the long help ends with after the exit statuses: the environment.
const ENVIRONMENT: &str = "\
Environment:
  ARGYLL_XCALSTD  XRDI, XRGA or GMDI: the calibration standard of a read,
                  as in ArgyllCMS; --calstd overrides it

Used on macOS; Linux and Windows have not been tried.";

/// What the long help ends with: the examples, every exit status with its
/// [`ExitStatus::meaning`], the environment.
fn after_long_help() -> String {
    let mut text = format!("{EXAMPLES}\n\nExit status:\n");
    for status in ExitStatus::ALL {
        // Writing to a String cannot fail.
        let _ =
            writeln!(text, "  {}  {}", status.code(), status.meaning().replace('\n', "\n     "));
    }
    text.push('\n');
    text.push_str(ENVIRONMENT);
    text
}

/// `dtp70`: read printed charts on an X-Rite DTP70.
#[derive(Debug, Parser)]
#[command(
    name = "dtp70",
    // Usage lines say `dtp70` everywhere, not `dtp70.exe` on Windows.
    bin_name = "dtp70",
    version,
    long_version = LONG_VERSION,
    about = "Make and read printed charts for an X-Rite DTP70 chart-reading spectrophotometer",
    long_about = "Make and read printed charts for an X-Rite DTP70 chart-reading \
        spectrophotometer.\n\n\
        `dtp70 chart` lays a patch set (the .ti1 ArgyllCMS's `targen` writes) out as a chart \
        the instrument can read: a .ti2 and a PDF to print. `dtp70 read` reads such a chart, \
        sheet by sheet, and writes the spectrum and D50 XYZ of every patch as the .ti3 file \
        ArgyllCMS's `chartread` writes (which `colprof` reads), or as JSON or CSV. `target` \
        makes the chart of a target printed without alignment bars, such as the i1 Scan \
        Target, from ArgyllCMS's .ti2 for it. `info`, `list` and `eject` look at, and clear, \
        the instrument; `head` moves the head for cleaning.\n\n\
        Only `--help`, `--version`, `chart`, `target` and `list` leave the instrument alone: \
        `read`, `info`, `eject` and `head` open it.",
    after_help = "Run `dtp70 <command> --help` for a command's options.",
    after_long_help = after_long_help(),
    propagate_version = true,
    arg_required_else_help = true,
    subcommand_required = true,
    max_term_width = 100
)]
pub struct Cli {
    /// More messages on standard error; repeat for more
    ///
    /// Once: a line per step of the instrument. Twice: every command and
    /// reply. Three times: every USB packet.
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Only errors on standard error
    #[arg(short, long, global = true, conflicts_with = "verbose")]
    pub quiet: bool,

    /// Run against the simulated instrument instead of USB
    ///
    /// The simulated instrument prints the chart it is asked to read, so a
    /// read of any chart works. For demonstrations and tests.
    #[cfg(feature = "simulate")]
    #[arg(long, global = true, hide = true)]
    pub(crate) simulate: bool,

    /// What to do
    #[command(subcommand)]
    pub command: Command,
}

/// The subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Read a chart and write the result
    ///
    /// Reads the chart's sheets one after the other. For each sheet it asks
    /// you to put the sheet in the feeder, printed side up and top edge
    /// first, and to start it with the instrument's button or with Return or
    /// space; Esc or `q` at that prompt gives up. After each sheet the sheet
    /// is ejected, and a sheet that looks like another page of the chart is
    /// reported.
    ///
    /// While a sheet is read, Esc or `q` abort it: the lamp is switched off,
    /// the sheet ejected, and the error prompt follows. After an error, any
    /// other printable key or Return tries the sheet again (put it back in
    /// the feeder first), `s` skips the sheet, Esc or `q` gives up. Ctrl-C,
    /// Ctrl-\ and SIGTERM give up wherever they come, once the instrument is
    /// released; Ctrl-D is the end of the input; other control keys, arrows
    /// and function keys are ignored.
    ///
    /// Without a terminal, the keys are read from standard input in order,
    /// each kept for its prompt (`printf '\n\n' | dtp70 read ...` starts
    /// two sheets). Once the input has ended, a question gives up, but a
    /// sheet prompt waits for the instrument's button without end.
    ///
    /// A read that stops before the chart is complete keeps the sheets it
    /// has in OUTPUT.partial; `--resume` reads the others. The chart and the
    /// output path are checked before the instrument is opened.
    Read(Box<ReadArgs>),
    /// Make a chart from a patch set: the .ti2 and a PDF to print
    ///
    /// Lays the patches of a .ti1 (ArgyllCMS's `targen` writes it) out for
    /// the DTP70 and writes CHART.ti2, which `dtp70 read` reads the printed
    /// sheets with, and a PDF with a page per sheet. It touches no
    /// instrument.
    ///
    /// A sheet holds a grid of square patches without gaps, an alignment
    /// bar beside it on each side (black beside every other row), 40 mm or
    /// more of blank paper above it and the pass letters and a page label
    /// below. As many passes and rows as the paper takes are used; a last
    /// sheet has only the passes it needs. The patches are placed in a
    /// random order unless --no-random is given.
    ///
    /// Print the PDF at exactly 100 % (no "fit to page") and with colour
    /// management off: the patches are in the device's own colour space
    /// (DeviceGray, DeviceRGB or DeviceCMYK) with no profile. Charts are
    /// made for W, K, RGB, iRGB, CMY and CMYK patch sets. Feed each sheet
    /// printed side up, top edge first.
    #[expect(
        clippy::doc_markdown,
        reason = "this doc comment is the help text, which names programs and colour spaces as they are written"
    )]
    Chart(ChartArgs),
    /// Make the chart of a target printed without alignment bars
    ///
    /// Writes CHART.ti2, which `dtp70 read` reads the target with, from the
    /// .ti2 ArgyllCMS ships for it: the same patches, with the target's grid
    /// geometry and DTP70_ALIGNMENT "PATCHES" added. It touches no
    /// instrument. The patches stand in for the alignment bars: the read
    /// finds the grid by the top edge of its first row, its left edge, and an
    /// edge between two patches before each row.
    ///
    /// i1-scan-1.4, the Eye-One Scan Target 1.4 (ArgyllCMS's
    /// ref/i1_RGB_Scan_1.4.ti2), is fed R end first, printed side up. Its
    /// 22 mm of paper ahead of the grid are less than the 30.5 mm the
    /// instrument needs, so tape it to a longer carrier sheet: square to the
    /// carrier's edges, its R edge 18 mm behind the carrier's leading edge
    /// (the grid top 40 mm from it, --grid-top) and its grid centred
    /// (--grid-left; on a Letter carrier the target's left edge 3.4 mm from
    /// the carrier's). Tape it at the back or at the side away from the grid,
    /// not within 28 mm left of the grid.
    #[expect(
        clippy::doc_markdown,
        reason = "this doc comment is the help text, which names programs, files and keywords as they are written"
    )]
    Target(TargetArgs),
    /// Print the instrument's identity, constants and settings
    ///
    /// Opens the instrument, starts a session as a read does (the identity
    /// and calibration constants are read-only queries; the start-up eject
    /// is the one command that moves the paper, and only a sheet left
    /// gripped makes it do anything), prints what it found and the settings
    /// the driver would read with, and closes the session.
    Info(InfoArgs),
    /// List the attached DTP70s without opening them
    ///
    /// Sends nothing: it only asks the operating system which USB devices
    /// are attached. Exits with status 4 when there is none.
    List(ListArgs),
    /// Eject a sheet an earlier run left in the instrument
    ///
    /// Starts a session and ends it, and sends nothing else. Starting a
    /// session sends, in this order: `MN`; `VI 01`, `VI 00` and `SN 00`;
    /// `SF`; `FS`, `LC` and `LW` once for each of the 16 bands; `UR 00` and
    /// `UR 01`; `GC` (the protected calibration blob, read in pieces); `MT`
    /// and `GG 00`. These are read-only queries. Then `EP` (eject paper:
    /// this is the command that moves the paper, and it does nothing with an
    /// empty feeder), then the settings `HS 1000`, `LM 1` and `SR 100`, and
    /// `IS 00` (the LED idle). Ending the session sends nothing more, as the
    /// lamp was never lit, no sheet is held and the LED is idle already. The
    /// head is never moved and nothing is scanned.
    ///
    /// With --no-led no `IS` is sent.
    Eject(SessionArgs),
    /// Move the head for cleaning, and park it again
    ///
    /// `dtp70 head clean` moves the head to the optics cleaning position and
    /// leaves it there; `dtp70 head park` moves it back home.
    Head(HeadArgs),
}

impl Command {
    /// Whether the command opens the instrument. One that does must release
    /// it when the program is interrupted; one that does not may be stopped
    /// at once.
    #[must_use]
    pub(crate) const fn opens_instrument(&self) -> bool {
        match self {
            Self::Read(_) | Self::Info(_) | Self::Eject(_) | Self::Head(_) => true,
            Self::Chart(_) | Self::Target(_) | Self::List(_) => false,
        }
    }
}

/// `dtp70 head`.
#[derive(Debug, Clone, Args)]
pub struct HeadArgs {
    /// Where the head goes.
    #[command(subcommand)]
    pub action: HeadAction,
}

/// The moves of `dtp70 head`.
#[derive(Debug, Clone, Subcommand)]
pub enum HeadAction {
    /// Move the head to the optics cleaning position and leave it there
    ///
    /// Starts a session as `dtp70 eject` does (the same read-only queries,
    /// `EP`, the settings `HS 1000`, `LM 1` and `SR 100`, and `IS 00`), then
    /// sends `ML 04`, which moves the head to the centre of the measurement
    /// path, and ends the session. The lamp is not switched on and nothing
    /// is scanned. Refused, with the head not moved, if a sheet may still be
    /// gripped after the start-up eject.
    ///
    /// With the head there you may clean the optics glass (from below:
    /// switch the instrument off and disconnect its power first, and leave
    /// the head where it is), change the UV filter lever, or clean the white
    /// calibration reference (behind the front cover). Never move the head
    /// by hand.
    ///
    /// Then run `dtp70 head park` before the next read: nothing else parks
    /// the head (starting a session does not), and switching the instrument
    /// off and on is not known to.
    ///
    /// With --no-led no `IS` is sent.
    Clean(SessionArgs),
    /// Park the head: move it back to its home position
    ///
    /// Starts a session as `dtp70 eject` does (the same read-only queries,
    /// `EP`, the settings `HS 1000`, `LM 1` and `SR 100`, and `IS 00`), then
    /// sends `ML 00`, which moves the head to its home position, and ends
    /// the session. `ML 00` is the park every read ends with.
    /// Refused, with the head not moved, if a sheet may still be gripped
    /// after the start-up eject.
    ///
    /// With --no-led no `IS` is sent.
    Park(SessionArgs),
}

impl HeadAction {
    /// The arguments of the move.
    #[must_use]
    pub const fn args(&self) -> &SessionArgs {
        match self {
            Self::Clean(args) | Self::Park(args) => args,
        }
    }
}

/// Which instrument, when several are attached.
#[derive(Debug, Clone, Args, Default)]
pub struct DeviceArgs {
    /// Use the DTP70 with this serial number
    #[arg(long, value_name = "SERIAL", conflicts_with_all = ["bus", "address"], help_heading = "Instrument")]
    pub(crate) serial: Option<String>,

    /// Use the DTP70 on this USB bus (as `dtp70 list` shows it); needs --address
    #[arg(long, value_name = "BUS", requires = "address", help_heading = "Instrument")]
    pub(crate) bus: Option<String>,

    /// Use the DTP70 at this address on the bus; needs --bus
    #[arg(long, value_name = "N", requires = "bus", help_heading = "Instrument")]
    pub(crate) address: Option<u8>,
}

impl DeviceArgs {
    /// Which instrument to open: the one with the serial number, the one at
    /// the bus and address, or the only one attached.
    #[must_use]
    pub fn selector(&self) -> DeviceSelector {
        match (&self.serial, &self.bus, self.address) {
            (Some(serial), _, _) => DeviceSelector::Serial(serial.clone()),
            (None, Some(bus_id), Some(address)) => {
                DeviceSelector::Location { bus_id: bus_id.clone(), address }
            }
            _ => DeviceSelector::Only,
        }
    }
}

/// One `--tolerance NAME=VALUE`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToleranceSetting {
    /// Which tolerance.
    pub tolerance: Tolerance,
    /// Its value, checked against the tolerance's range.
    pub(crate) value: f64,
}

/// `--patch-size`'s default as the help shows it and clap parses it: the number of mm.
static DEFAULT_PATCH_TEXT: LazyLock<String> = LazyLock::new(|| DEFAULT_PATCH.get().to_string());

/// `--margin`'s default as the help shows it and clap parses it: the number of mm.
static DEFAULT_MARGIN_TEXT: LazyLock<String> = LazyLock::new(|| DEFAULT_MARGIN.get().to_string());

/// Parses a length in mm: a number, such as `7.5`.
fn parse_millimetres(text: &str) -> Result<Millimetres, std::num::ParseFloatError> {
    text.parse().map(Millimetres::new)
}

/// Parses `NAME=VALUE`, such as `PatchOffset=8`.
fn parse_tolerance(text: &str) -> Result<ToleranceSetting, String> {
    let names = Tolerance::ALL.map(Tolerance::name).join(", ");
    let (name, value) = text
        .split_once('=')
        .ok_or_else(|| format!("expected NAME=VALUE, such as PatchOffset=8 (names: {names})"))?;
    let tolerance = Tolerance::from_name(name)
        .map_err(|_| format!("unknown tolerance '{name}' (names: {names})"))?;
    let value: f64 = value.trim().parse().map_err(|_| format!("'{value}' is not a number"))?;
    let mut scratch = dtp70::Tolerances::default();
    scratch.set(tolerance, value).map_err(|error| error.to_string())?;
    Ok(ToleranceSetting { tolerance, value })
}

/// The options that set the driver, for `read` and `info`.
#[expect(
    clippy::doc_markdown,
    reason = "these doc comments are the help text, which names the vendor tolerances and files as they are written"
)]
#[derive(Debug, Clone, Args, Default)]
pub struct DriverArgs {
    /// Cap the row scan head speed, ticks per second (50 to 1000)
    ///
    /// The default is 659. 1000 gives 1 or 2 readings per 10 mm patch
    /// instead of 3, and about twice the scatter.
    #[arg(
        long,
        value_name = "N",
        // clap checks the range first so that its message gives it ("49 is not in
        // 50..=1000"); `HeadSpeed::new` then accepts every value it passes.
        value_parser = clap::value_parser!(u16).range(50..=1000).try_map(HeadSpeed::new),
        help_heading = "Driver"
    )]
    pub(crate) max_head_speed: Option<HeadSpeed>,

    /// Readings per patch the head speed allows for (tolerance ExpectedReads, 1 to 50)
    #[arg(long, value_name = "N", help_heading = "Driver")]
    pub(crate) expected_reads: Option<f64>,

    /// Fewest readings a patch may be averaged from (tolerance MinReads, 1 to 50)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=50), help_heading = "Driver")]
    pub(crate) min_reads: Option<u32>,

    /// Set one of the vendor's navigation tolerances; may be repeated
    ///
    /// Names: BarOffset, PatchOffset, BarLocation, PatchLocation,
    /// PatchExclusion, MinReads, ExpectedReads, HeadSlowdown, RecalTime,
    /// InitRecalTime. Each has a range the driver enforces.
    #[arg(long, value_name = "NAME=VALUE", value_parser = parse_tolerance, help_heading = "Driver")]
    pub tolerance: Vec<ToleranceSetting>,

    /// Do not scan a row again when a patch got no readings
    #[arg(long, help_heading = "Driver")]
    pub(crate) no_rescan: bool,

    /// Never set the instrument's LED (the button still works)
    #[arg(long, help_heading = "Driver")]
    pub(crate) no_led: bool,

    /// No eject at start-up: assume no sheet is in the instrument
    ///
    /// Use it only with the feeder empty: a sheet an earlier run left
    /// gripped would get the first sheet's grip on top of it, which has
    /// never been tried on the instrument.
    #[arg(long, help_heading = "Driver")]
    pub(crate) no_init_eject: bool,
}

impl DriverArgs {
    /// The driver's options for these arguments and a trigger mode.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] naming the option, for a value the driver refuses.
    pub(crate) fn options(&self, trigger: TriggerMode) -> Result<Options, CliError> {
        let usage =
            |option: &str, error: dtp70::OptionError| CliError::Usage(format!("{option}: {error}"));
        let mut options = Options { trigger, ..Options::default() };
        if let Some(speed) = self.max_head_speed {
            options.max_head_speed = speed;
        }
        if let Some(reads) = self.expected_reads {
            options
                .tolerances
                .set(Tolerance::ExpectedReads, reads)
                .map_err(|error| usage("--expected-reads", error))?;
        }
        if let Some(reads) = self.min_reads {
            options
                .tolerances
                .set(Tolerance::MinReads, f64::from(reads))
                .map_err(|error| usage("--min-reads", error))?;
        }
        for setting in &self.tolerance {
            options
                .tolerances
                .set(setting.tolerance, setting.value)
                .map_err(|error| usage("--tolerance", error))?;
        }
        options.use_led = !self.no_led;
        options.rescan_rows = !self.no_rescan;
        options.eject_at_init = !self.no_init_eject;
        Ok(options)
    }
}

/// `dtp70 read`.
#[expect(
    clippy::doc_markdown,
    reason = "these doc comments are the help text, which names the vendor tolerances and files as they are written"
)]
#[derive(Debug, Clone, Args)]
pub struct ReadArgs {
    /// The chart: the .ti2 `dtp70 chart` made
    #[arg(value_name = "CHART.ti2")]
    pub chart: PathBuf,

    /// Where to write the result
    ///
    /// Written only when every sheet is in hand, to a temporary file next to
    /// it first and then renamed, so it is never half a file. A read that
    /// stops early writes the sheets it has to OUTPUT.partial (always a
    /// .ti3); so does a read whose OUTPUT cannot be written at the end, and
    /// if OUTPUT.partial cannot be written either, the readings go to a new
    /// file in the current directory.
    #[arg(value_name = "OUTPUT")]
    pub output: PathBuf,

    /// The format of OUTPUT: ti3, json or csv
    ///
    /// By default from the extension of OUTPUT (.ti3, .json, .csv), else ti3.
    /// The .ti3 is what ArgyllCMS's `chartread` writes. JSON and CSV hold the
    /// same values (spectra and XYZ in percent) without rounding; docs/reference.md
    /// lists their fields.
    #[arg(long, value_name = "FORMAT", value_enum, help_heading = "Output")]
    pub format: Option<OutputFormat>,

    /// Calibration standard of the spectra and XYZ written
    ///
    /// XRDI is the instrument's own, unconverted, as in Argyll. XRGA and
    /// GMDI convert from it. Default: the environment variable
    /// ARGYLL_XCALSTD (exactly XRDI, XRGA or GMDI) if set, else XRDI.
    #[arg(long, value_name = "STANDARD", value_enum, ignore_case = true, help_heading = "Output")]
    pub calstd: Option<CalibrationStandard>,

    /// Start at sheet N; the sheets before it are not read
    ///
    /// The sheets from N on are read even if the partial file holds them. A
    /// read that leaves sheets out writes OUTPUT.partial, not OUTPUT.
    #[arg(
        short,
        long,
        value_name = "N",
        value_parser = clap::value_parser!(u32).range(1..).try_map(SheetNumber::try_from),
        help_heading = "Sheets"
    )]
    pub sheet: Option<SheetNumber>,

    /// Continue a read that stopped: take the sheets in OUTPUT.partial
    ///
    /// The partial file must be of this chart as it is now (same patches,
    /// device values and layout) and hold the same calibration standard.
    /// When every sheet is in hand OUTPUT is written and the partial file
    /// removed. Without --resume, a read refuses to start while
    /// OUTPUT.partial exists.
    #[arg(short, long, help_heading = "Sheets")]
    pub resume: bool,

    /// Delete an existing OUTPUT.partial and read the chart from the start
    ///
    /// The file is deleted once the chart and OUTPUT have been checked, before
    /// the instrument is opened.
    #[arg(long, conflicts_with = "resume", help_heading = "Sheets")]
    pub(crate) discard_partial: bool,

    /// How the driver is set.
    #[command(flatten)]
    pub driver: DriverArgs,

    /// Which instrument.
    #[command(flatten)]
    pub device: DeviceArgs,
}

/// `dtp70 chart`.
#[expect(
    clippy::doc_markdown,
    reason = "these doc comments are the help text, which names files and programs as they are written"
)]
#[derive(Debug, Clone, Args)]
pub struct ChartArgs {
    /// The patch set: the .ti1 `targen` made
    #[arg(value_name = "PATCHES.ti1")]
    pub patches: PathBuf,

    /// Where to write the chart
    ///
    /// Refused if it exists, unless --force is given: a chart made again has
    /// its patches in another order, and sheets printed from the old one
    /// could not be read with it. Written to a temporary file next to it
    /// first and then renamed, so it is never half a file.
    #[arg(value_name = "CHART.ti2")]
    pub chart: PathBuf,

    /// Where to write the PDF to print
    ///
    /// By default CHART with the extension .pdf. Refused if it exists,
    /// unless --force is given.
    #[arg(long, value_name = "FILE")]
    pub pdf: Option<PathBuf>,

    /// Replace CHART.ti2 and the PDF if they exist
    #[arg(short, long)]
    pub force: bool,

    /// The paper: letter, legal, a4, a5, or WIDTHxLENGTH in mm
    ///
    /// The sheet as it is fed, short edge first. The instrument takes
    /// sheets 88.9 to 225 mm wide and 139.7 to 381 mm long. Sheets longer
    /// than A4 have not been read on the instrument with this driver.
    #[arg(short, long, value_name = "SIZE", default_value = "letter", help_heading = "Layout")]
    pub paper: Paper,

    /// The side of a patch, mm (6 to 20)
    ///
    /// Smaller patches put more on a sheet and leave less room for a sheet
    /// that lies askew: a reading spot is 3.2 mm wide.
    #[arg(
        long,
        value_name = "MM",
        value_parser = parse_millimetres,
        default_value = DEFAULT_PATCH_TEXT.as_str(),
        help_heading = "Layout"
    )]
    pub patch_size: Millimetres,

    /// What the printer leaves unprinted at the paper's edges, mm
    ///
    /// The paper beside the alignment bars is kept clear for this or
    /// 10 mm, whichever is more, and the labels end this far above the
    /// trailing edge.
    #[arg(
        long,
        value_name = "MM",
        value_parser = parse_millimetres,
        default_value = DEFAULT_MARGIN_TEXT.as_str(),
        help_heading = "Layout"
    )]
    pub margin: Millimetres,

    /// Place the patches in the order of the .ti1, not in a random order
    #[arg(long, help_heading = "Patch order")]
    pub no_random: bool,

    /// The number the random order is made from
    ///
    /// 0 to 2147483647. The same number, patch set and layout give the
    /// same chart. By default a number made from the time; the chart's
    /// RANDOM_START keyword records it.
    #[arg(
        long,
        value_name = "N",
        value_parser = clap::value_parser!(u32).range(..=i64::from(MAX_SEED)),
        conflicts_with = "no_random",
        help_heading = "Patch order"
    )]
    pub seed: Option<u32>,
}

/// `dtp70 target`.
#[derive(Debug, Clone, Args)]
pub struct TargetArgs {
    /// The target
    #[arg(value_enum)]
    pub target: TargetKind,

    /// The target's .ti2 as ArgyllCMS ships it, such as
    /// ref/i1_RGB_Scan_1.4.ti2
    #[expect(
        clippy::doc_markdown,
        reason = "this doc comment is the help text, which names a program and a file as they are written"
    )]
    pub source: PathBuf,

    /// The chart to write, for `dtp70 read`
    pub chart: PathBuf,

    /// The grid's top edge from the leading edge of the sheet fed, mm
    ///
    /// By default the target's recommended mounting: 40 for i1-scan-1.4.
    #[arg(long, value_name = "MM", value_parser = parse_millimetres)]
    pub grid_top: Option<Millimetres>,

    /// The grid's left edge from the centre line of the sheet fed, mm
    /// (negative: left of it)
    ///
    /// By default the target's recommended mounting, the grid centred: -76.2
    /// for i1-scan-1.4.
    #[arg(long, value_name = "MM", value_parser = parse_millimetres, allow_hyphen_values = true)]
    pub grid_left: Option<Millimetres>,

    /// Replace CHART if it exists
    #[arg(short, long)]
    pub force: bool,
}

impl TargetArgs {
    /// Where the grid lies on the sheet fed: the target's recommended
    /// mounting, unless `--grid-top` or `--grid-left` says otherwise.
    #[must_use]
    pub fn mounting(&self) -> Mounting {
        let recommended = self.target.recommended_mounting();
        Mounting {
            grid_top: self.grid_top.unwrap_or(recommended.grid_top),
            grid_left: self.grid_left.unwrap_or(recommended.grid_left),
        }
    }
}

/// `dtp70 info`.
#[derive(Debug, Clone, Args)]
pub struct InfoArgs {
    /// Print JSON instead of text
    #[arg(long)]
    pub json: bool,

    /// How the driver is set.
    #[command(flatten)]
    pub(crate) driver: DriverArgs,

    /// Which instrument.
    #[command(flatten)]
    pub(crate) device: DeviceArgs,
}

/// `dtp70 list`.
#[derive(Debug, Clone, Args)]
pub struct ListArgs {
    /// Print JSON instead of text
    #[arg(long)]
    pub(crate) json: bool,
}

/// `dtp70 eject`, `dtp70 head clean` and `dtp70 head park`: a session with
/// the driver's default settings.
#[derive(Debug, Clone, Args)]
pub struct SessionArgs {
    /// Never set the instrument's LED
    #[arg(long)]
    pub no_led: bool,

    /// Which instrument.
    #[command(flatten)]
    pub device: DeviceArgs,
}

impl SessionArgs {
    /// The driver's default options, with the LED left alone if `--no-led`
    /// was given.
    #[must_use]
    pub(crate) fn options(&self) -> Options {
        Options { use_led: !self.no_led, ..Options::default() }
    }
}

/// The format of an output file: the one asked for, else the one its
/// extension names, else `.ti3`.
#[must_use]
pub(crate) fn output_format(requested: Option<OutputFormat>, output: &Path) -> OutputFormat {
    if let Some(format) = requested {
        return format;
    }
    output
        .extension()
        .and_then(|extension| extension.to_str())
        .and_then(|extension| extension.parse().ok())
        .unwrap_or_default()
}

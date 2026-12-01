//! The command line: what parses, what is refused, and what the help says.

use std::path::PathBuf;

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};
use dtp70::usb::DeviceSelector;
use dtp70::{Tolerance, TriggerMode};
use dtp70_cli::cli::{Cli, Command, HeadAction, ReadArgs};
use dtp70_cli::colorimetry::CalibrationStandard;
use dtp70_cli::error::{CliError, ExitStatus};
use dtp70_cli::output::OutputFormat;
use dtp70_cli::read::{ReadPlan, SheetNumber};

fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
    Cli::try_parse_from(std::iter::once("dtp70").chain(args.iter().copied()))
}

/// The plan for `args`, with the current directory for rescued readings.
fn read_plan(args: &ReadArgs, environment_standard: Option<&str>) -> Result<ReadPlan, CliError> {
    ReadPlan::new(args, environment_standard, PathBuf::from("."))
}

#[expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test helper: a failure stops the test where it happens"
)]
fn read_args(args: &[&str]) -> ReadArgs {
    match parse(args).unwrap().command {
        Command::Read(args) => *args,
        other => panic!("{other:?}"),
    }
}

#[expect(clippy::unwrap_used, reason = "a test helper: a failure stops the test where it happens")]
fn refused(args: &[&str]) -> (ErrorKind, String) {
    let error = parse(args).unwrap_err();
    (error.kind(), error.to_string())
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn the_definition_is_consistent() {
    Cli::command().debug_assert();
}

#[test]
fn read_takes_a_chart_and_an_output() {
    let args = read_args(&["read", "chart.ti2", "out.ti3"]);
    assert_eq!(args.chart.to_str(), Some("chart.ti2"));
    assert_eq!(args.output.to_str(), Some("out.ti3"));
    assert!(!args.resume && args.sheet.is_none() && args.format.is_none() && args.calstd.is_none());
    assert_eq!(args.device.selector(), DeviceSelector::Only);
    assert!(matches!(refused(&["read", "chart.ti2"]), (ErrorKind::MissingRequiredArgument, _)));
    assert!(matches!(refused(&["read"]), (ErrorKind::MissingRequiredArgument, _)));
    assert!(matches!(refused(&["read", "a", "b", "c"]), (ErrorKind::UnknownArgument, _)));
}

#[test]
fn every_option_of_read_is_accepted() {
    let args = read_args(&[
        "read",
        "--format",
        "json",
        "--calstd",
        "xrga",
        "--sheet",
        "2",
        "--resume",
        "--max-head-speed",
        "500",
        "--expected-reads",
        "4",
        "--min-reads",
        "2",
        "--tolerance",
        "PatchOffset=8",
        "--tolerance",
        "RecalTime=30",
        "--no-rescan",
        "--no-led",
        "--no-init-eject",
        "--serial",
        "002367",
        "c.ti2",
        "o",
    ]);
    assert_eq!(args.calstd, Some(CalibrationStandard::Xrga));
    assert_eq!(args.sheet.map(SheetNumber::get), Some(2));
    assert!(args.resume);
    let names: Vec<&str> =
        args.driver.tolerance.iter().map(|setting| setting.tolerance.name()).collect();
    assert_eq!(names, ["PatchOffset", "RecalTime"]);
    assert_eq!(args.device.selector(), DeviceSelector::Serial("002367".to_owned()));
    let plan = read_plan(&args, None).unwrap();
    assert_eq!(plan.format, OutputFormat::Json);
    assert_eq!(plan.standard, CalibrationStandard::Xrga);
    assert_eq!(plan.first_sheet.map(SheetNumber::index), Some(1));
    let options = plan.options;
    assert_eq!(options.max_head_speed.ticks_per_second(), 500);
    assert_eq!(options.tolerances.get(Tolerance::ExpectedReads), 4.0);
    assert_eq!(options.tolerances.min_reads(), 2);
    assert_eq!(options.tolerances.get(Tolerance::PatchOffset), 8.0);
    assert_eq!(options.tolerances.get(Tolerance::RecalTime), 30.0);
    assert!(!options.rescan_rows && !options.use_led && !options.eject_at_init);
    assert_eq!(options.trigger, TriggerMode::OperatorOrButton);
    // Short forms.
    let args = read_args(&["read", "-s", "3", "-r", "-vv", "c.ti2", "o"]);
    assert_eq!((args.sheet.map(SheetNumber::get), args.resume), (Some(3), true));
}

#[test]
fn the_defaults_are_the_drivers() {
    let plan = read_plan(&read_args(&["read", "c.ti2", "o.ti3"]), None).unwrap();
    assert_eq!(plan.standard, CalibrationStandard::Xrdi);
    assert_eq!(plan.format, OutputFormat::Ti3);
    let expected =
        dtp70::Options { trigger: TriggerMode::OperatorOrButton, ..dtp70::Options::default() };
    assert_eq!(plan.options, expected);
}

#[test]
fn the_format_follows_the_extension_unless_given() {
    let format = |args: &[&str]| {
        let mut full = vec!["read"];
        full.extend_from_slice(args);
        read_plan(&read_args(&full), None).unwrap().format
    };
    assert_eq!(format(&["c.ti2", "o.ti3"]), OutputFormat::Ti3);
    assert_eq!(format(&["c.ti2", "o.JSON"]), OutputFormat::Json);
    assert_eq!(format(&["c.ti2", "dir.d/o.csv"]), OutputFormat::Csv);
    assert_eq!(format(&["c.ti2", "o.txt"]), OutputFormat::Ti3);
    assert_eq!(format(&["c.ti2", "o"]), OutputFormat::Ti3);
    assert_eq!(format(&["--format", "csv", "c.ti2", "o.json"]), OutputFormat::Csv);
}

#[test]
fn the_calibration_standard_comes_from_the_option_then_the_environment() {
    let standard = |args: &[&str], environment: Option<&str>| {
        let mut full = vec!["read"];
        full.extend_from_slice(args);
        full.extend(["c.ti2", "o"]);
        read_plan(&read_args(&full), environment).unwrap().standard
    };
    assert_eq!(standard(&[], Some("XRGA")), CalibrationStandard::Xrga);
    assert_eq!(standard(&[], Some("GMDI")), CalibrationStandard::Gmdi);
    assert_eq!(standard(&["--calstd", "XRDI"], Some("GMDI")), CalibrationStandard::Xrdi);
    assert_eq!(standard(&[], Some("gmdi")), CalibrationStandard::Xrdi, "exactly, or ignored");
    assert_eq!(standard(&[], Some("")), CalibrationStandard::Xrdi);
    assert_eq!(standard(&[], Some("nonsense")), CalibrationStandard::Xrdi);
    assert_eq!(standard(&["--calstd", "GMDI"], None), CalibrationStandard::Gmdi);
    assert_eq!(standard(&["--calstd", "gmdi"], None), CalibrationStandard::Gmdi, "any case");
}

#[test]
fn bad_values_are_usage_errors() {
    for (args, fragment) in [
        (vec!["read", "--max-head-speed", "49", "c", "o"], "50..=1000"),
        (vec!["read", "--max-head-speed", "fast", "c", "o"], "invalid value"),
        (vec!["read", "--sheet", "0", "c", "o"], "invalid value"),
        (vec!["read", "--min-reads", "0", "c", "o"], "1..=50"),
        (vec!["read", "--format", "xml", "c", "o"], "possible values"),
        (vec!["read", "--calstd", "XYZ", "c", "o"], "possible values"),
        (vec!["read", "--tolerance", "PatchOffset", "c", "o"], "expected NAME=VALUE"),
        (vec!["read", "--tolerance", "Nonsense=1", "c", "o"], "unknown tolerance 'Nonsense'"),
        (vec!["read", "--tolerance", "PatchOffset=1", "c", "o"], "outside 2..=10"),
        (vec!["read", "--tolerance", "MinReads=2.5", "c", "o"], "not a whole number"),
        (vec!["read", "--tolerance", "RecalTime=abc", "c", "o"], "not a number"),
        (vec!["info", "--bus", "1"], "--address"),
        (vec!["info", "--address", "1"], "--bus"),
        (vec!["info", "--serial", "1", "--bus", "2", "--address", "3"], "cannot be used with"),
        (vec!["-q", "-v", "list"], "cannot be used with"),
        (vec!["read", "--resume", "--discard-partial", "c", "o"], "cannot be used with"),
        (vec!["frobnicate"], "unrecognized subcommand"),
        (vec!["read", "--frobnicate", "c", "o"], "unexpected argument"),
    ] {
        let (kind, message) = refused(&args);
        assert!(
            !matches!(kind, ErrorKind::DisplayHelp | ErrorKind::DisplayVersion),
            "{args:?}: {kind:?}"
        );
        assert!(message.contains(fragment), "{args:?}: {message}");
    }
    // A value that parses but the driver refuses is a usage error from the plan.
    let plan = read_plan(&read_args(&["read", "--expected-reads", "60", "c", "o"]), None);
    let error = plan.unwrap_err();
    assert!(matches!(error, CliError::Usage(_)));
    assert_eq!(error.status(), ExitStatus::Usage);
    assert!(error.to_string().starts_with("--expected-reads: "), "{error}");
}

#[test]
fn a_command_is_needed_and_the_global_options_work_anywhere() {
    assert!(matches!(refused(&[]), (ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand, _)));
    let cli = parse(&["-vv", "list"]).unwrap();
    assert_eq!((cli.verbose, cli.quiet), (2, false));
    let cli = parse(&["list", "-v"]).unwrap();
    assert_eq!(cli.verbose, 1);
    let cli = parse(&["info", "-q", "--json"]).unwrap();
    assert!(cli.quiet);
    assert!(matches!(cli.command, Command::Info(ref args) if args.json));
    let cli = parse(&["head", "clean", "--serial", "002367", "--no-led"]).unwrap();
    let Command::Head(args) = cli.command else { panic!() };
    assert!(matches!(args.action, HeadAction::Clean(ref args) if args.no_led));
    assert_eq!(args.action.args().device.selector(), DeviceSelector::Serial("002367".to_owned()));
    let cli = parse(&["head", "park"]).unwrap();
    assert!(
        matches!(cli.command, Command::Head(ref args) if matches!(args.action, HeadAction::Park(_)))
    );
    assert!(parse(&["head"]).is_err());
    assert!(parse(&["head", "elsewhere"]).is_err());
    let cli = parse(&["eject", "--bus", "3", "--address", "7"]).unwrap();
    let Command::Eject(args) = cli.command else { panic!() };
    assert_eq!(
        args.device.selector(),
        DeviceSelector::Location { bus_id: "3".to_owned(), address: 7 }
    );
}

#[test]
fn help_and_version_are_not_errors_and_say_what_they_should() {
    let (kind, help) = refused(&["--help"]);
    assert_eq!(kind, ErrorKind::DisplayHelp);
    let help = flat(&help);
    for needed in [
        "Usage: dtp70",
        "read",
        "info",
        "list",
        "eject",
        "head",
        "dtp70 head clean",
        "Examples:",
        "Exit status:",
        "ARGYLL_XCALSTD",
        "Linux and Windows have not been tried",
    ] {
        assert!(help.contains(needed), "{needed}");
    }
    let (kind, read_help) = refused(&["read", "--help"]);
    assert_eq!(kind, ErrorKind::DisplayHelp);
    let read_help = flat(&read_help);
    for option in [
        "--format",
        "--calstd",
        "--sheet",
        "--resume",
        "--discard-partial",
        "--max-head-speed",
        "--expected-reads",
        "--min-reads",
        "--tolerance",
        "--no-rescan",
        "--no-led",
        "--no-init-eject",
        "--serial",
        "--bus",
        "--address",
        "--verbose",
        "--quiet",
        "<CHART.ti2>",
        "<OUTPUT>",
        "OUTPUT.partial",
    ] {
        assert!(read_help.contains(option), "{option}");
    }
    let (kind, version) = refused(&["--version"]);
    assert_eq!(kind, ErrorKind::DisplayVersion);
    assert!(version.starts_with(&format!("dtp70 {}\n", env!("CARGO_PKG_VERSION"))), "{version}");
    assert!(version.contains("GNU General Public License version 3 or later"), "{version}");
    assert!(version.contains("NO WARRANTY"), "{version}");
    // The short help is short.
    let (kind, short) = refused(&["-h"]);
    assert_eq!(kind, ErrorKind::DisplayHelp);
    assert!(short.lines().count() < 40, "{short}");
}

/// The exit-status list of the long help, which is made from
/// `ExitStatus::meaning`, byte for byte.
#[test]
fn the_long_help_lists_every_exit_status() {
    const EXIT_STATUS: &str = "
Exit status:
  0  done: the result or the chart is written, or the instrument was
     listed, described or ejected, or the head moved
  1  an internal error of the program (please report it)
  2  bad command line, or an option value the driver or a chart's layout
     refuses
  3  the chart, the patch set, the partial file or an output path cannot
     be used (an OUTPUT.partial left without --resume included); nothing
     was read or made. Found before the instrument is opened, except a
     sheet too wide for the head's travel, which is found once the
     session has started
  4  no instrument could be opened or initialised (none attached, no
     permission, not a DTP70), or `list` found none
  5  an instrument or measurement error ended the read, and you gave up
     after it; or the session of `info` or `eject` could not be closed; or
     `head` could not move the head
  6  communication with the instrument failed: switch it off and on again
  7  you gave up (q, Esc, or the instrument's button), or the program was
     interrupted (Ctrl-C, Ctrl-\\, SIGTERM, SIGHUP); the instrument was
     released first
  8  the chart is not complete (a sheet was skipped, or --sheet left
     sheets out); the sheets read are in OUTPUT.partial
  9  sheets were read but the result or the partial file could not be
     written (the message says where the readings were kept, if
     anywhere); or `chart` could not write its files

Environment:
";
    let (_, help) = refused(&["--help"]);
    assert!(help.contains(&format!("head back home after the cleaning\n{EXIT_STATUS}")), "{help}");
}

#[test]
fn eject_says_what_it_sends() {
    let mut command = Cli::command();
    let help = flat(&command.find_subcommand_mut("eject").unwrap().render_long_help().to_string());
    assert!(help.contains("nothing else"), "{help}");
    assert!(help.contains("`EP` (eject paper: this is the command that moves the paper"), "{help}");
}

#[test]
fn chart_takes_a_patch_set_a_chart_and_a_layout() {
    use dtp70::Millimetres;
    use dtp70_cli::generate::layout::Paper;

    let parse = |args: &[&str]| match Cli::try_parse_from(args).unwrap().command {
        Command::Chart(args) => args,
        other => panic!("{other:?}"),
    };
    let args = parse(&["dtp70", "chart", "set.ti1", "chart.ti2"]);
    assert_eq!((args.patches.to_str(), args.chart.to_str()), (Some("set.ti1"), Some("chart.ti2")));
    assert_eq!((args.paper, args.patch_size.get(), args.margin.get()), (Paper::LETTER, 10.0, 6.0));
    assert!(!args.no_random && !args.force && args.seed.is_none() && args.pdf.is_none());

    let args = parse(&[
        "dtp70",
        "chart",
        "-p",
        "100x200",
        "--patch-size",
        "7.5",
        "--margin",
        "4",
        "--seed",
        "9",
        "--pdf",
        "print.pdf",
        "set.ti1",
        "chart.ti2",
    ]);
    assert_eq!(args.paper, Paper::new(100.0, 200.0));
    assert_eq!(
        (args.patch_size, args.margin, args.seed),
        (Millimetres::new(7.5), Millimetres::new(4.0), Some(9))
    );
    assert_eq!(args.pdf.as_deref().and_then(|path| path.to_str()), Some("print.pdf"));

    for (args, text) in [
        (vec!["chart", "set.ti1"], "CHART.ti2"),
        (vec!["chart", "-p", "a3", "a", "b"], "is not a4, a5, letter, legal or a size in mm"),
        (vec!["chart", "--no-random", "--seed", "1", "a", "b"], "cannot be used with"),
        (vec!["chart", "--patch-size", "big", "a", "b"], "invalid value"),
        (vec!["chart", "--seed", "2147483648", "a", "b"], "2147483647"),
    ] {
        let full = std::iter::once("dtp70").chain(args.iter().copied());
        let error = Cli::try_parse_from(full).unwrap_err().to_string();
        assert!(error.contains(text), "{args:?}: {error}");
    }
}

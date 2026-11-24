//! The partial file and the result file against the simulated instrument: a
//! stale or foreign partial file, a partial file left without `--resume`, and
//! a result that cannot be written at the end of a read.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

mod common;

use std::cell::RefCell;
use std::path::PathBuf;

use common::flow::{
    Work, calsheet_text, chart_text, feeder, fixed_now, pages, printing, run_command,
    run_configured,
};
use dtp70_cli::chart::Chart;
use dtp70_cli::cli::Cli;
use dtp70_cli::colorimetry::CalibrationStandard;
use dtp70_cli::connect::SimConnect;
use dtp70_cli::console::{Key, ScriptedConsole};
use dtp70_cli::error::{CliError, ExitStatus, InputError, SavedTo};
use dtp70_cli::output::{Timestamp, partial};

/// Reads sheet 1 of a three-sheet chart and gives up: the partial file holds sheet 1.
fn stop_after_sheet_one(work: &Work, text: &str) -> (String, String) {
    let chart_path = work.write("chart.ti2", text);
    let output = work.arg("chart.ti3");
    let console = ScriptedConsole::new().start(Key::Enter).start_after(2, Key::Char('q'));
    let run = run_command(&["read", &chart_path, &output], printing(text), console);
    assert_eq!(run.error().status(), ExitStatus::UserAbort);
    assert!(work.exists("chart.ti3.partial"));
    (chart_path, output)
}

#[test]
fn a_partial_file_of_an_edited_chart_is_refused() {
    let work = Work::new();
    let text = chart_text(&[5, 5, 2], 6, 70);
    let (chart_path, output) = stop_after_sheet_one(&work, &text);
    let partial_text = work.read("chart.ti3.partial");
    assert!(partial_text.contains(partial::FINGERPRINT_KEYWORD), "{partial_text}");

    // The chart is printed again with one device value changed (patch 2 of sheet 1).
    let first_line = text.lines().find(|line| line.starts_with("2 \"A2\" ")).unwrap();
    let edited_line = first_line.replacen("2 \"A2\" ", "2 \"A2\" 1", 1);
    work.write("chart.ti2", &text.replace(first_line, &edited_line));
    let run = run_command(
        &["read", "--resume", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new(),
    );
    assert!(
        matches!(
            run.error(),
            CliError::Input(InputError::Partial { error, .. })
                if matches!(**error, partial::PartialError::OtherChart { .. })
        ),
        "{:?}",
        run.error()
    );
    assert_eq!(run.error().status(), ExitStatus::Input);
    assert!(run.error().to_string().contains("--discard-partial"), "{}", run.error());
    assert_eq!(run.connect.starts(), 0);
    assert_eq!(work.read("chart.ti3.partial"), partial_text, "the partial file is kept");

    // Without its fingerprint (a file `dtp70read` wrote), the device values tell.
    let without: String = partial_text
        .lines()
        .filter(|line| !line.starts_with(partial::FINGERPRINT_KEYWORD))
        .flat_map(|line| [line, "\n"])
        .collect();
    work.write("chart.ti3.partial", &without);
    let run = run_command(
        &["read", "--resume", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new(),
    );
    assert!(
        matches!(
            run.error(),
            CliError::Input(InputError::Partial { error, .. })
                if matches!(**error, partial::PartialError::DeviceValue { .. })
        ),
        "{:?}",
        run.error()
    );
    assert_eq!(run.connect.starts(), 0);
}

/// The reproduction of the review: a complete chartread result as the partial
/// file of a chart whose device values were all changed to 0 was taken as
/// complete ("nothing to read", status 0) and written under the new values.
#[test]
fn a_foreign_ti3_as_partial_file_is_refused() {
    let work = Work::new();
    let fixture = &common::FIXTURES[1];
    assert_eq!(fixture.name, "val77");
    let zeroed: String = fixture
        .ti2()
        .lines()
        .map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let is_patch = fields.len() == 8 && fields[1].starts_with('"');
            if is_patch {
                format!(
                    "{} {} 0 0 0 {} {} {} \n",
                    fields[0], fields[1], fields[5], fields[6], fields[7]
                )
            } else {
                format!("{line}\n")
            }
        })
        .collect();
    assert_eq!(Chart::parse(&zeroed).unwrap().patches()[0].device_values, [0.0, 0.0, 0.0]);
    let chart_path = work.write("val77.ti2", &zeroed);
    work.write("val77.ti3.partial", &fixture.ti3());
    let output = work.arg("val77.ti3");
    let run = run_command(
        &["read", "--resume", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new(),
    );
    assert_eq!(run.error().status(), ExitStatus::Input, "{}", run.error());
    let message = run.error().to_string();
    assert!(
        message.contains(
            "patch 1 'A1' has RGB_R 66.66667 in the partial file but 0.00000 in the chart"
        ),
        "{message}"
    );
    assert!(!work.exists("val77.ti3"));
    // The chart it belongs to takes it.
    let chart_path = work.write("val77.ti2", &fixture.ti2());
    let run = run_command(
        &["read", "--resume", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new(),
    );
    run.result.as_ref().unwrap();
    assert!(run.said().contains("nothing to read"), "{}", run.said());
    assert!(work.exists("val77.ti3"));
}

#[test]
fn a_partial_file_needs_resume_or_discard_partial() {
    let work = Work::new();
    let text = chart_text(&[5, 5, 2], 6, 70);
    let (chart_path, output) = stop_after_sheet_one(&work, &text);
    let partial_text = work.read("chart.ti3.partial");

    // Without --resume: refused before anything is opened, the file kept.
    for extra in [&[][..], &["--sheet", "2"][..]] {
        let mut args = vec!["read"];
        args.extend_from_slice(extra);
        args.extend([chart_path.as_str(), output.as_str()]);
        let run = run_command(&args, SimConnect::new(), ScriptedConsole::new());
        assert!(
            matches!(run.error(), CliError::Input(InputError::PartialExists { .. })),
            "{:?}",
            run.error()
        );
        assert_eq!(run.error().status(), ExitStatus::Input);
        let message = run.error().to_string();
        assert!(message.contains("--resume") && message.contains("--discard-partial"), "{message}");
        assert_eq!(run.connect.starts(), 0);
        assert_eq!(work.read("chart.ti3.partial"), partial_text);
    }

    // --resume and --discard-partial contradict each other.
    let both = ["dtp70", "read", "--resume", "--discard-partial", "c.ti2", "o.ti3"];
    let error = <Cli as clap::Parser>::try_parse_from(both).unwrap_err();
    assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);

    // --discard-partial deletes it and reads the chart from the start.
    let chart = Chart::parse(&text).unwrap();
    let console = ScriptedConsole::new().start(Key::Enter).start(Key::Enter).start(Key::Enter);
    let run = run_command(
        &["read", "--discard-partial", &chart_path, &output],
        feeder(pages(&chart, &[0, 1, 2])),
        console,
    );
    run.result.as_ref().unwrap();
    assert!(run.said().starts_with(&format!("Deleted {output}.partial (--discard-partial).\n")));
    assert!(run.said().contains("Please insert sheet 1 of 3"));
    assert_eq!(work.listing(), ["chart.ti2", "chart.ti3"]);

    // With nothing to delete it does nothing more.
    let run = run_command(
        &["read", "--discard-partial", &chart_path, &output],
        printing(&text),
        ScriptedConsole::new().start(Key::Enter).start(Key::Enter).start(Key::Enter),
    );
    run.result.as_ref().unwrap();
    assert!(!run.said().contains("Deleted"));
}

#[test]
fn an_output_that_is_a_directory_is_refused_before_the_instrument_is_touched() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    std::fs::create_dir(work.path("out.ti3")).unwrap();
    let run = run_command(
        &["read", &chart_path, &work.arg("out.ti3")],
        SimConnect::new(),
        ScriptedConsole::new(),
    );
    assert!(
        matches!(run.error(), CliError::Input(InputError::OutputNotAFile { .. })),
        "{:?}",
        run.error()
    );
    assert_eq!(run.error().status(), ExitStatus::Input);
    assert_eq!(run.connect.starts(), 0);
}

thread_local! {
    /// Paths that [`now_breaking_the_files`] turns into directories: the
    /// moment the result is written, they can no longer be replaced.
    static TO_BREAK: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// The fixed time, after making every path of [`TO_BREAK`] a non-empty
/// directory. A read asks for the time just before it writes its files.
fn now_breaking_the_files() -> Timestamp {
    TO_BREAK.with_borrow(|paths| {
        for path in paths {
            let _ = std::fs::remove_file(path);
            std::fs::create_dir_all(path.join("in the way")).unwrap();
        }
    });
    fixed_now()
}

#[test]
fn a_result_that_cannot_be_written_is_kept_in_the_partial_file() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("out.ti3");
    TO_BREAK.set(vec![work.path("out.ti3")]);
    let run = run_configured(
        &["read", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new().start(Key::Enter),
        |app| app.now = now_breaking_the_files,
    );
    let CliError::Output { path, saved, .. } = run.error() else {
        panic!("{:?}", run.error());
    };
    assert_eq!(path, &work.path("out.ti3"));
    assert_eq!(saved, &Some(SavedTo::Partial(work.path("out.ti3.partial"))));
    assert_eq!(run.error().status(), ExitStatus::OutputNotWritten);
    let message = run.error().to_string();
    assert!(message.contains("run the same command with --resume"), "{message}");

    // The partial file holds the whole chart: --resume writes it with nothing to read.
    std::fs::remove_dir_all(work.path("out.ti3")).unwrap();
    let chart = Chart::parse(&calsheet_text()).unwrap();
    let resumed =
        partial::resume(&chart, &work.read("out.ti3.partial"), CalibrationStandard::Xrdi).unwrap();
    assert!(resumed.measurement.is_complete(&chart));
    let run = run_command(
        &["read", "--resume", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new(),
    );
    run.result.as_ref().unwrap();
    assert!(run.said().contains("nothing to read"), "{}", run.said());
    assert_eq!(run.connect.starts(), 0);
    assert_eq!(work.listing(), ["calsheet.ti2", "out.ti3"]);
}

#[test]
fn readings_that_fit_in_no_file_next_to_the_output_go_to_the_rescue_directory() {
    let work = Work::new();
    let rescue = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("out.ti3");
    TO_BREAK.set(vec![work.path("out.ti3"), work.path("out.ti3.partial")]);
    let rescue_dir = rescue.path("");
    let run = run_configured(
        &["read", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new().start(Key::Enter),
        |app| {
            app.now = now_breaking_the_files;
            app.rescue_dir = rescue_dir;
        },
    );
    let CliError::Output { saved, .. } = run.error() else { panic!("{:?}", run.error()) };
    assert_eq!(saved, &Some(SavedTo::Elsewhere(rescue.path("out.ti3.rescued.ti3"))));
    assert_eq!(run.error().status(), ExitStatus::OutputNotWritten);
    assert!(run.error().to_string().contains("move it to OUTPUT.partial"), "{}", run.error());
    let chart = Chart::parse(&calsheet_text()).unwrap();
    let rescued = rescue.read("out.ti3.rescued.ti3");
    let resumed = partial::resume(&chart, &rescued, CalibrationStandard::Xrdi).unwrap();
    assert!(resumed.measurement.is_complete(&chart));

    // Nowhere to go at all: the error says the readings are lost.
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    TO_BREAK.set(vec![work.path("out.ti3"), work.path("out.ti3.partial")]);
    let run = run_configured(
        &["read", &chart_path, &work.arg("out.ti3")],
        SimConnect::new(),
        ScriptedConsole::new().start(Key::Enter),
        |app| app.now = now_breaking_the_files,
    );
    let CliError::Output { saved, .. } = run.error() else { panic!("{:?}", run.error()) };
    assert_eq!(saved, &None);
    assert!(run.error().to_string().ends_with("the readings could not be kept"), "{}", run.error());
}

#[test]
fn a_partial_file_that_cannot_be_written_goes_to_the_rescue_directory() {
    let work = Work::new();
    let rescue = Work::new();
    let text = chart_text(&[5, 5, 2], 6, 70);
    let chart_path = work.write("chart.ti2", &text);
    TO_BREAK.set(vec![work.path("chart.ti3.partial")]);
    let rescue_dir = rescue.path("");
    let run = run_configured(
        &["read", &chart_path, &work.arg("chart.ti3")],
        printing(&text),
        ScriptedConsole::new().start(Key::Enter).start_after(2, Key::Char('q')),
        |app| {
            app.now = now_breaking_the_files;
            app.rescue_dir = rescue_dir;
        },
    );
    let CliError::Output { path, saved, .. } = run.error() else { panic!("{:?}", run.error()) };
    assert_eq!(path, &work.path("chart.ti3.partial"));
    assert_eq!(saved, &Some(SavedTo::Elsewhere(rescue.path("chart.ti3.rescued.ti3"))));
    let chart = Chart::parse(&text).unwrap();
    let resumed =
        partial::resume(&chart, &rescue.read("chart.ti3.rescued.ti3"), CalibrationStandard::Xrdi)
            .unwrap();
    assert_eq!(resumed.sheets_kept, 1);
}

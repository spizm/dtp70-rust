//! `dtp70 read` end to end against the simulated instrument and a scripted
//! console: the prompts, the keys, the results.

mod common;

use common::flow::{
    Work, calsheet_text, chart_text, feeder, pages, printed_fraction, printing, run_command,
    run_with_environment,
};
use dtp70::sim::{
    Injection, Matcher, PrintedChart, Reflectance, Sheet, SimulatedInstrument, Trigger,
    synthetic_patch,
};
use dtp70_cli::cgats::Document;
use dtp70_cli::chart::Chart;
use dtp70_cli::colorimetry::{CalibrationStandard, Spectrum, SpectrumExt};
use dtp70_cli::connect::SimConnect;
use dtp70_cli::console::{Key, ScriptedConsole};
use dtp70_cli::error::{CliError, ExitStatus, InputError};
use dtp70_cli::output::partial;

/// The sheet text's patch count of the Letter calibration chart.
const CALSHEET_PATCHES: usize = 84;

/// Reading, XYZ and spectrum errors the simulated instrument's reads stay
/// within (the driver's own limit is 0.003 of reflectance).
const SPECTRUM_LIMIT_PERCENT: f64 = 0.5;
const XYZ_LIMIT: f64 = 0.6;

/// Compares what a result file holds with what the simulated sheets carry.
///
/// `truth(sheet, cell)` is the reflectance printed in the `cell`th patch of
/// the sheet (cell order: pass major). The file is read back as a resume
/// reads it, so its 6 significant digits are all there is to compare.
#[expect(clippy::unwrap_used, reason = "a test helper: a failure stops the test where it happens")]
fn assert_matches_truth(
    chart: &Chart,
    text: &str,
    pages_read: &[usize],
    truth: impl Fn(usize, usize) -> Reflectance,
) {
    let resumed = partial::resume(chart, text, CalibrationStandard::Xrdi).unwrap();
    for &sheet in pages_read {
        assert!(resumed.measurement.is_sheet_complete(chart, sheet), "sheet {sheet}");
        for (cell, &patch) in chart.sheet_patch_indexes(sheet).iter().enumerate() {
            let reading = resumed.measurement.reading(patch).unwrap();
            let printed = Spectrum::from(truth(sheet, cell));
            for (got, want) in reading.spectrum.percent().values().zip(printed.percent().values()) {
                assert!(
                    (got - want).abs() < SPECTRUM_LIMIT_PERCENT,
                    "sheet {sheet} patch {cell}: spectrum {got} against {want}"
                );
            }
            let want = printed.to_xyz().to_array();
            for (got, want) in reading.xyz.to_array().iter().zip(want) {
                assert!(
                    (got - want).abs() < XYZ_LIMIT,
                    "sheet {sheet} patch {cell}: XYZ {got} against {want}"
                );
            }
        }
    }
}

/// The truth of the Letter calibration sheet the simulated instrument holds by default.
fn calsheet_truth(_sheet: usize, cell: usize) -> Reflectance {
    synthetic_patch(cell % 6, cell / 6, 0)
}

/// The truth of a sheet printed by [`printed_sheet`]: grey of the chart's expected lightness.
///
/// It takes the patches' order from the crate's own `sheet_patch_indexes`, as the simulated
/// pages do, so it checks the flows, not the reading order: `tests/reading_order.rs` checks
/// that against a truth derived from the locations alone.
#[expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a test helper: a failure stops the test where it happens"
)]
fn printed_truth(chart: &Chart) -> impl Fn(usize, usize) -> Reflectance + '_ {
    move |sheet, cell| {
        let patch = chart.sheet_patch_indexes(sheet)[cell];
        let y = chart.patches()[patch].expected_xyz.unwrap().y;
        Reflectance::new([printed_fraction(y); 16])
    }
}

#[test]
fn one_sheet_is_read_to_ti3_and_matches_chartreads_structure() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("calsheet.ti3");
    let run = run_command(
        &["read", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new().start(Key::Enter),
    );
    run.result.as_ref().unwrap();
    // The dialogue is chartread's.
    assert_eq!(
        run.said(),
        format!(
            "Please insert sheet 1 of 1 into the instrument's feeder,\n\
             printed side up, top edge first, then\n\
             press the instrument's button or hit return to continue, Esc or 'q' to give up\n\
             Sheet 1 of 1 read OK\n\
             \nPlease remove the last sheet from the instrument\n\
             Wrote {output} ({CALSHEET_PATCHES} patches)\n"
        )
    );
    assert_eq!(work.listing(), ["calsheet.ti2", "calsheet.ti3"], "no partial or temporary file");

    let text = work.read("calsheet.ti3");
    let chart = Chart::parse(&calsheet_text()).unwrap();
    assert_matches_truth(&chart, &text, &[0], calsheet_truth);

    // The structure is chartread's: the same keywords and fields, and the
    // same patches with the same device values, but for the two values that
    // differ on purpose.
    let ours = Document::parse(&text).unwrap();
    let theirs = Document::parse(&common::read("calsheet.ti3")).unwrap();
    assert_eq!(ours.identifier, theirs.identifier);
    let (ours, theirs) = (ours.first_table().unwrap(), theirs.first_table().unwrap());
    let names = |table: &dtp70_cli::cgats::Table| -> Vec<String> {
        table.keywords().iter().map(|keyword| keyword.name.clone()).collect()
    };
    assert_eq!(names(ours), names(theirs));
    assert_eq!(ours.fields(), theirs.fields());
    for name in names(theirs) {
        if !["CREATED", "ORIGINATOR"].contains(&name.as_str()) {
            assert_eq!(ours.keyword(&name), theirs.keyword(&name), "{name}");
        }
    }
    assert_eq!(ours.keyword("CREATED"), Some("Tue Nov 24 12:00:00 2026"));
    assert_eq!(ours.rows().len(), theirs.rows().len());
    for (row, reference) in ours.rows().iter().zip(theirs.rows()) {
        assert_eq!(row[..5], reference[..5], "id, location and device values");
    }
}

#[test]
fn the_format_is_chosen_by_option_or_extension() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let chart = Chart::parse(&calsheet_text()).unwrap();
    let expected_y = |patch: usize| {
        let cell = chart.sheet_patch_indexes(0).iter().position(|&p| p == patch).unwrap();
        Spectrum::from(synthetic_patch(cell % 6, cell / 6, 0)).to_xyz().y
    };

    // JSON by extension.
    let json_path = work.arg("calsheet.json");
    let run = run_command(
        &["read", &chart_path, &json_path],
        SimConnect::new(),
        ScriptedConsole::new().start(Key::Enter),
    );
    run.result.as_ref().unwrap();
    let json: serde_json::Value = serde_json::from_str(&work.read("calsheet.json")).unwrap();
    assert_eq!(json["schema"], "dtp70-measurement");
    assert_eq!(json["calibration_standard"], "XRDI");
    assert_eq!(json["created"], "2026-11-24T12:00:00+00:00");
    assert_eq!(json["chart"]["patch_count"], 84);
    let patches = json["patches"].as_array().unwrap();
    assert_eq!(patches.len(), 84);
    let first = &patches[0];
    assert_eq!(first["location"], "A1");
    let y = first["xyz"]["y"].as_f64().unwrap();
    assert!((y - expected_y(0)).abs() < XYZ_LIMIT, "{y}");
    assert_eq!(first["spectrum"].as_array().unwrap().len(), 16);

    // CSV by option, against the extension.
    let csv_path = work.arg("calsheet.dat");
    let run = run_command(
        &["read", "--format", "csv", &chart_path, &csv_path],
        SimConnect::new(),
        ScriptedConsole::new().start(Key::Enter),
    );
    run.result.as_ref().unwrap();
    let csv = work.read("calsheet.dat");
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.len(), 85);
    assert!(
        lines[0].starts_with("SAMPLE_ID,SAMPLE_LOC,RGB_R,RGB_G,RGB_B,XYZ_X,XYZ_Y,XYZ_Z,SPEC_400,")
    );
    assert!(lines[0].ends_with(",SPEC_700"));
    assert!(lines[1].starts_with("1,A1,100,100,100,"), "{}", lines[1]);
}

#[test]
fn a_multi_sheet_chart_with_a_part_filled_last_sheet() {
    let work = Work::new();
    // Three sheets of 5, 5 and 2 passes of 6 steps; the last holds 10 patches.
    let text = chart_text(&[5, 5, 2], 6, 70);
    let chart_path = work.write("chart.ti2", &text);
    let chart = Chart::parse(&text).unwrap();
    let output = work.arg("chart.ti3");
    let console = ScriptedConsole::new().start(Key::Enter).start(Key::Space).start(Key::Enter);
    let run = run_command(&["read", &chart_path, &output], printing(&text), console);
    run.result.as_ref().unwrap();
    let said = run.said();
    for sheet in 1..=3 {
        assert!(said.contains(&format!("Please insert sheet {sheet} of 3")), "{said}");
        assert!(said.contains(&format!("Sheet {sheet} of 3 read OK")), "{said}");
    }
    assert!(!said.contains("looks like page"), "{said}");
    assert!(said.contains("(70 patches)"), "{said}");
    assert_matches_truth(&chart, &work.read("chart.ti3"), &[0, 1, 2], printed_truth(&chart));
    // Three grips, and the instrument is left idle.
    let commands = run.commands();
    assert_eq!(commands.iter().filter(|c| c.starts_with("GP")).count(), 3, "{commands:?}");
    assert_eq!(commands.last().map(String::as_str), Some("IS 0"));
}

#[test]
fn giving_up_between_sheets_keeps_the_sheets_read_and_resume_finishes_the_chart() {
    let work = Work::new();
    let text = chart_text(&[5, 5, 2], 6, 70);
    let chart_path = work.write("chart.ti2", &text);
    let chart = Chart::parse(&text).unwrap();
    let output = work.arg("chart.ti3");
    let partial_name = "chart.ti3.partial";

    // Sheet 1 is read, then `q` at the prompt for sheet 2.
    let console = ScriptedConsole::new().start(Key::Enter).start_after(2, Key::Char('q'));
    let run = run_command(&["read", &chart_path, &output], printing(&text), console);
    assert!(matches!(run.error(), CliError::GaveUp { cause: None }), "{:?}", run.error());
    assert_eq!(run.error().status(), ExitStatus::UserAbort);
    assert!(run.error().is_reported());
    let said = run.said();
    assert!(said.contains("The chart is not complete: sheets 2 3 of 3 not read."), "{said}");
    assert!(
        said.contains(&format!("The sheets read are kept in {}", work.arg(partial_name))),
        "{said}"
    );
    assert!(!work.exists("chart.ti3"));
    assert_eq!(work.listing(), ["chart.ti2", partial_name]);
    assert_matches_truth(&chart, &work.read(partial_name), &[0], printed_truth(&chart));
    let state = run.connect.instrument().state();
    assert!(!state.lamp_on);

    // Resume: only sheets 2 and 3 are asked for, from a feeder that holds them.
    let console = ScriptedConsole::new().start(Key::Enter).start(Key::Enter);
    let connect = feeder(pages(&chart, &[1, 2]));
    let run = run_command(&["read", "--resume", &chart_path, &output], connect, console);
    run.result.as_ref().unwrap();
    let said = run.said();
    assert!(
        said.starts_with(&format!(
            "Resuming: 1 of 3 sheets taken from {}\n",
            work.arg(partial_name)
        )),
        "{said}"
    );
    assert!(!said.contains("sheet 1 of 3"), "{said}");
    assert!(
        said.contains("Please insert sheet 2 of 3") && said.contains("Please insert sheet 3 of 3")
    );
    assert_eq!(work.listing(), ["chart.ti2", "chart.ti3"], "the partial file is removed");
    assert_matches_truth(&chart, &work.read("chart.ti3"), &[0, 1, 2], printed_truth(&chart));
}

#[test]
fn sheet_n_starts_there_and_a_resume_reads_the_rest() {
    let work = Work::new();
    let text = chart_text(&[5, 5, 2], 6, 70);
    let chart_path = work.write("chart.ti2", &text);
    let chart = Chart::parse(&text).unwrap();
    let output = work.arg("chart.ti3");

    // --sheet 3 reads the last sheet into the partial file.
    let run = run_command(
        &["read", "--sheet", "3", &chart_path, &output],
        feeder(pages(&chart, &[2])),
        ScriptedConsole::new().start(Key::Enter),
    );
    assert!(matches!(run.error(), CliError::Incomplete), "{:?}", run.error());
    assert_eq!(run.error().status(), ExitStatus::Incomplete);
    let said = run.said();
    assert!(
        said.contains("Please insert sheet 3 of 3") && !said.contains("sheet 1 of 3"),
        "{said}"
    );
    assert!(said.contains("The chart is not complete: sheets 1 2 of 3 not read."), "{said}");
    assert_matches_truth(&chart, &work.read("chart.ti3.partial"), &[2], printed_truth(&chart));

    // --resume reads sheets 1 and 2 and writes the chart.
    let run = run_command(
        &["read", "-r", &chart_path, &output],
        feeder(pages(&chart, &[0, 1])),
        ScriptedConsole::new().start(Key::Enter).start(Key::Enter),
    );
    run.result.as_ref().unwrap();
    assert_matches_truth(&chart, &work.read("chart.ti3"), &[0, 1, 2], printed_truth(&chart));

    // --resume --sheet 2 reads sheet 2 again even though the file holds it.
    let run = run_command(
        &["read", "-r", "-s", "2", &chart_path, &output],
        feeder(pages(&chart, &[1, 2])),
        ScriptedConsole::new(),
    );
    // No partial file any more: the resume is refused before anything is opened.
    assert!(
        matches!(run.error(), CliError::Input(InputError::PartialFile(_))),
        "{:?}",
        run.error()
    );
    assert_eq!(run.connect.starts(), 0);

    // --sheet beyond the chart is refused.
    let run = run_command(
        &["read", "--sheet", "4", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new(),
    );
    assert_eq!(run.error().to_string(), "--sheet 4: the chart has 3 sheets");
    assert_eq!(run.error().status(), ExitStatus::Input);
}

#[test]
fn a_resume_with_every_sheet_in_hand_opens_nothing() {
    let work = Work::new();
    let text = chart_text(&[5, 5, 2], 6, 70);
    let chart_path = work.write("chart.ti2", &text);
    let output = work.arg("chart.ti3");
    // Read everything, then keep the result as a partial file by hand.
    let run = run_command(
        &["read", &chart_path, &output],
        printing(&text),
        ScriptedConsole::new().start(Key::Enter).start(Key::Enter).start(Key::Enter),
    );
    run.result.as_ref().unwrap();
    std::fs::rename(work.path("chart.ti3"), work.path("chart.ti3.partial")).unwrap();
    let run = run_command(
        &["read", "--resume", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new(),
    );
    run.result.as_ref().unwrap();
    assert!(run.said().contains("Every sheet is in"), "{}", run.said());
    assert_eq!(run.connect.starts(), 0, "nothing opened");
    assert!(work.exists("chart.ti3") && !work.exists("chart.ti3.partial"));
}

/// The sheets of the Letter chart that sheet 1 of a three-sheet chart should show: page 2's
/// content fed as sheet 1.
#[expect(clippy::unwrap_used, reason = "a test helper: a failure stops the test where it happens")]
fn wrong_sheet_session(keys: ScriptedConsole, feed: &[usize]) -> (Work, Chart, common::flow::Run) {
    let work = Work::new();
    let text = chart_text(&[5, 5, 2], 6, 70);
    let chart_path = work.write("chart.ti2", &text);
    let chart = Chart::parse(&text).unwrap();
    let output = work.arg("chart.ti3");
    let connect = feeder(pages(&chart, feed));
    let run = run_command(&["read", &chart_path, &output], connect, keys);
    (work, chart, run)
}

#[test]
fn a_sheet_that_looks_like_another_page_is_reported_and_can_be_read_again() {
    let keys = ScriptedConsole::new()
        .start(Key::Enter)
        .answer(Key::Char('r'))
        .start(Key::Enter)
        .start(Key::Enter)
        .start(Key::Enter);
    let (work, chart, run) = wrong_sheet_session(keys, &[1, 0, 1, 2]);
    run.result.as_ref().unwrap();
    let said = run.said();
    assert!(
        said.contains("Sheet 1 looks like page 2, not page 1 (L* correlation with the .ti2 "),
        "{said}"
    );
    assert!(
        said.contains("Hit 'r' to read sheet 1 again, Esc or 'q' to give up, any other key to keep these values:"),
        "{said}"
    );
    // Sheet 1 is asked for twice, the others once.
    assert_eq!(said.matches("Please insert sheet 1 of 3").count(), 2, "{said}");
    assert_eq!(run.commands().iter().filter(|c| c.starts_with("GP")).count(), 4);
    assert_matches_truth(&chart, &work.read("chart.ti3"), &[0, 1, 2], printed_truth(&chart));
}

#[test]
fn a_wrong_sheet_can_be_kept_or_given_up() {
    // Any other key keeps the values: the file then holds page 2's content as sheet 1.
    // (The feeder gives page 2 again for sheet 2, which repeats sheet 1 as it was kept.)
    let keys = ScriptedConsole::new()
        .start(Key::Enter)
        .answer(Key::Char('k'))
        .start(Key::Enter)
        .answer(Key::Char('k'))
        .start(Key::Enter);
    let (work, chart, run) = wrong_sheet_session(keys, &[1, 1, 2]);
    run.result.as_ref().unwrap();
    assert!(run.said().contains("Sheet 1 looks like page 2"));
    let kept = partial::resume(&chart, &work.read("chart.ti3"), CalibrationStandard::Xrdi).unwrap();
    let first = kept.measurement.reading(chart.sheet_patch_indexes(0)[0]).unwrap();
    let expected =
        printed_fraction(chart.patches()[chart.sheet_patch_indexes(1)[0]].expected_xyz.unwrap().y);
    assert!((first.spectrum.fractions().as_array()[3] - expected).abs() < 0.003);

    // `q` gives up: nothing is kept, the sheet is ejected, the status is "user abort".
    let keys = ScriptedConsole::new().start(Key::Enter).answer(Key::Char('q'));
    let (work, _, run) = wrong_sheet_session(keys, &[1, 0, 1, 2]);
    assert_eq!(run.error().status(), ExitStatus::UserAbort);
    assert!(!work.exists("chart.ti3") && !work.exists("chart.ti3.partial"));
    assert!(run.said().contains("The chart is not complete: sheets 1 2 3 of 3 not read."));
    let state = run.connect.instrument().state();
    assert!(!state.lamp_on);
    assert!(run.connect.instrument().gripped_sheet().is_none(), "the sheet was ejected");
}

#[test]
fn a_repeated_sheet_is_reported_too() {
    let work = Work::new();
    let text = chart_text(&[5, 5, 2], 6, 70);
    let chart_path = work.write("chart.ti2", &text);
    let chart = Chart::parse(&text).unwrap();
    // Page 1 is fed twice.
    let connect = feeder(pages(&chart, &[0, 0, 2]));
    let keys = ScriptedConsole::new()
        .start(Key::Enter)
        .start(Key::Enter)
        .answer(Key::Char('k'))
        .start(Key::Enter);
    let run = run_command(&["read", &chart_path, &work.arg("chart.ti3")], connect, keys);
    run.result.as_ref().unwrap();
    let said = run.said();
    assert!(said.contains("Sheet 2 reads like sheet 1 again (mean L* difference "), "{said}");
    assert!(said.contains("Sheet 2 looks like page 1, not page 2"), "{said}");
}

/// A feeder whose first sheet has no alignment bars, so that its read fails,
/// and then `good` sheets.
fn failing_then(good: Vec<Sheet>) -> SimConnect {
    let no_bars = Sheet::letter().with_chart(PrintedChart::letter_calibration().without_bars());
    let mut sheets = vec![no_bars];
    sheets.extend(good);
    feeder(sheets)
}

#[test]
fn an_instrument_error_is_shown_and_any_key_tries_again() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("calsheet.ti3");
    let connect = failing_then(vec![Sheet::letter_calibration()]);
    let keys = ScriptedConsole::new().start(Key::Enter).answer(Key::Char('x'));
    let run = run_command(&["read", &chart_path, &output], connect, keys);
    run.result.as_ref().unwrap();
    let said = run.said();
    assert!(said.contains("Got 'Measurement misread' (No alignment edge found - is the chart printed at 100% scale and fed top edge first?) error.\n"), "{said}");
    assert!(
        said.contains("If the sheet has been ejected, insert it again before retrying.\n"),
        "{said}"
    );
    assert!(
        said.contains(
            "Hit Esc or 'q' to give up, 's' to skip this sheet, any other key to retry:\n"
        ),
        "{said}"
    );
    // The error turned the LED red, and the retry gripped the next sheet at once.
    let commands = run.commands();
    assert!(commands.iter().any(|c| c == "IS 2"), "{commands:?}");
    assert_eq!(commands.iter().filter(|c| c.starts_with("GP")).count(), 2);
    let chart = Chart::parse(&calsheet_text()).unwrap();
    assert_matches_truth(&chart, &work.read("calsheet.ti3"), &[0], calsheet_truth);
}

#[test]
fn after_an_error_s_skips_the_sheet_and_q_gives_up() {
    let work = Work::new();
    let text = chart_text(&[5, 5, 2], 6, 70);
    let chart_path = work.write("chart.ti2", &text);
    let chart = Chart::parse(&text).unwrap();
    let output = work.arg("chart.ti3");

    // Sheet 2 fails and is skipped; the chart is incomplete, the partial file holds 1 and 3.
    let no_bars = Sheet::letter().with_chart(PrintedChart::grid(5, 6).without_bars());
    let mut sheets = pages(&chart, &[0]);
    sheets.push(no_bars);
    sheets.extend(pages(&chart, &[2]));
    let keys = ScriptedConsole::new()
        .start(Key::Enter)
        .start(Key::Enter)
        .answer(Key::Char('s'))
        .start(Key::Enter);
    let run = run_command(&["read", &chart_path, &output], feeder(sheets), keys);
    assert!(matches!(run.error(), CliError::Incomplete), "{:?}", run.error());
    assert!(
        run.said().contains("The chart is not complete: sheet 2 of 3 not read."),
        "{}",
        run.said()
    );
    assert_matches_truth(&chart, &work.read("chart.ti3.partial"), &[0, 2], printed_truth(&chart));

    // `q` after the error gives up: the exit status is the error's, not "user abort".
    let work = Work::new();
    let chart_path = work.write("chart.ti2", &text);
    let output = work.arg("chart.ti3");
    let keys = ScriptedConsole::new().start(Key::Enter).answer(Key::Escape);
    let run = run_command(&["read", &chart_path, &output], failing_then(pages(&chart, &[0])), keys);
    assert_eq!(run.error().status(), ExitStatus::InstrumentError);
    assert!(!work.exists("chart.ti3") && !work.exists("chart.ti3.partial"));
}

#[test]
fn a_dead_session_is_not_offered_for_retry() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("calsheet.ti3");
    let sim = SimulatedInstrument::new();
    // The first measurement stream never gets a reply: the session dies.
    sim.inject(Trigger::next(Matcher::MeasurementStream), Injection::DropReply);
    let keys = ScriptedConsole::new().start(Key::Enter);
    let run = run_command(&["read", &chart_path, &output], SimConnect::with_instrument(sim), keys);
    assert_eq!(run.error().status(), ExitStatus::SessionDead);
    let said = run.said();
    assert!(said.contains("Got 'Communications failure' (no reply from the DTP70 - power-cycle the DTP70 and try again) error.\n"), "{said}");
    assert!(
        said.contains("The DTP70 must be switched off and on again before it is used again.\n")
    );
    assert!(!said.contains("any other key to retry"), "{said}");
    assert!(!work.exists("calsheet.ti3"));
    // Nothing more is sent after the session died: the last command is the one without a reply.
    let commands = run.commands();
    let last = commands.last().unwrap();
    assert!(last.starts_with("CS") || last.starts_with("MS"), "{commands:?}");
}

#[test]
fn q_during_a_read_aborts_the_page_and_ejects_the_sheet() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("calsheet.ti3");
    let keys = ScriptedConsole::new()
        .start(Key::Enter)
        .during_read(3, Key::Char('q'))
        .answer(Key::Char('q'));
    let run = run_command(&["read", &chart_path, &output], SimConnect::new(), keys);
    assert_eq!(run.error().status(), ExitStatus::UserAbort);
    let said = run.said();
    assert!(said.contains("Got 'User hit Abort Key' (Aborted by user) error.\n"), "{said}");
    let commands = run.commands();
    assert!(
        commands.iter().any(|c| c == "LP 0") && commands.iter().any(|c| c == "EP"),
        "{commands:?}"
    );
    assert!(!commands.iter().any(|c| c == "IS 2"), "no red LED for a user abort: {commands:?}");
    assert!(!work.exists("calsheet.ti3") && !work.exists("calsheet.ti3.partial"));
    let state = run.connect.instrument().state();
    assert!(!state.lamp_on);
    assert!(run.connect.instrument().gripped_sheet().is_none());
}

#[test]
fn ctrl_c_gives_up_at_every_question() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("calsheet.ti3");
    // Ctrl-C while the page is read, then again at the question after the abort.
    let keys = ScriptedConsole::new()
        .start(Key::Enter)
        .during_read(2, Key::Interrupt)
        .answer(Key::Interrupt);
    let run = run_command(&["read", &chart_path, &output], SimConnect::new(), keys);
    assert_eq!(run.error().status(), ExitStatus::UserAbort);
    assert!(run.connect.instrument().gripped_sheet().is_none());
    // Ctrl-C while waiting for the sheet to start: nothing moves.
    let run = run_command(
        &["read", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new().start_after(3, Key::Interrupt),
    );
    assert_eq!(run.error().status(), ExitStatus::UserAbort);
    assert!(!run.commands().iter().any(|c| c.starts_with("GP")));
}

#[test]
fn a_button_hold_at_the_prompt_goes_to_the_error_prompt() {
    use dtp70::sim::{HoldTiming, UserAbortPeriod};
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("calsheet.ti3");
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::nth(dtp70::protocol::command::Mnemonic::Xy, 2),
        Injection::ButtonHold {
            timing: HoldTiming::WhilePending,
            period: UserAbortPeriod::Commands(3),
        },
    );
    // The hold ends the first wait; any key retries; Return then starts the sheet.
    let keys = ScriptedConsole::new().answer(Key::Char('x')).start_after(2, Key::Enter);
    let run = run_command(&["read", &chart_path, &output], SimConnect::with_instrument(sim), keys);
    run.result.as_ref().unwrap();
    let said = run.said();
    assert!(
        said.contains("Got 'User hit Abort Key' (Cancelled by holding the DTP70 button - the instrument ejected the sheet) error."),
        "{said}"
    );
    assert!(
        said.contains(
            "\nPress the instrument's button or hit return to continue, Esc or 'q' to give up\n"
        ),
        "{said}"
    );
    assert_eq!(run.commands().iter().filter(|c| c.starts_with("GP")).count(), 1);
}

#[test]
fn with_the_input_ended_a_question_gives_up() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("calsheet.ti3");
    let sim = SimulatedInstrument::new();
    // The button starts the sheet; the read fails; there is nobody to answer.
    sim.inject(
        Trigger::nth(dtp70::protocol::command::Mnemonic::Xy, 2),
        Injection::ButtonPress(dtp70::sim::EventPlacement::BeforeReply),
    );
    let sheet = Sheet::letter().with_chart(PrintedChart::letter_calibration().without_bars());
    sim.load_feeder(vec![sheet]);
    let run = run_command(
        &["read", &chart_path, &output],
        SimConnect::with_instrument(sim),
        ScriptedConsole::new(),
    );
    assert_eq!(run.error().status(), ExitStatus::InstrumentError);
    assert!(run.said().contains("any other key to retry:\n"), "{}", run.said());
}

#[test]
fn the_instruments_button_starts_a_sheet() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("calsheet.ti3");
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::nth(dtp70::protocol::command::Mnemonic::Xy, 4),
        Injection::ButtonPress(dtp70::sim::EventPlacement::BeforeReply),
    );
    // No key at all, and no keyboard.
    let run = run_command(
        &["read", &chart_path, &output],
        SimConnect::with_instrument(sim),
        ScriptedConsole::new(),
    );
    run.result.as_ref().unwrap();
    assert!(work.exists("calsheet.ti3"));
}

#[test]
fn an_unwritable_output_is_refused_before_the_instrument_is_touched() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("no/such/directory/out.ti3");
    let run =
        run_command(&["read", &chart_path, &output], SimConnect::new(), ScriptedConsole::new());
    assert!(matches!(run.error(), CliError::Input(InputError::OutputNotWritable { .. })));
    assert_eq!(run.error().status(), ExitStatus::Input);
    assert!(
        run.error().to_string().contains("nothing was sent to the instrument"),
        "{}",
        run.error()
    );
    assert_eq!(run.connect.starts(), 0);
    assert!(run.commands().is_empty(), "no frame was sent");
    assert_eq!(run.connect.listings(), 0);
}

#[test]
fn a_bad_chart_is_refused_before_the_instrument_is_touched() {
    let work = Work::new();
    let output = work.arg("out.ti3");
    let refused = |chart_text: &str, name: &str| {
        let chart_path = work.write(name, chart_text);
        let run =
            run_command(&["read", &chart_path, &output], SimConnect::new(), ScriptedConsole::new());
        assert_eq!(run.error().status(), ExitStatus::Input, "{}", run.error());
        assert_eq!(run.connect.starts(), 0);
        assert_eq!(run.commands(), Vec::<String>::new());
        assert!(!work.exists("out.ti3") && !work.has_temporary());
        run.error().to_string()
    };
    // Not CGATS at all.
    assert!(refused("hello", "garbage.ti2").contains("garbage.ti2"));
    // A .ti3, not a .ti2.
    let message = refused(&common::read("calsheet.ti3"), "wrong.ti2");
    assert!(message.contains("is not a .ti2 file (it starts with CTI3, not CTI2)"), "{message}");
    // No DTP70 geometry: an XY_ keyword is missing.
    let text = calsheet_text().replace("XY_ORIGIN", "XX_ORIGIN");
    assert!(refused(&text, "no_origin.ti2").contains("no XY_ORIGIN keyword"));
    // Passes that do not cover the patches.
    let text = calsheet_text().replace("PASSES_IN_STRIPS2 \"14\"", "PASSES_IN_STRIPS2 \"13\"");
    assert!(refused(&text, "passes.ti2").contains("but the 84 patches need 14"));
    // A pitch the driver refuses: 5 mm patches.
    let text = calsheet_text().replace(
        "XY_PASS_INCREMENT \"10.000000 0.000000\"",
        "XY_PASS_INCREMENT \"5.000000 0.000000\"",
    );
    let message = refused(&text, "pitch.ti2");
    assert!(
        message.contains("sheet 1 cannot be read") && message.contains("pass pitch"),
        "{message}"
    );
    // A chart that is not there.
    let run = run_command(
        &["read", &work.arg("missing.ti2"), &output],
        SimConnect::new(),
        ScriptedConsole::new(),
    );
    assert_eq!(run.error().status(), ExitStatus::Input);
    // An output that is the chart.
    let chart_path = work.write("c.ti2", &calsheet_text());
    let run =
        run_command(&["read", &chart_path, &chart_path], SimConnect::new(), ScriptedConsole::new());
    assert_eq!(run.error().to_string(), "the output file must not be the chart file");
    assert_eq!(run.connect.starts(), 0);
}

#[test]
fn the_instrument_not_being_there_is_its_own_status() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("out.ti3");
    let run = run_command(
        &["read", "--serial", "NOPE", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new(),
    );
    assert_eq!(run.error().status(), ExitStatus::NoInstrument);
    assert!(run.error().to_string().contains("was not found"), "{}", run.error());
    assert!(!work.has_temporary(), "no temporary file");
    assert_eq!(run.connect.starts(), 0);
}

/// The standard the plan picks reaches the result file, named and converted.
/// `tests/cli_parsing.rs` checks how the plan picks it from the option and the
/// environment; the environment's value comes here through the app, the one
/// path that test does not take.
#[test]
fn the_calibration_standard_is_named_and_converted_in_the_result() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("out.ti3");
    let run = run_with_environment(
        &["read", &chart_path, &output],
        Some("XRGA"),
        SimConnect::new(),
        ScriptedConsole::new().start(Key::Enter),
    );
    run.result.as_ref().unwrap();
    let text = work.read("out.ti3");
    let document = Document::parse(&text).unwrap();
    assert_eq!(document.first_table().unwrap().keyword("DEVCALSTD"), Some("XRGA"));
    // The values are converted: XRGA is not the instrument's own. The conversion moves
    // a band of this sheet by at most 0.29 % reflectance, less than the read's own
    // error limit, so each patch is also checked to be nearer the converted spectrum
    // than the unconverted one (the read lands about 4 times nearer, or more).
    let chart = Chart::parse(&calsheet_text()).unwrap();
    let written = partial::resume(&chart, &text, CalibrationStandard::Xrga).unwrap();
    let distance = |a: &Spectrum, b: &Spectrum| {
        let (a, b) = (a.percent(), b.percent());
        a.values().zip(b.values()).map(|(a, b)| (a - b).powi(2)).sum::<f64>().sqrt()
    };
    for (cell, &patch) in chart.sheet_patch_indexes(0).iter().enumerate() {
        let native = Spectrum::from(calsheet_truth(0, cell));
        let xrga = native.convert_standard(CalibrationStandard::Xrdi, CalibrationStandard::Xrga);
        let got = written.measurement.reading(patch).unwrap().spectrum;
        for (got, want) in got.percent().values().zip(xrga.percent().values()) {
            assert!((got - want).abs() < SPECTRUM_LIMIT_PERCENT, "patch {cell}: {got} {want}");
        }
        assert!(distance(&got, &xrga) < distance(&got, &native), "patch {cell} is not converted");
    }
}

#[test]
fn driver_options_reach_the_session() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("out.ti3");
    let run = run_command(
        &["read", "--no-led", "--no-init-eject", "--max-head-speed", "500", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new().start(Key::Enter),
    );
    run.result.as_ref().unwrap();
    let commands = run.commands();
    assert!(!commands.iter().any(|c| c.starts_with("IS")), "--no-led: {commands:?}");
    assert_eq!(
        commands.iter().filter(|c| c.as_str() == "EP").count(),
        1,
        "--no-init-eject: the page's own EP only"
    );

    // Values the driver refuses are usage errors, before anything is opened.
    let full = ["read", "--expected-reads", "60", chart_path.as_str(), output.as_str()];
    let run = run_command(&full, SimConnect::new(), ScriptedConsole::new());
    assert_eq!(run.error().status(), ExitStatus::Usage);
    assert!(run.error().to_string().starts_with("--expected-reads: "), "{}", run.error());
    assert_eq!(run.connect.starts(), 0);
}

#[test]
fn a_written_result_replaces_an_earlier_one_atomically() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.write("out.ti3", "an earlier result");
    let run = run_command(
        &["read", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new().start(Key::Enter),
    );
    run.result.as_ref().unwrap();
    assert!(work.read("out.ti3").starts_with("CTI3"));
    assert!(!work.has_temporary(), "no temporary file");
    // A read that gives up leaves the earlier result as it is.
    let work2 = Work::new();
    let chart_path = work2.write("calsheet.ti2", &calsheet_text());
    let output = work2.write("out.ti3", "an earlier result");
    let run = run_command(
        &["read", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new().start(Key::Escape),
    );
    assert_eq!(run.error().status(), ExitStatus::UserAbort);
    assert_eq!(work2.read("out.ti3"), "an earlier result");
    assert!(run.connect.instrument().gripped_sheet().is_none());
}

/// `--simulate`'s connection prints only the pages a run reads, in order, so a
/// later sheet and a resume can be demonstrated.
#[test]
fn the_printing_simulation_feeds_the_sheets_a_run_reads() {
    let work = Work::new();
    let text = chart_text(&[5, 5, 2], 6, 70);
    let chart_path = work.write("chart.ti2", &text);
    let chart = Chart::parse(&text).unwrap();
    let output = work.arg("chart.ti3");

    // --sheet 2: sheets 2 and 3 are read from pages 2 and 3, with no wrong-sheet report.
    let run = run_command(
        &["read", "--sheet", "2", &chart_path, &output],
        SimConnect::printing_the_chart(),
        ScriptedConsole::new().start(Key::Enter).start(Key::Enter),
    );
    assert_eq!(run.error().status(), ExitStatus::Incomplete, "{}", run.said());
    let said = run.said();
    assert!(!said.contains("looks like page") && !said.contains("reads like sheet"), "{said}");
    assert_matches_truth(&chart, &work.read("chart.ti3.partial"), &[1, 2], printed_truth(&chart));

    // --resume: sheet 1 is read from page 1 and the chart is complete.
    let run = run_command(
        &["read", "--resume", &chart_path, &output],
        SimConnect::printing_the_chart(),
        ScriptedConsole::new().start(Key::Enter),
    );
    run.result.as_ref().unwrap();
    assert!(!run.said().contains("looks like page"), "{}", run.said());
    assert_matches_truth(&chart, &work.read("chart.ti3"), &[0, 1, 2], printed_truth(&chart));
    assert_eq!(run.commands().iter().filter(|c| c.starts_with("GP")).count(), 1);
}

#[test]
fn an_interrupt_outside_the_dialogue_ends_the_read_with_status_7() {
    let work = Work::new();
    let chart_path = work.write("calsheet.ti2", &calsheet_text());
    let output = work.arg("calsheet.ti3");
    // Before the instrument is opened: nothing is sent.
    let run = run_command(
        &["read", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new().interrupt_after(0),
    );
    assert!(matches!(run.error(), CliError::Interrupted { instrument_opened: false }));
    assert_eq!(run.error().status(), ExitStatus::UserAbort);
    assert_eq!(run.commands(), Vec::<String>::new());
    // While the session starts: it is closed again and no sheet is asked for.
    let run = run_command(
        &["read", &chart_path, &output],
        SimConnect::new(),
        ScriptedConsole::new().interrupt_after(1),
    );
    assert!(matches!(run.error(), CliError::Interrupted { instrument_opened: true }));
    assert_eq!(run.error().status(), ExitStatus::UserAbort);
    assert_eq!(run.connect.starts(), 1);
    assert!(run.said().is_empty(), "{}", run.said());
    assert!(!run.commands().iter().any(|c| c.starts_with("GP")));
    assert!(!work.exists("calsheet.ti3") && !work.exists("calsheet.ti3.partial"));
}

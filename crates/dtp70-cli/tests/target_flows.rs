//! `dtp70 target` end to end: the chart of the i1 Scan Target made from a
//! file laid out as `ArgyllCMS`'s `.ti2` for it (synthetic values), and a read
//! of it on the simulated instrument, which prints it without bars.

mod common;

use common::flow::{Work, printing, run_command};
use dtp70_cli::chart::Chart;
use dtp70_cli::connect::SimConnect;
use dtp70_cli::console::{Key, ScriptedConsole};
use dtp70_cli::error::{CliError, InputError};

/// The synthetic i1 `.ti2`, every patch.
fn i1_source() -> String {
    dtp70_cli::target::synthetic_i1_ti2(288)
}

/// Runs `dtp70 target ARGS...`; no instrument is opened.
fn target(args: &[&str]) -> common::flow::Run {
    let mut full = vec!["target", "i1-scan-1.4"];
    full.extend(args);
    let run = run_command(&full, SimConnect::new(), ScriptedConsole::new());
    assert_eq!(run.connect.starts() + run.connect.listings(), 0, "the instrument was touched");
    run
}

#[test]
fn the_i1_target_is_made_and_read_without_bars() {
    let work = Work::new();
    let source = work.write("i1_RGB_Scan_1.4.ti2", &i1_source());
    let made = target(&[&source, &work.arg("i1.ti2")]);
    made.result.as_ref().unwrap();
    let said = made.said();
    assert!(said.contains("(288 patches of the Eye-One (i1) Scan Target 1.4"), "{said}");
    assert!(said.contains("its grid's top 40.0 mm from the carrier's leading edge"), "{said}");
    let text = work.read("i1.ti2");
    let chart = Chart::parse(&text).unwrap();
    assert!(chart.sheets()[0].layout.is_some());

    let console = ScriptedConsole::new().start(Key::Enter);
    let read =
        run_command(&["read", &work.arg("i1.ti2"), &work.arg("i1.ti3")], printing(&text), console);
    read.result.as_ref().unwrap();
    let result = work.read("i1.ti3");
    assert!(result.contains("\nNUMBER_OF_SETS 288\n"), "{}", &result[..600]);
    // The patches by location, as scanin matches a reference: A1 is patch 1.
    assert!(result.contains("\n1 \"A1\" 50.00000 50.00000 50.00000 "), "{}", &result[..900]);
}

#[test]
fn an_existing_chart_is_kept_without_force() {
    let work = Work::new();
    let source = work.write("src.ti2", &i1_source());
    let chart = work.write("i1.ti2", "kept");
    let run = target(&[&source, &chart]);
    assert!(matches!(run.result, Err(CliError::Input(InputError::OutputExists { .. }))));
    assert_eq!(work.read("i1.ti2"), "kept");
    target(&["--force", &source, &chart]).result.unwrap();
    // Another file is refused with what does not match.
    let other = work.write(
        "other.ti2",
        &i1_source().replace("PASSES_IN_STRIPS2 \"16\"", "PASSES_IN_STRIPS2 \"8\""),
    );
    let run = target(&[&other, &work.arg("x.ti2")]);
    let Err(CliError::Input(error @ InputError::Target { .. })) = &run.result else {
        panic!("{:?}", run.result.err());
    };
    assert!(error.to_string().contains("PASSES_IN_STRIPS2 is Some(\"8\"), not \"16\""), "{error}");
    assert!(!work.exists("x.ti2"));
}

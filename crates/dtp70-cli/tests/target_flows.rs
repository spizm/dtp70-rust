//! `dtp70 target` end to end: the chart of the i1 Scan Target made from a
//! file laid out as `ArgyllCMS`'s `.ti2` for it (synthetic values), and a read
//! of it on the simulated instrument, which prints it without bars.

mod common;

use std::fmt::Write as _;

use common::flow::{Work, printing, run_command};
use dtp70_cli::chart::Chart;
use dtp70_cli::connect::SimConnect;
use dtp70_cli::console::{Key, ScriptedConsole};
use dtp70_cli::error::{CliError, InputError};

/// A `.ti2` laid out as `ArgyllCMS`'s `ref/i1_RGB_Scan_1.4.ti2`, its Y dark on
/// the R row and on number 1 of every second row from R, one of nine levels
/// elsewhere.
#[expect(clippy::unwrap_used, reason = "a test helper: a failure stops the test where it happens")]
fn i1_source() -> String {
    let mut text = String::from(
        "CTI2\n\nDESCRIPTOR \"Eye-One Scan Target 1.4\"\nORIGINATOR \"Argyll printtarg\"\n\
         KEYWORD \"TARGET_INSTRUMENT\"\nTARGET_INSTRUMENT \"GretagMacbeth i1 Pro\"\n\
         COLOR_REP \"RGB\"\nSTEPS_IN_PASS \"18\"\nPASSES_IN_STRIPS2 \"16\"\n\
         STRIP_INDEX_PATTERN \"0-9,@-9,@-9;1-999\"\nPATCH_INDEX_PATTERN \"A-Z, A-Z\"\n\
         INDEX_ORDER \"PATCH_THEN_STRIP\"\n\nNUMBER_OF_FIELDS 8\nBEGIN_DATA_FORMAT\n\
         SAMPLE_ID SAMPLE_LOC RGB_R RGB_G RGB_B XYZ_X XYZ_Y XYZ_Z\nEND_DATA_FORMAT\n\n\
         NUMBER_OF_SETS 288\nBEGIN_DATA\n",
    );
    for index in 0..288_usize {
        let (letter, number) = (index / 16, index % 16 + 1);
        let (row, col) = (17 - letter, number - 1);
        let mut k = (row * 7 + col * 11 + (row * col) % 5) % 9;
        if row == 0 || (col == 0 && row.is_multiple_of(2)) {
            k %= 4;
        }
        let y = (0.03 + 0.1 * f64::from(u8::try_from(k).unwrap())) * 90.0;
        let name = format!("{}{number}", char::from(b'A' + u8::try_from(letter).unwrap()));
        writeln!(text, "{} \"{name}\" 50 50 50 {y} {y} {y}", index + 1).unwrap();
    }
    text.push_str("END_DATA\n");
    text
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
    assert!(result.contains("\n1 \"A1\" 50.00000 50.00000 50.00000 19.95"), "{}", &result[..900]);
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
    let other = work.write("other.ti2", &i1_source().replace("\"16\"", "\"8\""));
    let run = target(&[&other, &work.arg("x.ti2")]);
    let Err(CliError::Input(error @ InputError::Target { .. })) = &run.result else {
        panic!("{:?}", run.result.err());
    };
    assert!(error.to_string().contains("PASSES_IN_STRIPS2 is Some(\"8\"), not \"16\""), "{error}");
    assert!(!work.exists("x.ti2"));
}

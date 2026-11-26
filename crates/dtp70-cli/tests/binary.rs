//! The built `dtp70` binary.
//!
//! These tests never reach a real instrument: they run `--help`, `--version`
//! and `help`, and every other command with `--simulate`, which replaces USB
//! with the simulated instrument (the `simulate` feature, which the test
//! build turns on).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::assert_is_empty,
    reason = "tests"
)]

mod common;

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long a run may take before the test gives up on it: a run against the
/// simulated instrument takes a fraction of a second.
const DEADLINE: Duration = Duration::from_secs(60);

/// What a run of the binary did.
struct Outcome {
    code: i32,
    stdout: String,
    stderr: String,
}

/// Runs `dtp70 ARGS` with `stdin` on its standard input, in `dir`.
fn dtp70(args: &[&str], stdin: &str, dir: &std::path::Path) -> Outcome {
    let mut child = Command::new(env!("CARGO_BIN_EXE_dtp70"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    // The program may end before it has read everything.
    let _ = input.write_all(stdin.as_bytes());
    drop(input);
    let started = Instant::now();
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if started.elapsed() > DEADLINE {
            child.kill().unwrap();
            panic!("dtp70 {args:?} did not end in {DEADLINE:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    Outcome {
        code: output.status.code().unwrap(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

fn here() -> std::path::PathBuf {
    std::env::temp_dir()
}

#[test]
fn help_prints_the_usage_and_touches_nothing() {
    let help = dtp70(&["--help"], "", &here());
    assert_eq!(help.code, 0);
    assert!(help.stdout.contains("Usage: dtp70 [OPTIONS] <COMMAND>"), "{}", help.stdout);
    assert!(help.stdout.contains("Exit status:") && help.stderr.is_empty());
    let short = dtp70(&["-h"], "", &here());
    assert_eq!(short.code, 0);
    let read = dtp70(&["read", "--help"], "", &here());
    assert_eq!(read.code, 0);
    assert!(read.stdout.contains("Usage: dtp70 read [OPTIONS] <CHART.ti2> <OUTPUT>"));
    let sub = dtp70(&["help", "eject"], "", &here());
    assert_eq!(sub.code, 0);
    assert!(sub.stdout.contains("sends nothing else"), "{}", sub.stdout);
    // Help wins over a chart that is not there: no file is read.
    let help = dtp70(&["read", "--help", "no-such-chart.ti2", "out.ti3"], "", &here());
    assert_eq!(help.code, 0);
}

#[test]
fn version_prints_the_licence_line() {
    let version = dtp70(&["--version"], "", &here());
    assert_eq!(version.code, 0);
    assert!(version.stdout.starts_with("dtp70 0.1.0\n"), "{}", version.stdout);
    assert!(version.stdout.contains("GNU General Public License version 2 or later"));
    assert!(version.stdout.contains("NO WARRANTY"));
}

#[test]
fn a_bad_command_line_exits_with_the_usage_status() {
    let none = dtp70(&[], "", &here());
    assert_eq!(none.code, 2);
    assert!(none.stderr.contains("Usage: dtp70"), "{}", none.stderr);
    let unknown = dtp70(&["--frobnicate"], "", &here());
    assert_eq!(unknown.code, 2);
    assert!(unknown.stderr.contains("unexpected argument"), "{}", unknown.stderr);
}

#[test]
fn the_simulated_instrument_lists_and_describes_itself() {
    let list = dtp70(&["--simulate", "list"], "", &here());
    assert_eq!(list.code, 0, "{}", list.stderr);
    assert_eq!(list.stdout, "bus simulated address 1 serial SIM0001\n");
    let info = dtp70(&["--simulate", "info", "--json"], "", &here());
    assert_eq!(info.code, 0, "{}", info.stderr);
    let json: serde_json::Value = serde_json::from_str(&info.stdout).unwrap();
    assert_eq!(json["model"], "DTP70");
    let eject = dtp70(&["--simulate", "eject"], "", &here());
    assert_eq!(eject.code, 0, "{}", eject.stderr);
    assert!(eject.stdout.contains("if any, has been ejected"), "{}", eject.stdout);
    for (action, said) in [("clean", "optics cleaning position"), ("park", "parked")] {
        let head = dtp70(&["--simulate", "head", action], "", &here());
        assert_eq!(head.code, 0, "{}", head.stderr);
        assert!(head.stdout.contains(said), "{}", head.stdout);
    }
}

#[test]
fn a_whole_read_against_the_simulated_instrument_with_the_keys_piped_in() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("calsheet.ti2"), common::read("calsheet.ti2")).unwrap();
    // Return starts the sheet.
    let read = dtp70(&["--simulate", "read", "calsheet.ti2", "calsheet.ti3"], "\n", dir.path());
    assert_eq!(read.code, 0, "{}\n{}", read.stdout, read.stderr);
    assert!(read.stdout.contains("Sheet 1 of 1 read OK"), "{}", read.stdout);
    assert!(read.stdout.contains("Wrote calsheet.ti3 (84 patches)"), "{}", read.stdout);
    let ti3 = std::fs::read_to_string(dir.path().join("calsheet.ti3")).unwrap();
    assert!(ti3.starts_with("CTI3"));
    assert!(ti3.contains("ORIGINATOR \"dtp70\""));
    // The session closed cleanly: no warning, and no error.
    assert!(read.stderr.is_empty(), "{}", read.stderr);

    // `q` instead gives up before anything moves: status 7, nothing written.
    let quit = dtp70(&["--simulate", "read", "calsheet.ti2", "again.ti3"], "q", dir.path());
    assert_eq!(quit.code, 7, "{}\n{}", quit.stdout, quit.stderr);
    assert!(!dir.path().join("again.ti3").exists());

    // Verbose, and a space to start the sheet: the log shows the chart and the steps.
    let verbose =
        dtp70(&["--simulate", "-v", "read", "calsheet.ti2", "third.json"], " ", dir.path());
    assert_eq!(verbose.code, 0, "{}", verbose.stderr);
    assert!(verbose.stderr.contains("Steps in each pass = 6"), "{}", verbose.stderr);
    assert!(verbose.stderr.contains("sheet hold"), "{}", verbose.stderr);
    // Quiet: nothing on standard error.
    let silent =
        dtp70(&["--simulate", "-q", "read", "calsheet.ti2", "fourth.csv"], "\n", dir.path());
    assert_eq!(silent.code, 0);
    assert!(silent.stderr.is_empty(), "{}", silent.stderr);
}

/// Warnings are printed as `warning: ...` on standard error, and `-q`
/// silences them while the files are still written; `-q` is documented in
/// `docs/reference.md` as "errors only".
#[test]
fn warnings_are_printed_unless_quiet() {
    let dir = tempfile::tempdir().unwrap();
    // A patch set without expected XYZ: `chart` warns that a read cannot tell
    // the wrong sheet.
    std::fs::write(
        dir.path().join("plain.ti1"),
        "CTI1\nCOLOR_REP \"K\"\nNUMBER_OF_FIELDS 2\nBEGIN_DATA_FORMAT\nSAMPLE_ID GRAY_K\n\
         END_DATA_FORMAT\nNUMBER_OF_SETS 3\nBEGIN_DATA\n1 0\n2 50\n3 100\nEND_DATA\n",
    )
    .unwrap();
    let warned = dtp70(&["--simulate", "chart", "plain.ti1", "warned.ti2"], "", dir.path());
    assert_eq!(warned.code, 0, "{}", warned.stderr);
    assert_eq!(
        warned.stderr,
        "warning: plain.ti1 has no XYZ_X, XYZ_Y and XYZ_Z fields: a read of this chart cannot \
         tell when the wrong sheet is in the feeder\n"
    );
    let quiet = dtp70(&["--simulate", "-q", "chart", "plain.ti1", "quiet.ti2"], "", dir.path());
    assert_eq!(quiet.code, 0, "{}", quiet.stderr);
    assert!(quiet.stderr.is_empty(), "{}", quiet.stderr);
    assert!(dir.path().join("quiet.ti2").exists() && dir.path().join("quiet.pdf").exists());
    // A patch set with expected XYZ draws no warning.
    std::fs::write(dir.path().join("set.ti1"), common::read("test400.ti1")).unwrap();
    let plain = dtp70(&["--simulate", "chart", "set.ti1", "set.ti2"], "", dir.path());
    assert_eq!(plain.code, 0, "{}", plain.stderr);
    assert!(plain.stderr.is_empty(), "{}", plain.stderr);
}

#[test]
fn errors_are_printed_with_the_program_name_and_their_status() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dtp70(&["--simulate", "read", "missing.ti2", "out.ti3"], "\n", dir.path());
    assert_eq!(missing.code, 3);
    assert!(missing.stderr.starts_with("dtp70: missing.ti2: "), "{}", missing.stderr);
    assert!(missing.stdout.is_empty());
    let no_instrument = dtp70(&["--simulate", "info", "--serial", "NOPE"], "", dir.path());
    assert_eq!(no_instrument.code, 4);
    assert!(no_instrument.stderr.starts_with("dtp70: "), "{}", no_instrument.stderr);
}

/// A three-sheet chart, read with three Returns piped in: a Return queued for
/// a later prompt is not taken while a sheet is read.
#[test]
fn piped_keys_wait_for_their_prompts() {
    let dir = tempfile::tempdir().unwrap();
    let chart = common::flow::chart_text(&[5, 5, 2], 6, 70);
    std::fs::write(dir.path().join("chart.ti2"), &chart).unwrap();
    let read = dtp70(&["--simulate", "read", "chart.ti2", "chart.ti3"], "\n\n\n", dir.path());
    assert_eq!(read.code, 0, "{}\n{}", read.stdout, read.stderr);
    for sheet in 1..=3 {
        assert!(read.stdout.contains(&format!("Sheet {sheet} of 3 read OK")), "{}", read.stdout);
    }
    assert!(read.stdout.contains("Wrote chart.ti3 (70 patches)"), "{}", read.stdout);
}

/// `--simulate` feeds the pages a run reads: the last sheet alone, then a
/// resume of the others.
#[test]
fn the_simulated_instrument_reads_a_later_sheet_and_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let chart = common::flow::chart_text(&[5, 5, 2], 6, 70);
    std::fs::write(dir.path().join("chart.ti2"), &chart).unwrap();
    let last =
        dtp70(&["--simulate", "read", "--sheet", "3", "chart.ti2", "chart.ti3"], "\n", dir.path());
    assert_eq!(last.code, 8, "{}\n{}", last.stdout, last.stderr);
    assert!(dir.path().join("chart.ti3.partial").exists());
    // Without --resume the partial file is not overwritten.
    let refused = dtp70(&["--simulate", "read", "chart.ti2", "chart.ti3"], "\n\n", dir.path());
    assert_eq!(refused.code, 3, "{}", refused.stderr);
    assert!(refused.stderr.contains("--discard-partial"), "{}", refused.stderr);
    let resumed =
        dtp70(&["--simulate", "read", "--resume", "chart.ti2", "chart.ti3"], "\n\n", dir.path());
    assert_eq!(resumed.code, 0, "{}\n{}", resumed.stdout, resumed.stderr);
    assert!(!resumed.stdout.contains("looks like page"), "{}", resumed.stdout);
    assert!(resumed.stdout.contains("Wrote chart.ti3 (70 patches)"), "{}", resumed.stdout);
}

/// A `-v` log line after a prompt starts on a line of its own, when standard
/// output and standard error are one terminal. Here they are pipes, so the
/// prompt's line is left as it is and the log is unchanged.
#[test]
fn log_lines_after_a_prompt_on_pipes_are_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("calsheet.ti2"), common::read("calsheet.ti2")).unwrap();
    let read = dtp70(&["--simulate", "-v", "read", "calsheet.ti2", "c.ti3"], "\n", dir.path());
    assert_eq!(read.code, 0, "{}", read.stderr);
    assert!(!read.stderr.starts_with('\n'), "{}", read.stderr);
    assert!(!read.stderr.contains("\n\n"), "{}", read.stderr);
}

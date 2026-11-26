//! Interrupt and job-control signals sent to the built `dtp70` binary while it
//! reads against the simulated instrument (`--simulate`, the `simulate`
//! feature, which the test build turns on): the instrument is released, the
//! sheets read are kept, and the program ends with status 7.
//!
//! The program waits for the second sheet with standard input left open, so
//! it is waiting when the signal comes. A waiting program polls the simulated
//! instrument, whose clock is virtual, so it spins: every run is bounded and
//! killed if the test fails.

#![cfg(unix)]

mod common;

use std::process::Command;

use common::process::Running;

/// What the prompt for the second sheet ends with.
const SECOND_PROMPT: &str = "Please insert sheet 2 of 3";

/// Sends a signal by name (`INT`, `QUIT`, ...) with the system's `kill`.
#[expect(clippy::unwrap_used, reason = "a test helper: a failure stops the test where it happens")]
fn signal(run: &Running, name: &str) {
    let status = Command::new("kill").arg(format!("-{name}")).arg(run.id().to_string()).status();
    assert!(status.unwrap().success(), "kill -{name}");
}

/// The process state `ps` shows: it starts with `T` for a stopped process.
#[expect(clippy::unwrap_used, reason = "a test helper: a failure stops the test where it happens")]
fn state(run: &Running) -> String {
    let output =
        Command::new("ps").args(["-o", "stat=", "-p", &run.id().to_string()]).output().unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Reads sheet 1 of a three-sheet chart, waits at the prompt for sheet 2 and
/// sends `signals` there; checks what is left.
#[expect(clippy::unwrap_used, reason = "a test helper: a failure stops the test where it happens")]
fn interrupt_at_the_second_sheet(signals: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    let chart = common::flow::chart_text(&[5, 5, 2], 6, 70);
    std::fs::write(dir.path().join("chart.ti2"), &chart).unwrap();
    let mut run =
        Running::start(&["--simulate", "-v", "read", "chart.ti2", "chart.ti3"], "\n", dir.path());
    run.wait_for_output(SECOND_PROMPT);
    for name in signals {
        signal(&run, name);
    }
    let code = run.wait_for_exit();
    let (stdout, stderr) = (run.stdout(), run.stderr());
    assert_eq!(code, 7, "{signals:?}\n{stdout}\n{stderr}");
    assert!(stdout.contains("Sheet 1 of 3 read OK"), "{stdout}");
    assert!(stdout.contains("The sheets read are kept in chart.ti3.partial"), "{stdout}");
    assert!(dir.path().join("chart.ti3.partial").exists());
    assert!(!dir.path().join("chart.ti3").exists());
    // The session was closed: the close's log line, at -v.
    assert!(
        stderr.lines().any(|line| line.starts_with("close: LED idle")),
        "{signals:?}: {stderr}"
    );
}

#[test]
fn sigint_releases_the_instrument_and_keeps_the_sheets_read() {
    interrupt_at_the_second_sheet(&["INT"]);
}

#[test]
fn sigquit_releases_the_instrument_and_keeps_the_sheets_read() {
    interrupt_at_the_second_sheet(&["QUIT"]);
}

#[test]
fn sigterm_releases_the_instrument_and_keeps_the_sheets_read() {
    interrupt_at_the_second_sheet(&["TERM"]);
}

#[test]
fn sighup_releases_the_instrument_and_keeps_the_sheets_read() {
    interrupt_at_the_second_sheet(&["HUP"]);
}

/// Ctrl-Z at the second sheet's prompt neither stops nor ends the program: it
/// goes on to read the second sheet when Return is typed. The `SIGTSTP` is
/// pending from the moment `kill` returns and is taken before the program
/// next runs, so a program it stopped would never read the sheet, and one it
/// ended would end before the third sheet's prompt.
#[test]
fn ctrl_z_is_ignored_while_the_instrument_is_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let chart = common::flow::chart_text(&[5, 5, 2], 6, 70);
    std::fs::write(dir.path().join("chart.ti2"), &chart).unwrap();
    let mut run =
        Running::start(&["--simulate", "read", "chart.ti2", "chart.ti3"], "\n", dir.path());
    run.wait_for_output(SECOND_PROMPT);
    signal(&run, "TSTP");
    run.type_keys("\n");
    let stopped = |run: &Running| state(run).starts_with('T').then(|| "stopped".to_owned());
    run.wait_for_output_unless("Please insert sheet 3 of 3", stopped);
    assert!(run.stdout().contains("Sheet 2 of 3 read OK"), "{}", run.stdout());
    // It still answers an interrupt.
    signal(&run, "INT");
    assert_eq!(run.wait_for_exit(), 7, "{}", run.stderr());
}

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
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

mod common;

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How long a run may take before the test gives up on it.
const DEADLINE: Duration = Duration::from_secs(60);

/// What the prompt for the second sheet ends with.
const SECOND_PROMPT: &str = "Please insert sheet 2 of 3";

/// A running `dtp70`, killed when dropped if it is still running.
struct Running {
    child: Child,
    /// Kept open so that the program waits for keys rather than seeing the
    /// input end.
    stdin: Option<ChildStdin>,
    stdout: Arc<Mutex<String>>,
    stderr: Arc<Mutex<String>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Collects a pipe's text on a thread.
fn collect(mut pipe: impl Read + Send + 'static) -> Arc<Mutex<String>> {
    let text = Arc::new(Mutex::new(String::new()));
    let sink = Arc::clone(&text);
    thread::spawn(move || {
        let mut buffer = [0_u8; 4096];
        while let Ok(count @ 1..) = pipe.read(&mut buffer) {
            sink.lock().unwrap().push_str(&String::from_utf8_lossy(&buffer[..count]));
        }
    });
    text
}

impl Running {
    /// Starts `dtp70 ARGS` in `dir` and types `keys`.
    fn start(args: &[&str], keys: &str, dir: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_dtp70"))
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(keys.as_bytes()).unwrap();
        stdin.flush().unwrap();
        let stdout = collect(child.stdout.take().unwrap());
        let stderr = collect(child.stderr.take().unwrap());
        Self { child, stdin: Some(stdin), stdout, stderr }
    }

    fn stdout(&self) -> String {
        self.stdout.lock().unwrap().clone()
    }

    fn stderr(&self) -> String {
        self.stderr.lock().unwrap().clone()
    }

    /// Waits until standard output holds `text`.
    fn wait_for_output(&mut self, text: &str) {
        let started = Instant::now();
        while !self.stdout().contains(text) {
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!(
                    "dtp70 ended ({status}) before {text:?}:\n{}\n{}",
                    self.stdout(),
                    self.stderr()
                );
            }
            assert!(
                started.elapsed() < DEADLINE,
                "no {text:?} in {DEADLINE:?}:\n{}",
                self.stdout()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Sends a signal by name (`INT`, `QUIT`, ...) with the system's `kill`.
    fn signal(&self, name: &str) {
        let status = Command::new("kill")
            .arg(format!("-{name}"))
            .arg(self.child.id().to_string())
            .status()
            .unwrap();
        assert!(status.success(), "kill -{name}");
    }

    /// Waits for the program to end and gives its exit code.
    fn wait_for_exit(&mut self) -> i32 {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                // The readers finish with the pipes.
                thread::sleep(Duration::from_millis(50));
                return status.code().unwrap_or_else(|| panic!("ended by a signal: {status}"));
            }
            assert!(started.elapsed() < DEADLINE, "dtp70 did not end in {DEADLINE:?}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// The process state letter `ps` shows (`T` for stopped).
    fn state(&self) -> String {
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", &self.child.id().to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }
}

/// Reads sheet 1 of a three-sheet chart, waits at the prompt for sheet 2 and
/// sends `signals` there; checks what is left.
fn interrupt_at_the_second_sheet(signals: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    let chart = common::flow::chart_text(&[5, 5, 2], 6, 70);
    std::fs::write(dir.path().join("chart.ti2"), &chart).unwrap();
    let mut run =
        Running::start(&["--simulate", "-v", "read", "chart.ti2", "chart.ti3"], "\n", dir.path());
    run.wait_for_output(SECOND_PROMPT);
    for signal in signals {
        run.signal(signal);
    }
    let code = run.wait_for_exit();
    drop(run.stdin.take());
    let (stdout, stderr) = (run.stdout(), run.stderr());
    assert_eq!(code, 7, "{signals:?}\n{stdout}\n{stderr}");
    assert!(stdout.contains("Sheet 1 of 3 read OK"), "{stdout}");
    assert!(stdout.contains("The sheets read are kept in chart.ti3.partial"), "{stdout}");
    assert!(dir.path().join("chart.ti3.partial").exists());
    assert!(!dir.path().join("chart.ti3").exists());
    // The session was closed: the close's log line, at -v.
    assert!(stderr.contains("dtp70: close: LED idle"), "{signals:?}: {stderr}");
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

#[test]
fn ctrl_z_is_ignored_while_the_instrument_is_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let chart = common::flow::chart_text(&[5, 5, 2], 6, 70);
    std::fs::write(dir.path().join("chart.ti2"), &chart).unwrap();
    let mut run =
        Running::start(&["--simulate", "read", "chart.ti2", "chart.ti3"], "\n", dir.path());
    run.wait_for_output(SECOND_PROMPT);
    run.signal("TSTP");
    thread::sleep(Duration::from_millis(300));
    let state = run.state();
    assert!(!state.starts_with('T'), "stopped by SIGTSTP: {state}");
    assert!(run.child.try_wait().unwrap().is_none(), "still running");
    // It still answers an interrupt.
    run.signal("INT");
    assert_eq!(run.wait_for_exit(), 7, "{}", run.stderr());
}

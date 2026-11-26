//! The built `dtp70` binary run as a process: its output collected while it
//! runs, every wait bounded, and the process killed if a test gives up on it.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers: a failure stops the test where it happens"
)]

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How long a run may take before the test gives up on it: a run against the
/// simulated instrument takes a fraction of a second.
pub(crate) const DEADLINE: Duration = Duration::from_secs(60);

/// How often a wait looks again.
const POLL: Duration = Duration::from_millis(10);

/// One of the program's output pipes, read on a thread as it comes.
struct Pipe {
    bytes: Arc<Mutex<Vec<u8>>>,
    reader: Option<JoinHandle<()>>,
}

impl Pipe {
    fn new(mut pipe: impl Read + Send + 'static) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&bytes);
        let reader = thread::spawn(move || {
            let mut buffer = [0_u8; 4096];
            while let Ok(count @ 1..) = pipe.read(&mut buffer) {
                sink.lock().unwrap().extend_from_slice(&buffer[..count]);
            }
        });
        Self { bytes, reader: Some(reader) }
    }

    /// The text so far, with a character not yet whole shown as U+FFFD.
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes.lock().unwrap()).into_owned()
    }

    /// The whole text, once [`Pipe::finish`] has run: it must be UTF-8.
    fn utf8(&self) -> String {
        String::from_utf8(self.bytes.lock().unwrap().clone()).unwrap()
    }

    /// Waits for the reader to reach the end of the pipe, which it does once
    /// the program has ended.
    fn finish(&mut self) {
        if let Some(reader) = self.reader.take() {
            reader.join().unwrap();
        }
    }
}

/// A running `dtp70`, killed when dropped if it is still running.
pub(crate) struct Running {
    child: Child,
    /// Open until [`Running::close_input`], so that the program waits for keys
    /// rather than seeing the input end.
    stdin: Option<ChildStdin>,
    stdout: Pipe,
    stderr: Pipe,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Running {
    /// Starts `dtp70 ARGS` in `dir` and types `keys`.
    pub(crate) fn start(args: &[&str], keys: &str, dir: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_dtp70"))
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // The program may end before it has read everything.
        let _ = stdin.write_all(keys.as_bytes()).and_then(|()| stdin.flush());
        let stdout = Pipe::new(child.stdout.take().unwrap());
        let stderr = Pipe::new(child.stderr.take().unwrap());
        Self { child, stdin: Some(stdin), stdout, stderr }
    }

    /// Ends the program's standard input.
    pub(crate) fn close_input(&mut self) {
        drop(self.stdin.take());
    }

    /// Standard output so far.
    pub(crate) fn stdout(&self) -> String {
        self.stdout.text()
    }

    /// Standard error so far.
    pub(crate) fn stderr(&self) -> String {
        self.stderr.text()
    }

    /// The process ID, to send signals to.
    pub(crate) fn id(&self) -> u32 {
        self.child.id()
    }

    /// Types `keys` on the program's standard input.
    pub(crate) fn type_keys(&mut self, keys: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(keys.as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    /// Waits until standard output holds `text`; fails if the program ends
    /// first, or if `stalled` says it cannot get there.
    pub(crate) fn wait_for_output_unless(
        &mut self,
        text: &str,
        stalled: impl Fn(&Self) -> Option<String>,
    ) {
        let started = Instant::now();
        while !self.stdout().contains(text) {
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!(
                    "dtp70 ended ({status}) before {text:?}:\n{}\n{}",
                    self.stdout(),
                    self.stderr()
                );
            }
            if let Some(reason) = stalled(self) {
                panic!("dtp70 {reason} before {text:?}:\n{}", self.stdout());
            }
            assert!(
                started.elapsed() < DEADLINE,
                "no {text:?} in {DEADLINE:?}:\n{}",
                self.stdout()
            );
            thread::sleep(POLL);
        }
    }

    /// Waits until standard output holds `text`; fails if the program ends first.
    pub(crate) fn wait_for_output(&mut self, text: &str) {
        self.wait_for_output_unless(text, |_| None);
    }

    /// Waits for the program to end and gives its exit code, with all of its
    /// output collected.
    pub(crate) fn wait_for_exit(&mut self) -> i32 {
        let started = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(
                started.elapsed() < DEADLINE,
                "dtp70 did not end in {DEADLINE:?}:\n{}\n{}",
                self.stdout(),
                self.stderr()
            );
            thread::sleep(POLL);
        };
        self.stdout.finish();
        self.stderr.finish();
        status.code().unwrap_or_else(|| panic!("ended by a signal: {status}"))
    }
}

/// What a run of the binary did.
pub(crate) struct Outcome {
    pub(crate) code: i32,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

/// Runs `dtp70 ARGS` in `dir` with `stdin` as its whole standard input.
pub(crate) fn dtp70(args: &[&str], stdin: &str, dir: &Path) -> Outcome {
    let mut run = Running::start(args, stdin, dir);
    run.close_input();
    let code = run.wait_for_exit();
    Outcome { code, stdout: run.stdout.utf8(), stderr: run.stderr.utf8() }
}

//! The program: a parsed command line, run against a connection and a
//! console.
//!
//! [`run`] is the whole behaviour of the command and is generic over how an
//! instrument is reached ([`Connect`]) and how the operator is reached
//! ([`Console`]); [`execute`] is the real thing, with USB and the terminal,
//! and the one function `main` calls.

use std::io::{self, Write};
use std::path::PathBuf;

use crate::cli::{Cli, Command};
use crate::commands;
use crate::connect::{Connect, UsbConnect};
use crate::console::Console;
use crate::error::{CliError, ExitStatus};
use crate::logger;
use crate::output::Timestamp;
use crate::read::{self, ReadPlan, STANDARD_VARIABLE};
use crate::signals;
use crate::terminal::{TerminalConsole, install_panic_hook};

/// What a run is given besides the command line.
#[derive(Debug)]
pub struct App<C: Connect, K: Console> {
    /// How instruments are listed and opened.
    pub connect: C,
    /// How the operator is prompted and answers.
    pub console: K,
    /// The value of `ARGYLL_XCALSTD`, if set.
    pub standard_variable: Option<String>,
    /// The time written to a result's `CREATED`.
    pub now: fn() -> Timestamp,
    /// Where a read keeps its readings when neither its result nor its
    /// partial file can be written: the current directory.
    pub rescue_dir: PathBuf,
}

impl<C: Connect, K: Console> App<C, K> {
    /// An app with the real clock, no `ARGYLL_XCALSTD`, and the current
    /// directory for rescued readings.
    pub fn new(connect: C, console: K) -> Self {
        Self {
            connect,
            console,
            standard_variable: None,
            now: Timestamp::now,
            rescue_dir: PathBuf::from("."),
        }
    }
}

/// Runs the command the line asks for.
///
/// # Errors
///
/// The [`CliError`] that ended the command; [`CliError::status`] says how the
/// program should exit.
pub fn run<C: Connect, K: Console>(cli: &Cli, app: &mut App<C, K>) -> Result<(), CliError> {
    match &cli.command {
        Command::Read(args) => {
            let plan =
                ReadPlan::new(args, app.standard_variable.as_deref(), app.rescue_dir.clone())?;
            read::read(&plan, &mut app.connect, &mut app.console, app.now)
        }
        Command::Chart(args) => commands::generate::chart(args, &mut app.console, app.now),
        Command::Target(args) => commands::target::target(args, &mut app.console),
        Command::Info(args) => commands::info(args, &mut app.connect, &mut app.console),
        Command::List(args) => commands::list(args, &mut app.connect, &mut app.console),
        Command::Eject(args) => commands::eject(args, &mut app.connect, &mut app.console),
        Command::Head(args) => commands::head(&args.action, &mut app.connect, &mut app.console),
    }
}

/// Runs the parsed command line on the real instrument (or the simulated
/// one, if `--simulate` was given and the feature is on), with the
/// terminal as the console. Prints the error that ended it, if the operator
/// has not been told already, and returns the exit status.
#[must_use]
pub fn execute(cli: &Cli) -> ExitStatus {
    logger::init(cli.verbose, cli.quiet);
    install_panic_hook();
    // A command that opens the instrument must release it on Ctrl-C; the
    // others may be stopped at once.
    if cli.command.opens_instrument()
        && let Err(error) = signals::install()
    {
        log::warn!(
            "Ctrl-C and Ctrl-Z may stop the program at once, with the instrument as it is: {error}"
        );
    }
    #[cfg(feature = "simulate")]
    if cli.simulate {
        return execute_with(cli, crate::connect::SimConnect::printing_the_chart());
    }
    execute_with(cli, UsbConnect)
}

/// [`execute`] with a given way to reach the instrument.
fn execute_with<C: Connect>(cli: &Cli, connect: C) -> ExitStatus {
    let mut app = App::new(connect, TerminalConsole::new());
    app.standard_variable = std::env::var(STANDARD_VARIABLE).ok();
    let result = run(cli, &mut app);
    // The terminal is restored before anything more is printed.
    drop(app);
    match result {
        Ok(()) => ExitStatus::Success,
        Err(error) => {
            if !error.is_reported() {
                let _ = writeln!(io::stderr(), "dtp70: {error}");
            }
            error.status()
        }
    }
}

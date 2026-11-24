//! The `dtp70` command. All behaviour is in the library.

use std::process::ExitCode;

use clap::Parser;
use dtp70_cli::cli::Cli;
use dtp70_cli::error::ExitStatus;

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            // `--help` and `--version` land here too: they are not errors.
            let status = if error.use_stderr() { ExitStatus::Usage } else { ExitStatus::Success };
            let _ = error.print();
            return status.into();
        }
    };
    dtp70_cli::app::execute(&cli).into()
}

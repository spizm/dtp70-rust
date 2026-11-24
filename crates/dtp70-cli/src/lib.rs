//! The `dtp70` command: reading printed charts on an X-Rite DTP70.
//!
//! Everything testable lives in this library; the binary is a thin `main`.
//!
//! The library has two halves. The pure half is file formats and colour
//! science: no instrument, no terminal.
//!
//! | Module | Contents |
//! |---|---|
//! | [`cgats`] | Reader and writer for the CGATS text of Argyll `.ti2` and `.ti3` files |
//! | [`chart`] | A `printtarg -i 70` chart from a `.ti2`: patches, geometry, sheets |
//! | [`colorimetry`] | 16-band spectra, XYZ, the XRDI/XRGA/GMDI calibration standards |
//! | [`output`] | The measurement result as `.ti3`, JSON or CSV; the partial file for resume |
//! | [`files`] | Reading and atomically writing the files |
//!
//! The other half is the commands, written against two small traits so that
//! every flow runs in a test against the simulated instrument and a scripted
//! operator:
//!
//! | Module | Contents |
//! |---|---|
//! | [`cli`] | The command line (`clap`): arguments and help texts |
//! | [`app`] | [`app::run`], the command over a [`connect::Connect`] and a [`console::Console`]; [`app::execute`], the real thing |
//! | [`connect`] | How an instrument is listed and opened: USB, or (feature `simulate`) the simulated instrument |
//! | [`console`] | The operator: prompts out, single keys in; [`console::ScriptedConsole`] for tests |
//! | [`terminal`] | The real console, in raw mode with the terminal restored on every exit |
//! | [`signals`] | Interrupt signals that release the instrument first, and Ctrl-Z ignored while it is in use |
//! | [`read`] | `dtp70 read`: the sheet loop, prompts, retry, wrong-sheet check, partial file |
//! | [`commands`], [`info`] | `dtp70 info`, `list`, `eject` and `head` |
//! | [`error`] | [`error::CliError`] and the exit status of each |
//! | [`logger`] | The log on standard error, from `-v` and `-q` |

pub mod app;
pub mod cgats;
pub mod chart;
pub mod cli;
pub mod colorimetry;
pub mod commands;
pub mod connect;
pub mod console;
pub mod error;
pub mod files;
pub mod info;
pub mod logger;
pub mod output;
pub mod read;
pub mod signals;
pub mod terminal;

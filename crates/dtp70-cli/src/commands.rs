//! `dtp70 info`, `list`, `eject` and `head`.

use std::fmt::Write as _;

use dtp70::usb::{DeviceInfo, DeviceSelector, UsbError};
use dtp70::{Clock, Dtp70, Error, Options, Transport, TriggerMode};
use serde::Serialize;

use crate::cli::{EjectArgs, HeadAction, InfoArgs, ListArgs};
use crate::connect::Connect;
use crate::console::Console;
use crate::error::CliError;
use crate::info::InfoReport;
use crate::signals::InstrumentHold;

/// A session with the instrument, and the hold that keeps Ctrl-Z and a
/// second interrupt from stopping the program while it is open
/// ([`crate::signals`]). Ended by [`close_session`].
#[derive(Debug)]
pub(crate) struct Session<T: Transport, C: Clock> {
    /// The instrument.
    pub(crate) dtp70: Dtp70<T, C>,
    /// Dropped after the session is closed.
    hold: InstrumentHold,
}

/// Opens the instrument and starts a session, unless the program has been
/// interrupted already; and if an interrupt comes while the session starts,
/// closes it again.
///
/// **Sends** what [`Connect::start`] sends, and the close's commands after an
/// interrupt.
///
/// # Errors
///
/// [`CliError::Interrupted`] (nothing sent, or the session closed again);
/// [`CliError::NoInstrument`] if the instrument cannot be opened or
/// initialised.
pub(crate) fn open_session<C: Connect, K: Console>(
    connect: &mut C,
    console: &mut K,
    selector: &DeviceSelector,
    options: Options,
) -> Result<Session<C::Transport, C::Clock>, CliError> {
    if console.interrupt_requested() {
        return Err(CliError::Interrupted { instrument_opened: false });
    }
    let hold = InstrumentHold::new();
    let dtp70 = connect.start(selector, options).map_err(CliError::NoInstrument)?;
    let session = Session { dtp70, hold };
    if console.interrupt_requested() {
        warn_on_close_error(console, close_session(session));
        return Err(CliError::Interrupted { instrument_opened: true });
    }
    Ok(session)
}

/// Ends a session: the lamp off if it may be on, a gripped sheet ejected,
/// the LED idle (see [`Dtp70::close`]); then the hold is let go.
pub(crate) fn close_session<T: Transport, C: Clock>(session: Session<T, C>) -> Result<(), Error> {
    let Session { dtp70, hold } = session;
    let closed = dtp70.close().map(drop);
    drop(hold);
    closed
}

/// Shows a failed close, unless the session was already dead (a read has
/// told the operator then).
pub(crate) fn warn_on_close_error<K: Console>(console: &mut K, closed: Result<(), Error>) {
    match closed {
        Ok(()) => {}
        Err(error) if error.is_session_dead() => log::debug!("the session was dead: {error}"),
        Err(error) => console.warn(&format!("warning: closing the session: {error}")),
    }
}

/// `dtp70 info`: opens the instrument, prints what it found and the settings,
/// closes it.
///
/// **Sends** what starting a session sends (queries, and `EP`, which moves
/// the paper only if a sheet was left gripped), and the close's `IS 00`.
///
/// # Errors
///
/// [`CliError::Usage`] for a value the driver refuses;
/// [`CliError::NoInstrument`] if the instrument cannot be opened or
/// initialised; [`CliError::Instrument`] if the session cannot be closed
/// (the report is printed first); [`CliError::Interrupted`] if the program
/// was interrupted (nothing is printed then).
pub fn info<C: Connect, K: Console>(
    args: &InfoArgs,
    connect: &mut C,
    console: &mut K,
) -> Result<(), CliError> {
    let options = args.driver.options(TriggerMode::Program)?;
    let session = open_session(connect, console, &args.device.selector(), options)?;
    let report = InfoReport::of(&session.dtp70);
    let closed = close_session(session);
    if console.interrupt_requested() {
        warn_on_close_error(console, closed);
        return Err(CliError::Interrupted { instrument_opened: true });
    }
    console.say(&if args.json { report.to_json() } else { report.to_text() });
    closed.map_err(CliError::Instrument)
}

/// `dtp70 eject`: starts a session, which ejects a sheet an earlier run left
/// gripped, and ends it. See the help of the command for what is sent.
///
/// # Errors
///
/// [`CliError::NoInstrument`] if the instrument cannot be opened or
/// initialised; [`CliError::Instrument`] if the session cannot be closed
/// (a sheet may still be gripped); [`CliError::Interrupted`] if the program
/// was interrupted.
pub fn eject<C: Connect, K: Console>(
    args: &EjectArgs,
    connect: &mut C,
    console: &mut K,
) -> Result<(), CliError> {
    let options = dtp70::Options { use_led: !args.no_led, ..dtp70::Options::default() };
    let session = open_session(connect, console, &args.device.selector(), options)?;
    let closed = close_session(session);
    if console.interrupt_requested() {
        warn_on_close_error(console, closed);
        return Err(CliError::Interrupted { instrument_opened: true });
    }
    closed.map_err(CliError::Instrument)?;
    // The instrument does not say whether the eject found a sheet.
    console.say(
        "The eject was sent and the session closed: a sheet the instrument held, if any, has been ejected.\n",
    );
    Ok(())
}

/// What `dtp70 head clean` prints once the head is at the cleaning position.
pub const AT_CLEANING_POSITION: &str = "\
The head is at the optics cleaning position (ML 04 sent; not yet verified on the author's DTP70).
You may now clean the optics glass (from below: switch the instrument off and disconnect its power
first, and leave the head where it is), change the UV filter lever, or clean the white calibration
reference (behind the front cover). Never move the head by hand.
Then run `dtp70 head park` before the next read: nothing else parks the head.
";

/// What `dtp70 head park` prints once the head is parked.
pub const PARKED: &str = "The head is parked (ML 00 sent).\n";

/// `dtp70 head clean` and `dtp70 head park`: starts a session (which
/// ejects a sheet an earlier run left gripped), moves the head and ends the
/// session. See the help of the commands for what is sent.
///
/// **Sends** what starting a session sends, then `ML 04` (clean: **moves
/// the head** to the optics cleaning position, never sent to the instrument
/// before) or `ML 00` (park: **moves the head** home), then the close's
/// commands (none after a start-up that left the LED idle). The head move
/// is refused, with nothing sent, if a sheet may still be gripped.
///
/// The result is printed even when an interrupt came during the move, so
/// that the operator knows where the head is.
///
/// # Errors
///
/// [`CliError::NoInstrument`] if the instrument cannot be opened or
/// initialised; [`CliError::Head`] if the move was refused or failed (the
/// session is closed first); [`CliError::Instrument`] if the session cannot
/// be closed after the move; [`CliError::Interrupted`] if the program was
/// interrupted.
pub fn head<C: Connect, K: Console>(
    action: &HeadAction,
    connect: &mut C,
    console: &mut K,
) -> Result<(), CliError> {
    let args = action.args();
    let options = dtp70::Options { use_led: !args.no_led, ..dtp70::Options::default() };
    let mut session = open_session(connect, console, &args.device.selector(), options)?;
    let (moved, done) = match action {
        HeadAction::Clean(_) => {
            (session.dtp70.move_head_to_cleaning_position(), AT_CLEANING_POSITION)
        }
        HeadAction::Park(_) => (session.dtp70.park_head(), PARKED),
    };
    let closed = close_session(session);
    if let Err(error) = moved {
        warn_on_close_error(console, closed);
        return Err(CliError::Head(error));
    }
    console.say(done);
    if console.interrupt_requested() {
        warn_on_close_error(console, closed);
        return Err(CliError::Interrupted { instrument_opened: true });
    }
    closed.map_err(CliError::Instrument)
}

/// One attached instrument, for `list --json`.
#[derive(Debug, Serialize)]
struct DeviceReport<'a> {
    bus: &'a str,
    address: u8,
    serial_number: Option<&'a str>,
}

/// The list as text: a line per instrument.
fn list_text(devices: &[DeviceInfo]) -> String {
    let mut out = String::new();
    for device in devices {
        // Writing to a String cannot fail.
        let _ = write!(out, "bus {} address {}", device.bus_id, device.address);
        match &device.serial_number {
            Some(serial) => {
                let _ = write!(out, " serial {serial}");
            }
            None => out.push_str(" serial (not read)"),
        }
        out.push('\n');
    }
    out
}

/// The list as JSON: an array of `{ "bus", "address", "serial_number" }`.
fn list_json(devices: &[DeviceInfo]) -> String {
    let reports: Vec<DeviceReport<'_>> = devices
        .iter()
        .map(|device| DeviceReport {
            bus: &device.bus_id,
            address: device.address,
            serial_number: device.serial_number.as_deref(),
        })
        .collect();
    let mut json = serde_json::to_string_pretty(&reports).unwrap_or_default();
    json.push('\n');
    json
}

/// `dtp70 list`: the attached instruments, without opening any. The lines
/// are `bus B address N serial S`; `--bus B --address N` and `--serial S`
/// select an instrument.
///
/// # Errors
///
/// [`CliError::NoneAttached`] if there is none (with `--json` the empty
/// array is printed first), or if the system cannot list its USB devices.
pub fn list<C: Connect, K: Console>(
    args: &ListArgs,
    connect: &mut C,
    console: &mut K,
) -> Result<(), CliError> {
    let devices = connect.devices().map_err(CliError::NoneAttached)?;
    if args.json {
        console.say(&list_json(&devices));
    } else {
        console.say(&list_text(&devices));
    }
    if devices.is_empty() {
        return Err(CliError::NoneAttached(UsbError::NoDevice));
    }
    Ok(())
}

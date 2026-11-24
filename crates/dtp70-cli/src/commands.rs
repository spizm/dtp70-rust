//! `dtp70 info`, `list` and `eject`.

use std::fmt::Write as _;

use dtp70::usb::{DeviceInfo, UsbError};
use dtp70::{Clock, Dtp70, Transport, TriggerMode};
use serde::Serialize;

use crate::cli::{EjectArgs, InfoArgs, ListArgs};
use crate::connect::Connect;
use crate::console::Console;
use crate::error::CliError;
use crate::info::InfoReport;

/// Ends a session: the lamp off if it may be on, a gripped sheet ejected,
/// the LED idle. A failure is shown unless the session was already dead (the
/// operator has been told).
pub(crate) fn close_session<K: Console, T: Transport, C: Clock>(
    console: &mut K,
    dtp70: Dtp70<T, C>,
) {
    match dtp70.close() {
        Ok(_) => {}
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
/// initialised.
pub fn info<C: Connect, K: Console>(
    args: &InfoArgs,
    connect: &mut C,
    console: &mut K,
) -> Result<(), CliError> {
    let options = args.driver.options(TriggerMode::Program)?;
    let dtp70 = connect.start(&args.device.selector(), options).map_err(CliError::NoInstrument)?;
    let report = InfoReport::of(&dtp70);
    close_session(console, dtp70);
    console.say(&if args.json { report.to_json() } else { report.to_text() });
    Ok(())
}

/// `dtp70 eject`: starts a session, which ejects a sheet an earlier run left
/// gripped, and ends it. See the help of the command for what is sent.
///
/// # Errors
///
/// [`CliError::NoInstrument`] if the instrument cannot be opened or
/// initialised.
pub fn eject<C: Connect, K: Console>(
    args: &EjectArgs,
    connect: &mut C,
    console: &mut K,
) -> Result<(), CliError> {
    let options = dtp70::Options { use_led: !args.no_led, ..dtp70::Options::default() };
    let dtp70 = connect.start(&args.device.selector(), options).map_err(CliError::NoInstrument)?;
    close_session(console, dtp70);
    console.say("The instrument is initialised; a sheet it held has been ejected.\n");
    Ok(())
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

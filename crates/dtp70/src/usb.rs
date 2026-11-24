//! The USB transport, over nusb.
//!
//! **Not yet run on the instrument.** Nothing in this module has talked to a DTP70 or to
//! any USB device; it is written from the instrument's documented USB layout and from the
//! nusb 0.2 documentation. The first run on the unit is its first test.
//!
//! # What it does
//!
//! [`UsbTransport`] implements [`Transport`] over the instrument's only interface:
//! configuration 1, interface 0, bulk OUT `0x01` and interrupt IN `0x81`, 64 bytes per
//! packet. [`list_devices`] finds DTP70s (USB 0765:D070) without opening them, and
//! [`UsbTransport::open`] opens the only one or a selected one. Opening does what the
//! libusb host that has run on the unit does: select configuration 1 only if it is not
//! already active, claim interface 0, and send nothing else: no clear-halt, no reset, no
//! kernel-driver detach.
//!
//! # Timeouts and late packets
//!
//! nusb queues transfers on an [`Endpoint`]. A blocking wait with a
//! timeout does **not** cancel the transfer when the timeout passes. This module uses
//! that:
//!
//! - **IN.** One 64-byte transfer is kept submitted until it completes. A read that times
//!   out returns [`TransportError::Timeout`] and leaves the transfer pending; the next
//!   read waits for that same transfer. A packet that arrives after the timeout is
//!   therefore delivered to the next read, never lost, and no transfer is cancelled in
//!   the middle of a poll (which would make some systems send a clear-halt to the
//!   instrument). At most one IN transfer is ever pending.
//! - **OUT.** A write is one transfer of the whole frame. If it has not completed by the
//!   timeout it is cancelled and waited for (a bounded time) and the write reports
//!   [`TransportError::Timeout`]; the link treats that as the end of the session. Nothing
//!   is retried and no zero-length packet follows a frame whose length is a multiple of
//!   64.
//!
//! Timeouts shorter than 1 ms are raised to 1 ms.
//!
//! # Closing
//!
//! Dropping the transport cancels what is pending and drops the endpoints, the interface
//! and the device, in that order; nusb releases the interface when the last reference to
//! it goes. Nothing in `Drop` can fail loudly. Any lamp-off or eject belongs to the
//! session layer, which runs before the transport is dropped.

use std::fmt;
use std::time::Duration;

use log::{debug, trace, warn};
use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Bulk, Completion, In, Interrupt, Out, TransferError};
use nusb::{Device, Endpoint, ErrorKind, Interface, MaybeFuture};

use crate::transport::{IoError, PACKET_SIZE, Transport, TransportError};

/// USB vendor id of the DTP70 (X-Rite).
pub const VENDOR_ID: u16 = 0x0765;
/// USB product id of the DTP70.
pub const PRODUCT_ID: u16 = 0xD070;

/// The instrument's only configuration.
const CONFIGURATION: u8 = 1;
/// The instrument's only interface, claimed directly.
const INTERFACE: u8 = 0;
/// Bulk OUT endpoint: frames to the instrument.
const OUT_ENDPOINT: u8 = 0x01;
/// Interrupt IN endpoint: packets from the instrument.
const IN_ENDPOINT: u8 = 0x81;

/// Shortest timeout given to nusb. A shorter one is raised to it.
const MIN_TIMEOUT: Duration = Duration::from_millis(1);
/// How long one wait for a cancelled write to come back lasts.
const REAP_WAIT: Duration = Duration::from_secs(1);
/// How many waits of [`REAP_WAIT`] a cancelled write is given before it is left pending.
const REAP_ATTEMPTS: u32 = 5;

/// A DTP70 found on the USB bus, listed without opening it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// The bus the instrument is on, as the operating system names it.
    pub bus_id: String,
    /// The instrument's address on that bus.
    pub address: u8,
    /// The serial number string, where the system had it without opening the device.
    pub serial_number: Option<String>,
}

impl fmt::Display for DeviceInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bus {} address {}", self.bus_id, self.address)?;
        if let Some(serial) = &self.serial_number {
            write!(f, " serial {serial}")?;
        }
        Ok(())
    }
}

/// Which DTP70 to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceSelector {
    /// The only one connected; several is an error.
    Only,
    /// The one with this serial number string.
    Serial(String),
    /// The one at this place on the bus (the `bus_id` and `address` of a [`DeviceInfo`]).
    Location {
        /// The bus.
        bus_id: String,
        /// The address on the bus.
        address: u8,
    },
}

impl From<&DeviceInfo> for DeviceSelector {
    fn from(info: &DeviceInfo) -> Self {
        Self::Location { bus_id: info.bus_id.clone(), address: info.address }
    }
}

impl fmt::Display for DeviceSelector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Only => write!(f, "the only DTP70"),
            Self::Serial(serial) => write!(f, "the DTP70 with serial number {serial}"),
            Self::Location { bus_id, address } => {
                write!(f, "the DTP70 on bus {bus_id} at address {address}")
            }
        }
    }
}

/// The step of opening that failed, for the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OpenStep {
    /// Listing the USB devices.
    List,
    /// Opening the device.
    Open,
    /// Selecting configuration 1.
    SetConfiguration,
    /// Claiming interface 0.
    ClaimInterface,
    /// Opening an endpoint.
    OpenEndpoint,
}

impl fmt::Display for OpenStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::List => "Listing the USB devices",
            Self::Open => "Opening the DTP70",
            Self::SetConfiguration => "Selecting configuration 1 of the DTP70",
            Self::ClaimInterface => "Claiming interface 0 of the DTP70",
            Self::OpenEndpoint => "Opening an endpoint of the DTP70",
        })
    }
}

/// Why a DTP70 could not be found or opened.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum UsbError {
    /// No DTP70 is connected.
    #[error("No DTP70 found (USB 0765:D070). Check that it is connected and switched on.")]
    NoDevice,
    /// DTP70s are connected, but none matches the selector.
    #[error("{wanted} was not found; connected: {}", list(.present))]
    NoMatch {
        /// What was asked for.
        wanted: String,
        /// The DTP70s that are connected.
        present: Vec<DeviceInfo>,
    },
    /// Several DTP70s are connected and the selector did not say which.
    #[error("{} DTP70s are connected ({}); choose one", .0.len(), list(.0))]
    Several(Vec<DeviceInfo>),
    /// The system refused access, or another program or driver holds the instrument.
    #[error("{step} failed: {cause}. {hint}", hint = access_hint())]
    AccessDenied {
        /// What was being done.
        step: OpenStep,
        /// "permission denied" or "it is in use", with the system's own detail.
        cause: String,
    },
    /// No driver lets the system open the instrument.
    #[error("{step} failed: no driver lets this program open it ({detail}). {hint}", hint = driver_hint())]
    NoDriver {
        /// What was being done.
        step: OpenStep,
        /// The system's description.
        detail: String,
    },
    /// The device is 0765:D070 but not laid out as a DTP70 is.
    #[error(
        "The USB device 0765:D070 does not have the DTP70's layout (configuration 1, interface \
         0, bulk OUT 0x01 and interrupt IN 0x81 of 64 bytes): {0}; it was not opened"
    )]
    UnexpectedLayout(String),
    /// Any other failure of a step.
    #[error("{step} failed: {detail}")]
    Failed {
        /// What was being done.
        step: OpenStep,
        /// The system's description.
        detail: String,
    },
}

impl From<UsbError> for TransportError {
    /// [`UsbError::NoDevice`] is [`TransportError::Disconnected`]; the others carry their
    /// message in [`TransportError::Io`].
    fn from(error: UsbError) -> Self {
        match error {
            UsbError::NoDevice => Self::Disconnected,
            other => Self::Io(IoError::new(other)),
        }
    }
}

/// What to do about an access failure, for this operating system.
const fn access_hint() -> &'static str {
    if cfg!(target_os = "linux") {
        "Install the udev rule for the DTP70 (USB 0765:D070, tag uaccess), then unplug and \
         replug the instrument; or another program has it open"
    } else if cfg!(target_os = "windows") {
        "Another program may have the instrument open: close it and try again; the DTP70 \
         also needs the WinUSB driver (bind it with Zadig)"
    } else if cfg!(target_os = "macos") {
        "Another program may have the instrument open: close it and try again"
    } else {
        "Check that your user may open USB devices, and that no other program has the \
         instrument open"
    }
}

/// What to do when no driver lets the system open the instrument.
const fn driver_hint() -> &'static str {
    if cfg!(target_os = "windows") {
        "Windows needs the WinUSB driver bound to the DTP70 (USB 0765:D070): bind it with \
         Zadig"
    } else {
        "Check that this system supports user-space USB access to the instrument"
    }
}

/// The devices of a list, one per line of a sentence.
fn list(devices: &[DeviceInfo]) -> String {
    let parts: Vec<String> = devices.iter().map(ToString::to_string).collect();
    if parts.is_empty() { "none".to_owned() } else { parts.join("; ") }
}

/// The failure of an opening step, from nusb's error kind and description.
///
/// The classes are those of the libusb host: access denied or busy is [`UsbError::AccessDenied`];
/// unsupported or not found is [`UsbError::NoDriver`]; a device that went away is
/// [`UsbError::NoDevice`]; the rest is [`UsbError::Failed`].
fn classify_open_failure(step: OpenStep, kind: ErrorKind, detail: String) -> UsbError {
    match kind {
        ErrorKind::PermissionDenied => {
            UsbError::AccessDenied { step, cause: format!("permission denied ({detail})") }
        }
        ErrorKind::Busy => UsbError::AccessDenied {
            step,
            cause: format!("it is in use (another program or a kernel driver has it) ({detail})"),
        },
        ErrorKind::Unsupported | ErrorKind::NotFound => UsbError::NoDriver { step, detail },
        ErrorKind::Disconnected => UsbError::NoDevice,
        _ => UsbError::Failed { step, detail },
    }
}

/// Maps a failed nusb step to a [`UsbError`].
fn open_failure(step: OpenStep, error: &nusb::Error) -> UsbError {
    classify_open_failure(step, error.kind(), error.to_string())
}

/// The index of the device `selector` names in `devices`.
///
/// # Errors
///
/// [`UsbError::NoDevice`] for an empty list; [`UsbError::Several`] for [`DeviceSelector::Only`]
/// with more than one; [`UsbError::NoMatch`] when nothing matches, or a serial number matches
/// several (then [`UsbError::Several`] with those).
fn select(devices: &[DeviceInfo], selector: &DeviceSelector) -> Result<usize, UsbError> {
    if devices.is_empty() {
        return Err(UsbError::NoDevice);
    }
    let matches: Vec<usize> = devices
        .iter()
        .enumerate()
        .filter(|(_, d)| match selector {
            DeviceSelector::Only => true,
            DeviceSelector::Serial(serial) => d.serial_number.as_deref() == Some(serial),
            DeviceSelector::Location { bus_id, address } => {
                d.bus_id == *bus_id && d.address == *address
            }
        })
        .map(|(i, _)| i)
        .collect();
    match matches.as_slice() {
        [one] => Ok(*one),
        [] => Err(UsbError::NoMatch { wanted: selector.to_string(), present: devices.to_vec() }),
        many => {
            Err(UsbError::Several(many.iter().filter_map(|&i| devices.get(i).cloned()).collect()))
        }
    }
}

/// The kind of an endpoint, as far as this driver cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndpointKind {
    Bulk,
    Interrupt,
    Other,
}

/// One endpoint of interface 0, from its descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EndpointLayout {
    address: u8,
    kind: EndpointKind,
    max_packet_size: usize,
}

/// Checks that `endpoints` hold bulk OUT 0x01 and interrupt IN 0x81 of 64 bytes.
fn check_endpoints(endpoints: &[EndpointLayout]) -> Result<(), UsbError> {
    let want = |address: u8, kind: EndpointKind, name: &str| {
        let found = endpoints.iter().find(|e| e.address == address);
        match found {
            Some(e) if e.kind == kind && e.max_packet_size == PACKET_SIZE => Ok(()),
            Some(e) => Err(UsbError::UnexpectedLayout(format!(
                "endpoint {address:#04x} is {:?} of {} bytes, not {name} of {PACKET_SIZE}",
                e.kind, e.max_packet_size
            ))),
            None => Err(UsbError::UnexpectedLayout(format!("endpoint {address:#04x} is missing"))),
        }
    };
    want(OUT_ENDPOINT, EndpointKind::Bulk, "bulk")?;
    want(IN_ENDPOINT, EndpointKind::Interrupt, "interrupt")
}

/// Reads interface 0 of configuration 1 from the descriptors nusb cached at open (no I/O)
/// and checks them.
fn check_layout(device: &Device) -> Result<(), UsbError> {
    let configuration = device
        .configurations()
        .find(|c| c.configuration_value() == CONFIGURATION)
        .ok_or_else(|| UsbError::UnexpectedLayout("no configuration 1".to_owned()))?;
    let interface = configuration
        .interfaces()
        .find(|i| i.interface_number() == INTERFACE)
        .ok_or_else(|| UsbError::UnexpectedLayout("no interface 0".to_owned()))?;
    let endpoints: Vec<EndpointLayout> = interface
        .first_alt_setting()
        .endpoints()
        .map(|e| EndpointLayout {
            address: e.address(),
            kind: match e.transfer_type() {
                TransferType::Bulk => EndpointKind::Bulk,
                TransferType::Interrupt => EndpointKind::Interrupt,
                _ => EndpointKind::Other,
            },
            max_packet_size: e.max_packet_size(),
        })
        .collect();
    check_endpoints(&endpoints)
}

/// Lists the connected DTP70s (USB 0765:D070) without opening any.
///
/// # Errors
///
/// [`UsbError::Failed`] if the system cannot list USB devices.
pub fn list_devices() -> Result<Vec<DeviceInfo>, UsbError> {
    Ok(find_all()?.into_iter().map(|(info, _)| info).collect())
}

/// The connected DTP70s, as plain records and as nusb's own.
fn find_all() -> Result<Vec<(DeviceInfo, nusb::DeviceInfo)>, UsbError> {
    let devices = nusb::list_devices().wait().map_err(|e| open_failure(OpenStep::List, &e))?;
    Ok(devices
        .filter(|d| d.vendor_id() == VENDOR_ID && d.product_id() == PRODUCT_ID)
        .map(|d| {
            let info = DeviceInfo {
                bus_id: d.bus_id().to_owned(),
                address: d.device_address(),
                serial_number: d.serial_number().map(ToOwned::to_owned),
            };
            (info, d)
        })
        .collect())
}

/// An open DTP70: the real [`Transport`].
///
/// Holds the claimed interface and its two endpoints. Not yet run on the instrument.
pub struct UsbTransport {
    // Field order is drop order: endpoints, then the interface, then the device.
    out: Endpoint<Bulk, Out>,
    input: Endpoint<Interrupt, In>,
    // Held so that the interface is released, and the device closed, when this drops.
    _interface: Interface,
    _device: Device,
}

impl fmt::Debug for UsbTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsbTransport")
            .field("out_pending", &self.out.pending())
            .field("in_pending", &self.input.pending())
            .finish_non_exhaustive()
    }
}

impl UsbTransport {
    /// Opens the only DTP70 connected.
    ///
    /// # Errors
    ///
    /// [`UsbError::NoDevice`] if none, [`UsbError::Several`] if more than one, and what
    /// [`UsbTransport::open`] reports.
    pub fn open_only() -> Result<Self, UsbError> {
        Self::open(&DeviceSelector::Only)
    }

    /// Opens the DTP70 `selector` names.
    ///
    /// Sends: the standard requests to select configuration 1 if it is not the active one
    /// (it is skipped where the system does not allow it) and to claim interface 0; no
    /// instrument command. Nothing moves.
    ///
    /// # Errors
    ///
    /// [`UsbError::NoDevice`], [`UsbError::NoMatch`] or [`UsbError::Several`] from the
    /// selection; [`UsbError::AccessDenied`] when the system refuses or another program
    /// has the instrument (the message says what to do on this system);
    /// [`UsbError::NoDriver`]; [`UsbError::UnexpectedLayout`] if the device does not have
    /// the DTP70's descriptors (checked after opening, from nusb's cached copy; the
    /// interface is not claimed then); [`UsbError::Failed`] otherwise.
    pub fn open(selector: &DeviceSelector) -> Result<Self, UsbError> {
        let mut found = find_all()?;
        let infos: Vec<DeviceInfo> = found.iter().map(|(info, _)| info.clone()).collect();
        let index = select(&infos, selector)?;
        let (info, raw) = found.swap_remove(index);
        debug!("dtp70: opening the DTP70 at {info}");

        let device = raw.open().wait().map_err(|e| open_failure(OpenStep::Open, &e))?;
        check_layout(&device)?;

        // Selecting the active configuration again can make a system reset the device,
        // so only a different one is set; where the system cannot set one, that is fine.
        let active = device.active_configuration().ok().map(|c| c.configuration_value());
        if active != Some(CONFIGURATION) {
            debug!("dtp70: active configuration is {active:?}; selecting {CONFIGURATION}");
            match device.set_configuration(CONFIGURATION).wait() {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::Unsupported => {
                    trace!("dtp70: the system cannot select a configuration: {e}");
                }
                Err(e) => return Err(open_failure(OpenStep::SetConfiguration, &e)),
            }
        }
        // No kernel driver is detached: the DTP70 is a vendor-class device and none is
        // expected, so a busy interface means another program has it.
        let interface = device
            .claim_interface(INTERFACE)
            .wait()
            .map_err(|e| open_failure(OpenStep::ClaimInterface, &e))?;
        let out = interface
            .endpoint::<Bulk, Out>(OUT_ENDPOINT)
            .map_err(|e| open_failure(OpenStep::OpenEndpoint, &e))?;
        let input = interface
            .endpoint::<Interrupt, In>(IN_ENDPOINT)
            .map_err(|e| open_failure(OpenStep::OpenEndpoint, &e))?;
        Ok(Self { out, input, _interface: interface, _device: device })
    }

    /// Waits for the submitted write; past `timeout` cancels it and takes it back, so
    /// that nothing of it is left in flight. A write that finished in the meantime counts
    /// as done.
    fn finish_or_cancel_write(&mut self, timeout: Duration) -> Result<Completion, TransportError> {
        if let Some(done) = self.out.wait_next_complete(timeout) {
            return Ok(done);
        }
        self.out.cancel_all();
        let reaped = self.reap_write();
        if reaped.is_none() {
            warn!("dtp70: a cancelled USB write has not come back");
        }
        let status = reaped.as_ref().map(|done| done.status);
        reaped_write(status)?;
        reaped.ok_or(TransportError::Timeout)
    }

    /// Waits a bounded time for a cancelled write to come back.
    fn reap_write(&mut self) -> Option<Completion> {
        (0..REAP_ATTEMPTS).find_map(|_| self.out.wait_next_complete(REAP_WAIT))
    }
}

impl Drop for UsbTransport {
    fn drop(&mut self) {
        // Cancel what is pending so nothing outlives the endpoints' owner. Cancelling is
        // a request and cannot fail; the endpoints, the interface and the device then drop
        // in field order and nusb releases the interface with the last reference.
        if self.input.pending() > 0 {
            self.input.cancel_all();
        }
        if self.out.pending() > 0 {
            self.out.cancel_all();
        }
    }
}

/// The transport error for a failed nusb transfer.
///
/// | nusb | [`TransportError`] |
/// |---|---|
/// | `Cancelled` | `Cancelled` |
/// | `Disconnected` | `Disconnected` |
/// | `Stall`, `Fault`, `InvalidArgument`, `Unknown` | `Io` with nusb's description |
///
/// A timeout is not a nusb error: it is the wait running out, reported as `Timeout`.
fn map_transfer_error(error: TransferError) -> TransportError {
    match error {
        TransferError::Cancelled => TransportError::Cancelled,
        TransferError::Disconnected => TransportError::Disconnected,
        other => TransportError::Io(IoError::new(other)),
    }
}

/// The result of a finished write of `length` bytes.
fn finish_write(
    status: Result<(), TransferError>,
    written: usize,
    length: usize,
) -> Result<(), TransportError> {
    status.map_err(map_transfer_error)?;
    if written < length {
        return Err(TransportError::ShortWrite { written, length });
    }
    Ok(())
}

/// The result of a write taken back after its timeout and a cancel: done if it finished
/// in the meantime; a timeout if it came back cancelled (or never came back); else the
/// failure it completed with, kept.
fn reaped_write(status: Option<Result<(), TransferError>>) -> Result<(), TransportError> {
    match status {
        Some(Ok(())) => Ok(()),
        Some(Err(TransferError::Cancelled)) | None => Err(TransportError::Timeout),
        Some(Err(other)) => Err(map_transfer_error(other)),
    }
}

/// Copies a received packet into `packet` and returns its length.
fn copy_packet(received: &[u8], packet: &mut [u8; PACKET_SIZE]) -> Result<usize, TransportError> {
    let target = packet.get_mut(..received.len()).ok_or_else(|| {
        TransportError::Io(IoError::described(format!(
            "a packet of {} bytes, more than {PACKET_SIZE}",
            received.len()
        )))
    })?;
    target.copy_from_slice(received);
    Ok(received.len())
}

/// The result of a finished read.
fn finish_read(
    completion: &Completion,
    packet: &mut [u8; PACKET_SIZE],
) -> Result<usize, TransportError> {
    completion.status.map_err(map_transfer_error)?;
    let received = completion.buffer.get(..completion.actual_len).ok_or_else(|| {
        TransportError::Io(IoError::described(
            "the transfer reports more bytes than its buffer holds",
        ))
    })?;
    copy_packet(received, packet)
}

impl Transport for UsbTransport {
    fn write(&mut self, frame: &[u8], timeout: Duration) -> Result<(), TransportError> {
        if frame.is_empty() {
            return Ok(());
        }
        if self.out.pending() != 0 {
            return Err(TransportError::Io(IoError::described(
                "an earlier write has not come back from the system",
            )));
        }
        self.out.submit(Buffer::from(frame));
        let completion = self.finish_or_cancel_write(timeout.max(MIN_TIMEOUT))?;
        finish_write(completion.status, completion.actual_len, frame.len())
    }

    fn read_packet(
        &mut self,
        packet: &mut [u8; PACKET_SIZE],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        // One transfer stays pending across timeouts, so a packet that arrives late is
        // returned by the next call instead of being lost (see the module documentation).
        if self.input.pending() == 0 {
            self.input.submit(Buffer::new(PACKET_SIZE));
        }
        let completion = self
            .input
            .wait_next_complete(timeout.max(MIN_TIMEOUT))
            .ok_or(TransportError::Timeout)?;
        finish_read(&completion, packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(bus: &str, address: u8, serial: Option<&str>) -> DeviceInfo {
        DeviceInfo { bus_id: bus.to_owned(), address, serial_number: serial.map(ToOwned::to_owned) }
    }

    #[test]
    fn select_only() {
        let one = [dev("1", 4, None)];
        assert_eq!(select(&one, &DeviceSelector::Only), Ok(0));
        assert_eq!(select(&[], &DeviceSelector::Only), Err(UsbError::NoDevice));
        let two = [dev("1", 4, None), dev("1", 5, None)];
        assert_eq!(select(&two, &DeviceSelector::Only), Err(UsbError::Several(two.to_vec())));
    }

    #[test]
    fn select_by_serial_and_location() {
        let two = [dev("1", 4, Some("A")), dev("2", 7, Some("B"))];
        assert_eq!(select(&two, &DeviceSelector::Serial("B".into())), Ok(1));
        assert_eq!(select(&two, &DeviceSelector::from(&two[0])), Ok(0));
        assert!(matches!(
            select(&two, &DeviceSelector::Serial("C".into())),
            Err(UsbError::NoMatch { .. })
        ));
        let loc = DeviceSelector::Location { bus_id: "2".into(), address: 4 };
        assert!(matches!(select(&two, &loc), Err(UsbError::NoMatch { .. })));
    }

    #[test]
    fn duplicate_serial_is_several() {
        let two = [dev("1", 4, Some("A")), dev("2", 7, Some("A"))];
        assert_eq!(
            select(&two, &DeviceSelector::Serial("A".into())),
            Err(UsbError::Several(two.to_vec()))
        );
    }

    #[test]
    fn open_failures_are_classified() {
        let step = OpenStep::Open;
        assert!(matches!(
            classify_open_failure(step, ErrorKind::PermissionDenied, "x".into()),
            UsbError::AccessDenied { .. }
        ));
        assert!(matches!(
            classify_open_failure(step, ErrorKind::Busy, "x".into()),
            UsbError::AccessDenied { .. }
        ));
        assert!(matches!(
            classify_open_failure(step, ErrorKind::Unsupported, "x".into()),
            UsbError::NoDriver { .. }
        ));
        assert!(matches!(
            classify_open_failure(step, ErrorKind::NotFound, "x".into()),
            UsbError::NoDriver { .. }
        ));
        assert_eq!(
            classify_open_failure(step, ErrorKind::Disconnected, "x".into()),
            UsbError::NoDevice
        );
        assert!(matches!(
            classify_open_failure(step, ErrorKind::Other, "x".into()),
            UsbError::Failed { .. }
        ));
    }

    #[test]
    fn access_message_has_a_hint() {
        let error = classify_open_failure(OpenStep::Open, ErrorKind::PermissionDenied, "e".into());
        let text = error.to_string();
        assert!(text.contains("permission denied"));
        assert!(text.contains(access_hint()));
    }

    #[test]
    fn transfer_errors_map() {
        assert_eq!(map_transfer_error(TransferError::Cancelled), TransportError::Cancelled);
        assert_eq!(map_transfer_error(TransferError::Disconnected), TransportError::Disconnected);
        for error in [
            TransferError::Stall,
            TransferError::Fault,
            TransferError::InvalidArgument,
            TransferError::Unknown(5),
        ] {
            assert!(matches!(map_transfer_error(error), TransportError::Io(_)));
        }
    }

    #[test]
    fn write_results() {
        assert_eq!(finish_write(Ok(()), 10, 10), Ok(()));
        assert_eq!(
            finish_write(Ok(()), 6, 10),
            Err(TransportError::ShortWrite { written: 6, length: 10 })
        );
        assert_eq!(
            finish_write(Err(TransferError::Disconnected), 0, 10),
            Err(TransportError::Disconnected)
        );
    }

    #[test]
    fn a_write_taken_back_after_its_timeout() {
        // Finished meanwhile: done. Cancelled, or not back: the timeout. Completed with
        // another failure: that failure, not a timeout.
        assert_eq!(reaped_write(Some(Ok(()))), Ok(()));
        assert_eq!(reaped_write(Some(Err(TransferError::Cancelled))), Err(TransportError::Timeout));
        assert_eq!(reaped_write(None), Err(TransportError::Timeout));
        assert_eq!(
            reaped_write(Some(Err(TransferError::Disconnected))),
            Err(TransportError::Disconnected)
        );
        // A stall is kept as the host's error, not only its text.
        let stall = reaped_write(Some(Err(TransferError::Stall)));
        assert!(matches!(
            &stall,
            Err(TransportError::Io(io))
                if io.get_ref().downcast_ref::<TransferError>() == Some(&TransferError::Stall)
        ));
    }

    #[test]
    fn packets_are_copied() {
        let mut packet = [0u8; PACKET_SIZE];
        assert_eq!(copy_packet(&[1, 2, 3], &mut packet), Ok(3));
        assert_eq!(packet.first_chunk::<3>(), Some(&[1, 2, 3]));
        assert_eq!(copy_packet(&[], &mut packet), Ok(0));
        assert_eq!(copy_packet(&[7; PACKET_SIZE], &mut packet), Ok(PACKET_SIZE));
        assert!(copy_packet(&[7; PACKET_SIZE + 1], &mut packet).is_err());
    }

    #[test]
    fn layout_check() {
        let good = [
            EndpointLayout { address: 0x01, kind: EndpointKind::Bulk, max_packet_size: 64 },
            EndpointLayout { address: 0x81, kind: EndpointKind::Interrupt, max_packet_size: 64 },
        ];
        assert_eq!(check_endpoints(&good), Ok(()));
        assert!(check_endpoints(&good[..1]).is_err());
        let mut wrong_type = good;
        wrong_type[1].kind = EndpointKind::Bulk;
        assert!(check_endpoints(&wrong_type).is_err());
        let mut wrong_size = good;
        wrong_size[0].max_packet_size = 512;
        assert!(check_endpoints(&wrong_size).is_err());
    }

    #[test]
    fn usb_errors_convert() {
        assert_eq!(TransportError::from(UsbError::NoDevice), TransportError::Disconnected);
        assert!(matches!(
            TransportError::from(UsbError::UnexpectedLayout("x".into())),
            TransportError::Io(_)
        ));
        // An instrument that cannot be opened is not a dead session.
        let error = crate::Error::from(UsbError::NoDevice);
        assert_eq!(error, crate::Error::Usb(UsbError::NoDevice));
        assert!(!error.is_session_dead());
        assert!(error.to_string().starts_with("No DTP70 found"));
    }
}

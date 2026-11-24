//! The driver's way to the outside: a USB transport and a clock.
//!
//! [`Transport`] and [`Clock`] are everything the driver needs from the host. The link
//! layer is the only code that calls them, so a test or the simulated instrument can
//! stand in for the USB device and for time.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Size of a USB packet on both endpoints, bytes (`wMaxPacketSize`).
pub const PACKET_SIZE: usize = 64;

/// A USB transfer that failed. Every one of these, met while a reply is due, ends the
/// session: the instrument and the host may be out of step.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TransportError {
    /// The transfer did not complete within its timeout.
    #[error("no reply from the DTP70")]
    Timeout,
    /// The transfer was cancelled.
    #[error("USB transfer cancelled")]
    Cancelled,
    /// Fewer bytes were written than the frame holds.
    #[error("only {written} of {length} bytes written")]
    ShortWrite {
        /// Bytes the transport reported written.
        written: usize,
        /// Bytes of the frame.
        length: usize,
    },
    /// The device is gone (unplugged or switched off).
    #[error("the DTP70 is disconnected")]
    Disconnected,
    /// Any other failure: the host's error, or the transport's description.
    #[error("USB transfer failed: {0}")]
    Io(IoError),
}

/// A transfer failure other than a timeout, a cancellation or a disconnection: the
/// host's own error where there is one (kept as it is, for [`IoError::get_ref`]), or the
/// transport's description. Cheap to clone; two are equal if they read the same.
#[derive(Clone)]
pub struct IoError(Arc<dyn std::error::Error + Send + Sync>);

/// A transport's own description of a failure, as an error.
#[derive(Debug)]
struct Described(String);

impl fmt::Display for Described {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Described {}

impl IoError {
    /// The host's error `error`, kept.
    pub fn new(error: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self(Arc::new(error))
    }

    /// A failure the transport describes itself.
    pub fn described(description: impl Into<String>) -> Self {
        Self(Arc::new(Described(description.into())))
    }

    /// The error kept: the host's, or the description's.
    #[must_use]
    pub fn get_ref(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
        &*self.0
    }
}

impl fmt::Debug for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("IoError").field(&self.0).finish()
    }
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for IoError {
    /// The kept error's own source: the kept error is shown by `Display`, not repeated.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

impl PartialEq for IoError {
    fn eq(&self, other: &Self) -> bool {
        self.to_string() == other.to_string()
    }
}

impl Eq for IoError {}

/// The USB connection to the instrument: whole frames out, packets in.
///
/// An implementation adds nothing to what it is given: no framing, no retry and no
/// zero-length packet after a write whose length is a multiple of 64 bytes.
pub trait Transport {
    /// Writes `frame` to the bulk OUT endpoint 0x01 in **one** transfer; `Ok` only if the
    /// whole frame was written. The caller never retries: a retry after a partial write
    /// would corrupt the next frame.
    ///
    /// # Errors
    ///
    /// The transfer's failure; [`TransportError::ShortWrite`] if fewer bytes than
    /// `frame.len()` were written.
    fn write(&mut self, frame: &[u8], timeout: Duration) -> Result<(), TransportError>;

    /// Reads one packet from the interrupt IN endpoint 0x81 into `packet` and returns its
    /// length, 0 to 64 bytes. A short packet is normal. Asks for exactly one packet: a
    /// longer read would wait out its timeout when a reply ends on a packet boundary.
    ///
    /// # Errors
    ///
    /// [`TransportError::Timeout`] if no packet came within `timeout`, else the
    /// transfer's failure.
    fn read_packet(
        &mut self,
        packet: &mut [u8; PACKET_SIZE],
        timeout: Duration,
    ) -> Result<usize, TransportError>;
}

/// Monotonic time and waiting. Every timeout and wait of the driver goes through it.
pub trait Clock {
    /// The time since an arbitrary origin, never decreasing.
    fn now(&self) -> Duration;

    /// Waits `duration`.
    fn sleep(&mut self, duration: Duration);
}

/// The host's clock: [`Instant`] and [`std::thread::sleep`].
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// A clock whose origin is now.
    #[must_use]
    pub fn new() -> Self {
        Self { origin: Instant::now() }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_clock_is_monotonic() {
        let mut clock = SystemClock::new();
        let before = clock.now();
        clock.sleep(Duration::from_millis(1));
        assert!(clock.now() > before);
    }
}

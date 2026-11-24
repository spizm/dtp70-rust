//! The driver's way to the outside: a USB transport and a clock.
//!
//! [`Transport`] and [`Clock`] are everything the driver needs from the host. The link
//! layer is the only code that calls them, so a test or the simulated instrument can
//! stand in for the USB device and for time.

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
    /// Any other failure, with the host's description.
    #[error("USB transfer failed: {0}")]
    Io(String),
}

/// The USB connection to the instrument: whole frames out, packets in.
///
/// An implementation adds nothing to what it is given: no framing, no retry and no
/// zero-length packet after a write whose length is a multiple of 64 bytes.
pub trait Transport {
    /// Writes `frame` to the bulk OUT endpoint 0x01 in **one** transfer and returns the
    /// number of bytes written. The caller never retries: a retry after a partial write
    /// would corrupt the next frame.
    ///
    /// # Errors
    ///
    /// The transfer's failure. A short write may be reported either as
    /// [`TransportError::ShortWrite`] or as `Ok` with fewer bytes than `frame.len()`.
    fn write(&mut self, frame: &[u8], timeout: Duration) -> Result<usize, TransportError>;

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

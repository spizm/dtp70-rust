//! The measurement streams: [`StreamCommand`], the records a stream returns, and their
//! splitting.

use std::time::Duration;

use super::timeout::{
    ALIGNMENT_SCAN_BASE, ALIGNMENT_SCAN_PER_STEP, ROW_SCAN_BASE, ROW_SCAN_TIMEOUT_FACTOR,
    STATIONARY_SCAN_BASE, STATIONARY_SCAN_PER_READING,
};
use super::{AlignmentScan, Mnemonic, Payload, ReadingCount, RowScan, move_payload};
use crate::units::Band;

/// Bytes of a `CS` or `MS` stream record. The first record of a stream is its header.
pub(crate) const MEASUREMENT_RECORD_BYTES: usize = 40;

/// Bytes of an `AS` stream record. `AS` has no header record.
pub(crate) const ALIGNMENT_RECORD_BYTES: usize = 6;

/// A raw `CS` or `MS` record: twenty big-endian 16-bit words (decoded by the spectral
/// layer).
pub type MeasurementRecord = [u8; MEASUREMENT_RECORD_BYTES];

/// A raw `AS` record: u16 count, then X and Y relative to the scan start in 1/`AF` tick.
pub type AlignmentRecord = [u8; ALIGNMENT_RECORD_BYTES];

/// A measurement stream: sent with reply id 0x06 and answered by a start token, one data
/// frame per record and an end token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamCommand {
    /// `CS n`: n readings at the current position, after a header record. The lamp
    /// lights if the lamp mode is on; nothing moves.
    Stationary(ReadingCount),
    /// `MS dx dy`: a reading every 1/`SR` s while the head moves by dx, dy, after a
    /// header record. Moves the head (and the paper for a diagonal row).
    Moving(RowScan),
    /// `AS 540 n dir 0`: one 540 nm reading per step, no header. Moves the head or the
    /// paper, and lights the lamp whatever the lamp mode.
    Alignment(AlignmentScan),
}

impl StreamCommand {
    /// The command's mnemonic.
    #[must_use]
    pub const fn mnemonic(&self) -> Mnemonic {
        match self {
            Self::Stationary(_) => Mnemonic::Cs,
            Self::Moving(_) => Mnemonic::Ms,
            Self::Alignment(_) => Mnemonic::As,
        }
    }

    /// The payload, big endian.
    #[must_use]
    pub fn payload(&self) -> Payload {
        match *self {
            Self::Stationary(count) => Payload::new(count.get().to_be_bytes()),
            Self::Moving(scan) => move_payload(scan.travel()),
            Self::Alignment(scan) => {
                let [wavelength_high, wavelength_low] =
                    Band::ALIGNMENT.wavelength_nm().to_be_bytes();
                let [steps_high, steps_low] = scan.steps().to_be_bytes();
                Payload::new([
                    wavelength_high,
                    wavelength_low,
                    steps_high,
                    steps_low,
                    scan.direction().byte(),
                    AlignmentScan::WHOLE_STEPS,
                ])
            }
        }
    }

    /// The timeout of the whole stream, from the moment it is sent.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        match *self {
            Self::Stationary(count) => STATIONARY_SCAN_BASE
                .saturating_add(STATIONARY_SCAN_PER_READING.saturating_mul(u32::from(count.get()))),
            Self::Moving(scan) => {
                // The factor times the nominal travel time |dx| / speed, to the nanosecond
                // below. The timeout speed is never 0.
                let travel = Duration::from_secs(u64::from(scan.dx().unsigned_abs()))
                    .mul_f64(ROW_SCAN_TIMEOUT_FACTOR)
                    / u32::from(scan.timeout_speed());
                ROW_SCAN_BASE.saturating_add(travel)
            }
            Self::Alignment(scan) => ALIGNMENT_SCAN_BASE
                .saturating_add(ALIGNMENT_SCAN_PER_STEP.saturating_mul(u32::from(scan.steps()))),
        }
    }
}

/// Splits a stream's concatenated data into records of `N` bytes.
///
/// # Errors
///
/// The data's length if it is not a whole number of records.
pub fn split_records<const N: usize>(data: &[u8]) -> Result<Vec<[u8; N]>, usize> {
    let (records, rest) = data.as_chunks::<N>();
    if rest.is_empty() { Ok(records.to_vec()) } else { Err(data.len()) }
}

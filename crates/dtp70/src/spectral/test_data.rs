//! Shared fixtures of the spectral tests.

use crate::protocol::command::MeasurementRecord;

/// Record 0 of the annotated stream in data-formats.md section 2.1 (header: dark offsets
/// -48 -35 -2 -6 -15 -9 0 0 0 -1 6 -1 -3 0 -1 -15, 481 temperature counts, X 32, Y 274).
pub(crate) const HEADER_RECORD: MeasurementRecord = hex_record(
    "ffd0 ffdd fffe fffa fff1 fff7 0000 0000 0000 ffff 0006 ffff fffd 0000 ffff fff1 \
     0000 01e1 0020 0112",
);

/// Record 1 of the same stream (the first reading on the plaque).
pub(crate) const READING_RECORD: MeasurementRecord = hex_record(
    "0896 23f5 28b7 33a7 3eea 3851 40a3 467a 35e3 44cb 437b 46c8 54c4 464d 3bc4 4186 \
     d0d1 020a 0020 0112",
);

/// Twenty hex words, separated by spaces, as a record. Panics on a malformed literal
/// (a test fixture only).
#[allow(clippy::panic, clippy::indexing_slicing, reason = "fixtures are written by hand")]
const fn hex_record(text: &str) -> MeasurementRecord {
    let bytes = text.as_bytes();
    let mut record = [0_u8; 40];
    let mut nibble = 0;
    let mut i = 0;
    while i < bytes.len() {
        let digit = match bytes[i] {
            b'0'..=b'9' => bytes[i] - b'0',
            b'a'..=b'f' => bytes[i] - b'a' + 10,
            b' ' => {
                i += 1;
                continue;
            }
            _ => panic!("not a hex digit"),
        };
        assert!(nibble < 80, "too many digits");
        record[nibble / 2] |= if nibble % 2 == 0 { digit << 4 } else { digit };
        nibble += 1;
        i += 1;
    }
    assert!(nibble == 80, "a record is 80 hex digits");
    record
}

use crate::spectral::calibration::ScanAverage;
use crate::spectral::constants::{
    ChannelWavelengths, CrossTalk, PlaqueReflectance, SpectralConstants,
};
use crate::spectral::lamp_timer::{LampTime, Sample};
use crate::spectral::{PerBand, Reading};

/// Raw `FS` replies at the nominal wavelengths (400.00 to 700.00 nm).
pub(crate) fn nominal_wavelengths_raw() -> [u32; 16] {
    std::array::from_fn(|i| 40_000 + 2_000 * u32::try_from(i).unwrap_or(0))
}

/// The identity matrix as raw cross-talk entries.
pub(crate) fn identity_cross_talk_raw() -> [[i32; 16]; 16] {
    let mut raw = [[0_i32; 16]; 16];
    for (i, row) in raw.iter_mut().enumerate() {
        if let Some(entry) = row.get_mut(i) {
            *entry = 10_000_000;
        }
    }
    raw
}

/// Constants with FS at the nominal wavelengths, LW 0.9 in every channel and the identity
/// as cross-talk matrix, so that the plaque reference is 0.9 in every channel.
#[allow(clippy::unwrap_used, reason = "fixture")]
pub(crate) fn flat_constants() -> SpectralConstants {
    SpectralConstants::new(
        ChannelWavelengths::from_raw(nominal_wavelengths_raw()).unwrap(),
        PlaqueReflectance::from_raw([90_000_000; 16]).unwrap(),
        CrossTalk::from_raw(identity_cross_talk_raw()).unwrap(),
    )
    .unwrap()
}

/// A sample with the same count in every channel.
pub(crate) fn flat_sample(count: i16, side_sensor: u16, lamp_time: f64) -> Sample {
    let mut reading = Reading::from_record(&[0; 40]);
    reading.counts = PerBand::new([count; 16]);
    reading.side_sensor = side_sensor;
    Sample { reading, lamp_time: LampTime::from_units(lamp_time) }
}

/// An average with the same count in every channel.
pub(crate) fn flat_average(count: f64, side_sensor: f64, lamp_time: f64) -> ScanAverage {
    ScanAverage {
        counts: PerBand::new([count; 16]),
        side_sensor,
        lamp_time: LampTime::from_units(lamp_time),
    }
}

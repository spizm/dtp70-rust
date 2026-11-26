//! The 40-byte stream records of `CS` and `MS`.
//!
//! A stream is a header record followed by one record per reading. Both are twenty
//! big-endian 16-bit words. Every 40-byte pattern is a valid record (the words carry no
//! reserved values), so decoding a [`MeasurementRecord`] cannot fail; only a stream with
//! no reading, or bytes of the wrong length, are errors.
//!
//! | Word | Header (record 0) | Reading (records 1 to n) |
//! |---|---|---|
//! | 0 to 15 | each channel's dark offset, counts | channel counts, signed |
//! | 16 | 0 | side sensor (lamp monitor), counts |
//! | 17 | lamp temperature, 0.0625 C per count | lamp timer, 5 ms units |
//! | 18, 19 | head X, Y at the stream start, ticks | head X, Y of this reading, ticks |

use crate::error::MeasurementError;
use crate::protocol::command::{MEASUREMENT_RECORD_BYTES, MeasurementRecord};
use crate::spectral::bands::PerBand;
use crate::units::{Celsius, XTicks, YTicks};

/// The words of a record, in order, as an iterator that never runs dry (a record has
/// twenty words; past the end it yields zero).
struct Words<'a>(std::slice::Iter<'a, [u8; 2]>);

impl<'a> Words<'a> {
    fn new(record: &'a MeasurementRecord) -> Self {
        Self(record.as_chunks::<2>().0.iter())
    }

    fn next_bytes(&mut self) -> [u8; 2] {
        self.0.next().copied().unwrap_or_default()
    }

    fn next_signed(&mut self) -> i16 {
        i16::from_be_bytes(self.next_bytes())
    }

    fn next_unsigned(&mut self) -> u16 {
        u16::from_be_bytes(self.next_bytes())
    }
}

/// The record of a stream's reading: the raw values of one sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    /// Words 0 to 15: the counts of the 16 channels. Signed: a dark channel can read
    /// below zero.
    pub counts: PerBand<i16>,
    /// Word 16: the side sensor (lamp monitor), counts. About 53,400 with the lamp on
    /// and about 490 with it off.
    pub side_sensor: u16,
    /// Word 17: the lamp timer, 5 ms units since the lamp last changed state. 16 bits
    /// wide; [`LampTimer`](crate::spectral::LampTimer) unwraps it.
    pub lamp_timer: u16,
    /// Word 18: the head's X position at this reading.
    pub head_x: XTicks,
    /// Word 19: the paper's Y position at this reading.
    pub head_y: YTicks,
}

impl Reading {
    /// Decodes a record as a reading.
    #[must_use]
    pub fn from_record(record: &MeasurementRecord) -> Self {
        let mut words = Words::new(record);
        let counts = PerBand::from_fn(|_| words.next_signed());
        let side_sensor = words.next_unsigned();
        let lamp_timer = words.next_unsigned();
        let head_x = XTicks::from(words.next_signed());
        let head_y = YTicks::from(words.next_signed());
        Self { counts, side_sensor, lamp_timer, head_x, head_y }
    }

    /// Decodes bytes as a reading.
    ///
    /// # Errors
    ///
    /// [`MeasurementError::RecordLength`] unless there are exactly 40 bytes.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, MeasurementError> {
        record_from_slice(bytes).map(|record| Self::from_record(&record))
    }
}

/// The first record of a stream: the instrument's state when the stream started.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamHeader {
    /// Words 0 to 15: the electronic dark offset of each channel, counts (about -60 to
    /// +6 on the unit). The driver measures its own dark offsets and does not use these.
    pub dark_offsets: PerBand<i16>,
    /// Word 17: the lamp temperature.
    pub lamp_temperature: Celsius,
    /// Word 18: the head's X position when the stream started.
    pub head_x: XTicks,
    /// Word 19: the paper's Y position when the stream started.
    pub head_y: YTicks,
}

impl StreamHeader {
    /// Decodes a record as a header. Word 16, which is 0 in a header, is not examined.
    #[must_use]
    pub fn from_record(record: &MeasurementRecord) -> Self {
        let mut words = Words::new(record);
        let dark_offsets = PerBand::from_fn(|_| words.next_signed());
        let _side_sensor = words.next_unsigned();
        let lamp_temperature = Celsius::from_lamp_count(words.next_unsigned());
        let head_x = XTicks::from(words.next_signed());
        let head_y = YTicks::from(words.next_signed());
        Self { dark_offsets, lamp_temperature, head_x, head_y }
    }

    /// Decodes bytes as a header.
    ///
    /// # Errors
    ///
    /// [`MeasurementError::RecordLength`] unless there are exactly 40 bytes.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, MeasurementError> {
        record_from_slice(bytes).map(|record| Self::from_record(&record))
    }
}

/// The whole of a `CS` or `MS` stream: its header and its readings (at least one when
/// built by [`from_records`](Self::from_records) or [`from_bytes`](Self::from_bytes)).
#[derive(Debug, Clone, PartialEq)]
pub struct MeasurementStream {
    /// Record 0.
    pub header: StreamHeader,
    /// Records 1 to n, in the order the instrument sent them. Never empty when built by
    /// [`from_records`](Self::from_records) or [`from_bytes`](Self::from_bytes); the field
    /// is public, so a value built directly can hold none.
    pub readings: Vec<Reading>,
}

impl MeasurementStream {
    /// Decodes a stream's records: the first is the header, the rest are readings.
    ///
    /// # Errors
    ///
    /// [`MeasurementError::StreamTooShort`] if there are fewer than two records.
    pub fn from_records(records: &[MeasurementRecord]) -> Result<Self, MeasurementError> {
        match records.split_first() {
            Some((header, readings)) if !readings.is_empty() => Ok(Self {
                header: StreamHeader::from_record(header),
                readings: readings.iter().map(Reading::from_record).collect(),
            }),
            _ => Err(MeasurementError::StreamTooShort { records: records.len() }),
        }
    }

    /// Decodes a stream's data, the concatenated records.
    ///
    /// # Errors
    ///
    /// [`MeasurementError::RecordLength`] if the length is not a whole number of records,
    /// else as [`from_records`](Self::from_records).
    pub fn from_bytes(data: &[u8]) -> Result<Self, MeasurementError> {
        let (records, rest) = data.as_chunks::<MEASUREMENT_RECORD_BYTES>();
        if rest.is_empty() {
            Self::from_records(records)
        } else {
            Err(MeasurementError::RecordLength { length: data.len() })
        }
    }
}

fn record_from_slice(bytes: &[u8]) -> Result<MeasurementRecord, MeasurementError> {
    MeasurementRecord::try_from(bytes)
        .map_err(|_| MeasurementError::RecordLength { length: bytes.len() })
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::manual_midpoint,
    reason = "tests"
)]
mod tests {
    use super::*;
    use crate::spectral::test_data::{HEADER_RECORD, READING_RECORD};
    use crate::units::Band;

    #[test]
    fn decodes_the_annotated_reading() {
        // Record 1 of a stream the unit sent on the white plaque.
        let reading = Reading::from_record(&READING_RECORD);
        let counts: Vec<i16> = reading.counts.values().copied().collect();
        assert_eq!(
            counts,
            [
                2198, 9205, 10423, 13223, 16106, 14417, 16547, 18042, 13795, 17611, 17275, 18120,
                21700, 17997, 15300, 16774
            ]
        );
        assert_eq!(reading.side_sensor, 53457);
        assert_eq!(reading.lamp_timer, 522);
        assert_eq!(reading.head_x, XTicks::new(32));
        assert_eq!(reading.head_y, YTicks::new(274));
    }

    #[test]
    fn decodes_the_annotated_header() {
        // Record 0 of the same stream.
        let header = StreamHeader::from_record(&HEADER_RECORD);
        let offsets: Vec<i16> = header.dark_offsets.values().copied().collect();
        assert_eq!(offsets, [-48, -35, -2, -6, -15, -9, 0, 0, 0, -1, 6, -1, -3, 0, -1, -15]);
        // 481 x 0.0625 = 30.0625 C
        assert_eq!(header.lamp_temperature, Celsius(30.0625));
        assert_eq!((header.head_x, header.head_y), (XTicks::new(32), YTicks::new(274)));
    }

    #[test]
    fn every_bit_pattern_decodes() {
        // Hand-made: all ones is -1 counts, side sensor and timer 65535, X and Y -1.
        let reading = Reading::from_record(&[0xFF; 40]);
        assert!(reading.counts.values().all(|&count| count == -1));
        assert_eq!((reading.side_sensor, reading.lamp_timer), (65535, 65535));
        assert_eq!((reading.head_x, reading.head_y), (XTicks::new(-1), YTicks::new(-1)));
        // All zero, and the extremes of the signed words.
        let zero = Reading::from_record(&[0; 40]);
        assert_eq!(zero.counts[Band::ALL[7]], 0);
        let mut record = [0_u8; 40];
        record[..2].copy_from_slice(&i16::MIN.to_be_bytes());
        record[30..32].copy_from_slice(&i16::MAX.to_be_bytes());
        record[36..38].copy_from_slice(&i16::MIN.to_be_bytes());
        let extreme = Reading::from_record(&record);
        assert_eq!(extreme.counts[Band::ALL[0]], i16::MIN);
        assert_eq!(extreme.counts[Band::ALL[15]], i16::MAX);
        assert_eq!(extreme.head_x, XTicks::new(-32768));
        let header = StreamHeader::from_record(&[0xFF; 40]);
        assert_eq!(header.lamp_temperature, Celsius(65535.0 * 0.0625));
    }

    #[test]
    fn wrong_length_is_an_error_not_a_panic() {
        for length in (0..=80).filter(|&length| length != 40) {
            let bytes = vec![0xA5; length];
            assert_eq!(Reading::from_slice(&bytes), Err(MeasurementError::RecordLength { length }));
            assert_eq!(
                StreamHeader::from_slice(&bytes),
                Err(MeasurementError::RecordLength { length })
            );
        }
        assert_eq!(Reading::from_slice(&READING_RECORD), Ok(Reading::from_record(&READING_RECORD)));
        assert_eq!(
            StreamHeader::from_slice(&HEADER_RECORD).unwrap(),
            StreamHeader::from_record(&HEADER_RECORD)
        );
    }

    #[test]
    fn a_stream_is_a_header_and_readings() {
        let stream =
            MeasurementStream::from_records(&[HEADER_RECORD, READING_RECORD, [0; 40]]).unwrap();
        assert_eq!(stream.header, StreamHeader::from_record(&HEADER_RECORD));
        assert_eq!(stream.readings.len(), 2);
        assert_eq!(stream.readings[0].lamp_timer, 522);
    }

    #[test]
    fn a_stream_without_a_reading_is_refused() {
        // Fewer than two records is an error.
        assert_eq!(
            MeasurementStream::from_records(&[]),
            Err(MeasurementError::StreamTooShort { records: 0 })
        );
        assert_eq!(
            MeasurementStream::from_records(&[HEADER_RECORD]),
            Err(MeasurementError::StreamTooShort { records: 1 })
        );
    }

    #[test]
    fn stream_bytes_must_be_whole_records() {
        // A payload that is not a whole number of records is an error.
        let data = [HEADER_RECORD, READING_RECORD, READING_RECORD].concat();
        assert_eq!(MeasurementStream::from_bytes(&data).unwrap().readings.len(), 2);
        assert_eq!(
            MeasurementStream::from_bytes(&data[..119]),
            Err(MeasurementError::RecordLength { length: 119 })
        );
        assert_eq!(
            MeasurementStream::from_bytes(&data[..39]),
            Err(MeasurementError::RecordLength { length: 39 })
        );
        assert_eq!(
            MeasurementStream::from_bytes(&[]),
            Err(MeasurementError::StreamTooShort { records: 0 })
        );
    }
}

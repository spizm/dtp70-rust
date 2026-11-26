//! Alignment-scan records and the edge rule. Pure.
//!
//! The rule works on one channel's raw counts (540 nm), without dark subtraction, in
//! record units (1/`AF` tick from the scan start). The edge position has no aperture or
//! lag correction: the two scan directions report the same edge a constant distance
//! apart, which the forward offset measures.

use std::num::NonZeroU8;

use crate::protocol::command::AlignmentRecord;
use crate::units::{Axis, SubTicks, Ticks};

/// `AF`: the divisor of alignment-scan record positions (8 on the unit). Never 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct AlignmentDivisor(NonZeroU8);

impl AlignmentDivisor {
    /// The divisor from the `AF` reply; `None` for 0.
    #[must_use]
    pub(crate) const fn new(divisor: u8) -> Option<Self> {
        match NonZeroU8::new(divisor) {
            Some(divisor) => Some(Self(divisor)),
            None => None,
        }
    }

    /// The divisor.
    #[must_use]
    pub(crate) const fn get(self) -> u8 {
        self.0.get()
    }

    /// A record position (X or Y, 1/`AF` tick from the scan start) as a position on that
    /// axis, from the scan's start `start` there. Not truncated.
    #[must_use]
    pub(crate) fn to_ticks<A: Axis>(self, start: Ticks<A>, record_position: f64) -> SubTicks<A> {
        SubTicks::new(f64::from(start.get()) + record_position / f64::from(self.get()))
    }
}

/// One record of an alignment scan (`AS`): the 540 nm count at a step, and where the
/// step was relative to the scan start, in 1/`AF` tick. Record `i` (from 0) is stamped
/// with step `i + 1` on the unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) struct AlignmentSample {
    /// The raw 540 nm count, signed as sent.
    pub counts: i16,
    /// X from the scan start, 1/`AF` tick.
    pub x: i16,
    /// Y from the scan start, 1/`AF` tick.
    pub y: i16,
}

impl AlignmentSample {
    /// Decodes a record: i16 count, i16 X, i16 Y, big endian.
    #[must_use]
    pub(crate) const fn decode(record: AlignmentRecord) -> Self {
        let [c0, c1, x0, x1, y0, y1] = record;
        Self {
            counts: i16::from_be_bytes([c0, c1]),
            x: i16::from_be_bytes([x0, x1]),
            y: i16::from_be_bytes([y0, y1]),
        }
    }

    fn level(self) -> i32 {
        i32::from(self.counts)
    }
}

/// Decodes a scan's records.
#[must_use]
pub(crate) fn decode_records(records: &[AlignmentRecord]) -> Vec<AlignmentSample> {
    records.iter().copied().map(AlignmentSample::decode).collect()
}

/// Which crossing of the threshold counts as the edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum EdgeKind {
    /// The first crossing either way from the starting level.
    Any,
    /// After any leading dark run, the first bright to dark crossing.
    Falling,
    /// After any leading bright run, the first dark to bright crossing.
    Rising,
}

/// An edge the rule found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Edge {
    /// X of the crossing, record units (1/`AF` tick from the scan start), interpolated.
    pub x: f64,
    /// Y of the crossing, record units, interpolated.
    pub y: f64,
    /// The threshold, counts.
    pub threshold: i32,
}

/// The edge threshold: (min + max) / 2 of the counts of every record but the last, if
/// the contrast is enough: min <= (2 max) / 3. Both in integer division, truncating.
/// `None` (no edge) for fewer than two records or too little contrast.
#[must_use]
fn edge_threshold(samples: &[AlignmentSample]) -> Option<i32> {
    let (_, body) = samples.split_last()?;
    let min = body.iter().map(|sample| sample.level()).min()?;
    let max = body.iter().map(|sample| sample.level()).max()?;
    if min > (2 * max) / 3 {
        return None;
    }
    // Rounds toward zero, as integer division does.
    Some(min.midpoint(max))
}

/// The first threshold crossing of `kind`, interpolated linearly between the two records
/// around it. `None` (no edge) for fewer than two records, too little contrast, no
/// crossing, or an `Any` scan whose first record is exactly at the threshold (there is
/// no record before it to interpolate with).
#[must_use]
pub(crate) fn find_edge(samples: &[AlignmentSample], kind: EdgeKind) -> Option<Edge> {
    if samples.len() < 2 {
        return None;
    }
    let threshold = edge_threshold(samples)?;
    let level = |index: usize| samples.get(index).map(|sample| sample.level());

    // Skip a leading run of the level the edge kind does not start from.
    let start = match kind {
        EdgeKind::Any => 0,
        EdgeKind::Falling => samples.iter().position(|sample| sample.level() > threshold)?,
        EdgeKind::Rising => samples.iter().position(|sample| sample.level() < threshold)?,
    };

    // Advance to the first record on the other side of the threshold, or at it.
    let first = level(start)?;
    let rest = samples.get(start..)?;
    let crossing = match first.cmp(&threshold) {
        std::cmp::Ordering::Less => {
            start + rest.iter().position(|sample| sample.level() >= threshold)?
        }
        std::cmp::Ordering::Greater => {
            start + rest.iter().position(|sample| sample.level() <= threshold)?
        }
        std::cmp::Ordering::Equal => start,
    };
    let before = crossing.checked_sub(1)?;
    let (Some(after), Some(prior)) = (samples.get(crossing), samples.get(before)) else {
        return None;
    };

    // `prior` is strictly on one side of the threshold and `after` on the other or at
    // it, so their counts differ.
    let weight = f64::from(threshold - prior.level()) / f64::from(after.level() - prior.level());
    Some(Edge {
        x: f64::from(after.x) * weight + f64::from(prior.x) * (1.0 - weight),
        y: f64::from(after.y) * weight + f64::from(prior.y) * (1.0 - weight),
        threshold,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::command::{ALIGNMENT_RECORD_BYTES, split_records};
    use crate::units::{XTicks, YTicks};

    fn samples(counts: impl IntoIterator<Item = i16>) -> Vec<AlignmentSample> {
        counts
            .into_iter()
            .zip(0_i16..)
            .map(|(counts, index)| AlignmentSample { counts, x: 4 * index, y: 0 })
            .collect()
    }

    #[test]
    fn the_rule_on_constructed_records() {
        // Paper 1000 -> bar 100 after record 10, X = 4 x index.
        let mut records = samples((0..40).map(|i| if i <= 10 { 1000 } else { 100 }));
        let edge = find_edge(&records[..20], EdgeKind::Any).unwrap();
        assert_eq!(edge.threshold, 550);
        assert!((edge.x - 4.0 * 10.5).abs() < 1e-9);
        // Linear interpolation: threshold 550 between 1000 and 400.
        records[11].counts = 400;
        let edge = find_edge(&records[..20], EdgeKind::Any).unwrap();
        assert!((edge.x - 4.0 * 10.75).abs() < 1e-9);
        // Contrast: min above 2/3 of max is no edge.
        let records = samples((0..20).map(|i| if i < 10 { 1000 } else { 700 }));
        assert_eq!(find_edge(&records, EdgeKind::Any), None);
        // The last record is not part of min and max.
        let mut last_dark = records;
        last_dark[19].counts = 100;
        assert_eq!(find_edge(&last_dark, EdgeKind::Any), None);
        // EdgeKind::Rising skips a leading bright run, EdgeKind::Falling a leading dark one.
        let records = samples((0..30).map(|i| if (5..20).contains(&i) { 100 } else { 1000 }));
        assert!((find_edge(&records, EdgeKind::Rising).unwrap().x - 4.0 * 19.5).abs() < 1e-9);
        assert!((find_edge(&records, EdgeKind::Falling).unwrap().x - 4.0 * 4.5).abs() < 1e-9);
        // A crossing that never comes back: no edge.
        let records = samples((0..30).map(|i| if i < 5 { 1000 } else { 100 }));
        assert_eq!(find_edge(&records, EdgeKind::Rising), None);
    }

    #[test]
    fn corner_cases() {
        assert_eq!(find_edge(&[], EdgeKind::Any), None);
        assert_eq!(find_edge(&samples([100]), EdgeKind::Any), None);
        assert_eq!(edge_threshold(&samples([100])), None);
        // The first record exactly at the threshold: no record before it.
        let records = samples([550, 1000, 100, 100]);
        assert_eq!(edge_threshold(&records), Some(550));
        assert_eq!(find_edge(&records, EdgeKind::Any), None);
        // A record at the threshold after a run: the crossing is that record (weight 1).
        let records = samples([1000, 1000, 550, 100, 100]);
        let edge = find_edge(&records, EdgeKind::Any).unwrap();
        assert!((edge.x - 8.0).abs() < 1e-12);
        // Integer division truncates toward zero for negative counts too.
        let records = samples([-1, -1, -4, -4]);
        assert_eq!(edge_threshold(&records), Some(-2));
        // Two records: only the first counts toward the contrast, so no edge.
        let records = [
            AlignmentSample { counts: 1000, x: 0, y: 8 },
            AlignmentSample { counts: 0, x: 0, y: 16 },
        ];
        assert_eq!(edge_threshold(&records), None);
        // Three: Y interpolated the same way as X.
        let records = [
            AlignmentSample { counts: 1000, x: 0, y: 8 },
            AlignmentSample { counts: 0, x: 0, y: 16 },
            AlignmentSample { counts: 0, x: 0, y: 24 },
        ];
        let edge = find_edge(&records, EdgeKind::Any).unwrap();
        assert!((edge.y - 12.0).abs() < 1e-12 && edge.x == 0.0);
    }

    #[test]
    fn records_decode_big_endian_and_signed() {
        let record: AlignmentRecord = [0x3A, 0xBF, 0xFF, 0xF8, 0x00, 0x08];
        assert_eq!(
            AlignmentSample::decode(record),
            AlignmentSample { counts: 0x3ABF, x: -8, y: 8 }
        );
        let divisor = AlignmentDivisor::new(8).unwrap();
        assert!((divisor.to_ticks(XTicks::new(360), 468.0).get() - 418.5).abs() < 1e-12);
        assert_eq!(AlignmentDivisor::new(0), None);
    }

    /// A scan recorded on the unit: the records of its fixture in `tests/fixtures/`.
    fn real(name: &str) -> Vec<AlignmentSample> {
        let bytes = match name {
            "as-s2-tb" => include_bytes!("../../tests/fixtures/as-s2-tb.bin").as_slice(),
            "as-s3-tb" => include_bytes!("../../tests/fixtures/as-s3-tb-after-reverse.bin"),
            "as-s4-bt" => include_bytes!("../../tests/fixtures/as-s4-bt.bin"),
            "as-s4-tb" => include_bytes!("../../tests/fixtures/as-s4-tb.bin"),
            "as-s5-rl" => include_bytes!("../../tests/fixtures/as-s5-rl.bin"),
            "as-s5-lr" => include_bytes!("../../tests/fixtures/as-s5-lr.bin"),
            _ => unreachable!(),
        };
        decode_records(&split_records::<ALIGNMENT_RECORD_BYTES>(bytes).unwrap())
    }

    #[test]
    fn the_rule_on_real_scans() {
        // The rule on the scans recorded on the unit, AF 8, against the edges measured on
        // them. Top to bottom from Y 360 over a 4 mm bar: threshold 8270, falling edge at
        // Y 418.5 ticks; the same after a 20 mm reverse feed 0.2 step later; backwards from
        // Y 549 the first edge (the bar's lower one) at 456.18.
        let divisor = AlignmentDivisor::new(8).unwrap();
        let s2 = real("as-s2-tb");
        assert_eq!(s2.len(), 189);
        assert_eq!((s2[0].y, s2[188].y), (8, 1512));
        let edge = find_edge(&s2, EdgeKind::Any).unwrap();
        assert_eq!(edge.threshold, 8270);
        assert!(
            (divisor.to_ticks(YTicks::new(360), edge.y).get() - 418.54).abs() < 0.01,
            "{edge:?}"
        );
        let edge = find_edge(&real("as-s3-tb"), EdgeKind::Any).unwrap();
        assert!(
            (divisor.to_ticks(YTicks::new(360), edge.y).get() - 418.74).abs() < 0.01,
            "{edge:?}"
        );
        let edge = find_edge(&real("as-s4-tb"), EdgeKind::Any).unwrap();
        assert!(
            (divisor.to_ticks(YTicks::new(360), edge.y).get() - 418.75).abs() < 0.01,
            "{edge:?}"
        );
        let backward = real("as-s4-bt");
        assert_eq!(backward[0].y, -8);
        let edge = find_edge(&backward, EdgeKind::Any).unwrap();
        assert!(
            (divisor.to_ticks(YTicks::new(549), edge.y).get() - 456.18).abs() < 0.01,
            "{edge:?}"
        );
        // Right to left from X 325 over two 4 mm bars: the first edge met, 275.20; left
        // to right from X 124: 229.70. Rising from the right is the bars' left edge
        // (258.38); falling from the left is the first bar's left edge (229.70).
        let right_to_left = real("as-s5-rl");
        assert_eq!((right_to_left[0].x, right_to_left[200].x), (-8, -1608));
        let edge = find_edge(&right_to_left, EdgeKind::Any).unwrap();
        assert!(
            (divisor.to_ticks(XTicks::new(325), edge.x).get() - 275.20).abs() < 0.01,
            "{edge:?}"
        );
        let edge = find_edge(&right_to_left, EdgeKind::Rising).unwrap();
        assert!(
            (divisor.to_ticks(XTicks::new(325), edge.x).get() - 258.38).abs() < 0.01,
            "{edge:?}"
        );
        let left_to_right = real("as-s5-lr");
        let edge = find_edge(&left_to_right, EdgeKind::Any).unwrap();
        assert!(
            (divisor.to_ticks(XTicks::new(124), edge.x).get() - 229.70).abs() < 0.01,
            "{edge:?}"
        );
        let edge = find_edge(&left_to_right, EdgeKind::Falling).unwrap();
        assert!(
            (divisor.to_ticks(XTicks::new(124), edge.x).get() - 229.70).abs() < 0.01,
            "{edge:?}"
        );
    }
}

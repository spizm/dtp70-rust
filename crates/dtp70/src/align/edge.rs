//! Alignment-scan records and the edge rule. Pure.
//!
//! The rule works on one channel's raw counts (540 nm), without dark subtraction, on the
//! records' positions from the scan start (sent in 1/`AF` tick, decoded to ticks). The
//! edge position has no aperture or lag correction: the two scan directions report the
//! same edge a constant distance apart, which the forward offset measures.

use std::num::NonZeroU8;

use super::mapping::SubTickPosition;
use crate::protocol::command::{AlignmentRecord, Position};
use crate::units::{Axis, SubTicks, XSubTicks, YSubTicks};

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

    /// A record position (X or Y, 1/`AF` tick from the scan start) in ticks on that axis,
    /// still from the scan start. Not truncated.
    #[must_use]
    pub(crate) fn to_ticks<A: Axis>(self, record_position: i16) -> SubTicks<A> {
        SubTicks::new(f64::from(record_position) / f64::from(self.get()))
    }
}

/// One record of an alignment scan (`AS`): the 540 nm count at a step, and where the
/// step was relative to the scan start (sent in 1/`AF` tick). Record `i` (from 0) is
/// stamped with step `i + 1` on the unit.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct AlignmentSample {
    /// The raw 540 nm count, signed as sent.
    pub counts: i16,
    /// X from the scan start.
    pub x: XSubTicks,
    /// Y from the scan start.
    pub y: YSubTicks,
}

impl AlignmentSample {
    /// Decodes a record: i16 count, i16 X, i16 Y, big endian, the positions in 1/`AF`
    /// tick of `divisor`.
    #[must_use]
    pub(crate) fn decode(record: AlignmentRecord, divisor: AlignmentDivisor) -> Self {
        let [c0, c1, x0, x1, y0, y1] = record;
        Self {
            counts: i16::from_be_bytes([c0, c1]),
            x: divisor.to_ticks(i16::from_be_bytes([x0, x1])),
            y: divisor.to_ticks(i16::from_be_bytes([y0, y1])),
        }
    }

    fn level(self) -> i32 {
        i32::from(self.counts)
    }
}

/// Decodes a scan's records, their positions in 1/`AF` tick of `divisor`.
#[must_use]
pub(crate) fn decode_records(
    records: &[AlignmentRecord],
    divisor: AlignmentDivisor,
) -> Vec<AlignmentSample> {
    records.iter().map(|&record| AlignmentSample::decode(record, divisor)).collect()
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
    /// The first bright to dark crossing of a scan that starts bright (its first record
    /// above the threshold); a scan that starts dark has none. The top edge of a chart
    /// without bars: a scan that starts inside the grid finds no edge rather than one
    /// between two rows.
    FallingFromBright,
}

/// An edge the rule found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Edge {
    /// Where the crossing is, interpolated between two records.
    pub position: SubTickPosition,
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

/// The first threshold crossing of `kind` in the records of a scan that started at
/// `scan_start`, interpolated linearly between the two records around it. `None` (no edge)
/// for fewer than two records, too little contrast, no crossing, or an `Any` scan whose
/// first record is exactly at the threshold (there is no record before it to interpolate
/// with).
#[must_use]
pub(crate) fn find_edge(
    samples: &[AlignmentSample],
    scan_start: Position,
    kind: EdgeKind,
) -> Option<Edge> {
    if samples.len() < 2 {
        return None;
    }
    let threshold = edge_threshold(samples)?;
    let level = |index: usize| samples.get(index).map(|sample| sample.level());

    // Skip a leading run of the level the edge kind does not start from.
    let start = match kind {
        EdgeKind::Any => 0,
        EdgeKind::FallingFromBright => {
            if samples.first()?.level() <= threshold {
                return None;
            }
            0
        }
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
    let between = |after: f64, prior: f64| after * weight + prior * (1.0 - weight);
    let x = XSubTicks::new(between(after.x.get(), prior.x.get()));
    let y = YSubTicks::new(between(after.y.get(), prior.y.get()));
    let position = SubTickPosition {
        x: SubTicks::from(scan_start.x) + x,
        y: SubTicks::from(scan_start.y) + y,
    };
    Some(Edge { position, threshold })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::command::{ALIGNMENT_RECORD_BYTES, split_records};
    use crate::units::{XTicks, YTicks};

    /// A scan from (0, 0).
    const ORIGIN: Position = Position { x: XTicks::ZERO, y: YTicks::ZERO };

    /// A record at `x` and `y` ticks from the scan start.
    fn sample(counts: i16, x: f64, y: f64) -> AlignmentSample {
        AlignmentSample { counts, x: XSubTicks::new(x), y: YSubTicks::new(y) }
    }

    fn samples(counts: impl IntoIterator<Item = i16>) -> Vec<AlignmentSample> {
        counts
            .into_iter()
            .zip(0_i16..)
            .map(|(counts, index)| sample(counts, 4.0 * f64::from(index), 0.0))
            .collect()
    }

    /// The edge of a scan from (0, 0).
    fn edge(samples: &[AlignmentSample], kind: EdgeKind) -> Option<Edge> {
        find_edge(samples, ORIGIN, kind)
    }

    /// The X of the edge of a scan from (0, 0), ticks.
    fn edge_x(samples: &[AlignmentSample], kind: EdgeKind) -> f64 {
        edge(samples, kind).unwrap().position.x.get()
    }

    #[test]
    fn the_rule_on_constructed_records() {
        // Paper 1000 -> bar 100 after record 10, X = 4 x index.
        let mut records = samples((0..40).map(|i| if i <= 10 { 1000 } else { 100 }));
        assert_eq!(edge(&records[..20], EdgeKind::Any).unwrap().threshold, 550);
        assert!((edge_x(&records[..20], EdgeKind::Any) - 4.0 * 10.5).abs() < 1e-9);
        // Linear interpolation: threshold 550 between 1000 and 400.
        records[11].counts = 400;
        assert!((edge_x(&records[..20], EdgeKind::Any) - 4.0 * 10.75).abs() < 1e-9);
        // Contrast: min above 2/3 of max is no edge.
        let records = samples((0..20).map(|i| if i < 10 { 1000 } else { 700 }));
        assert_eq!(edge(&records, EdgeKind::Any), None);
        // The last record is not part of min and max.
        let mut last_dark = records;
        last_dark[19].counts = 100;
        assert_eq!(edge(&last_dark, EdgeKind::Any), None);
        // EdgeKind::Rising skips a leading bright run, EdgeKind::Falling a leading dark one.
        let records = samples((0..30).map(|i| if (5..20).contains(&i) { 100 } else { 1000 }));
        assert!((edge_x(&records, EdgeKind::Rising) - 4.0 * 19.5).abs() < 1e-9);
        assert!((edge_x(&records, EdgeKind::Falling) - 4.0 * 4.5).abs() < 1e-9);
        // A crossing that never comes back: no edge.
        let records = samples((0..30).map(|i| if i < 5 { 1000 } else { 100 }));
        assert_eq!(edge(&records, EdgeKind::Rising), None);
        // FallingFromBright: the first bright to dark crossing of a scan that starts bright,
        // none for one that starts dark.
        assert!((edge_x(&records, EdgeKind::FallingFromBright) - 4.0 * 4.5).abs() < 1e-9);
        let records = samples((0..30).map(|i| if (5..20).contains(&i) { 1000 } else { 100 }));
        assert_eq!(edge(&records, EdgeKind::FallingFromBright), None);
        assert!((edge_x(&records, EdgeKind::Falling) - 4.0 * 19.5).abs() < 1e-9);
    }

    #[test]
    fn corner_cases() {
        assert_eq!(edge(&[], EdgeKind::Any), None);
        assert_eq!(edge(&samples([100]), EdgeKind::Any), None);
        assert_eq!(edge_threshold(&samples([100])), None);
        // The first record exactly at the threshold: no record before it.
        let records = samples([550, 1000, 100, 100]);
        assert_eq!(edge_threshold(&records), Some(550));
        assert_eq!(edge(&records, EdgeKind::Any), None);
        // A record at the threshold after a run: the crossing is that record (weight 1).
        let records = samples([1000, 1000, 550, 100, 100]);
        assert!((edge_x(&records, EdgeKind::Any) - 8.0).abs() < 1e-12);
        // Integer division truncates toward zero for negative counts too.
        let records = samples([-1, -1, -4, -4]);
        assert_eq!(edge_threshold(&records), Some(-2));
        // Two records: only the first counts toward the contrast, so no edge.
        let records = [sample(1000, 0.0, 8.0), sample(0, 0.0, 16.0)];
        assert_eq!(edge_threshold(&records), None);
        // Three: Y interpolated the same way as X; the scan's start added to both.
        let records = [sample(1000, 0.0, 8.0), sample(0, 0.0, 16.0), sample(0, 0.0, 24.0)];
        let start = Position { x: XTicks::new(600), y: YTicks::new(360) };
        let position = find_edge(&records, start, EdgeKind::Any).unwrap().position;
        assert!((position.y.get() - 372.0).abs() < 1e-12 && position.x == XSubTicks::new(600.0));
    }

    #[test]
    fn records_decode_big_endian_and_signed() {
        // Positions in 1/8 tick with AF 8.
        let record: AlignmentRecord = [0x3A, 0xBF, 0xFF, 0xF8, 0x00, 0x08];
        let divisor = AlignmentDivisor::new(8).unwrap();
        assert_eq!(AlignmentSample::decode(record, divisor), sample(0x3ABF, -1.0, 1.0));
        assert_eq!(divisor.to_ticks::<crate::units::AxisX>(468).get(), 58.5);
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
        let divisor = AlignmentDivisor::new(8).unwrap();
        decode_records(&split_records::<ALIGNMENT_RECORD_BYTES>(bytes).unwrap(), divisor)
    }

    #[test]
    fn the_rule_on_real_scans() {
        // The rule on the scans recorded on the unit, AF 8, against the edges measured on
        // them. Top to bottom from Y 360 over a 4 mm bar: threshold 8270, falling edge at
        // Y 418.5 ticks; the same after a 20 mm reverse feed 0.2 step later; backwards from
        // Y 549 the first edge (the bar's lower one) at 456.18.
        let from_y = |y| Position { x: XTicks::ZERO, y: YTicks::new(y) };
        let from_x = |x| Position { x: XTicks::new(x), y: YTicks::ZERO };
        let s2 = real("as-s2-tb");
        assert_eq!(s2.len(), 189);
        assert_eq!((s2[0].y.get(), s2[188].y.get()), (1.0, 189.0));
        let edge = find_edge(&s2, from_y(360), EdgeKind::Any).unwrap();
        assert_eq!(edge.threshold, 8270);
        assert!((edge.position.y.get() - 418.54).abs() < 0.01, "{edge:?}");
        let edge = find_edge(&real("as-s3-tb"), from_y(360), EdgeKind::Any).unwrap();
        assert!((edge.position.y.get() - 418.74).abs() < 0.01, "{edge:?}");
        let edge = find_edge(&real("as-s4-tb"), from_y(360), EdgeKind::Any).unwrap();
        assert!((edge.position.y.get() - 418.75).abs() < 0.01, "{edge:?}");
        let backward = real("as-s4-bt");
        assert_eq!(backward[0].y.get(), -1.0);
        let edge = find_edge(&backward, from_y(549), EdgeKind::Any).unwrap();
        assert!((edge.position.y.get() - 456.18).abs() < 0.01, "{edge:?}");
        // Right to left from X 325 over two 4 mm bars: the first edge met, 275.20; left
        // to right from X 124: 229.70. Rising from the right is the bars' left edge
        // (258.38); falling from the left is the first bar's left edge (229.70).
        let right_to_left = real("as-s5-rl");
        assert_eq!((right_to_left[0].x.get(), right_to_left[200].x.get()), (-1.0, -201.0));
        let edge = find_edge(&right_to_left, from_x(325), EdgeKind::Any).unwrap();
        assert!((edge.position.x.get() - 275.20).abs() < 0.01, "{edge:?}");
        let edge = find_edge(&right_to_left, from_x(325), EdgeKind::Rising).unwrap();
        assert!((edge.position.x.get() - 258.38).abs() < 0.01, "{edge:?}");
        let left_to_right = real("as-s5-lr");
        let edge = find_edge(&left_to_right, from_x(124), EdgeKind::Any).unwrap();
        assert!((edge.position.x.get() - 229.70).abs() < 0.01, "{edge:?}");
        let edge = find_edge(&left_to_right, from_x(124), EdgeKind::Falling).unwrap();
        assert!((edge.position.x.get() - 229.70).abs() < 0.01, "{edge:?}");
    }
}

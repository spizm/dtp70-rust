//! One alignment scan: `AS` from where the head is, the checks on where it stopped and
//! on its records, and the edge rule on what it returned.

use log::debug;

use super::edge::{AlignmentDivisor, AlignmentSample, EdgeKind, decode_records, find_edge};
use super::mapping::{NotFiniteTicks, SubTickPosition};
use crate::error::{AlignmentError, CalibrationError, Error};
use crate::instrument::Instrument;
use crate::mechanism::{HeadPosition, Refusal};
use crate::protocol::command::{AlignmentScan, Mnemonic, Position, ScanDirection};
use crate::transport::{Clock, Transport};
use crate::units::{Axis, Millimetres, ScaleFactors, SubTicks, Ticks, XTicks, YTicks};

/// After an `AS`, the head must have stopped this close to the scan's end, ticks.
const END_TOLERANCE_TICKS: u32 = 2;

/// Some record of an `AS` must reach this, counts; else the lamp is taken to be off.
const DARK_MAX_COUNTS: i32 = 300;

/// The first and last records of an `AS` must lie this close to the scan's start and
/// end, ticks: a check of the record units assumed.
const POSITION_TOLERANCE_TICKS: f64 = 3.0;

/// The records of one alignment scan, and where it started.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ScanRecords {
    samples: Vec<AlignmentSample>,
    start: Position,
}

/// Whether a record's position on one axis, from the scan's start `start` there, lies
/// within [`POSITION_TOLERANCE_TICKS`] of `expected`.
fn record_near<A: Axis>(
    divisor: AlignmentDivisor,
    start: Ticks<A>,
    record: i16,
    expected: Ticks<A>,
) -> bool {
    (divisor.to_ticks(start, f64::from(record)) - SubTicks::from(expected)).get().abs()
        <= POSITION_TOLERANCE_TICKS
}

/// Whether the first record lies near the scan's start and the last near where the
/// head stopped, which confirms the record units assumed: 1/`AF` tick from the start.
pub(super) fn records_fit_scan(
    samples: &[AlignmentSample],
    divisor: AlignmentDivisor,
    start: Position,
    stop: Position,
) -> bool {
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        return true;
    };
    record_near(divisor, start.x, first.x, start.x)
        && record_near(divisor, start.y, first.y, start.y)
        && record_near(divisor, start.x, last.x, stop.x)
        && record_near(divisor, start.y, last.y, stop.y)
}

/// `AS 540 n dir 0` from the current position, which must be known, then `XY`. **Moves
/// the head** (right, left) **or the paper** (forward, backward) by n ticks and lights
/// the lamp. Checks that the head stopped where the scan should take it, that the lamp
/// was on and that the records fit the scan. The scan start is taken from where the head
/// stopped: after a diagonal `MH` it can be a tick from the position recorded.
pub(super) fn alignment_scan<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    divisor: AlignmentDivisor,
    scan: AlignmentScan,
) -> Result<ScanRecords, Error> {
    let HeadPosition::Known { x, y, .. } = instrument.mechanism().position() else {
        return Err(Refusal::PositionUnknown { command: Mnemonic::As }.into());
    };
    let records = instrument.scan_alignment(scan)?;
    let samples = decode_records(&records);
    if samples.len() != usize::from(scan.steps()) {
        debug!(
            "AS n {} dir {} returned {} records",
            scan.steps(),
            scan.direction().byte(),
            samples.len()
        );
    }
    let max_counts = samples.iter().map(|sample| i32::from(sample.counts)).max();
    debug!(
        "AS n {} dir {} from {} {}: {} records, max count {max_counts:?}",
        scan.steps(),
        scan.direction().byte(),
        x.get(),
        y.get(),
        samples.len()
    );

    let expected = Position { x, y }.saturating_add(scan.travel());
    let stop = instrument.head_position()?;
    if stop.x.abs_diff(expected.x) > END_TOLERANCE_TICKS
        || stop.y.abs_diff(expected.y) > END_TOLERANCE_TICKS
    {
        debug!(
            "head at {} {} after AS, expected {} {}: the AS semantics assumed are wrong",
            stop.x.get(),
            stop.y.get(),
            expected.x.get(),
            expected.y.get()
        );
        return Err(AlignmentError::PositionMismatch.into());
    }

    let start = stop.saturating_sub(scan.travel());
    if max_counts.is_some_and(|max| max < DARK_MAX_COUNTS) {
        debug!("every AS count below {DARK_MAX_COUNTS}: lamp off during AS?");
        return Err(CalibrationError::LampReset.into());
    }
    if !records_fit_scan(&samples, divisor, start, stop) {
        debug!(
            "AS record positions don't fit the scan {} {} .. {} {}: the record units \
             assumed are wrong",
            start.x.get(),
            start.y.get(),
            stop.x.get(),
            stop.y.get()
        );
        return Err(AlignmentError::PositionMismatch.into());
    }
    Ok(ScanRecords { samples, start })
}

/// One alignment scan, then the edge rule on its records with `trim_start` dropped at
/// the start and `trim_end` at the end (a scan of no more records than that has no
/// edge). The edge in ticks, not truncated; `None` if there is none. Moves as
/// [`alignment_scan`].
pub(super) fn scan_for_edge<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    divisor: AlignmentDivisor,
    scan: AlignmentScan,
    trim_start: usize,
    trim_end: usize,
    kind: EdgeKind,
) -> Result<Option<SubTickPosition>, Error> {
    let records = alignment_scan(instrument, divisor, scan)?;
    let kept = records.samples.len().checked_sub(trim_start.saturating_add(trim_end));
    let edge = kept
        .filter(|&kept| kept > 0)
        .and_then(|kept| records.samples.get(trim_start..trim_start + kept))
        .and_then(|samples| find_edge(samples, kind));
    Ok(edge.map(|edge| SubTickPosition {
        x: divisor.to_ticks(records.start.x, edge.x),
        y: divisor.to_ticks(records.start.y, edge.y),
    }))
}

/// A scan's length along one instrument axis, mm: an edge window's or a row check's
/// chart length, which the mapping neither rotates nor translates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum AxisLength {
    /// Across the feed; negative: right to left.
    X(Millimetres),
    /// Along the feed; positive: top to bottom.
    Y(Millimetres),
}

/// The direction and step count of a scan over `length`, in whole ticks of `scale`
/// truncated toward zero. `None` for a length under one tick.
///
/// # Errors
///
/// [`NotFiniteTicks`] if the length is not a finite number of ticks.
pub(super) fn scan_direction(
    length: AxisLength,
    scale: &ScaleFactors,
) -> Result<Option<(ScanDirection, u32)>, NotFiniteTicks> {
    let (steps, direction) = match length {
        AxisLength::X(length) => {
            let dx: XTicks = scale.whole_ticks(length)?;
            let direction =
                if dx.is_negative() { ScanDirection::Left } else { ScanDirection::Right };
            (dx.unsigned_abs(), direction)
        }
        AxisLength::Y(length) => {
            let dy: YTicks = scale.whole_ticks(length)?;
            let direction =
                if dy.is_negative() { ScanDirection::Backward } else { ScanDirection::Forward };
            (dy.unsigned_abs(), direction)
        }
    };
    Ok((steps > 0).then_some((direction, steps)))
}

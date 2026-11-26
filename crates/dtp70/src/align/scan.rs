//! One alignment scan: `AS` from where the head is, the checks on where it stopped and
//! on its records, and the edge rule on what it returned.

use log::debug;

use super::edge::{AlignmentDivisor, AlignmentSample, EdgeKind, decode_records, find_edge};
use super::mapping::{InstrumentPoint, TickOffset};
use crate::error::{AlignmentError, CalibrationError, Error};
use crate::instrument::Instrument;
use crate::mechanism::{HeadPosition, Refusal};
use crate::protocol::command::{AlignmentScan, Mnemonic, Position, ScanDirection};
use crate::transport::{Clock, Transport};
use crate::units::{Axis, SubTicks, Ticks, XTicks, YTicks};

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

    let expected = Position { x: x.saturating_add(scan.dx()), y: y.saturating_add(scan.dy()) };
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

    let start =
        Position { x: stop.x.saturating_sub(scan.dx()), y: stop.y.saturating_sub(scan.dy()) };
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
) -> Result<Option<InstrumentPoint>, Error> {
    let records = alignment_scan(instrument, divisor, scan)?;
    let kept = records.samples.len().checked_sub(trim_start.saturating_add(trim_end));
    let edge = kept
        .filter(|&kept| kept > 0)
        .and_then(|kept| records.samples.get(trim_start..trim_start + kept))
        .and_then(|samples| find_edge(samples, kind));
    Ok(edge.map(|edge| InstrumentPoint {
        x: divisor.to_ticks(records.start.x, edge.x),
        y: divisor.to_ticks(records.start.y, edge.y),
    }))
}

/// The direction and step count of a scan over a window with one component zero; X takes
/// precedence. `None` for an empty window.
pub(super) fn scan_direction(window: TickOffset) -> Option<(ScanDirection, u32)> {
    let TickOffset { x: dx, y: dy } = window;
    let steps = dx.unsigned_abs().max(dy.unsigned_abs());
    let direction = if dx.is_positive() {
        ScanDirection::Right
    } else if dx.is_negative() {
        ScanDirection::Left
    } else if dy.is_positive() {
        ScanDirection::Forward
    } else if dy.is_negative() {
        ScanDirection::Backward
    } else {
        return None;
    };
    Some((direction, steps))
}

/// The head's travel over a scan of `steps` ticks in `direction`.
pub(super) fn scan_travel(direction: ScanDirection, steps: u16) -> TickOffset {
    let steps = i32::from(steps);
    let (x, y) = match direction {
        ScanDirection::Right => (steps, 0),
        ScanDirection::Left => (-steps, 0),
        ScanDirection::Forward => (0, steps),
        ScanDirection::Backward => (0, -steps),
    };
    TickOffset { x: XTicks::new(x), y: YTicks::new(y) }
}

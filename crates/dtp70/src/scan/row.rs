//! The pure parts of a row: the head speed rule, the run-up fit at the X travel limits,
//! the check of a row's samples, and the gaps in its readings.

use log::debug;

use crate::align::{ChartMapping, NotFiniteTicks, RUNUP_TICKS};
use crate::chart::{ChartPoint, patch_window};
use crate::error::{AlignmentError, CalibrationError, ChartError, Error};
use crate::mechanism::{MOVE_UNCERTAINTY_TICKS, X_MAX, X_MIN, x_outside_travel_after_move};
use crate::options::Tolerances;
use crate::protocol::command::FormError;
use crate::spectral::Sample;
use crate::units::{HeadSpeed, Millimetres, OutOfRange, ScaleFactors, XTicks, YTicks};

/// Extra reading steps across the patch window, beyond `ExpectedReads + 1`. The patch
/// cutting window is the speed rule's window less one reading step, so without the margin
/// it holds exactly `ExpectedReads` steps and the phase of the readings decides between
/// `ExpectedReads` readings and one fewer. With the margin it holds at least
/// `ExpectedReads` readings whatever the phase, with 0.4 of a step (0.6 mm at `HS 599`) to
/// spare for timing and rotation.
pub(crate) const READ_MARGIN_STEPS: f64 = 0.4;

/// Rounds of run-up shortening before a row is refused.
pub(crate) const RUNUP_FIT_ROUNDS: u32 = 4;

/// A row sample may lie this far off the box of the line the `MS` was asked for, ticks.
pub(crate) const ROW_SAMPLE_TOLERANCE_TICKS: f64 = 2.0;

/// A row sample whose side sensor reads below this was read with the lamp off (it reads
/// about 53,400 with the lamp on and 490 off).
pub(crate) const LAMP_ON_MIN_SIDE_SENSOR: u16 = 10_000;

/// A step between consecutive readings larger than this many expected steps means
/// readings are missing...
pub(crate) const GAP_STEP_FACTOR: f64 = 1.5;

/// ... if it is also larger than one expected step by at least this many ticks
/// (positions are whole ticks).
pub(crate) const GAP_MIN_EXTRA_TICKS: f64 = 2.0;

/// The head speed rule: `ExpectedReads + 1 +` [`READ_MARGIN_STEPS`] reading steps across
/// the patch window ([`patch_window`]), in ticks/s, not truncated. Capped at
/// `max_head_speed` and, as a safety floor of the driver, raised to [`HeadSpeed::MIN`].
///
/// # Errors
///
/// [`ChartError::NoPatchWindow`] if the patch leaves no window, or the sample rate is 0.
pub(crate) fn row_head_speed(
    patch_width: Millimetres,
    tolerances: &Tolerances,
    expected_reads: f64,
    sample_rate: u16,
    scale: &ScaleFactors,
    max_head_speed: HeadSpeed,
) -> Result<f64, ChartError> {
    let window = patch_window(patch_width, tolerances);
    if window.get() <= 0.0 || sample_rate == 0 {
        debug!(
            "dtp70: patch {:.1} mm leaves no window ({:.2} mm) at SR {sample_rate}",
            patch_width.get(),
            window.get()
        );
        return Err(ChartError::NoPatchWindow { patch_width, window });
    }
    let mut speed = window.get() / (expected_reads + 1.0 + READ_MARGIN_STEPS)
        * f64::from(sample_rate)
        / scale.x_mm_per_tick();
    debug!(
        "dtp70: head speed for {:.1} mm patches, {expected_reads} readings: {speed:.1} ticks/s \
         (cap {max_head_speed})",
        patch_width.get()
    );
    let cap = f64::from(max_head_speed.ticks_per_second());
    if speed > cap {
        speed = cap;
    }
    let floor = f64::from(HeadSpeed::MIN.ticks_per_second());
    if speed < floor {
        debug!("dtp70: head speed {speed:.1} raised to {floor} ticks/s");
        speed = floor;
    }
    Ok(speed)
}

/// A rule speed truncated toward zero to whole ticks/s, as it is sent (saturating; NaN
/// gives 0, which [`settable_head_speed`] refuses).
#[expect(clippy::cast_possible_truncation, reason = "a truncating, saturating conversion")]
pub(crate) const fn truncated_speed(speed: f64) -> i64 {
    speed as i64
}

/// The head speed of an `HS` set to `ticks_per_second`, computed or as the instrument
/// reported it.
///
/// # Errors
///
/// [`FormError::OutOfRange`] outside 50..=1000 ticks/s: the allow list refuses such an
/// `HS`, and nothing is sent. The rule keeps its speeds within the range, so this is
/// never expected.
pub(crate) fn settable_head_speed(ticks_per_second: i64) -> Result<HeadSpeed, FormError> {
    let speed = u16::try_from(ticks_per_second).map_err(|_| OutOfRange {
        quantity: "head speed",
        value: ticks_per_second,
        range: "50..=1000 ticks/s",
    });
    speed.and_then(HeadSpeed::new).map_err(FormError::OutOfRange)
}

/// A left to right row as the run-up fit sees it, in chart mm.
#[derive(Debug, Clone, Copy, PartialEq)]
#[expect(clippy::struct_field_names, reason = "the unit suffix the conventions ask for")]
pub(crate) struct RowLine {
    /// Where the row starts (a bar centre), before the run-up.
    pub(crate) start_x_mm: f64,
    /// The row's centre line.
    pub(crate) centre_y_mm: f64,
    /// Bar centre to bar centre, without the run-up.
    pub(crate) length_mm: f64,
}

/// A run-up that fits the X travel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RunUp {
    /// Before the row's start, chart mm.
    pub(crate) runin_mm: f64,
    /// After the row's end, chart mm.
    pub(crate) runout_mm: f64,
    /// Whether the X travel limit shortened it.
    pub(crate) shortened: bool,
}

/// A row whose run-up cannot be fitted into the X travel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NoFit {
    /// Whether a shortening was tried (it is counted all the same).
    pub(crate) shortened: bool,
    /// The head X where the row, with what was left of its run-up, would start.
    pub(crate) start_x: XTicks,
    /// ... and end.
    pub(crate) end_x: XTicks,
}

/// Fits a left to right row and its [`RUNUP_TICKS`] run-up at each end into the X travel
/// (-10 to 940 ticks, narrowed by the tick the move to the row's start may leave). The
/// run-up at the end that would cross a limit is shortened, one correction per round for
/// at most [`RUNUP_FIT_ROUNDS`] rounds, then the fit is tested once more.
///
/// Returns [`NoFit`] if a run-up became negative or the row still does not fit after the
/// last correction.
///
/// # Errors
///
/// [`NotFiniteTicks`] if the row maps to no finite head position.
pub(crate) fn fit_row_runup(
    mapping: &ChartMapping,
    row: RowLine,
) -> Result<Result<RunUp, NoFit>, NotFiniteTicks> {
    let x_mm_per_tick = mapping.scale().x_mm_per_tick();
    let runup_mm = f64::from(RUNUP_TICKS) * x_mm_per_tick;
    let (mut runin_mm, mut runout_mm) = (runup_mm, runup_mm);
    let uncertainty = i32::try_from(MOVE_UNCERTAINTY_TICKS).unwrap_or(0);
    let x_min_after_move = X_MIN.get() + uncertainty;
    let x_max_after_move = X_MAX.get() - uncertainty;
    let mut shortened = false;
    let mut round = 0;
    let (fits, start_x, end_x) = loop {
        let start = mapping
            .chart_to_instrument(ChartPoint::new(row.start_x_mm - runin_mm, row.centre_y_mm))?;
        let (row_dx, _) = mapping.chart_offset_to_instrument(
            Millimetres(row.length_mm + runin_mm + runout_mm),
            Millimetres(0.0),
        )?;
        let start_x = start.x.get();
        let end_x = start_x.saturating_add(row_dx.get());
        if !x_outside_travel_after_move(XTicks::new(start_x))
            && !x_outside_travel_after_move(XTicks::new(end_x))
        {
            break (true, start_x, end_x);
        }
        if round >= RUNUP_FIT_ROUNDS {
            break (false, start_x, end_x);
        }
        if start_x < x_min_after_move {
            runin_mm -= f64::from(x_min_after_move.saturating_sub(start_x)) * x_mm_per_tick;
        } else {
            runout_mm -= f64::from(end_x.saturating_sub(x_max_after_move)) * x_mm_per_tick;
        }
        shortened = true;
        round += 1;
    };
    Ok(if fits && runin_mm >= 0.0 && runout_mm >= 0.0 {
        Ok(RunUp { runin_mm, runout_mm, shortened })
    } else {
        Err(NoFit { shortened, start_x: XTicks::new(start_x), end_x: XTicks::new(end_x) })
    })
}

/// Where a row scan started and the travel it was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RowTravel {
    /// The head's X at the start.
    pub(crate) start_x: XTicks,
    /// The paper's Y at the start.
    pub(crate) start_y: YTicks,
    /// The X travel.
    pub(crate) dx: XTicks,
    /// The Y travel (not 0 on a rotated sheet).
    pub(crate) dy: YTicks,
}

/// The range a row sample may lie in along one axis: the travel from `start`, widened by
/// [`ROW_SAMPLE_TOLERANCE_TICKS`] at each end.
fn sample_range(start: i32, travel: i32) -> (f64, f64) {
    let end = start.saturating_add(travel);
    (
        f64::from(start.min(end)) - ROW_SAMPLE_TOLERANCE_TICKS,
        f64::from(start.max(end)) + ROW_SAMPLE_TOLERANCE_TICKS,
    )
}

/// Checks a row's samples: each must have been read with the lamp on (side sensor) and
/// lie in the box spanned by the line the `MS` was asked for, widened by
/// [`ROW_SAMPLE_TOLERANCE_TICKS`]; and the lamp timer must not have restarted on its own
/// (`unexpected_restarts`).
///
/// # Errors
///
/// [`CalibrationError::LampReset`] for a sample read with the lamp off or a restart of
/// the lamp timer; [`AlignmentError::PositionMismatch`] for a sample off the line.
pub(crate) fn check_row_samples(
    samples: &[Sample],
    travel: RowTravel,
    unexpected_restarts: u32,
) -> Result<(), Error> {
    let (lo_x, hi_x) = sample_range(travel.start_x.get(), travel.dx.get());
    let (lo_y, hi_y) = sample_range(travel.start_y.get(), travel.dy.get());
    for (index, sample) in samples.iter().enumerate() {
        let reading = &sample.reading;
        if reading.side_sensor < LAMP_ON_MIN_SIDE_SENSOR {
            debug!("dtp70: lamp off in row sample {} (side {})", index + 1, reading.side_sensor);
            return Err(CalibrationError::LampReset.into());
        }
        let (x, y) = (f64::from(reading.head_x.get()), f64::from(reading.head_y.get()));
        if x < lo_x || x > hi_x || y < lo_y || y > hi_y {
            debug!(
                "dtp70: row sample {} at {x} {y}, outside {lo_x}..{hi_x} {lo_y}..{hi_y}",
                index + 1
            );
            return Err(AlignmentError::PositionMismatch.into());
        }
    }
    if unexpected_restarts > 0 {
        debug!("dtp70: lamp timer restarted unexpectedly");
        return Err(CalibrationError::LampReset.into());
    }
    Ok(())
}

/// A gap in a row's readings: readings the instrument skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Gap {
    /// The index of the reading after the gap (the one before is `after - 1`).
    pub(crate) after: usize,
    /// About how many readings are missing.
    pub(crate) missing: u32,
}

/// The gaps in a row's readings and what the readings spanned.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RowGaps {
    /// The gaps, in order.
    pub(crate) gaps: Vec<Gap>,
    /// The readings missing, summed over the gaps.
    pub(crate) missing: u32,
    /// The expected X step between readings, ticks: head speed / sample rate.
    pub(crate) step_ticks: f64,
    /// The largest X step seen, ticks.
    pub(crate) largest_step_ticks: u32,
}

/// Looks for readings the instrument skipped in a row scan: consecutive readings lie
/// `head speed / sample rate` ticks apart in X (less while the head speeds up or slows
/// down at the row's ends). A step larger than [`GAP_STEP_FACTOR`] expected steps, and
/// larger than one by at least [`GAP_MIN_EXTRA_TICKS`], is a gap with about `step /
/// expected - 1` readings missing (at least 1).
#[must_use]
pub(crate) fn find_row_gaps(samples: &[Sample], head_speed: u16, sample_rate: u16) -> RowGaps {
    let step_ticks =
        if sample_rate > 0 { f64::from(head_speed) / f64::from(sample_rate) } else { 0.0 };
    let gap_limit_ticks = (GAP_STEP_FACTOR * step_ticks).max(step_ticks + GAP_MIN_EXTRA_TICKS);
    let mut gaps = Vec::new();
    let mut largest_step_ticks = 0;
    for (index, pair) in samples.windows(2).enumerate() {
        let [before, after] = pair else { continue };
        let step = before.reading.head_x.get().abs_diff(after.reading.head_x.get());
        largest_step_ticks = largest_step_ticks.max(step);
        if step_ticks > 0.0 && f64::from(step) > gap_limit_ticks {
            // The ratio is above 1 here; rounding is half away from zero.
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a positive ratio of two tick counts"
            )]
            let rounded = (f64::from(step) / step_ticks).round() as u32;
            gaps.push(Gap { after: index + 1, missing: rounded.saturating_sub(1).max(1) });
        }
    }
    let missing = gaps.iter().map(|gap| gap.missing).fold(0, u32::saturating_add);
    RowGaps { gaps, missing, step_ticks, largest_step_ticks }
}

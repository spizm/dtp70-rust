//! The pure parts of a row: the head speed rule, the run-up fit at the X travel limits,
//! the check of a row's samples, and the gaps in its readings.

use log::debug;

use crate::align::{ChartMapping, NotFiniteTicks, RUNUP};
use crate::chart::{ChartOffset, ChartPoint, no_patch_window, patch_window};
use crate::error::{AlignmentError, CalibrationError, ChartError, Error};
use crate::mechanism::{Setting, x_outside_travel_after_move, x_travel_after_move};
use crate::options::Tolerances;
use crate::protocol::command::{FormError, Position, SampleRate, TickOffset};
use crate::spectral::Sample;
use crate::units::{AxisX, HeadSpeed, Millimetres, ScaleFactors, XSubTicks, XTicks};

/// Extra reading steps across the patch window, beyond `ExpectedReads + 1`. The patch
/// cutting window is the speed rule's window less one reading step, so without the margin
/// it holds exactly `ExpectedReads` steps and the phase of the readings decides between
/// `ExpectedReads` readings and one fewer. With the margin it holds at least
/// `ExpectedReads` readings whatever the phase, with 0.4 of a step (0.6 mm at `HS 599`) to
/// spare for timing and rotation.
const READ_MARGIN_STEPS: f64 = 0.4;

/// Rounds of run-up shortening before a row is refused.
const RUNUP_FIT_ROUNDS: u32 = 4;

/// A row sample may lie this far off the box of the line the `MS` was asked for, ticks.
const ROW_SAMPLE_TOLERANCE_TICKS: f64 = 2.0;

/// A row sample whose side sensor reads below this was read with the lamp off (it reads
/// about 53,400 with the lamp on and 490 off).
const LAMP_ON_MIN_SIDE_SENSOR: u16 = 10_000;

/// A step between consecutive readings larger than this many expected steps means
/// readings are missing...
const GAP_STEP_FACTOR: f64 = 1.5;

/// ... if it is also larger than one expected step by at least this many ticks
/// (positions are whole ticks).
const GAP_MIN_EXTRA: XSubTicks = XSubTicks::new(2.0);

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
    sample_rate: Setting<SampleRate>,
    scale: &ScaleFactors,
    max_head_speed: HeadSpeed,
) -> Result<f64, ChartError> {
    let window = patch_window(patch_width, tolerances);
    let sample_rate = sample_rate.readings_per_second();
    if window.get() <= 0.0 || sample_rate == 0 {
        debug!(
            "patch {:.1} mm leaves no window ({:.2} mm) at SR {sample_rate}",
            patch_width.get(),
            window.get()
        );
        return Err(no_patch_window(patch_width, window));
    }
    // What the head covers in one second, in X ticks: the speed in ticks/s.
    let speed = scale
        .to_ticks::<AxisX>(
            window / (expected_reads + 1.0 + READ_MARGIN_STEPS) * f64::from(sample_rate),
        )
        .get();
    debug!(
        "head speed for {:.1} mm patches, {expected_reads} readings: {speed:.1} ticks/s \
         (cap {max_head_speed})",
        patch_width.get()
    );
    let cap = f64::from(max_head_speed.ticks_per_second());
    let floor = f64::from(HeadSpeed::MIN.ticks_per_second());
    if speed < floor {
        debug!("head speed {speed:.1} raised to {floor} ticks/s");
    }
    // The floor is never above the cap: a HeadSpeed is at least HeadSpeed::MIN.
    Ok(speed.clamp(floor, cap))
}

/// The head travel from one reading of a row scan to the next: `head_speed /
/// sample_rate` X ticks, in mm; 0 at a sample rate of 0.
#[must_use]
pub(crate) fn reading_step(
    scale: &ScaleFactors,
    head_speed: Setting<HeadSpeed>,
    sample_rate: Setting<SampleRate>,
) -> Millimetres {
    let (head_speed, sample_rate) =
        (head_speed.ticks_per_second(), sample_rate.readings_per_second());
    if sample_rate > 0 {
        scale.to_mm(XSubTicks::new(f64::from(head_speed))) / f64::from(sample_rate)
    } else {
        Millimetres::new(0.0)
    }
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
    let speed =
        u16::try_from(ticks_per_second).map_err(|_| HeadSpeed::out_of_range(ticks_per_second));
    speed.and_then(HeadSpeed::new).map_err(FormError::OutOfRange)
}

/// The head speed in force, `speed`, as a speed to set again.
///
/// # Errors
///
/// [`FormError::OutOfRange`] if it is a speed the instrument reported outside 50..=1000
/// ticks/s, as [`settable_head_speed`].
pub(crate) fn settable_speed_in_force(speed: Setting<HeadSpeed>) -> Result<HeadSpeed, FormError> {
    match speed {
        Setting::Known(speed) => Ok(speed),
        Setting::OutOfRange(ticks_per_second) => settable_head_speed(i64::from(ticks_per_second)),
    }
}

/// A left to right row as the run-up fit sees it, in chart mm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RowLine {
    /// Where the row starts (a bar centre), before the run-up.
    pub(crate) start_x: Millimetres,
    /// The row's centre line.
    pub(crate) centre_y: Millimetres,
    /// Bar centre to bar centre, without the run-up.
    pub(crate) length: Millimetres,
}

/// A run-up that fits the X travel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RunUp {
    /// Before the row's start, chart mm.
    pub(crate) runin: Millimetres,
    /// After the row's end, chart mm.
    pub(crate) runout: Millimetres,
    /// Whether the X travel limit shortened it.
    pub(crate) shortened: bool,
}

/// What the run-up fit found for a row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RunUpFit {
    /// The row fits the X travel with this run-up.
    Fits(RunUp),
    /// The row cannot be fitted into the X travel.
    Outside {
        /// Whether a shortening was tried (it is counted all the same).
        shortened: bool,
        /// The head X where the row, with what was left of its run-up, would start.
        start_x: XTicks,
        /// ... and end.
        end_x: XTicks,
    },
}

impl RunUpFit {
    /// Whether the X travel limit shortened the run-up, whether or not the row fits.
    pub(crate) const fn shortened(&self) -> bool {
        match *self {
            Self::Fits(RunUp { shortened, .. }) | Self::Outside { shortened, .. } => shortened,
        }
    }
}

/// Fits a left to right row and its [`RUNUP`] run-up at each end into the X travel
/// (-10 to 940 ticks, narrowed by the tick the move to the row's start may leave). The
/// run-up at the end that would cross a limit is shortened, one correction per round for
/// at most [`RUNUP_FIT_ROUNDS`] rounds, then the fit is tested once more.
///
/// Returns [`RunUpFit::Outside`] if a run-up became negative or the row still does not
/// fit after the last correction.
///
/// # Errors
///
/// [`NotFiniteTicks`] if the row maps to no finite head position.
pub(crate) fn fit_row_runup(
    mapping: &ChartMapping,
    row: RowLine,
) -> Result<RunUpFit, NotFiniteTicks> {
    let scale = mapping.scale();
    let runup = scale.to_mm(RUNUP);
    let (mut runin, mut runout) = (runup, runup);
    let travel = x_travel_after_move();
    let (x_min_after_move, x_max_after_move) = (*travel.start(), *travel.end());
    let mut shortened = false;
    let mut round = 0;
    let (fits, start_x, end_x) = loop {
        let start =
            mapping.to_instrument(ChartPoint::from_xy(row.start_x - runin, row.centre_y))?;
        let row_length = ChartOffset::from_xy(row.length + runin + runout, Millimetres::new(0.0));
        let row_dx = mapping.chart_offset_to_instrument(row_length)?.x;
        let start_x = start.x;
        let end_x = start_x.saturating_add(row_dx);
        if !x_outside_travel_after_move(start_x) && !x_outside_travel_after_move(end_x) {
            break (true, start_x, end_x);
        }
        if round >= RUNUP_FIT_ROUNDS {
            break (false, start_x, end_x);
        }
        if start_x < x_min_after_move {
            runin -= scale.to_mm(x_min_after_move.saturating_sub(start_x));
        } else {
            runout -= scale.to_mm(end_x.saturating_sub(x_max_after_move));
        }
        shortened = true;
        round += 1;
    };
    let zero = Millimetres::new(0.0);
    Ok(if fits && runin >= zero && runout >= zero {
        RunUpFit::Fits(RunUp { runin, runout, shortened })
    } else {
        RunUpFit::Outside { shortened, start_x, end_x }
    })
}

/// Where a row scan started and the travel it was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RowTravel {
    /// The head's X and the paper's Y at the start.
    pub(crate) start: Position,
    /// The travel (its Y not 0 on a rotated sheet).
    pub(crate) travel: TickOffset,
}

/// The range a row sample may lie in along one axis: from `start` to `end`, widened by
/// [`ROW_SAMPLE_TOLERANCE_TICKS`] at each end.
fn sample_range(start: i32, end: i32) -> (f64, f64) {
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
    let (start, end) = (travel.start, travel.start.saturating_add(travel.travel));
    let (lo_x, hi_x) = sample_range(start.x.get(), end.x.get());
    let (lo_y, hi_y) = sample_range(start.y.get(), end.y.get());
    for (index, sample) in samples.iter().enumerate() {
        let reading = &sample.reading;
        if reading.side_sensor < LAMP_ON_MIN_SIDE_SENSOR {
            debug!("lamp off in row sample {} (side {})", index + 1, reading.side_sensor);
            return Err(CalibrationError::LampReset.into());
        }
        let (x, y) = (f64::from(reading.head.x.get()), f64::from(reading.head.y.get()));
        if x < lo_x || x > hi_x || y < lo_y || y > hi_y {
            debug!("row sample {} at {x} {y}, outside {lo_x}..{hi_x} {lo_y}..{hi_y}", index + 1);
            return Err(AlignmentError::PositionMismatch.into());
        }
    }
    if unexpected_restarts > 0 {
        debug!("lamp timer restarted unexpectedly");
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
/// larger than one by at least [`GAP_MIN_EXTRA`], is a gap with about `step /
/// expected - 1` readings missing (at least 1).
#[must_use]
pub(crate) fn find_row_gaps(
    samples: &[Sample],
    head_speed: Setting<HeadSpeed>,
    sample_rate: Setting<SampleRate>,
) -> RowGaps {
    let (head_speed, sample_rate) =
        (head_speed.ticks_per_second(), sample_rate.readings_per_second());
    let step_ticks =
        if sample_rate > 0 { f64::from(head_speed) / f64::from(sample_rate) } else { 0.0 };
    let gap_limit_ticks = (GAP_STEP_FACTOR * step_ticks).max(step_ticks + GAP_MIN_EXTRA.get());
    let mut gaps = Vec::new();
    let mut largest_step_ticks = 0;
    for (index, [before, after]) in samples.array_windows().enumerate() {
        let step = before.reading.head.x.get().abs_diff(after.reading.head.x.get());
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

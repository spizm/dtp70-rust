//! What the tests on the simulated instrument share: an `Instrument` session and its
//! moves, the charts, a `Dtp70` session, the patch error against the sim's truth, and
//! operators.

#![allow(dead_code, reason = "each test file uses part of this")]

use dtp70::protocol::command::{HeadMove, MeasurementRecord, TickOffset};
use dtp70::sim::{Reflectance, SimulatedInstrument, synthetic_patch};
use dtp70::{
    Armed, Band, Chart, ChartAlignment, ChartGrid, ChartOffset, ChartPoint, Dtp70, Instrument,
    Measuring, Operator, Options, SheetAtStart, SheetReading, XTicks, YTicks,
};

/// The driver's `Instrument` on the simulated instrument.
pub(crate) type SimInstrument = Instrument<SimulatedInstrument, SimulatedInstrument>;

/// An `Instrument` session on `sim`, no sheet gripped.
pub(crate) fn session(sim: &SimulatedInstrument) -> SimInstrument {
    sim.instrument(SheetAtStart::NotGripped)
}

/// A sheet gripped, the position read, the chart ceiling at Y 2500.
pub(crate) fn gripped(sim: &SimulatedInstrument) -> SimInstrument {
    let mut instrument = session(sim);
    instrument.grip_sheet().unwrap();
    instrument.head_position().unwrap();
    assert!(instrument.set_y_ceiling(YTicks::new(2500)));
    instrument
}

/// A relative head move of `dx` X ticks and `dy` Y ticks.
pub(crate) fn head_move(dx: i32, dy: i32) -> HeadMove {
    HeadMove::new(TickOffset::new(XTicks::new(dx), YTicks::new(dy))).unwrap()
}

/// Word `index` (big-endian, unsigned) of a measurement record.
pub(crate) fn word(record: &MeasurementRecord, index: usize) -> u16 {
    u16::from_be_bytes([record[2 * index], record[2 * index + 1]])
}

/// A session on the simulated instrument.
pub(crate) type SimDtp70 = Dtp70<SimulatedInstrument, SimulatedInstrument>;

/// The largest difference of a band of a patch from the sim's truth that the device tests
/// accept, in reflectance (0 to 1). A choice of these tests, not a property of the
/// instrument.
pub(crate) const PATCH_TOLERANCE: f64 = 0.003;

/// The Letter calibration sheet's grid, `XY_ORIGIN "-65 165"`, as chartread passes it.
pub(crate) fn letter_grid() -> ChartGrid {
    grid(14, 6, 84, 10.0, -70.0, 160.0)
}

/// A grid of `passes` x `steps` cells of `pitch` mm with `patch_count` real patches, its
/// top-left corner at (`left`, `top`) mm.
pub(crate) fn grid(
    passes: usize,
    steps: usize,
    patch_count: usize,
    pitch: f64,
    left: f64,
    top: f64,
) -> ChartGrid {
    grid_with_pitch(passes, steps, patch_count, ChartOffset::new(pitch, pitch), left, top)
}

/// A grid as [`grid`] with a pitch of its own across (x) and along (y) the feed.
pub(crate) fn grid_with_pitch(
    passes: usize,
    steps: usize,
    patch_count: usize,
    pitch: ChartOffset,
    left: f64,
    top: f64,
) -> ChartGrid {
    let (pitch_x, pitch_y) = (pitch.x.get(), pitch.y.get());
    ChartGrid {
        passes,
        steps,
        patch_count,
        origin: ChartPoint::new(left + pitch_x / 2.0, top + pitch_y / 2.0),
        pass_increment: ChartOffset::new(pitch_x, 0.0),
        pass_offset: ChartOffset::new(0.0, 0.0),
        step_increment: ChartOffset::new(0.0, pitch_y),
    }
}

/// A chart with alignment bars, as the driver's checks take it.
pub(crate) const BARS: ChartAlignment = ChartAlignment::Bars;

/// A session on `sim` with `options`.
pub(crate) fn start(sim: &SimulatedInstrument, options: Options) -> SimDtp70 {
    Dtp70::start(sim.clone(), sim.clone(), options).unwrap()
}

/// The Letter chart, checked for the session.
pub(crate) fn letter(dtp70: &SimDtp70) -> Chart {
    dtp70.check_chart(&letter_grid(), &BARS).unwrap()
}

/// The largest difference of a band of a real patch from the synthetic chart of `shift`.
pub(crate) fn patch_error(reading: &SheetReading, shift: i64) -> f64 {
    patch_error_against(reading, |row, col| synthetic_patch(row, col, shift))
}

/// The largest difference of a band of a real patch from what `printed` says the cell of
/// (row, column) is.
pub(crate) fn patch_error_against(
    reading: &SheetReading,
    printed: impl Fn(usize, usize) -> Reflectance,
) -> f64 {
    reading
        .patches()
        .flat_map(|patch| {
            let truth = printed(patch.row, patch.col);
            Band::ALL.map(|band| (patch.spectrum[band] - truth[band]).abs())
        })
        .fold(0.0, f64::max)
}

/// Asserts that every band of every real patch of `reading` is within [`PATCH_TOLERANCE`]
/// of the synthetic chart of `shift`, and gives the largest difference if not.
#[track_caller]
pub(crate) fn assert_patches_match(reading: &SheetReading, shift: i64) {
    let error = patch_error(reading, shift);
    assert!(error < PATCH_TOLERANCE, "largest patch error {error}, tolerance {PATCH_TOLERANCE}");
}

/// Asserts that the simulated instrument saw nothing the driver must not send and no move
/// beyond the guards.
pub(crate) fn assert_clean(sim: &SimulatedInstrument) {
    assert!(sim.violations().is_empty(), "{:?}", sim.violations());
    assert!(sim.breaches_of_guards().is_empty(), "{:?}", sim.breaches_of_guards());
}

/// The commands sent since frame `from` (0-based index into the recording's commands),
/// as the reference sequence writes them.
pub(crate) fn sent_since(sim: &SimulatedInstrument, from: usize) -> Vec<String> {
    sim.recording().command_texts().into_iter().skip(from).collect()
}

/// The number of commands sent so far.
pub(crate) fn sent_count(sim: &SimulatedInstrument) -> usize {
    sim.recording().commands().count()
}

/// How many of `commands` start with `prefix`.
pub(crate) fn count(commands: &[String], prefix: &str) -> usize {
    commands.iter().filter(|command| command.starts_with(prefix)).count()
}

/// The index of the first of `commands` that starts with `prefix`.
pub(crate) fn find(commands: &[String], prefix: &str) -> Option<usize> {
    commands.iter().position(|command| command.starts_with(prefix))
}

/// An operator scripted for the tests: it triggers after `trigger_after` waits (never if
/// `None`), and aborts at the `abort_at`-th question between the steps of a page.
#[derive(Debug, Default)]
pub(crate) struct TestOperator {
    pub(crate) trigger_after: Option<usize>,
    pub(crate) abort_wait: bool,
    pub(crate) abort_at: Option<usize>,
    pub(crate) armed_calls: usize,
    pub(crate) triggered_calls: usize,
    pub(crate) measuring_calls: usize,
}

impl Operator for TestOperator {
    fn armed(&mut self) -> Armed {
        self.armed_calls += 1;
        if self.abort_wait {
            return Armed::Abort;
        }
        match self.trigger_after {
            Some(waits) if self.armed_calls > waits => Armed::Trigger,
            _ => Armed::Wait,
        }
    }

    fn can_trigger(&self) -> bool {
        self.trigger_after.is_some() || self.abort_wait
    }

    fn triggered(&mut self) {
        self.triggered_calls += 1;
    }

    fn measuring(&mut self) -> Measuring {
        self.measuring_calls += 1;
        match self.abort_at {
            Some(at) if self.measuring_calls >= at => Measuring::Abort,
            _ => Measuring::Continue,
        }
    }
}

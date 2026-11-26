//! The pure parts of the page read: patch cutting as a function of samples and geometry
//! (checked as properties over generated rows, against the golden windows for the same
//! geometries), the head speed rule, the run-up fit, the row sample check and the gap
//! finder.

mod golden;

use golden::{GEOMETRIES, generated_positions, golden_window};

use super::cut::{
    CutPatch, RowSample, RowWindows, SAMPLE_RATIO_MAX, cut_row, find_runs, samples_differ,
};
use super::row::{
    RowLine, RowTravel, RunUpFit, check_row_samples, find_row_gaps, fit_row_runup, row_head_speed,
    settable_head_speed, truncated_speed,
};
use crate::align::{ChartMapping, RUNUP};
use crate::chart::{ChartOffset, ChartPoint};
use crate::error::{AlignmentError, CalibrationError, ChartError, Error};
use crate::mechanism::Setting;
use crate::options::{Tolerance, Tolerances};
use crate::protocol::command::{FormError, Position, SampleRate, TickOffset};
use crate::spectral::{LampTime, PerBand, Reading, Sample, Spectrum};
use crate::test_support::unit_scale;
use crate::units::{Band, HeadSpeed, Millimetres, XTicks, YTicks};

/// A small deterministic generator (xorshift64*), so that the properties are checked over
/// many rows without a dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `lo..hi`.
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * ((self.next() >> 11) as f64 / (1_u64 << 53) as f64)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// A flat spectrum.
fn flat(value: f64) -> Spectrum {
    Spectrum::from(PerBand::new([value; Band::COUNT]))
}

/// A generated row: columns of uniform patches, each `ratio` brighter than the one
/// before (so that neighbours differ), read at a regular step from a random phase. Its
/// geometry is one of the golden row geometries, whose windows are golden
/// ([`golden_window`]).
struct GeneratedRow {
    geometry: usize,
    windows: RowWindows,
    levels: Vec<f64>,
    samples: Vec<RowSample>,
}

fn generated_row(rng: &mut Rng, geometry: usize, left_to_right: bool) -> GeneratedRow {
    let windows = GEOMETRIES[geometry].windows;
    let levels: Vec<f64> =
        (0..windows.columns).map(|column| 0.05 * 1.3_f64.powi(column as i32)).collect();
    // The row runs from the left bar's centre to the right bar's.
    let mut positions = generated_positions(&windows, rng.range(0.0, windows.reading_step.get()));
    if !left_to_right {
        positions.reverse();
    }
    let samples = positions
        .into_iter()
        .map(|x| {
            // The patch under the aperture's centre (the bars read as paper here).
            let column = ((x - windows.grid_left).get() / windows.pitch.get()).floor();
            let level = if column >= 0.0 && (column as usize) < windows.columns {
                levels[column as usize]
            } else {
                0.9
            };
            RowSample { x, reflectance: flat(level) }
        })
        .collect();
    GeneratedRow { geometry, windows, levels, samples }
}

#[test]
fn uniform_patches_are_read_back_exactly_from_their_windows() {
    // Every column of a uniform patch gets the samples strictly inside its window, none
    // trimmed, and their mean is the patch's level, whatever the geometry, the phase and
    // the direction.
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let geometries = GEOMETRIES.len();
    for case in 0..2000 {
        let left_to_right = case % 2 == 0;
        let row = generated_row(&mut rng, (case / 2) % geometries, left_to_right);
        let patches = cut_row(&row.windows, &row.samples);
        assert_eq!(patches.len(), row.windows.columns);
        for (column, patch) in patches.iter().enumerate() {
            let (lo, hi) = golden_window(row.geometry, column, left_to_right);
            let inside = row.samples.iter().filter(|s| lo < s.x.get() && s.x.get() < hi).count();
            // The samples inside a window all see the patch: its edges are at least half
            // the aperture inside it, but the forward offset may shift the window by up
            // to 1 mm, so allow the neighbour's samples there to be trimmed.
            match patch {
                None => assert_eq!(inside, 0, "case {case} column {column}"),
                Some(CutPatch { spectrum, used, trimmed }) => {
                    assert_eq!((*used + *trimmed) as usize, inside, "case {case} column {column}");
                    let level = row.levels[column];
                    for (_, value) in spectrum.by_band() {
                        assert!((value - level).abs() <= 1e-12 * level, "case {case}: {value}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_patch_lies_within_its_samples_and_counts_add_up() {
    // With noisy samples, every band of a patch lies within the band's range over its
    // window's samples (the weights are positive inside the window), and used + trimmed is
    // the number of samples in the window; a column whose window is empty keeps its place.
    let mut rng = Rng(42);
    let geometries = GEOMETRIES.len();
    for case in 0..2000 {
        let left_to_right = rng.below(2) == 0;
        let mut row = generated_row(&mut rng, case % geometries, left_to_right);
        for sample in &mut row.samples {
            let noisy = PerBand::from_fn(|band| sample.reflectance[band] * rng.range(0.85, 1.15));
            sample.reflectance = Spectrum::from(noisy);
        }
        // Empty one column's window now and then.
        let emptied = (rng.below(3) == 0).then(|| rng.below(row.windows.columns));
        if let Some(column) = emptied {
            let (lo, hi) = golden_window(row.geometry, column, left_to_right);
            row.samples.retain(|s| !(lo < s.x.get() && s.x.get() < hi));
        }
        let forward_row =
            row.samples.len() > 1 && row.samples.last().unwrap().x > row.samples.first().unwrap().x;
        let patches = cut_row(&row.windows, &row.samples);
        for (column, patch) in patches.iter().enumerate() {
            let (lo, hi) = golden_window(row.geometry, column, forward_row);
            let inside: Vec<&RowSample> =
                row.samples.iter().filter(|s| lo < s.x.get() && s.x.get() < hi).collect();
            if Some(column) == emptied {
                assert!(patch.is_none(), "case {case}");
            }
            let Some(patch) = patch else {
                assert!(inside.is_empty(), "case {case} column {column}");
                continue;
            };
            assert!(patch.used >= 1);
            assert_eq!((patch.used + patch.trimmed) as usize, inside.len(), "case {case}");
            for band in Band::ALL {
                let values = inside.iter().map(|s| s.reflectance[band]);
                let min = values.clone().fold(f64::INFINITY, f64::min);
                let max = values.fold(f64::NEG_INFINITY, f64::max);
                let value = patch.spectrum[band];
                assert!(min - 1e-12 <= value && value <= max + 1e-12, "case {case}");
            }
        }
    }
}

#[test]
fn the_direction_does_not_matter_without_a_forward_offset() {
    // The same samples in the other order cut into the same patches.
    let mut rng = Rng(7);
    let geometries = GEOMETRIES.len();
    for case in 0..500 {
        let mut row = generated_row(&mut rng, case % geometries, true);
        row.windows.forward_offset = Millimetres::new(0.0);
        let forward = cut_row(&row.windows, &row.samples);
        row.samples.reverse();
        let backward = cut_row(&row.windows, &row.samples);
        for (a, b) in forward.iter().zip(&backward) {
            match (a, b) {
                (None, None) => {}
                (Some(a), Some(b)) => {
                    assert_eq!((a.used, a.trimmed), (b.used, b.trimmed));
                    for ((_, x), (_, y)) in a.spectrum.by_band().zip(b.spectrum.by_band()) {
                        assert!((x - y).abs() <= 1e-12);
                    }
                }
                _ => panic!("{a:?} {b:?}"),
            }
        }
    }
}

#[test]
fn the_forward_offset_shifts_only_left_to_right_windows() {
    let windows = RowWindows {
        grid_left: Millimetres::new(0.0),
        pitch: Millimetres::new(10.0),
        columns: 1,
        reading_step: Millimetres::new(1.0),
        patch_exclusion: Millimetres::new(0.0),
        forward_offset: Millimetres::new(2.0),
    };
    // The window is 2.2 .. 7.8 mm, shifted to 4.2 .. 9.8 on a left to right row.
    let xs = [3.0, 4.0, 5.0, 9.0].map(Millimetres::new);
    let forward = find_runs(&windows, &xs);
    assert_eq!(forward[0].as_ref().unwrap().samples, 2..4);
    let mut reversed = xs;
    reversed.reverse();
    let backward = find_runs(&windows, &reversed);
    assert_eq!(backward[0].as_ref().unwrap().samples, 1..4);
    let run = backward[0].as_ref().unwrap();
    assert!((run.centre.get() - 5.0).abs() < 1e-12 && (run.half_width.get() - 2.8).abs() < 1e-12);
}

#[test]
fn ends_that_see_a_neighbour_are_trimmed() {
    // A run of seven samples whose first two and last one see something else: three
    // trimmed, the four in the middle averaged by their triangular weights.
    let windows = RowWindows {
        grid_left: Millimetres::new(0.0),
        pitch: Millimetres::new(14.0),
        columns: 1,
        reading_step: Millimetres::new(1.0),
        patch_exclusion: Millimetres::new(0.0),
        forward_offset: Millimetres::new(0.0),
    };
    let values = [0.2, 0.3, 0.5, 0.51, 0.5, 0.52, 0.8];
    let samples: Vec<RowSample> = values
        .iter()
        .enumerate()
        .map(|(i, &v)| RowSample {
            x: Millimetres::new(3.0 + 1.3 * i as f64),
            reflectance: flat(v),
        })
        .collect();
    let patch = cut_row(&windows, &samples)[0].unwrap();
    assert_eq!((patch.used, patch.trimmed), (4, 3));
    let run = find_runs(&windows, &samples.iter().map(|s| s.x).collect::<Vec<_>>());
    let run = run[0].as_ref().unwrap();
    let weight = |x: Millimetres| run.half_width.get() - (x.get() - run.centre.get()).abs();
    let (sum, total) = samples[2..6].iter().fold((0.0, 0.0), |(s, t), r| {
        (s + r.reflectance[Band::ALIGNMENT] * weight(r.x), t + weight(r.x))
    });
    assert!((patch.spectrum[Band::ALIGNMENT] - sum / total).abs() < 1e-15);
}

#[test]
fn a_run_where_no_two_agree_keeps_its_middle_sample() {
    let windows = RowWindows {
        grid_left: Millimetres::new(0.0),
        pitch: Millimetres::new(14.0),
        columns: 1,
        reading_step: Millimetres::new(1.0),
        patch_exclusion: Millimetres::new(0.0),
        forward_offset: Millimetres::new(0.0),
    };
    // Each sample 30 % above the one before: four head trims, then back by two.
    let samples: Vec<RowSample> = (0..5)
        .map(|i| RowSample {
            x: Millimetres::new(4.0 + f64::from(i)),
            reflectance: flat(0.1 * 1.3_f64.powi(i)),
        })
        .collect();
    let patch = cut_row(&windows, &samples)[0].unwrap();
    assert_eq!((patch.used, patch.trimmed), (1, 4));
    for ((_, value), (_, middle)) in patch.spectrum.by_band().zip(samples[2].reflectance.by_band())
    {
        assert!((value - middle).abs() < 1e-15);
    }
}

#[test]
fn zero_over_zero_counts_as_the_same() {
    let zero = flat(0.0);
    assert!(!samples_differ(&zero, &zero));
    assert!(samples_differ(&flat(1.0), &flat(1.0 / (SAMPLE_RATIO_MAX + 0.01))));
    assert!(!samples_differ(&flat(1.0), &flat(1.0 / (SAMPLE_RATIO_MAX - 0.01))));
    // No samples: no patch.
    let windows = RowWindows {
        grid_left: Millimetres::new(0.0),
        pitch: Millimetres::new(10.0),
        columns: 3,
        reading_step: Millimetres::new(1.0),
        patch_exclusion: Millimetres::new(0.0),
        forward_offset: Millimetres::new(0.0),
    };
    assert!(cut_row(&windows, &[]).iter().all(Option::is_none));
}

// ---------------------------------------------------------------------------------------
// The head speed rule

/// `SR 100`, the rate the driver sets.
const SR_100: Setting<SampleRate> = Setting::Known(SampleRate::PerSecond100);

/// `HS ticks_per_second` in force.
fn hs(ticks_per_second: u16) -> Setting<HeadSpeed> {
    Setting::Known(HeadSpeed::new(ticks_per_second).unwrap())
}

fn speed(tolerances: &Tolerances, pitch: f64, expected: f64, cap: u16) -> Result<f64, ChartError> {
    row_head_speed(
        Millimetres::new(pitch),
        tolerances,
        expected,
        SR_100,
        &unit_scale(),
        HeadSpeed::new(cap).unwrap(),
    )
}

#[test]
fn a_head_speed_outside_the_allowed_range_is_refused_not_replaced() {
    // An HS outside 50..=1000 is refused as the allow list refuses it, never sent as
    // another speed.
    assert_eq!(settable_head_speed(599), Ok(HeadSpeed::new(599).unwrap()));
    assert_eq!(settable_head_speed(50), Ok(HeadSpeed::MIN));
    for ticks_per_second in [49, 0, -1, 1001, 70_000] {
        assert!(
            matches!(settable_head_speed(ticks_per_second), Err(FormError::OutOfRange(_))),
            "{ticks_per_second}"
        );
    }
    assert_eq!(truncated_speed(f64::NAN), 0);
    assert_eq!(truncated_speed(599.9), 599);
}

#[test]
fn the_head_speed_rule() {
    // 10 mm patches at HS 599; ExpectedReads 5: HS 412; with the cap at 300: 300;
    // ExpectedReads 6 under a cap of 400: 356; 20 mm patches capped at 659, faster with
    // the cap at 1000.
    let mut tolerances = Tolerances::default();
    let speed_of = |t: &Tolerances, pitch, expected, cap| {
        truncated_speed(speed(t, pitch, expected, cap).unwrap())
    };
    assert_eq!(speed_of(&tolerances, 10.0, 3.0, 659), 599);
    assert_eq!(speed_of(&tolerances, 10.0, 5.0, 659), 412);
    assert_eq!(speed_of(&tolerances, 10.0, 5.0, 300), 300);
    assert_eq!(speed_of(&tolerances, 10.0, 6.0, 400), 356);
    assert_eq!(speed_of(&tolerances, 20.0, 3.0, 659), 659);
    assert!(speed_of(&tolerances, 20.0, 3.0, 1000) > 659);
    // The rescan of a 10 mm row: ExpectedReads + 1.
    assert_eq!(speed_of(&tolerances, 10.0, 4.0, 659), 488);
    // The floor.
    assert_eq!(speed_of(&tolerances, 6.0, 50.0, 659), 50);
    // No window: the patch less the aperture and the margins.
    tolerances.set(Tolerance::HeadSlowdown, 5.0).unwrap();
    tolerances.set(Tolerance::PatchExclusion, 5.0).unwrap();
    assert!(matches!(speed(&tolerances, 10.0, 3.0, 659), Err(ChartError::NoPatchWindow { .. })));
    let no_rate = row_head_speed(
        Millimetres::new(10.0),
        &Tolerances::default(),
        3.0,
        Setting::OutOfRange(0),
        &unit_scale(),
        HeadSpeed::DEFAULT_ROW_MAX,
    );
    assert!(matches!(no_rate, Err(ChartError::NoPatchWindow { .. })));
}

// ---------------------------------------------------------------------------------------
// The run-up fit

#[test]
fn the_run_up_fits_or_is_shortened() {
    // The Letter page, nominal: the run-up fits.
    let mapping = ChartMapping::nominal(XTicks::new(32), unit_scale());
    let line = |start_x: f64, length: f64| RowLine {
        start_x: Millimetres::new(start_x),
        centre_y: Millimetres::new(165.0),
        length: Millimetres::new(length),
    };
    let fits = |line: RowLine| match fit_row_runup(&mapping, line).unwrap() {
        RunUpFit::Fits(runup) => runup,
        outside @ RunUpFit::Outside { .. } => panic!("{outside:?}"),
    };
    let fit = fits(line(-75.0, 150.0));
    let runup = unit_scale().to_mm(RUNUP);
    assert_eq!((fit.runin, fit.runout, fit.shortened), (runup, runup, false));
    // 18 columns centred on the sheet: the run-out is shortened to fit X 939.
    let fit = fits(line(-95.0, 190.0));
    assert!(fit.shortened && fit.runin == runup && fit.runout < runup);
    let start = mapping.to_instrument(ChartPoint::new(-95.0 - fit.runin.get(), 165.0)).unwrap();
    let dx = mapping
        .chart_offset_to_instrument(ChartOffset::new(
            190.0 + fit.runin.get() + fit.runout.get(),
            0.0,
        ))
        .unwrap()
        .x;
    assert!(start.x.get() + dx.get() <= 939);
    // A row longer than the travel does not fit at all.
    let no_fit = fit_row_runup(&mapping, line(-110.0, 240.0)).unwrap();
    assert!(matches!(no_fit, RunUpFit::Outside { shortened: true, .. }));
    assert!(no_fit.shortened());
}

// ---------------------------------------------------------------------------------------
// The row samples and the gaps

fn sample(x: i32, y: i32, side_sensor: u16) -> Sample {
    Sample {
        reading: Reading {
            counts: PerBand::new([1000; Band::COUNT]),
            side_sensor,
            lamp_timer: 0,
            head: Position { x: XTicks::new(x), y: YTicks::new(y) },
        },
        lamp_time: LampTime::from_units(0.0),
    }
}

#[test]
fn row_samples_must_be_lit_and_on_the_line() {
    let travel = RowTravel {
        start: Position { x: XTicks::new(150), y: YTicks::new(1000) },
        travel: TickOffset::new(XTicks::new(-100), YTicks::new(3)),
    };
    let on_line = [sample(150, 1000, 53_400), sample(48, 1005, 53_400)];
    assert_eq!(check_row_samples(&on_line, travel, 0), Ok(()));
    let off_line = [sample(150, 1000, 53_400), sample(47, 1000, 53_400)];
    assert_eq!(
        check_row_samples(&off_line, travel, 0),
        Err(Error::Alignment(AlignmentError::PositionMismatch))
    );
    let dark = [sample(150, 1000, 490)];
    assert_eq!(
        check_row_samples(&dark, travel, 0),
        Err(Error::Calibration(CalibrationError::LampReset))
    );
    assert_eq!(
        check_row_samples(&on_line, travel, 1),
        Err(Error::Calibration(CalibrationError::LampReset))
    );
}

#[test]
fn gaps_in_the_readings() {
    // HS 599, SR 100: 5.99 ticks per reading; a step above 8.985 ticks is a gap.
    let xs = [100, 106, 112, 118, 136, 142, 151, 157];
    let samples: Vec<Sample> = xs.iter().map(|&x| sample(x, 0, 53_400)).collect();
    let gaps = find_row_gaps(&samples, hs(599), SR_100);
    // 18 ticks: about 2 missing; 9 ticks: 1.
    assert_eq!(
        gaps.gaps.iter().map(|gap| (gap.after, gap.missing)).collect::<Vec<_>>(),
        [(4, 2), (6, 1)]
    );
    assert_eq!((gaps.missing, gaps.largest_step_ticks), (3, 18));
    // Slow rows: the limit is at least one step plus 2 ticks.
    let samples: Vec<Sample> = [0, 1, 3, 4].iter().map(|&x| sample(x, 0, 53_400)).collect();
    assert_eq!(find_row_gaps(&samples, hs(100), SR_100).missing, 0);
    let samples: Vec<Sample> = [0, 1, 5].iter().map(|&x| sample(x, 0, 53_400)).collect();
    assert_eq!(find_row_gaps(&samples, hs(100), SR_100).missing, 3);
    assert_eq!(find_row_gaps(&samples, hs(100), Setting::OutOfRange(0)).missing, 0);
}

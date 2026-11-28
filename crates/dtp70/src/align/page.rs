//! The page alignment, once per page: the nominal mapping from the plaque, `AF`, then the
//! search for the marks' top edges, the rigid fit and the left mark's outer edge. On a
//! chart without bars the marks are patches of the first row and the outer edge is the
//! grid's left edge (`chart::patches`).

use log::{debug, info};

use super::edge::{AlignmentDivisor, EdgeKind};
use super::mapping::{ChartMapping, SubTickPosition};
use super::scan::AxisLength;
use super::window::{EdgeScan, EdgeWindow, WindowScan, scan_edge_window};
use crate::chart::{Chart, ChartOffset, ChartPoint};
use crate::error::{AlignmentError, Error};
use crate::instrument::Instrument;
use crate::mechanism::MAX_SKEW;
use crate::operator::Operator;
use crate::options::Tolerances;
use crate::protocol::command::Location;
use crate::session::check_abort;
use crate::transport::{Clock, Transport};
use crate::units::{Millimetres, ScaleFactors, XTicks};

/// The X positions the top-edge search tries per pass, in probe steps from the mark's
/// centre.
const TOP_EDGE_PROBE_MULTIPLES: [f64; 8] = [0.0, 1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 4.0];

/// Passes of the top-edge search (the 20 mm window, then 40 mm); the window is doubled
/// after each. On an empty feeder the 16 scans take about 14 s from the grip to the `EP`.
const TOP_EDGE_SEARCH_PASSES: usize = 2;

/// The nominal mapping of the page: `ML 01` moves the head to the white plaque, `XY`
/// reads its X, and the chart is taken to sit where a centred sheet puts it (the centre
/// line 122 mm right of the plaque, the leading edge at Y 0, no rotation). **Moves the
/// head** (X only). `scale` is the instrument's `SF`.
///
/// # Errors
///
/// The `ML` or `XY` error.
pub(crate) fn nominal_mapping<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    scale: ScaleFactors,
) -> Result<ChartMapping, Error> {
    instrument.move_to_location(Location::Plaque)?;
    let plaque = instrument.head_position()?;
    let mapping = ChartMapping::nominal(plaque.x, scale);
    debug!("plaque X {}, nominal dX {:.3} mm", plaque.x.get(), mapping.offset().x.get());
    Ok(mapping)
}

/// `AF`: the divisor of alignment-scan record positions. A query; read once per session
/// (the caller keeps it).
///
/// # Errors
///
/// [`AlignmentError::NoAlignmentDivisor`] for an `AF` of 0; the query's error.
pub(crate) fn read_alignment_divisor<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<AlignmentDivisor, Error> {
    let divisor = instrument.alignment_divisor()?;
    debug!("AF {divisor}");
    AlignmentDivisor::new(divisor).ok_or_else(|| AlignmentError::NoAlignmentDivisor.into())
}

/// The top-edge search of the page alignment: what it scans with, and the window, which
/// grows over the searches of both marks.
#[derive(Debug)]
pub(super) struct TopEdgeSearch<'a> {
    /// `AF`.
    pub(super) divisor: AlignmentDivisor,
    /// The mapping the windows are placed with: the nominal one.
    pub(super) mapping: &'a ChartMapping,
    /// The chart y the windows are centred on: the top line of the marks.
    pub(super) top_y: Millimetres,
    /// The window's height: doubled after each pass and kept for the page.
    pub(super) window: Millimetres,
    /// The edge rule.
    pub(super) kind: EdgeKind,
}

/// The X positions the top-edge search for a bar's mark tries, in order: `centre_x + k
/// probe_step`, k = 0, +1, -1, +2, -2, +3, -3, +4.
pub(super) fn bar_probes(centre_x: Millimetres, probe_step: Millimetres) -> Vec<Millimetres> {
    TOP_EDGE_PROBE_MULTIPLES.iter().map(|&multiple| centre_x + probe_step * multiple).collect()
}

impl TopEdgeSearch<'_> {
    /// The search for one mark: scans top to bottom over the window centred on the top
    /// line at each of `probes` (chart x) in turn, then at each again with the window
    /// doubled. A window outside the limits is skipped, nothing sent. A pending abort is
    /// checked after each position without an edge. **Moves the head and the paper**
    /// (forward and back).
    ///
    /// Returns the edge in ticks with the probe it was found at, and the number of
    /// positions scanned.
    pub(super) fn search<T: Transport, C: Clock>(
        &mut self,
        instrument: &mut Instrument<T, C>,
        operator: &mut impl Operator,
        probes: &[Millimetres],
    ) -> (Result<(SubTickPosition, Millimetres), Error>, u32) {
        let mut scans = 0_u32;
        let mut last_refusal = None;
        let mut any_tried = false;
        for _ in 0..TOP_EDGE_SEARCH_PASSES {
            for &probe_x in probes {
                let window = EdgeWindow {
                    centre: ChartPoint::from_xy(probe_x, self.top_y),
                    length: AxisLength::Y(self.window),
                    scan: EdgeScan::Single(self.kind),
                };
                let outcome = scan_edge_window(instrument, self.divisor, self.mapping, window);
                if matches!(outcome, Ok(WindowScan::Scanned(_) | WindowScan::Pair { .. })) {
                    scans += 1;
                }
                match outcome {
                    Ok(WindowScan::OutsideLimits(error)) => {
                        last_refusal = Some(error);
                        continue;
                    }
                    Ok(WindowScan::Scanned(Some(edge))) => {
                        debug!(
                            "top edge at x {:.2} mm (window {:.0} mm): {:.2} {:.2} ticks",
                            probe_x.get(),
                            self.window.get(),
                            edge.x.get(),
                            edge.y.get()
                        );
                        return (Ok((edge, probe_x)), scans);
                    }
                    // The top edges are never searched with the pair.
                    Ok(
                        WindowScan::Scanned(None) | WindowScan::NoEdge | WindowScan::Pair { .. },
                    ) => {
                        any_tried = true;
                    }
                    // Only a command sent fails: the window was tried.
                    Err(error) => return (Err(error), scans + 1),
                }
                debug!(
                    "no top edge at x {:.2} mm (window {:.0} mm)",
                    probe_x.get(),
                    self.window.get()
                );
                if let Err(abort) = check_abort(instrument, operator) {
                    return (Err(abort.into()), scans);
                }
            }
            self.window = self.window * 2.0;
        }
        let error = match last_refusal {
            Some(refusal) if !any_tried => refusal.into(),
            _ => AlignmentError::NoEdge.into(),
        };
        (Err(error), scans)
    }
}

/// Where the page alignment found the chart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChartLocation {
    /// The mapping from chart mm to ticks: rotation and translation.
    pub mapping: ChartMapping,
    /// The forward offset, measured at the left mark's outer edge: how much further right
    /// a left to right scan sees an edge than a right to left one (the left to right edge
    /// less the right to left edge, about 0.8 mm on the unit).
    pub forward_offset: Millimetres,
}

/// What the page alignment did, recorded as it goes, so that a failed alignment still
/// says how far it got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct AlignmentProgress {
    /// The `AS` scans sent to find the left and the right mark's top edge.
    pub top_edge_scans: [u32; 2],
    /// The run-out of the forward-offset pair, once the pair was started.
    pub forward_offset_runout: Option<XTicks>,
}

/// The page alignment's outcome: where the chart is, or the error, and what was done.
#[derive(Debug)]
pub(crate) struct ChartSearch {
    /// What the alignment did, whether or not it succeeded.
    pub progress: AlignmentProgress,
    /// Where the chart is, or why it was not found.
    pub location: Result<ChartLocation, Error>,
}

/// Where the rigid fit puts the two top edges along the top line.
#[derive(Debug, Clone, Copy, PartialEq)]
enum FitAt {
    /// At the centres of the two marks, chart x (left, right), wherever the probe was.
    MarkCentres(Millimetres, Millimetres),
    /// At the probe each edge was found at.
    Probes,
}

/// Where the page alignment looks for the chart's marks, and how.
#[derive(Debug, Clone, PartialEq)]
struct PageMarks {
    /// The top-edge probes of the left and the right mark, chart x, in the order tried.
    probes: [Vec<Millimetres>; 2],
    /// The edge rule of the top-edge scans.
    top_edge: EdgeKind,
    /// Where the fit puts the top edges.
    fit_at: FitAt,
    /// Where the X origin's edge is expected: the left mark's outer edge at its vertical
    /// middle, or the grid's left edge at row 0's centre line.
    x_edge: ChartPoint,
}

impl PageMarks {
    /// The marks of `chart`: its bars' first segments, or the patches the chart's plan
    /// chose.
    fn of(chart: &Chart) -> Self {
        let mark_width = chart.pitch_x();
        let x_edge =
            ChartPoint::from_xy(chart.x_reference_edge(), chart.top_y() + chart.pitch_y() / 2.0);
        match chart.patch_plan() {
            None => {
                let left_centre = chart.left_bar_outer_x() + mark_width / 2.0;
                let right_centre = chart.right_bar_inner_x() + mark_width / 2.0;
                // The first probe of each mark moves toward the grid.
                Self {
                    probes: [
                        bar_probes(left_centre, mark_width / 2.0),
                        bar_probes(right_centre, -mark_width / 2.0),
                    ],
                    top_edge: EdgeKind::Any,
                    fit_at: FitAt::MarkCentres(left_centre, right_centre),
                    x_edge,
                }
            }
            // The probes the plan chose have a lighter cell below them, which is what
            // makes FallingFromBright find no edge in a scan that starts inside the grid.
            Some(plan) => {
                let at = |columns: &[usize]| -> Vec<Millimetres> {
                    columns.iter().map(|&col| chart.column_centre_x(col)).collect()
                };
                Self {
                    probes: [at(&plan.left_probes), at(&plan.right_probes)],
                    top_edge: EdgeKind::FallingFromBright,
                    fit_at: FitAt::Probes,
                    x_edge,
                }
            }
        }
    }
}

/// The page alignment, once per page: locates the chart from the first (black) segments
/// of its two bars, the marks (on a chart without bars, from dark patches of its first
/// row and the grid's left edge). Starting from `nominal` ([`nominal_mapping`]):
///
/// 1. the top edge of the left mark, then of the right mark (the paper is fed back to
///    above the top line first), each scanned top to bottom over a window of
///    2 x `PatchLocation` at up to 8 X positions across the mark, then at 8 more with
///    the window doubled (a window outside the limits is skipped, nothing sent);
/// 2. the rigid fit of the marks' centres on the top line to the two edges, and the
///    rotation limit [`MAX_SKEW`];
/// 3. a pending abort;
/// 4. the left mark's outer edge, over a right to left window of 2 x `PatchOffset` at
///    the mark's vertical middle, scanned both ways: its right to left position,
///    truncated to whole ticks, sets the X origin, and the difference between the two
///    directions is the forward offset.
///
/// **Moves the head and the paper** (forward and back) and lights the lamp. Needs a
/// gripped sheet, reverse moves allowed and the chart's Y ceiling set.
///
/// # Errors
///
/// [`AlignmentError::NoEdge`] if a mark's top edge is not found;
/// [`AlignmentError::EdgeWindowOutsideLimits`] if every window of a search, or the outer
/// edge's window, lies outside the limits (nothing sent for them);
/// [`AlignmentError::AlignmentFailed`] if the fit fails;
/// [`AlignmentError::SkewTooLarge`]; [`AlignmentError::MarkNotFound`] if the outer edge
/// is not found; [`AlignmentError::ForwardOffsetImplausible`];
/// [`AlignmentError::PositionMismatch`] or
/// [`CalibrationError::LampReset`](crate::error::CalibrationError::LampReset) from a scan;
/// [`Error::Aborted`]; a command's error.
pub(crate) fn locate_chart<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    operator: &mut impl Operator,
    chart: &Chart,
    nominal: ChartMapping,
    divisor: AlignmentDivisor,
    tolerances: &Tolerances,
) -> ChartSearch {
    let mut progress = AlignmentProgress::default();
    let location = locate_chart_recording(
        instrument,
        operator,
        chart,
        nominal,
        divisor,
        tolerances,
        &mut progress,
    );
    ChartSearch { progress, location }
}

/// [`locate_chart`], recording in `progress` as it goes.
fn locate_chart_recording<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    operator: &mut impl Operator,
    chart: &Chart,
    nominal: ChartMapping,
    divisor: AlignmentDivisor,
    tolerances: &Tolerances,
    progress: &mut AlignmentProgress,
) -> Result<ChartLocation, Error> {
    info!(" Locating the chart{}", if chart.has_bars() { "" } else { " (no bars: patch edges)" });
    let top_y = chart.top_y();
    let marks = PageMarks::of(chart);
    let [left_probes, right_probes] = &marks.probes;
    let mut search = TopEdgeSearch {
        divisor,
        mapping: &nominal,
        top_y,
        window: tolerances.patch_location() * 2.0,
        kind: marks.top_edge,
    };

    // 1. The top edges.
    let (left, scans) = search.search(instrument, operator, left_probes);
    progress.top_edge_scans[0] = scans;
    let (left, left_probe) = log_scans(left, progress.top_edge_scans)?;
    let (right, scans) = search.search(instrument, operator, right_probes);
    progress.top_edge_scans[1] = scans;
    let (right, right_probe) = log_scans(right, progress.top_edge_scans)?;

    // 2. The fit and the rotation limit.
    let (left_fit_x, right_fit_x) = match marks.fit_at {
        FitAt::MarkCentres(left_centre, right_centre) => (left_centre, right_centre),
        FitAt::Probes => (left_probe, right_probe),
    };
    let mut mapping = ChartMapping::fit(
        nominal.scale(),
        ChartPoint::from_xy(left_fit_x, top_y),
        ChartPoint::from_xy(right_fit_x, top_y),
        left,
        right,
    )
    .ok_or_else(|| {
        debug!("the mark-to-head mapping fit failed (zero distance between the marks)");
        Error::from(AlignmentError::AlignmentFailed)
    })?;
    let rotation = mapping.rotation();
    debug!(
        "rotation fit: dX {:.3} dY {:.3} dA {:.4} deg",
        mapping.offset().x.get(),
        mapping.offset().y.get(),
        rotation.degrees()
    );
    if rotation.degrees().abs() > MAX_SKEW.degrees() {
        debug!("sheet rotated {:.2} degrees, more than {}", rotation.degrees(), MAX_SKEW.degrees());
        return Err(AlignmentError::SkewTooLarge { rotation, limit: MAX_SKEW }.into());
    }

    // 3. A pending abort.
    check_abort(instrument, operator)?;

    // 4. The outer edge of the left mark (the grid's left edge): the X origin and the
    // forward offset.
    let left_mark_x = marks.x_edge.x;
    let window = EdgeWindow {
        centre: marks.x_edge,
        length: AxisLength::X(tolerances.patch_offset() * -2.0),
        scan: EdgeScan::ForwardOffsetPair,
    };
    let (edge, forward_offset) = match scan_edge_window(instrument, divisor, &mapping, window)? {
        WindowScan::Pair { runout, result } => {
            progress.forward_offset_runout = Some(runout);
            result?.ok_or(AlignmentError::MarkNotFound)?
        }
        // Only a window too narrow to scan right to left is scanned without the pair;
        // the tolerances' ranges make that impossible.
        WindowScan::Scanned(_) | WindowScan::NoEdge => {
            return Err(AlignmentError::MarkNotFound.into());
        }
        WindowScan::OutsideLimits(error) => return Err(error.into()),
    };
    let edge = mapping.to_chart(edge.trunc()?);
    mapping = mapping.shifted(ChartOffset::from_xy(left_mark_x - edge.x, Millimetres::new(0.0)));
    debug!(
        "left mark outer edge at {:.3} mm, expected {:.3}: dX {:.3}",
        edge.x.get(),
        left_mark_x.get(),
        mapping.offset().x.get()
    );
    info!(
        " Chart found: dX {:.3} dY {:.3} mm, rotation {:.4} degrees, forward offset {:.3} mm",
        mapping.offset().x.get(),
        mapping.offset().y.get(),
        mapping.rotation().degrees(),
        forward_offset.get()
    );
    Ok(ChartLocation { mapping, forward_offset })
}

/// Logs the scans sent for the top edges when a search fails.
fn log_scans<V>(result: Result<V, Error>, scans: [u32; 2]) -> Result<V, Error> {
    if result.is_err() {
        debug!("top edge scans sent: {} + {}", scans[0], scans[1]);
    }
    result
}

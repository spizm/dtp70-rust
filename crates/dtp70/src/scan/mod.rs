//! The page read: the row head speed, the rows in alternating directions, the alignment
//! between rows, the mid-page recalibrations, the rescans and the cutting of rows into
//! patches.
//!
//! A page is read in these steps ([`read_page`]):
//!
//! 1. `HS 1000` for the page's moves and alignment scans (an earlier page left its row
//!    speed);
//! 2. the nominal origin (`ML 01`, `XY`) and `AF`, once per session;
//! 3. the page alignment ([`locate_chart`]): the top edges of both marks give the
//!    rotation and translation, the left mark's outer edge the X origin and the forward
//!    offset (on a chart without bars, dark patches of the first row and the grid's left
//!    edge);
//! 4. the row head speed (`HS v`, [`row::row_head_speed`]);
//! 5. the rows, alternately left to right and right to left. Row 0 starts with `ML 00`
//!    and the full calibration. Before every later row the Y offset is measured again on
//!    a bar (without bars, across a boundary between two patches), before every even row
//!    the X offset too (where the chart's plan says so). A left to right row gets a 61 tick
//!    run-up at both ends. Each row is one moving scan (`MS`), checked and cut into
//!    patches; a row with a real patch that got no reading is scanned again more slowly
//!    (if [`Options::rescan_rows`]). After every second row except the last, a mid-page
//!    update if its interval has passed;
//! 6. on an error: the button hold waited out, the LED red (not for a user abort), the
//!    lamp off and the sheet ejected ([`abandon_page`]).
//!
//! A pending abort is checked after `AF`, after the alignment, before every row and after
//! every row, and inside the alignment and the calibrations. The read **moves the head
//! and the paper** (forward and back), lights the lamp and sets `HS`. On success the sheet
//! stays gripped with the lamp on, for the release.
//!
//! Never run on the instrument: the full calibration after a lamp-off event; the
//! cool-down wait.

mod cut;
mod reading;
mod row;
#[cfg(test)]
#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "test data and expectations: casts of small, known values"
)]
mod tests;

pub use reading::{
    ChartFound, Patch, PatchReadings, ReadInfo, ReadingsPerPatch, RowInfo, RowRescan, SheetReading,
};

use log::{debug, info};

use cut::{CutPatch, RowSample, RowWindows, cut_row};
use row::{
    RowLine, RowTravel, RunUp, RunUpFit, check_row_samples, find_row_gaps, fit_row_runup,
    reading_step, row_head_speed, settable_head_speed, settable_speed_in_force, truncated_speed,
};

use crate::align::{
    AlignmentDivisor, ChartMapping, align_before_row, locate_chart, move_to_chart_point,
    nominal_mapping, read_alignment_divisor,
};
use crate::calibration::{
    Calibration, CalibrationConstants, PageCalibration, RecalibrationSchedule,
};
use crate::chart::{Chart, ChartOffset, ChartPoint, PatchGrid};
use crate::error::{ChartError, Error, MeasurementError};
use crate::instrument::Instrument;
use crate::mechanism::{HeadPosition, Setting, X_MAX, X_MIN};
use crate::operator::Operator;
use crate::options::Options;
use crate::protocol::command::{LampMode, Location, Position, RowScan, SampleRate};
use crate::session::{abandon_page, check_abort};
use crate::transport::{Clock, Transport};
use crate::units::{HeadSpeed, Millimetres, ScaleFactors, XTicks};

/// What a page read needs besides the instrument and the operator.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PageRequest<'a> {
    /// The chart, checked.
    pub(crate) chart: &'a Chart,
    /// The calibration constants, usable.
    pub(crate) constants: &'a CalibrationConstants,
    /// The session's options.
    pub(crate) options: &'a Options,
}

/// What a page read gives back: its patches or its error, and its diagnostics either
/// way.
#[derive(Debug)]
pub(crate) struct PageOutcome {
    /// The real patches in pass-major order, or the read's error (the page was cleaned
    /// up: lamp off, sheet ejected).
    pub(crate) patches: Result<Vec<Patch>, Error>,
    /// The diagnostics, as far as the read got.
    pub(crate) info: ReadInfo,
}

/// Reads the chart on the gripped sheet (see the module documentation). The sheet must
/// be gripped by this page's `GP` and the chart's Y ceiling set. `divisor` is the
/// session's `AF`: read and kept here the first time.
///
/// Reverse moves are allowed for the read and forbidden again after it. On an error the
/// page is abandoned ([`abandon_page`]): a button hold waited out, the LED red unless the
/// error is a user abort or nothing was sent, the lamp off, the sheet ejected; nothing is
/// sent once the session is dead.
pub(crate) fn read_page<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    operator: &mut impl Operator,
    divisor: &mut Option<AlignmentDivisor>,
    request: PageRequest<'_>,
) -> PageOutcome {
    let frames_sent_at_start = instrument.link().frames_sent();
    let started = instrument.now();
    let mut info = ReadInfo::new(request.chart);
    let patches = instrument.with_reverse_moves(|instrument| {
        // A button press or hold since GP is kept, so it aborts at the next check.
        instrument.events_mut().clear_user_abort_status();
        let mut calibration =
            PageCalibration::start(instrument, request.constants, request.options);

        let result =
            start_page(&mut *instrument, operator, &mut calibration, &mut info, request, divisor)
                .and_then(Page::read_rows);

        info.calibration = calibration.finish(instrument);
        result.map_err(|error| {
            debug!("read failed ({error}), cleaning up");
            abandon_page(instrument, request.options, error, frames_sent_at_start)
        })
    });
    if let Ok(patches) = &patches {
        info.readings = ReadingsPerPatch::of(patches);
    }
    info.duration = instrument.now().saturating_sub(started);
    PageOutcome { patches, info }
}

/// Steps 1 to 4 of the page and the start of row 0, the park move and the full
/// calibration: the page as its rows read it.
fn start_page<'p, T: Transport, C: Clock, O: Operator>(
    instrument: &'p mut Instrument<T, C>,
    operator: &'p mut O,
    page_calibration: &'p mut PageCalibration,
    info: &'p mut ReadInfo,
    request: PageRequest<'p>,
    divisor_cache: &mut Option<AlignmentDivisor>,
) -> Result<Page<'p, T, C, O>, Error> {
    let PageRequest { chart, options, .. } = request;
    let scale = request.constants.scale();

    // The page's moves and alignment scans run at HS 1000.
    instrument.set_head_speed(HeadSpeed::BASE)?;

    // The nominal origin, AF.
    info!("nominal origin: ML 01, XY");
    let nominal = nominal_mapping(instrument, scale)?;
    info.nominal_offset_x = Some(nominal.offset().x);
    let divisor = if let Some(divisor) = *divisor_cache {
        divisor
    } else {
        info!("AF? (once per session)");
        let divisor = read_alignment_divisor(instrument)?;
        *divisor_cache = Some(divisor);
        divisor
    };
    info.alignment_divisor = Some(divisor.get());
    check_abort(instrument, operator)?;

    // The page alignment.
    let search = locate_chart(instrument, operator, chart, nominal, divisor, &options.tolerances);
    info.top_edge_scans = search.progress.top_edge_scans;
    info.forward_offset_runout = search.progress.forward_offset_runout;
    let location = search.location?;
    info.chart_found = Some(ChartFound {
        offset: location.mapping.offset(),
        rotation: location.mapping.rotation(),
        forward_offset: location.forward_offset,
    });
    check_abort(instrument, operator)?;

    // The row head speed.
    let (head_speed, sample_rate) = set_row_head_speed(instrument, info, request)?;

    // Row 0 starts with the park move and the full calibration.
    check_abort(instrument, operator)?;
    info.row_info.push(RowInfo::default());
    info!(" Row 1 of {}", chart.rows());
    info!("row 0 (L->R): ML 00, full calibration, move to the start, MS");
    instrument.move_to_location(Location::Park)?;
    let calibration = page_calibration.calibrate_full(instrument, operator, head_speed)?;
    Ok(Page {
        instrument,
        operator,
        calibrator: page_calibration,
        info,
        chart,
        options,
        scale,
        divisor,
        mapping: location.mapping,
        forward_offset: location.forward_offset,
        calibration,
        row: RowState::first(chart, head_speed, sample_rate),
    })
}

/// `HS v` for the rows, by the head speed rule for `ExpectedReads` readings, with the
/// sample rate in force. Returns the head speed and the sample rate. Nothing moves.
fn set_row_head_speed<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    info: &mut ReadInfo,
    request: PageRequest<'_>,
) -> Result<(HeadSpeed, Setting<SampleRate>), Error> {
    info!("rows: row head speed: HS v");
    let sample_rate = instrument.sample_rate()?;
    let tolerances = &request.options.tolerances;
    let rule = row_head_speed(
        request.chart.pitch_x(),
        tolerances,
        tolerances.expected_reads(),
        sample_rate,
        &request.constants.scale(),
        request.options.max_head_speed,
    )?;
    let speed = settable_head_speed(truncated_speed(rule))?;
    debug!("row head speed {rule:.1} ticks/s");
    instrument.set_head_speed(speed)?;
    info.head_speed = Some(speed);
    Ok((speed, sample_rate))
}

/// The error for a row that, with its run-up, would take the head from `start_x` to
/// `end_x`, outside its X travel.
const fn row_outside_head_travel(start_x: XTicks, end_x: XTicks) -> ChartError {
    ChartError::RowOutsideHeadTravel { start_x, end_x, min_x: X_MIN, max_x: X_MAX }
}

/// Where the row loop is.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RowState {
    /// The row being read, from 0. Also the rows done since the page's full calibration.
    index: usize,
    /// Where the row starts (a bar centre; a left to right row's run-up is added while
    /// it is scanned), chart x.
    start_x: Millimetres,
    /// The row's centre line, chart y.
    centre_y: Millimetres,
    /// Bar centre to bar centre, signed: above 0 left to right.
    length: Millimetres,
    /// Where the next bar segment boundary is expected, chart y.
    next_edge_y: Millimetres,
    /// The run-up added to a left to right row while it is scanned; `None` for a right to
    /// left row.
    runup: Option<RunUp>,
    /// `HS` in force for the row's scans, ticks/s: the row speed or a rescan's as set,
    /// or the value the instrument reported after a scan (which may lie outside the
    /// speeds the driver sets; an `HS` set from it is then refused).
    head_speed: Setting<HeadSpeed>,
    /// `SR` in force, readings/s.
    sample_rate: Setting<SampleRate>,
    /// Readings missing in the row's scans.
    readings_missing: u32,
}

impl RowState {
    /// Row 0: left to right from the left bar's centre, at the row head speed.
    fn first(chart: &Chart, head_speed: HeadSpeed, sample_rate: Setting<SampleRate>) -> Self {
        Self {
            index: 0,
            start_x: chart.left_bar_centre_x(),
            centre_y: chart.top_y() + chart.pitch_y() / 2.0,
            length: chart.bar_centre_spacing(),
            next_edge_y: chart.top_y(),
            runup: None,
            head_speed: Setting::Known(head_speed),
            sample_rate,
            readings_missing: 0,
        }
    }

    /// Where the row's scan starts (its run-up included once it is fitted).
    const fn start(&self) -> ChartPoint {
        ChartPoint::from_xy(self.start_x, self.centre_y)
    }
}

/// One scan of a row, cut.
#[derive(Debug)]
struct ScannedRow {
    patches: Vec<Option<CutPatch>>,
    readings_missing: u32,
}

/// A page read in its rows: the chart found, the row head speed set, row 0's full
/// calibration made.
struct Page<'p, T, C, O> {
    instrument: &'p mut Instrument<T, C>,
    operator: &'p mut O,
    /// The calibration side of the page: it runs the calibrations, and every stream goes
    /// through it.
    calibrator: &'p mut PageCalibration,
    info: &'p mut ReadInfo,
    chart: &'p Chart,
    options: &'p Options,
    scale: ScaleFactors,
    /// The session's `AF`.
    divisor: AlignmentDivisor,
    /// From chart mm to ticks: as the page alignment found it, corrected before each row.
    mapping: ChartMapping,
    /// The forward offset the page alignment measured: the patch windows of left to right
    /// rows are shifted by it.
    forward_offset: Millimetres,
    /// The calibration in force: the last full calibration and the updates since.
    calibration: Calibration,
    /// The row being read.
    row: RowState,
}

impl<T: Transport, C: Clock, O: Operator> Page<'_, T, C, O> {
    /// Step 5 of the page, the rows: the patches in pass-major order.
    fn read_rows(mut self) -> Result<Vec<Patch>, Error> {
        let rows_in_chart = self.chart.rows();
        let mut rows = Vec::with_capacity(rows_in_chart);
        rows.push(self.scan_row()?);

        while self.row.index < rows_in_chart {
            self.check_abort()?;
            self.info.row_info.push(RowInfo::default());
            self.align_before_row()?;
            info!(" Row {} of {}", self.row.index + 1, rows_in_chart);
            rows.push(self.scan_row()?);
        }
        patches_of(self.chart.grid(), &rows)
    }

    fn check_abort(&mut self) -> Result<(), Error> {
        check_abort(self.instrument, self.operator).map_err(Error::from)
    }

    /// Records something about the row being read (the last one started).
    fn record_row(&mut self, update: impl FnOnce(&mut RowInfo)) {
        if let Some(row) = self.info.row_info.last_mut() {
            update(row);
        }
    }

    /// The alignment before the row `self.row` (1 or more): a move to the bar centre
    /// where the previous row ended, the Y offset across the next bar segment boundary,
    /// on even rows the X offset at the left bar's outer edge; then the centre line moves
    /// down one pitch.
    fn align_before_row(&mut self) -> Result<(), Error> {
        let pitch_y = self.chart.pitch_y();
        self.row.next_edge_y += pitch_y;
        let alignment = align_before_row(
            self.instrument,
            &mut self.mapping,
            self.divisor,
            self.chart,
            self.row.index,
            self.row.start(),
            self.row.next_edge_y,
        );
        // Recorded also when the alignment failed: an offset beyond its limit is kept.
        self.record_row(|row| {
            row.offset_y = alignment.offsets.y;
            row.offset_x = alignment.offsets.x;
        });
        alignment.result?;
        self.row.centre_y += pitch_y;
        Ok(())
    }

    /// One row: the run-up of a left to right row, the move to its start, a full
    /// calibration first if the lamp went off, the scan and its cut, a rescan if a real
    /// patch got no reading, the check of the real patches, then the turn to the next
    /// row.
    fn scan_row(&mut self) -> Result<Vec<Option<CutPatch>>, Error> {
        // The run-up of a left to right row.
        if self.row.length > Millimetres::new(0.0) {
            let line = RowLine {
                start_x: self.row.start_x,
                centre_y: self.row.centre_y,
                length: self.row.length,
            };
            let fit = fit_row_runup(&self.mapping, line)?;
            let shortened = fit.shortened();
            self.record_row(|row| row.runup_shortened = shortened);
            let runup = match fit {
                RunUpFit::Fits(runup) => runup,
                RunUpFit::Outside { start_x, end_x, .. } => {
                    debug!("row doesn't fit in X: {} .. {} ticks", start_x.get(), end_x.get());
                    return Err(row_outside_head_travel(start_x, end_x).into());
                }
            };
            if runup.shortened {
                info!(
                    " Row run-up shortened to {:.2} / {:.2} mm by the X travel limit",
                    runup.runin.get(),
                    runup.runout.get()
                );
            }
            self.row.start_x -= runup.runin;
            self.row.length += runup.runin + runup.runout;
            self.row.runup = Some(runup);
        }
        let start = self.row.start();
        move_to_chart_point(self.instrument, &self.mapping, start)?;

        // The lamp went off (event 5) with the lamp mode on: a full calibration first.
        let lamp_mode = self.instrument.lamp_mode()?;
        if lamp_mode == Setting::Known(LampMode::On)
            && self.instrument.mechanism().lamp_went_off_in_read()
        {
            info!(" The lamp went off: full calibration before the row");
            let row_speed = settable_speed_in_force(self.row.head_speed)?;
            self.calibration =
                self.calibrator.calibrate_full(self.instrument, self.operator, row_speed)?;
            // The calibration leaves the head at its last location: back to the start.
            move_to_chart_point(self.instrument, &self.mapping, start)?;
        }

        let first = self.scan_and_cut("")?;
        self.row.readings_missing = first.readings_missing;
        self.record_row(|row| row.readings_missing = first.readings_missing);
        let mut patches = first.patches;

        if self.options.rescan_rows
            && let Some(column) = self.suspect_column(&patches)
        {
            self.rescan_row(column, &mut patches)?;
        }
        self.check_row_patches(&patches)?;
        self.advance_to_next_row()?;
        Ok(patches)
    }

    /// One scan of the row being read (its first or its rescan): the `MS` from where the
    /// head is, the check of its samples, the cut into patches, then the gaps in its
    /// readings. **Moves the head** along the row with the lamp on.
    fn scan_and_cut(&mut self, label: &str) -> Result<ScannedRow, Error> {
        let row_length = ChartOffset::from_xy(self.row.length, Millimetres::new(0.0));
        let travel = self.mapping.chart_offset_to_instrument(row_length)?;
        let start = self.head_position()?;
        let scan_start_y = self.scale.to_mm(start.y);
        self.record_row(|row| row.scan_start_y = Some(scan_start_y));

        // The MS guard's own X check, so that the row is refused as a chart that does not
        // fit.
        let end_x = start.saturating_add(travel).x;
        if self.instrument.mechanism().x_outside_travel_limits(end_x) {
            debug!("row end X {} outside the travel", end_x.get());
            return Err(row_outside_head_travel(start.x, end_x).into());
        }
        let scan = RowScan::with_reported_speed(travel, self.row.head_speed.ticks_per_second())?;
        let stream = self.calibrator.scan_moving(self.instrument, self.operator, scan)?;
        let travel = RowTravel { start, travel };
        check_row_samples(&stream.samples, travel, self.calibrator.unexpected_restarts())?;

        // The cut, with SR and HS in force: the head travel per reading.
        let sample_rate = self.instrument.sample_rate()?;
        let head_speed = self.instrument.head_speed()?;
        // Whatever HS reports is carried on with: the cut and the gap check use it, and
        // an HS set from a value outside 50..=1000 is refused when it is made.
        self.row.head_speed = head_speed;
        self.row.sample_rate = sample_rate;
        self.info.head_speed = match head_speed {
            Setting::Known(speed) => Some(speed),
            Setting::OutOfRange(_) => None,
        };
        let reading_step = reading_step(&self.scale, head_speed, sample_rate);
        let windows = RowWindows {
            grid_left: self.chart.left_x(),
            pitch: self.chart.pitch_x(),
            columns: self.chart.cols(),
            reading_step,
            patch_exclusion: self.options.tolerances.patch_exclusion(),
            forward_offset: self.forward_offset,
        };
        let mapping = &self.mapping;
        let calibration = &self.calibration;
        let samples: Vec<RowSample> = stream
            .samples
            .iter()
            .map(|sample| RowSample {
                x: mapping.to_chart(sample.reading.head).x,
                reflectance: calibration.reflectance(sample),
            })
            .collect();
        let patches = cut_row(&windows, &samples);
        for (column, patch) in patches.iter().enumerate() {
            if patch.is_none() {
                debug!("no samples in the window of column {column}");
            }
        }

        let row = self.row.index;
        let gaps = find_row_gaps(&stream.samples, head_speed, sample_rate);
        for gap in &gaps.gaps {
            let x_of = |index: usize| samples.get(index).map_or(f64::NAN, |sample| sample.x.get());
            debug!(
                "row {row}{label}: about {} readings missing between readings {} and {} \
                 (chart x {:.1} to {:.1} mm)",
                gap.missing,
                gap.after - 1,
                gap.after,
                x_of(gap.after - 1),
                x_of(gap.after)
            );
        }
        debug!(
            "row {row}{label}: {} readings, step {:.2} ticks expected, largest {}; {} \
             missing in {} gaps",
            stream.samples.len(),
            gaps.step_ticks,
            gaps.largest_step_ticks,
            gaps.missing,
            gaps.gaps.len()
        );
        Ok(ScannedRow { patches, readings_missing: gaps.missing })
    }

    /// The head position: the one recorded, or `XY` if it is not known.
    fn head_position(&mut self) -> Result<Position, Error> {
        if let HeadPosition::Known { x, y, .. } = self.instrument.mechanism().position() {
            return Ok(Position { x, y });
        }
        self.instrument.head_position()
    }

    /// The first real patch of the row being read with no reading, which makes the row
    /// worth scanning again. A patch with one or two readings is not: a rescan for one
    /// reading costs about 2.6 s a row and changes little, and the speed margin keeps
    /// such patches rare.
    fn suspect_column(&self, patches: &[Option<CutPatch>]) -> Option<usize> {
        let grid = self.chart.grid();
        patches
            .iter()
            .enumerate()
            .find(|(column, patch)| !grid.is_padding(self.row.index, *column) && patch.is_none())
            .map(|(column, _)| column)
    }

    /// Scans the row again, slower, after a real patch got no reading: a move back to the
    /// row's start (its run-up included), `HS` for `ExpectedReads + 1` readings (never
    /// faster than the row), the row's `MS`, and `HS` back to the row's speed. Each patch
    /// keeps the scan that averaged more readings (on a tie, the one with fewer trimmed;
    /// then the first). The X offset is not measured again. **Moves the head.**
    fn rescan_row(
        &mut self,
        suspect_column: usize,
        patches: &mut [Option<CutPatch>],
    ) -> Result<(), Error> {
        let row_speed = self.row.head_speed;
        self.check_abort()?;
        let tolerances = &self.options.tolerances;
        let rule = row_head_speed(
            self.chart.pitch_x(),
            tolerances,
            tolerances.expected_reads() + 1.0,
            self.row.sample_rate,
            &self.scale,
            self.options.max_head_speed,
        )?;
        let rescan_speed = settable_head_speed(
            truncated_speed(rule).min(i64::from(row_speed.ticks_per_second())),
        )?;
        info!(
            " Row {}: patch {} got no readings{}: scanning the row again at HS {rescan_speed}",
            self.row.index + 1,
            suspect_column + 1,
            if self.row.readings_missing > 0 { " (the instrument skipped readings)" } else { "" }
        );
        move_to_chart_point(self.instrument, &self.mapping, self.row.start())?;
        self.instrument.set_head_speed(rescan_speed)?;
        self.row.head_speed = Setting::Known(rescan_speed);
        let rescan = self.scan_and_cut(" (rescan)")?;
        self.row.readings_missing =
            self.row.readings_missing.saturating_add(rescan.readings_missing);
        let rescan_head_speed = match self.row.head_speed {
            Setting::Known(speed) => speed,
            Setting::OutOfRange(_) => rescan_speed,
        };
        let row_head_speed = settable_speed_in_force(row_speed)?;
        self.instrument.set_head_speed(row_head_speed)?;
        self.row.head_speed = row_speed;
        self.info.head_speed = Some(row_head_speed);

        let mut taken = 0;
        for (patch, again) in patches.iter_mut().zip(rescan.patches) {
            let better = match (&*patch, &again) {
                (_, None) => false,
                (None, Some(_)) => true,
                (Some(first), Some(again)) => {
                    again.used > first.used
                        || (again.used == first.used && again.trimmed < first.trimmed)
                }
            };
            if better {
                *patch = again;
                taken += 1;
            }
        }
        let rescan = RowRescan {
            head_speed: rescan_head_speed,
            readings_missing: rescan.readings_missing,
            patches_taken: taken,
        };
        self.record_row(|row| row.rescan = Some(rescan));
        debug!(
            "row {} rescanned at HS {rescan_head_speed}: {taken} of {} patches taken \
             from it",
            self.row.index,
            patches.len()
        );
        Ok(())
    }

    /// Fails the read for a real patch with no reading
    /// ([`MeasurementError::ReadingsSkipped`] if readings were found missing in the row,
    /// else [`MeasurementError::EmptyPatch`]) or with fewer than `MinReads`
    /// ([`MeasurementError::TooFewReadings`]). Padding cells do not count.
    fn check_row_patches(&self, patches: &[Option<CutPatch>]) -> Result<(), MeasurementError> {
        let min_reads = self.options.tolerances.min_reads();
        let (grid, row) = (self.chart.grid(), self.row.index);
        let skipped = self.row.readings_missing > 0;
        for (column, patch) in patches.iter().enumerate() {
            if grid.is_padding(row, column) {
                continue;
            }
            let used = patch.map_or(0, |patch| patch.used);
            if used == 0 {
                debug!(
                    "no samples in the window of patch column {column}, row {row}{}",
                    if skipped { " (the instrument skipped readings in the row)" } else { "" }
                );
                return Err(if skipped {
                    MeasurementError::ReadingsSkipped
                } else {
                    MeasurementError::EmptyPatch
                });
            }
            if used < min_reads {
                debug!("patch column {column}, row {row}: {used} readings, MinReads {min_reads}");
                return Err(MeasurementError::TooFewReadings);
            }
        }
        Ok(())
    }

    /// Finishes a row: counts it; checks for an abort; after every second row since the
    /// page's full calibration, except after the last, a mid-page update if it is due;
    /// then undoes the run-up and turns round: the next row starts at the bar centre
    /// where this one ended and runs the other way.
    fn advance_to_next_row(&mut self) -> Result<(), Error> {
        self.row.index += 1;
        // A button press during the row is acted on before a recalibration.
        self.check_abort()?;
        if RecalibrationSchedule::checks_after_row(self.row.index, self.chart.rows()) {
            debug!("after row {}: recalibration check", self.row.index - 1);
            let row_speed = settable_speed_in_force(self.row.head_speed)?;
            self.calibrator.update_if_due(
                self.instrument,
                self.operator,
                &mut self.calibration,
                row_speed,
            )?;
        }
        let row = &mut self.row;
        if let Some(runup) = row.runup.take() {
            row.start_x += runup.runin;
            row.length -= runup.runin + runup.runout;
        }
        row.start_x += row.length;
        row.length = -row.length;
        Ok(())
    }
}

/// The real patches of the chart, in pass-major order, from the rows' cuts.
///
/// # Errors
///
/// [`MeasurementError::EmptyPatch`] for a real patch without a cut (the row checks make
/// that impossible).
fn patches_of(grid: PatchGrid, rows: &[Vec<Option<CutPatch>>]) -> Result<Vec<Patch>, Error> {
    grid.patch_cells()
        .map(|(row, col)| {
            let cut = rows
                .get(row)
                .and_then(|patches| patches.get(col))
                .copied()
                .flatten()
                .ok_or(MeasurementError::EmptyPatch)?;
            Ok(Patch {
                row,
                col,
                spectrum: cut.spectrum,
                readings: PatchReadings { used: cut.used, trimmed: cut.trimmed },
            })
        })
        .collect()
}

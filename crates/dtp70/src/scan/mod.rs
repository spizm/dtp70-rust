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
//!    offset;
//! 4. the row head speed (`HS v`, [`row::row_head_speed`]);
//! 5. the rows, alternately left to right and right to left. Row 0 starts with `ML 00`
//!    and the full calibration. Before every later row the Y offset is measured again on
//!    a bar, before every even row the X offset too. A left to right row gets a 61 tick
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
//! Never run on the instrument: a row at `HS 1000` (the head speed rule gives it for
//! patches about 14.4 mm and wider with the cap raised); the full calibration after a
//! lamp-off event; the cool-down wait.

mod cut;
mod reading;
mod row;
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_lossless,
    clippy::panic,
    reason = "tests"
)]
mod tests;

pub use reading::{
    ChartFound, Patch, PatchReadings, ReadInfo, ReadingsPerPatch, RowInfo, RowRescan, SheetReading,
};

use log::{debug, info};

use cut::{CutPatch, RowSample, RowWindows, cut_row};
use row::{
    RowLine, RowTravel, check_row_samples, find_row_gaps, fit_row_runup, row_head_speed,
    settable_head_speed, truncated_speed,
};

use crate::align::{
    AlignmentDivisor, ChartMapping, InstrumentPoint, align_before_row, locate_chart,
    move_to_chart_point, nominal_mapping, read_alignment_divisor,
};
use crate::calibration::{
    Calibration, CalibrationConstants, PageCalibration, RecalibrationSchedule,
};
use crate::chart::{Chart, ChartPoint};
use crate::error::{ChartError, Error, MeasurementError};
use crate::instrument::Instrument;
use crate::mechanism::{HeadPosition, Setting};
use crate::operator::Operator;
use crate::options::Options;
use crate::protocol::command::{LampMode, Location, RowScan};
use crate::session::{abandon_page, check_abort};
use crate::transport::{Clock, Transport};
use crate::units::{HeadSpeed, Millimetres, ScaleFactors, XTicks, YTicks};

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

        let result = Page {
            instrument: &mut *instrument,
            operator,
            calibration: &mut calibration,
            info: &mut info,
            chart: request.chart,
            options: request.options,
            scale: request.constants.scale(),
        }
        .read(divisor);

        info.calibration = calibration.finish(instrument);
        result.map_err(|error| {
            debug!("dtp70: read failed ({error}), cleaning up");
            abandon_page(instrument, request.options, error, frames_sent_at_start)
        })
    });
    if let Ok(patches) = &patches {
        info.readings = ReadingsPerPatch::of(patches);
    }
    info.duration = instrument.now().saturating_sub(started);
    PageOutcome { patches, info }
}

/// Where the row loop is.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RowState {
    /// The row being read, from 0. Also the rows done since the page's full calibration.
    row: usize,
    /// Where the row starts (a bar centre; a left to right row's run-up is added while
    /// it is scanned), chart x.
    start_x_mm: f64,
    /// The row's centre line, chart y.
    centre_y_mm: f64,
    /// Bar centre to bar centre, signed: above 0 left to right.
    length_mm: f64,
    /// Where the next bar segment boundary is expected, chart y.
    next_edge_y_mm: f64,
    /// `HS` in force for the row's scans, ticks/s: the row speed or a rescan's as set,
    /// or the value the instrument reported after a scan (which may lie outside the
    /// speeds the driver sets; an `HS` set from it is then refused).
    head_speed: u16,
    /// `SR` in force, readings/s.
    sample_rate: u16,
    /// Readings missing in the row's scans.
    readings_missing: u32,
}

/// One scan of a row, cut.
#[derive(Debug)]
struct ScannedRow {
    patches: Vec<Option<CutPatch>>,
    readings_missing: u32,
}

/// A page read in progress.
struct Page<'p, T, C, O> {
    instrument: &'p mut Instrument<T, C>,
    operator: &'p mut O,
    calibration: &'p mut PageCalibration,
    info: &'p mut ReadInfo,
    chart: &'p Chart,
    options: &'p Options,
    scale: ScaleFactors,
}

impl<T: Transport, C: Clock, O: Operator> Page<'_, T, C, O> {
    /// Steps 1 to 5 of the page: the patches in pass-major order.
    fn read(mut self, divisor_cache: &mut Option<AlignmentDivisor>) -> Result<Vec<Patch>, Error> {
        // The page's moves and alignment scans run at HS 1000.
        self.instrument.set_head_speed(HeadSpeed::BASE)?;

        // The nominal origin, AF.
        info!("dtp70: nominal origin: ML 01, XY");
        let nominal = nominal_mapping(self.instrument, self.scale)?;
        self.info.nominal_offset_x = Some(nominal.offset().x);
        let divisor = if let Some(divisor) = *divisor_cache {
            divisor
        } else {
            info!("dtp70: AF? (once per session)");
            let divisor = read_alignment_divisor(self.instrument)?;
            *divisor_cache = Some(divisor);
            divisor
        };
        self.info.alignment_divisor = Some(divisor.get());
        self.check_abort()?;

        // The page alignment.
        let search = locate_chart(
            self.instrument,
            self.operator,
            self.chart,
            nominal,
            divisor,
            &self.options.tolerances,
        );
        self.info.top_edge_scans = search.progress.top_edge_scans;
        self.info.forward_offset_runout = search.progress.forward_offset_runout;
        let location = search.location?;
        self.info.chart_found = Some(ChartFound {
            offset: location.mapping.offset(),
            rotation_deg: location.mapping.rotation_deg(),
            forward_offset: location.forward_offset.offset,
            forward_offset_runout: location.forward_offset.runout,
            top_edge_scans: search.progress.top_edge_scans,
        });
        self.check_abort()?;

        // The row head speed, the row geometry, the rows.
        let (head_speed, sample_rate) = self.set_row_head_speed()?;
        let chart = self.chart;
        let mut state = RowState {
            row: 0,
            start_x_mm: chart.left_bar_centre_x().get(),
            centre_y_mm: chart.top_y().get() + chart.pitch_y().get() / 2.0,
            length_mm: chart.bar_centre_spacing().get(),
            next_edge_y_mm: chart.top_y().get(),
            head_speed: head_speed.ticks_per_second(),
            sample_rate,
            readings_missing: 0,
        };
        let mut mapping = location.mapping;
        let forward_offset_mm = location.forward_offset.offset.get();

        // Row 0 starts with the park move and the full calibration.
        self.check_abort()?;
        self.info.row_info.push(RowInfo::default());
        info!(" Row 1 of {}", chart.rows());
        info!("dtp70: row 0 (L->R): ML 00, full calibration, move to the start, MS");
        self.instrument.move_to_location(Location::Park)?;
        let mut calibration =
            self.calibration.calibrate_full(self.instrument, self.operator, head_speed)?;
        let mut rows = Vec::with_capacity(chart.rows());
        rows.push(self.scan_row(&mut state, &mapping, &mut calibration, forward_offset_mm)?);

        while state.row < chart.rows() {
            self.check_abort()?;
            self.info.row_info.push(RowInfo::default());
            self.align_before_row(&mut state, &mut mapping, divisor)?;
            info!(" Row {} of {}", state.row + 1, chart.rows());
            rows.push(self.scan_row(&mut state, &mapping, &mut calibration, forward_offset_mm)?);
        }
        patches_of(chart, &rows)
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

    /// `HS v` for the rows, by the head speed rule for `ExpectedReads` readings, with the
    /// sample rate in force. Returns the head speed and the sample rate. Nothing moves.
    fn set_row_head_speed(&mut self) -> Result<(HeadSpeed, u16), Error> {
        info!("dtp70: rows: row head speed: HS v");
        let sample_rate = self.instrument.sample_rate()?.readings_per_second();
        let tolerances = &self.options.tolerances;
        let rule = row_head_speed(
            self.chart.pitch_x(),
            tolerances,
            tolerances.expected_reads(),
            sample_rate,
            &self.scale,
            self.options.max_head_speed,
        )?;
        let speed = settable_head_speed(truncated_speed(rule))?;
        debug!("dtp70: row head speed {rule:.1} ticks/s");
        self.instrument.set_head_speed(speed)?;
        self.info.head_speed = Some(speed);
        Ok((speed, sample_rate))
    }

    /// The alignment before the row `state.row` (1 or more): a move to the bar centre
    /// where the previous row ended, the Y offset across the next bar segment boundary,
    /// on even rows the X offset at the left bar's outer edge; then the centre line moves
    /// down one pitch.
    fn align_before_row(
        &mut self,
        state: &mut RowState,
        mapping: &mut ChartMapping,
        divisor: AlignmentDivisor,
    ) -> Result<(), Error> {
        let pitch_y_mm = self.chart.pitch_y().get();
        state.next_edge_y_mm += pitch_y_mm;
        let alignment = align_before_row(
            self.instrument,
            mapping,
            divisor,
            self.chart,
            state.row,
            ChartPoint::new(state.start_x_mm, state.centre_y_mm),
            Millimetres(state.next_edge_y_mm),
        );
        // Recorded also when the alignment failed: an offset beyond its limit is kept.
        self.record_row(|row| {
            row.offset_y = alignment.offsets.y;
            row.offset_x = alignment.offsets.x;
        });
        alignment.result?;
        state.centre_y_mm += pitch_y_mm;
        Ok(())
    }

    /// One row: the run-up of a left to right row, the move to its start, a full
    /// calibration first if the lamp went off, the scan and its cut, a rescan if a real
    /// patch got no reading, the check of the real patches, then the turn to the next
    /// row.
    fn scan_row(
        &mut self,
        state: &mut RowState,
        mapping: &ChartMapping,
        calibration: &mut Calibration,
        forward_offset_mm: f64,
    ) -> Result<Vec<Option<CutPatch>>, Error> {
        // The run-up of a left to right row.
        let mut runup = (0.0, 0.0);
        if state.length_mm > 0.0 {
            let line = RowLine {
                start_x_mm: state.start_x_mm,
                centre_y_mm: state.centre_y_mm,
                length_mm: state.length_mm,
            };
            let fit = fit_row_runup(mapping, line)?;
            let shortened = match &fit {
                Ok(fit) => fit.shortened,
                Err(no_fit) => no_fit.shortened,
            };
            self.record_row(|row| row.runup_shortened = shortened);
            let fit = fit.map_err(|no_fit| {
                debug!(
                    "dtp70: row doesn't fit in X: {} .. {} ticks",
                    no_fit.start_x.get(),
                    no_fit.end_x.get()
                );
                ChartError::RowOutsideHeadTravel { start_x: no_fit.start_x, end_x: no_fit.end_x }
            })?;
            if fit.shortened {
                info!(
                    " Row run-up shortened to {:.2} / {:.2} mm by the X travel limit",
                    fit.runin_mm, fit.runout_mm
                );
            }
            state.start_x_mm -= fit.runin_mm;
            state.length_mm += fit.runin_mm + fit.runout_mm;
            runup = (fit.runin_mm, fit.runout_mm);
        }
        let start = ChartPoint::new(state.start_x_mm, state.centre_y_mm);
        move_to_chart_point(self.instrument, mapping, start)?;

        // The lamp went off (event 5) with the lamp mode on: a full calibration first.
        let lamp_mode = self.instrument.lamp_mode()?;
        if lamp_mode == Setting::Known(LampMode::On)
            && self.instrument.mechanism().lamp_went_off_in_read()
        {
            info!(" The lamp went off: full calibration before the row");
            let row_speed = settable_head_speed(i64::from(state.head_speed))?;
            *calibration =
                self.calibration.calibrate_full(self.instrument, self.operator, row_speed)?;
            // The calibration leaves the head at its last location: back to the start.
            move_to_chart_point(self.instrument, mapping, start)?;
        }

        let first = self.scan_and_cut(state, mapping, calibration, forward_offset_mm, "")?;
        state.readings_missing = first.readings_missing;
        self.record_row(|row| row.readings_missing = first.readings_missing);
        let mut patches = first.patches;

        if self.options.rescan_rows
            && let Some(column) = self.suspect_column(state.row, &patches)
        {
            self.rescan_row(state, mapping, calibration, forward_offset_mm, column, &mut patches)?;
        }
        self.check_row_patches(state, &patches)?;
        self.advance_to_next_row(state, calibration, runup)?;
        Ok(patches)
    }

    /// One scan of the row `state.row` (its first or its rescan): the `MS` from where the
    /// head is, the check of its samples, the cut into patches, then the gaps in its
    /// readings. **Moves the head** along the row with the lamp on.
    fn scan_and_cut(
        &mut self,
        state: &mut RowState,
        mapping: &ChartMapping,
        calibration: &Calibration,
        forward_offset_mm: f64,
        label: &str,
    ) -> Result<ScannedRow, Error> {
        let (dx, dy) =
            mapping.chart_offset_to_instrument(Millimetres(state.length_mm), Millimetres(0.0))?;
        let (start_x, start_y) = self.head_position()?;
        let start_y_mm = f64::from(start_y.get()) * self.scale.y_mm_per_tick();
        self.record_row(|row| row.scan_start_y = Some(Millimetres(start_y_mm)));

        // The MS guard's own X check, so that the row is refused as a chart that does not
        // fit.
        let end_x = XTicks::new(start_x.get().saturating_add(dx.get()));
        if self.instrument.mechanism().x_outside_travel_limits(end_x) {
            debug!("dtp70: row end X {} outside the travel", end_x.get());
            return Err(ChartError::RowOutsideHeadTravel { start_x, end_x }.into());
        }
        let scan = RowScan::with_reported_speed(dx, dy, state.head_speed)?;
        let stream = self.calibration.scan_moving(self.instrument, self.operator, scan)?;
        let travel = RowTravel { start_x, start_y, dx, dy };
        check_row_samples(&stream.samples, travel, self.calibration.unexpected_restarts())?;

        // The cut, with SR and HS in force: the head travel per reading.
        let sample_rate = self.instrument.sample_rate()?.readings_per_second();
        let head_speed = self.instrument.head_speed()?.ticks_per_second();
        // Whatever HS reports is carried on with: the cut and the gap check use it, and
        // an HS set from a value outside 50..=1000 is refused when it is made.
        state.head_speed = head_speed;
        state.sample_rate = sample_rate;
        self.info.head_speed = HeadSpeed::new(head_speed).ok();
        let reading_step_mm = if sample_rate > 0 {
            self.scale.x_mm_per_tick() * f64::from(head_speed) / f64::from(sample_rate)
        } else {
            0.0
        };
        let windows = RowWindows {
            grid_left_mm: self.chart.left_x().get(),
            pitch_mm: self.chart.pitch_x().get(),
            columns: self.chart.cols(),
            reading_step_mm,
            patch_exclusion_mm: self.options.tolerances.patch_exclusion().get(),
            forward_offset_mm,
        };
        let samples: Vec<RowSample> = stream
            .samples
            .iter()
            .map(|sample| RowSample {
                x_mm: mapping
                    .instrument_to_chart(InstrumentPoint {
                        x_ticks: f64::from(sample.reading.head_x.get()),
                        y_ticks: f64::from(sample.reading.head_y.get()),
                    })
                    .x
                    .get(),
                reflectance: calibration.reflectance(sample),
            })
            .collect();
        let patches = cut_row(&windows, &samples);
        for (column, patch) in patches.iter().enumerate() {
            if patch.is_none() {
                debug!("dtp70: no samples in the window of column {column}");
            }
        }

        let gaps = find_row_gaps(&stream.samples, head_speed, sample_rate);
        for gap in &gaps.gaps {
            let x_of = |index: usize| samples.get(index).map_or(f64::NAN, |sample| sample.x_mm);
            debug!(
                "dtp70: row {}{label}: about {} readings missing between readings {} and {} \
                 (chart x {:.1} to {:.1} mm)",
                state.row,
                gap.missing,
                gap.after - 1,
                gap.after,
                x_of(gap.after - 1),
                x_of(gap.after)
            );
        }
        debug!(
            "dtp70: row {}{label}: {} readings, step {:.2} ticks expected, largest {}; {} \
             missing in {} gaps",
            state.row,
            stream.samples.len(),
            gaps.step_ticks,
            gaps.largest_step_ticks,
            gaps.missing,
            gaps.gaps.len()
        );
        Ok(ScannedRow { patches, readings_missing: gaps.missing })
    }

    /// The head position: the one recorded, or `XY` if it is not known.
    fn head_position(&mut self) -> Result<(XTicks, YTicks), Error> {
        if let HeadPosition::Known { x, y, .. } = self.instrument.mechanism().position() {
            return Ok((x, y));
        }
        let position = self.instrument.head_position()?;
        Ok((position.x, position.y))
    }

    /// The first real patch of `row` with no reading, which makes the row worth scanning
    /// again. A patch with one or two readings is not: a rescan for one reading costs
    /// about 2.6 s a row and changes little, and the speed margin keeps such patches
    /// rare.
    fn suspect_column(&self, row: usize, patches: &[Option<CutPatch>]) -> Option<usize> {
        patches
            .iter()
            .enumerate()
            .find(|(column, patch)| {
                self.chart.patch_index(row, *column).is_some() && patch.is_none()
            })
            .map(|(column, _)| column)
    }

    /// Scans the row again, slower, after a real patch got no reading: a move back to the
    /// row's start (its run-up included), `HS` for `ExpectedReads + 1` readings (never
    /// faster than the row), the row's `MS`, and `HS` back to the row's speed. Each patch
    /// keeps the scan that averaged more readings (on a tie, the one with fewer trimmed;
    /// then the first). The X offset is not measured again. **Moves the head.**
    fn rescan_row(
        &mut self,
        state: &mut RowState,
        mapping: &ChartMapping,
        calibration: &Calibration,
        forward_offset_mm: f64,
        suspect_column: usize,
        patches: &mut [Option<CutPatch>],
    ) -> Result<(), Error> {
        let row_speed = state.head_speed;
        self.check_abort()?;
        let tolerances = &self.options.tolerances;
        let rule = row_head_speed(
            self.chart.pitch_x(),
            tolerances,
            tolerances.expected_reads() + 1.0,
            state.sample_rate,
            &self.scale,
            self.options.max_head_speed,
        )?;
        let rescan_speed = settable_head_speed(truncated_speed(rule).min(i64::from(row_speed)))?;
        info!(
            " Row {}: patch {} got no readings{}: scanning the row again at HS {rescan_speed}",
            state.row + 1,
            suspect_column + 1,
            if state.readings_missing > 0 { " (the instrument skipped readings)" } else { "" }
        );
        let start = ChartPoint::new(state.start_x_mm, state.centre_y_mm);
        move_to_chart_point(self.instrument, mapping, start)?;
        self.instrument.set_head_speed(rescan_speed)?;
        state.head_speed = rescan_speed.ticks_per_second();
        let rescan =
            self.scan_and_cut(state, mapping, calibration, forward_offset_mm, " (rescan)")?;
        state.readings_missing = state.readings_missing.saturating_add(rescan.readings_missing);
        let rescan_head_speed = HeadSpeed::new(state.head_speed).unwrap_or(rescan_speed);
        let row_head_speed = settable_head_speed(i64::from(row_speed))?;
        self.instrument.set_head_speed(row_head_speed)?;
        state.head_speed = row_speed;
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
            "dtp70: row {} rescanned at HS {rescan_head_speed}: {taken} of {} patches taken \
             from it",
            state.row,
            patches.len()
        );
        Ok(())
    }

    /// Fails the read for a real patch with no reading
    /// ([`MeasurementError::ReadingsSkipped`] if readings were found missing in the row,
    /// else [`MeasurementError::EmptyPatch`]) or with fewer than `MinReads`
    /// ([`MeasurementError::TooFewReadings`]). Padding cells do not count.
    fn check_row_patches(
        &self,
        state: &RowState,
        patches: &[Option<CutPatch>],
    ) -> Result<(), MeasurementError> {
        let min_reads = self.options.tolerances.min_reads();
        for (column, patch) in patches.iter().enumerate() {
            if self.chart.patch_index(state.row, column).is_none() {
                continue;
            }
            let used = patch.map_or(0, |patch| patch.used);
            if used == 0 {
                debug!(
                    "dtp70: no samples in the window of patch column {column}, row {}{}",
                    state.row,
                    if state.readings_missing > 0 {
                        " (the instrument skipped readings in the row)"
                    } else {
                        ""
                    }
                );
                return Err(if state.readings_missing > 0 {
                    MeasurementError::ReadingsSkipped
                } else {
                    MeasurementError::EmptyPatch
                });
            }
            if used < min_reads {
                debug!(
                    "dtp70: patch column {column}, row {}: {used} readings, MinReads {min_reads}",
                    state.row
                );
                return Err(MeasurementError::TooFewReadings);
            }
        }
        Ok(())
    }

    /// Finishes a row: counts it; checks for an abort; after every second row since the
    /// page's full calibration, except after the last, a mid-page update if it is due;
    /// then undoes the run-up and turns round: the next row starts at the bar centre
    /// where this one ended and runs the other way.
    fn advance_to_next_row(
        &mut self,
        state: &mut RowState,
        calibration: &mut Calibration,
        (runin_mm, runout_mm): (f64, f64),
    ) -> Result<(), Error> {
        state.row += 1;
        // A button press during the row is acted on before a recalibration.
        self.check_abort()?;
        if RecalibrationSchedule::checks_after_row(state.row, self.chart.rows()) {
            debug!("dtp70: after row {}: recalibration check", state.row - 1);
            let row_speed = settable_head_speed(i64::from(state.head_speed))?;
            self.calibration.update_if_due(
                self.instrument,
                self.operator,
                calibration,
                row_speed,
            )?;
        }
        if state.length_mm > 0.0 {
            state.start_x_mm += runin_mm;
            state.length_mm -= runin_mm + runout_mm;
        }
        state.start_x_mm += state.length_mm;
        state.length_mm = -state.length_mm;
        Ok(())
    }
}

/// The real patches of the chart, in pass-major order, from the rows' cuts.
///
/// # Errors
///
/// [`MeasurementError::EmptyPatch`] for a real patch without a cut (the row checks make
/// that impossible).
fn patches_of(chart: &Chart, rows: &[Vec<Option<CutPatch>>]) -> Result<Vec<Patch>, Error> {
    let row_count = chart.rows();
    (0..chart.patch_count())
        .map(|index| {
            let (col, row) = (index / row_count, index % row_count);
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

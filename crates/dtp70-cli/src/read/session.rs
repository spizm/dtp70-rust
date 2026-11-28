//! The sheet loop of a read: prompt, hold, read, check, release.
//!
//! One sheet at a time, in the dialogue of `chartread`: the prompt, the
//! sheet hold that waits for the instrument's button or a key, the read, each
//! retried after an error if the operator wishes, the wrong-sheet check, and
//! the release that ends the page. Every `Err` the driver returns is shown to
//! the operator here; what the loop gives back is only how it ended.

use dtp70::{AbortSource, Dtp70, Error, SheetReading};
use dtp70::{Clock, Transport};

use super::prompts::{
    Choice, Verdict, ask_about_sheet, ask_after_error, ask_for_sheet, report_error, start_prompt,
};
use crate::chart::Chart;
use crate::colorimetry::CalibrationStandard;
use crate::console::{Console, ConsoleOperator};
use crate::error::CliError;
use crate::output::{Measurement, PatchReading, RecordError};

/// How the sheet loop ended.
#[derive(Debug)]
pub(super) enum LoopEnd {
    /// Every sheet to read was read or skipped.
    Done,
    /// The operator gave up, or the session died. The error the operator gave
    /// up after, if any.
    GaveUp(Option<Error>),
    /// A sheet's readings did not fit the chart: a fault of the program.
    Internal {
        /// The 0-based sheet.
        sheet: usize,
        /// Why they did not fit.
        error: RecordError,
    },
}

impl LoopEnd {
    /// The error a read that ended so, with the chart not complete, ends
    /// with.
    pub(super) fn into_error(self) -> CliError {
        match self {
            Self::Done => CliError::Incomplete,
            Self::GaveUp(cause) => CliError::GaveUp { cause },
            Self::Internal { sheet, error } => CliError::Internal(format!(
                "the readings of sheet {} cannot be kept: {error}",
                sheet + 1
            )),
        }
    }
}

/// How one sheet ended.
enum SheetEnd {
    /// Read and kept.
    Kept,
    /// Left out at the operator's wish.
    Skipped,
    /// Ask for the same sheet again.
    Again,
    /// Stop.
    GaveUp(Option<Error>),
    /// Stop: a fault of the program.
    Internal(RecordError),
}

/// What the sheet loop works on.
pub(super) struct Reading<'a, K: Console> {
    /// The chart.
    pub(super) chart: &'a Chart,
    /// The driver's check of each sheet's grid; `None` for a sheet not read.
    pub(super) grids: &'a [Option<dtp70::Chart>],
    /// The readings in hand; the sheets read are added to it.
    pub(super) measurement: &'a mut Measurement,
    /// The calibration standard of the result.
    pub(super) standard: CalibrationStandard,
    /// The console.
    pub(super) console: &'a mut K,
    /// Sheets read in this run.
    pub(super) sheets_read: usize,
    /// Sheet prompts shown so far.
    prompts: usize,
}

impl<'a, K: Console> Reading<'a, K> {
    /// A read of the sheets `grids` has a grid for.
    pub(super) fn new(
        chart: &'a Chart,
        grids: &'a [Option<dtp70::Chart>],
        measurement: &'a mut Measurement,
        standard: CalibrationStandard,
        console: &'a mut K,
    ) -> Self {
        Self { chart, grids, measurement, standard, console, sheets_read: 0, prompts: 0 }
    }

    /// Reads the sheets that have a grid, in order.
    pub(super) fn read_sheets<T: Transport, C: Clock>(
        &mut self,
        dtp70: &mut Dtp70<T, C>,
    ) -> LoopEnd {
        for sheet in 0..self.chart.sheets().len() {
            let Some(Some(grid)) = self.grids.get(sheet) else { continue };
            loop {
                match self.read_one_sheet(dtp70, sheet, grid) {
                    SheetEnd::Again => {}
                    SheetEnd::Kept | SheetEnd::Skipped => break,
                    SheetEnd::GaveUp(cause) => return LoopEnd::GaveUp(cause),
                    SheetEnd::Internal(error) => return LoopEnd::Internal { sheet, error },
                }
            }
        }
        LoopEnd::Done
    }

    /// The readings of a sheet in the sheet's cell order, in the standard of
    /// the result.
    fn patch_readings(&self, reading: &SheetReading) -> Vec<PatchReading> {
        reading
            .patches()
            .map(|patch| PatchReading::from_instrument(&patch.spectrum, self.standard))
            .collect()
    }

    /// One sheet: the prompt, the hold, the read, the check, the release.
    fn read_one_sheet<T: Transport, C: Clock>(
        &mut self,
        dtp70: &mut Dtp70<T, C>,
        sheet: usize,
        grid: &dtp70::Chart,
    ) -> SheetEnd {
        let total = self.chart.sheets().len();
        ask_for_sheet(self.console, sheet + 1, total, self.prompts == 0);
        self.prompts += 1;

        // The hold: the instrument's button or Return starts the sheet.
        let mut held = loop {
            let mut operator = ConsoleOperator::new(&mut *self.console);
            match dtp70.hold_sheet(&mut operator) {
                Ok(held) => break held,
                Err(error) => {
                    self.console.say("\n");
                    // Esc or `q` while waiting gives up. A button hold while
                    // waiting goes to the error prompt.
                    if matches!(error, Error::Aborted(AbortSource::Operator)) {
                        return SheetEnd::GaveUp(None);
                    }
                    match ask_after_error(self.console, &error, true) {
                        Choice::Retry => self.console.say(&start_prompt(true)),
                        Choice::Skip => return SheetEnd::Skipped,
                        Choice::GiveUp => return SheetEnd::GaveUp(Some(error)),
                    }
                }
            }
        };
        self.console.say("\n");

        // The read; a retry grips the sheet again at once (it has been put back).
        let reading = loop {
            let mut operator = ConsoleOperator::new(&mut *self.console);
            match held.read(grid, &mut operator) {
                Ok(reading) => break reading,
                Err(error) => match ask_after_error(self.console, &error, true) {
                    Choice::Retry => {}
                    Choice::Skip => return SheetEnd::Skipped,
                    Choice::GiveUp => return SheetEnd::GaveUp(Some(error)),
                },
            }
        };
        self.console.say(&format!("Sheet {} of {total} read OK\n", sheet + 1));

        let readings = self.patch_readings(&reading);
        let measured: Vec<_> = readings.iter().map(|reading| reading.xyz).collect();
        let check = self.chart.check_sheet(sheet, &measured, |patch| {
            self.measurement.reading(patch).map(|reading| reading.xyz)
        });
        if let Some(shifted) = check.shifted {
            log::warn!("sheet {}: {shifted}", sheet + 1);
        }
        let verdict = if check.is_clear() {
            Verdict::Keep
        } else {
            ask_about_sheet(self.console, sheet, &check)
        };
        match verdict {
            Verdict::GiveUp => {
                if let Err(error) = held.release() {
                    log::debug!("the eject after giving up failed: {error}");
                }
                SheetEnd::GaveUp(None)
            }
            Verdict::Retry => match held.release() {
                Ok(()) => SheetEnd::Again,
                Err(error) => self.release_failed(error),
            },
            Verdict::Keep => {
                if let Err(error) = self.measurement.record_sheet(self.chart, sheet, readings) {
                    // Not reachable for a driver that returns the chart's patches. The
                    // sheet is still released.
                    if let Err(release_error) = held.release() {
                        report_error(self.console, &release_error);
                    }
                    return SheetEnd::Internal(error);
                }
                self.sheets_read += 1;
                match held.release() {
                    Ok(()) => SheetEnd::Kept,
                    Err(error) => self.release_failed(error),
                }
            }
        }
    }

    /// The sheet could not be ejected: the operator is told, and the session
    /// ends, which tries the eject once more.
    fn release_failed(&mut self, error: Error) -> SheetEnd {
        report_error(self.console, &error);
        SheetEnd::GaveUp(Some(error))
    }
}

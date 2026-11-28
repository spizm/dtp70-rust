//! The public face of the driver: [`Dtp70`], a session with one instrument, and
//! [`HeldSheet`], a sheet gripped for reading.
//!
//! A session starts with [`Dtp70::start`] (or [`Dtp70::open_usb`]): the model check, the
//! identity, the calibration constants and the initialisation, in that order. A sheet is
//! then held with [`Dtp70::hold_sheet`], which waits for the trigger the options ask for
//! and grips the sheet; the [`HeldSheet`] reads the chart on it ([`HeldSheet::read`]) and
//! ejects it when released ([`HeldSheet::release`]), or, best-effort, when dropped. The
//! session ends with [`Dtp70::close`].

use std::fmt;

use log::{debug, info, warn};

use crate::align::AlignmentDivisor;
use crate::calibration::{CalibrationConstants, LoadedConstants, load_constants};
use crate::chart::{Chart, ChartGrid, PatchLayout};
use crate::error::{ChartError, Error, OptionError, SheetError};
use crate::instrument::Instrument;
use crate::mechanism::{Busy, CleaningPosition, Refusal, Sheet};
use crate::operator::Operator;
use crate::options::{Options, TriggerMode};
use crate::protocol::command::{LedState, Location, Mnemonic};
use crate::scan::{PageRequest, ReadInfo, SheetReading, read_page};
use crate::session::{
    Identity, SessionStage, close_session, eject_again_after_failed_eject, finish_initialisation,
    finish_page, identify, set_led, sheet_at_start, start_page, start_session,
};
use crate::transport::{Clock, Transport};

/// A session with one DTP70.
///
/// Made by [`Dtp70::start`], which identifies and initialises the instrument; ended by
/// [`Dtp70::close`]. Dropping it without `close` sends nothing (the LED is then left as
/// it is); a [`HeldSheet`] dropped without its release ejects its sheet, best-effort.
///
/// Every method that sends anything refuses with [`Error::SessionDead`], sending nothing,
/// once a communication failure has killed the session: the instrument must then be
/// power-cycled and a new session started.
pub struct Dtp70<T, C> {
    instrument: Instrument<T, C>,
    options: Options,
    identity: Identity,
    constants: LoadedConstants,
    alignment_divisor: Option<AlignmentDivisor>,
    last_read: Option<ReadInfo>,
}

impl<T, C> fmt::Debug for Dtp70<T, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dtp70")
            .field("instrument", &self.instrument)
            .field("options", &self.options)
            .field("identity", &self.identity)
            .field("constants", &self.constants)
            .field("alignment_divisor", &self.alignment_divisor)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "usb")]
impl Dtp70<crate::usb::UsbTransport, crate::transport::SystemClock> {
    /// Opens the DTP70 `selector` names over USB and starts a session with it
    /// ([`Dtp70::start`], with the system clock).
    ///
    /// **Sends** the USB requests that claim the interface, then everything
    /// [`Dtp70::start`] sends; **moves the paper** (`EP`) unless
    /// [`Options::eject_at_init`] is off.
    ///
    /// # Errors
    ///
    /// [`Error::Usb`] if the instrument cannot be found or opened; otherwise as
    /// [`Dtp70::start`].
    pub fn open_usb(
        selector: &crate::usb::DeviceSelector,
        options: Options,
    ) -> Result<Self, Error> {
        let transport = crate::usb::UsbTransport::open(selector)?;
        Self::start(transport, crate::transport::SystemClock::new(), options)
    }
}

impl<T: Transport, C: Clock> Dtp70<T, C> {
    /// Starts a session over `transport`, timed by `clock`:
    ///
    /// 1. `MN` and the model check (replies an earlier session left queued are read and
    ///    dropped);
    /// 2. the identity (`VI 01`, `VI 00`, `SN 00`) and the calibration constants (`SF`,
    ///    `FS`, `LC`, `LW`, `UR`, `GC`, `MT`, `GG 00`): read-only queries, read again if
    ///    a button hold interrupts them. A constant that cannot be read is left not loaded
    ///    ([`Dtp70::constants`]); the session starts all the same, and a sheet hold is
    ///    refused if the read needs it;
    /// 3. `EP`, which **moves the paper** (unless [`Options::eject_at_init`] is off), then
    ///    `HS 1000`, `LM 1`, `SR 100` and the LED idle (`IS 00`).
    ///
    /// If a step after the model check fails, the session is closed before the error is
    /// returned: `LP 00` and `EP` if a sheet may be gripped (nothing on a dead session).
    ///
    /// # Errors
    ///
    /// [`Error::UnknownModel`] if the device is not a DTP70; a transport or protocol
    /// error, which kills the session (power-cycle the instrument);
    /// [`AbortSource::ButtonStuck`](crate::error::AbortSource::ButtonStuck) if the
    /// instrument answers "aborted by user" for 20 s; a setting's error.
    pub fn start(transport: T, clock: C, options: Options) -> Result<Self, Error> {
        let mut instrument = Instrument::new(transport, clock, sheet_at_start(&options));
        let model = start_session(&mut instrument)?;
        let started = identify(&mut instrument, &options, &model, load_constants).and_then(
            |(identity, constants)| {
                finish_initialisation(&mut instrument, &options)?;
                Ok((identity, constants))
            },
        );
        match started {
            Ok((identity, constants)) => Ok(Self {
                instrument,
                options,
                identity,
                constants,
                alignment_divisor: None,
                last_read: None,
            }),
            Err(error) => {
                debug!("the initialisation failed ({error}): closing the session");
                close_session(&mut instrument, &options, SessionStage::Started);
                Err(error)
            }
        }
    }

    /// Ends the session: `LP 00` if the lamp may be on and `EP` if a sheet may be gripped
    /// (which **moves the paper**), then the LED idle (`IS 00`). Gives back the transport
    /// and the clock.
    ///
    /// On an error the transport and the clock are dropped with the session (for USB,
    /// the interface is released): a dead session cannot be used again, and a new one is
    /// started from a new transport after the instrument is power-cycled.
    ///
    /// # Errors
    ///
    /// [`Error::SessionDead`] if the session was dead (nothing was sent);
    /// [`SheetError::EjectFailed`] if a sheet may still be gripped because every `EP`
    /// failed (hold the instrument's button to eject it).
    pub fn close(mut self) -> Result<(T, C), Error> {
        self.instrument.ensure_alive()?;
        close_session(&mut self.instrument, &self.options, SessionStage::Initialised);
        self.instrument.ensure_survived()?;
        if self.instrument.mechanism().sheet().is_held() {
            return Err(SheetError::EjectFailed.into());
        }
        Ok(self.instrument.into_parts())
    }

    /// What the instrument said it is.
    #[must_use]
    pub const fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The calibration constants read at the start: each one the read needs, or why it is
    /// missing.
    #[must_use]
    pub const fn constants(&self) -> &LoadedConstants {
        &self.constants
    }

    /// The session's options.
    #[must_use]
    pub const fn options(&self) -> &Options {
        &self.options
    }

    /// The session's options, to change between sheets: the tolerances, the trigger, the
    /// head speed cap, the LED, the rescans and the detection required apply from the
    /// next sheet; [`Options::eject_at_init`] only applies at the start.
    pub const fn options_mut(&mut self) -> &mut Options {
        &mut self.options
    }

    /// The instrument, for diagnostics: what the driver knows of the mechanism, the
    /// events, the link.
    #[must_use]
    pub const fn instrument(&self) -> &Instrument<T, C> {
        &self.instrument
    }

    /// Whether a communication failure has killed the session: nothing more is sent until
    /// the instrument is power-cycled and a new session started.
    #[must_use]
    pub const fn is_session_dead(&self) -> bool {
        self.instrument.is_session_dead()
    }

    /// The diagnostics of the last page read that started (also of one that failed: as
    /// far as it got). A read refused before it started leaves them as they were.
    #[must_use]
    pub const fn last_read_info(&self) -> Option<&ReadInfo> {
        self.last_read.as_ref()
    }

    /// Checks a chart grid for this instrument: its geometry, and with the scale factors
    /// loaded, that its bars lie within the head's travel. Sends nothing.
    ///
    /// # Errors
    ///
    /// [`ChartError::NoGeometry`] for the placeholder unit grid; otherwise the first check
    /// that fails.
    pub fn check_chart(&self, grid: &ChartGrid) -> Result<Chart, ChartError> {
        match &self.constants.scale {
            Ok(scale) => Chart::check_for_instrument(grid, &self.options.tolerances, scale),
            Err(_) => Chart::check(grid, &self.options.tolerances),
        }
    }

    /// Checks a chart grid printed without alignment bars for this instrument: its
    /// geometry, with the scale factors loaded that the grid lies within the head's
    /// travel, and the choice of the edges that stand in for the bars from `layout`
    /// ([`Chart::check_patches`]). Sends nothing.
    ///
    /// # Errors
    ///
    /// [`ChartError::NoGeometry`] for the placeholder unit grid; otherwise the first check
    /// that fails.
    pub fn check_patch_chart(
        &self,
        grid: &ChartGrid,
        layout: &PatchLayout,
    ) -> Result<Chart, ChartError> {
        match &self.constants.scale {
            Ok(scale) => {
                Chart::check_patches_for_instrument(grid, layout, &self.options.tolerances, scale)
            }
            Err(_) => Chart::check_patches(grid, layout, &self.options.tolerances),
        }
    }

    /// Holds a sheet for reading: waits for the trigger [`Options::trigger`] asks for,
    /// then reads the lamp temperature (`MT`) and grips the sheet (`GP`), which **moves
    /// the paper**. Sends the LED ready (`IS 01`) first if it is not, and while waiting
    /// for the button `XY` every 250 ms.
    ///
    /// Refused, with nothing sent, if the calibration constants a read needs are not
    /// loaded, if the trigger is [`TriggerMode::Operator`] and `operator` cannot trigger,
    /// on a dead session, or while the head may be at the optics cleaning position
    /// ([`Refusal::HeadAtCleaningPosition`]; park it with [`Dtp70::park_head`]). If every
    /// `EP` of the last eject failed, the sheet is ejected again first (`LP 00` if the
    /// lamp may be on, `EP`). If a sheet is held already nothing is sent.
    ///
    /// If `GP` fails the page is cleaned up: a button hold waited out, the LED red unless
    /// the error is a user abort, the lamp off, the sheet ejected.
    ///
    /// # Errors
    ///
    /// The missing constant's [`Error::Calibration`];
    /// [`OptionError::OperatorCannotTrigger`]; [`Error::SessionDead`];
    /// [`Refusal::HeadAtCleaningPosition`]; the error of the eject before the grip; [`Error::Aborted`] if the operator or the button gives up
    /// the wait; [`SheetError::LampTooHot`] (nothing moved); the `MT` or `GP` error.
    pub fn hold_sheet(
        &mut self,
        operator: &mut impl Operator,
    ) -> Result<HeldSheet<'_, T, C>, Error> {
        self.constants.usable().inspect_err(|error| {
            debug!("sheet hold refused: {error}");
        })?;
        if self.options.trigger == TriggerMode::Operator && !operator.can_trigger() {
            debug!("sheet hold refused: the operator trigger, but the operator cannot trigger");
            return Err(OptionError::OperatorCannotTrigger.into());
        }
        self.instrument.ensure_alive()?;
        if self.instrument.mechanism().cleaning_position() == CleaningPosition::MayBeThere {
            let refusal = Refusal::HeadAtCleaningPosition { command: Mnemonic::Gp };
            debug!("sheet hold refused: {refusal}");
            return Err(refusal.into());
        }
        eject_again_after_failed_eject(&mut self.instrument)?;
        if self.instrument.mechanism().sheet().is_held() {
            debug!("sheet hold: a sheet is held already");
        } else {
            info!("sheet hold: LED ready, trigger, page start");
            start_page(&mut self.instrument, &self.options, operator, self.options.trigger)?;
        }
        Ok(HeldSheet { device: self, on_drop: OnDrop::FinishPage })
    }

    /// Moves the head to the optics cleaning position and leaves it there: sends
    /// `ML 04`, which **moves the head** to the centre of the measurement path, where the
    /// operator can reach the optics glass (from below), the UV filter lever and the white
    /// calibration reference (behind the front cover). The paper does not move and the
    /// lamp is not switched on. Never move the head by hand.
    ///
    /// From then on the session sends no scan and no mechanical command but `ML 00`
    /// ([`Dtp70::park_head`]) and `ML 04`, until an `ML 00` is answered: a sheet hold is
    /// refused. [`Dtp70::close`] does not park the head, and the next session does not
    /// know where this one left it: park it before a later session reads a sheet.
    ///
    /// # Errors
    ///
    /// [`Error::SessionDead`] (nothing sent); [`Refusal::MoveWhileBusy`] (nothing sent)
    /// if a sheet is or may be gripped (an eject failed), or the lamp may be on; the `ML`
    /// error (the head may then be anywhere between: it is treated as at the cleaning
    /// position).
    pub fn move_head_to_cleaning_position(&mut self) -> Result<(), Error> {
        info!("head to the optics cleaning position (ML 04)");
        self.instrument.move_to_location(Location::OpticsCleaning)
    }

    /// Parks the head: sends `ML 00`, which **moves the head** to its home position at
    /// X 0. The paper does not move. The way back from the optics cleaning position
    /// ([`Dtp70::move_head_to_cleaning_position`]); harmless when the head is parked
    /// already.
    ///
    /// # Errors
    ///
    /// [`Error::SessionDead`] (nothing sent); [`Refusal::MoveWhileBusy`] (nothing sent)
    /// if a sheet is or may be gripped (an eject failed); the `ML` error (the head is then
    /// still treated as at the cleaning position if it may have been there).
    pub fn park_head(&mut self) -> Result<(), Error> {
        self.instrument.ensure_alive()?;
        if self.instrument.mechanism().sheet().is_held() {
            let refusal =
                Refusal::MoveWhileBusy { location: Location::Park, reason: Busy::SheetHeld };
            debug!("head park refused: {refusal}");
            return Err(refusal.into());
        }
        info!("park the head (ML 00)");
        self.instrument.move_to_location(Location::Park)
    }

    /// Holds a sheet, reads `chart` on it and releases it: [`Dtp70::hold_sheet`],
    /// [`HeldSheet::read`], [`HeldSheet::release`].
    ///
    /// # Errors
    ///
    /// As the three; if the read succeeded but the eject failed, the eject's error (the
    /// sheet may still be gripped).
    pub fn read_sheet(
        &mut self,
        chart: &Chart,
        operator: &mut impl Operator,
    ) -> Result<SheetReading, Error> {
        let mut sheet = self.hold_sheet(operator)?;
        let reading = sheet.read(chart, operator)?;
        sheet.release()?;
        Ok(reading)
    }

    /// Refuses a chart read: if a sheet is held (and the session alive), the LED red, the
    /// lamp off and the sheet ejected first, so that it does not stay gripped through
    /// retries that cannot succeed. Returns `error`.
    fn refuse_read(&mut self, error: Error) -> Error {
        debug!("chart read refused: {error}");
        if self.instrument.mechanism().sheet().is_held() && !self.instrument.is_session_dead() {
            info!("chart read refused with a sheet held: LED red, lamp off, eject");
            // A dead session is reported by the finish's own check.
            let _ = set_led(&mut self.instrument, &self.options, LedState::Error);
            if let Err(finish) = finish_page(&mut self.instrument) {
                debug!("the eject after the refusal failed: {finish}");
            }
        }
        error
    }

    /// The chart read (see [`HeldSheet::read`]).
    fn read_chart(
        &mut self,
        chart: &Chart,
        operator: &mut impl Operator,
    ) -> Result<SheetReading, Error> {
        let sheet = self.instrument.mechanism().sheet();
        if matches!(sheet, Sheet::Held(held) if held.read) && !self.instrument.is_session_dead() {
            debug!("the sheet held was read already: release it first");
            return Err(SheetError::AlreadyRead.into());
        }
        let scale = self.constants.scale.as_ref().ok();
        if let Err(error) = chart.check_with(&self.options.tolerances, scale) {
            return Err(self.refuse_read(error.into()));
        }
        let constants: CalibrationConstants = match self.constants.usable() {
            Ok(constants) => constants,
            Err(error) => return Err(self.refuse_read(error.into())),
        };
        self.instrument.ensure_alive()?;
        eject_again_after_failed_eject(&mut self.instrument)?;
        if !self.instrument.mechanism().sheet().is_held() {
            info!(" No sheet held: gripping it");
            start_page(&mut self.instrument, &self.options, operator, TriggerMode::Program)?;
        }

        // No move or scan may end beyond the grid's bottom plus its trailer. Set after the
        // grip: a button hold read during it forgets the sheet's bounds.
        let ceiling = chart.y_ceiling(&constants.scale());
        if !self.instrument.set_y_ceiling(ceiling) {
            debug!("no sheet held for the Y ceiling: every forward move is refused");
        }
        debug!(
            "{} x {} patches ({} real) of {:.2} x {:.2} mm at {:.2}, {:.2}; Y ceiling {}",
            chart.cols(),
            chart.rows(),
            chart.patch_count(),
            chart.pitch_x().get(),
            chart.pitch_y().get(),
            chart.left_x().get(),
            chart.top_y().get(),
            ceiling.get()
        );

        let request = PageRequest { chart, constants: &constants, options: &self.options };
        let outcome =
            read_page(&mut self.instrument, operator, &mut self.alignment_divisor, request);
        self.last_read = Some(outcome.info.clone());
        let patches = outcome.patches?;
        self.instrument.mark_sheet_read();
        Ok(SheetReading::new(chart, patches, outcome.info))
    }

    /// The end of a held sheet: lamp off and eject, then the LED ready.
    fn clear_sheet(&mut self) -> Result<(), Error> {
        let result = finish_page(&mut self.instrument);
        if !self.instrument.is_session_dead() {
            info!("sheet clear: LED ready (IS 01 if not already)");
            // A death here is the next command's error.
            let _ = set_led(&mut self.instrument, &self.options, LedState::Ready);
        }
        result
    }
}

/// A sheet held for reading, from [`Dtp70::hold_sheet`].
///
/// [`read`](Self::read) reads a chart on it; [`release`](Self::release) switches the lamp
/// off and ejects it. Dropped without a release, it does the same best-effort: lamp off
/// and eject, with a failure only logged. Nothing is sent on a dead session, nor when the
/// last read failed: its error exit has switched the lamp off and ejected (or tried to)
/// already, and a sheet that may still be gripped is ejected by the next
/// [`Dtp70::hold_sheet`] before it grips.
// The bounds are on the struct because its `Drop` sends commands, and a `Drop` impl may
// not be more bounded than its type.
pub struct HeldSheet<'d, T: Transport, C: Clock> {
    device: &'d mut Dtp70<T, C>,
    on_drop: OnDrop,
}

/// What dropping a [`HeldSheet`] sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnDrop {
    /// Lamp off and eject, best-effort: the sheet is held, unread or read.
    FinishPage,
    /// Nothing: the sheet was released, or the last read failed and its error exit
    /// cleaned the page up.
    Nothing,
}

impl<T: Transport, C: Clock> fmt::Debug for HeldSheet<'_, T, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HeldSheet")
            .field("sheet", &self.device.instrument.mechanism().sheet())
            .finish_non_exhaustive()
    }
}

impl<T: Transport, C: Clock> HeldSheet<'_, T, C> {
    /// Reads `chart` on the sheet. **Moves the head and the paper** (forward and back),
    /// lights the lamp and sets the head speed; see the crate documentation for the
    /// steps. Between the steps the button and `operator` may abort the read.
    ///
    /// Refused, with nothing sent, if the sheet has been read already or the session is
    /// dead. Refused with the sheet ejected (the LED red, `LP 00`, `EP`) if the chart does
    /// not fit this instrument (its bars beyond the head's travel with this instrument's
    /// scale, or its patches too narrow with the session's tolerances) or the calibration
    /// constants are not usable. If the last eject failed, or a failed read ejected the
    /// sheet, a sheet is gripped first (`MT`, `GP`, no trigger wait).
    ///
    /// On success the sheet stays gripped with the lamp on, for the release. On an error
    /// the page is cleaned up: a button hold waited out, the LED red unless the error is
    /// a user abort, the lamp off, the sheet ejected; the diagnostics of the failed read
    /// are in [`Dtp70::last_read_info`]. Dropping the guard after a failed read then sends
    /// nothing; [`release`](Self::release) sends what is left to do (`EP` again if every
    /// `EP` of the clean-up failed) and the LED ready.
    ///
    /// # Errors
    ///
    /// [`SheetError::AlreadyRead`]; [`Error::Chart`] or [`Error::Calibration`] for a chart
    /// or constants refused; [`Error::SessionDead`]; the grip's errors; the read's:
    /// [`Error::Alignment`] (no edge, mark not found, offset or skew beyond tolerance),
    /// [`Error::Measurement`] (a patch without readings, fewer than `MinReads`),
    /// [`Error::Calibration`] (a calibration or its check failed, the lamp went off in a
    /// row), [`Error::Aborted`], [`Error::Refused`], an instrument or transport error.
    pub fn read(
        &mut self,
        chart: &Chart,
        operator: &mut impl Operator,
    ) -> Result<SheetReading, Error> {
        let result = self.device.read_chart(chart, operator);
        self.on_drop = match &result {
            Ok(_) => OnDrop::FinishPage,
            // Refused with nothing sent: the sheet is held as it was.
            Err(Error::Sheet(SheetError::AlreadyRead)) => self.on_drop,
            // Every other failure ran the page's clean-up (or found nothing to clean up).
            Err(_) => OnDrop::Nothing,
        };
        result
    }

    /// Releases the sheet: `LP 00` if the lamp may be on, `EP` (which **moves the
    /// paper**, sent again up to three times if it is answered with an error) if a sheet
    /// is held, then the LED ready (`IS 01`) if it is not.
    ///
    /// # Errors
    ///
    /// [`Error::SessionDead`] on a dead session (nothing sent); the `LP` error;
    /// [`SheetError::EjectFailed`] if every `EP` failed (the next sheet hold ejects
    /// again before it grips).
    pub fn release(mut self) -> Result<(), Error> {
        self.on_drop = OnDrop::Nothing;
        self.device.clear_sheet()
    }

    /// The session the sheet is held in.
    #[must_use]
    pub const fn device(&self) -> &Dtp70<T, C> {
        self.device
    }
}

impl<T: Transport, C: Clock> Drop for HeldSheet<'_, T, C> {
    /// Best-effort: lamp off and eject, a failure logged; nothing after a release or a
    /// failed read.
    fn drop(&mut self) {
        if self.on_drop == OnDrop::Nothing || self.device.instrument.is_session_dead() {
            return;
        }
        if let Err(error) = finish_page(&mut self.device.instrument) {
            warn!("a sheet dropped without its release could not be ejected: {error}");
        }
    }
}

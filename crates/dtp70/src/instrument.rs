//! The instrument: every command, guarded, sent and accounted for.
//!
//! [`Instrument`] joins the link (the exchanges over the transport) and the [`Mechanism`].
//! Every command takes the same
//! route, in this order:
//!
//! 1. refuse on a dead session;
//! 2. drain frames left in the receive buffer, and record what they say (a button hold
//!    already queued resets the mechanism record, so the guards see it);
//! 3. check the guards; on a refusal nothing is sent;
//! 4. send the frame in one write and read the reply (or the stream);
//! 5. record the events that came, then update the mechanism record from the reply,
//!    successful or not;
//! 6. decode the reply.

use std::fmt;
use std::time::Duration;

use log::debug;

pub use crate::link::EventLog;

use crate::error::{Error, FatalError, ProtocolError};
use crate::link::{Drained, Link, MaybeReply, Prepared, Reply, StreamEnd};
use crate::mechanism::{Mechanism, Outcome, Setting, SheetAtStart};
use crate::protocol::command::{
    ALIGNMENT_RECORD_BYTES, AlignmentRecord, AlignmentScan, Command, CommandForm, EjectSheet,
    GripSheet, HeadMove, LampMode, LedState, Location, MEASUREMENT_RECORD_BYTES, MeasurementRecord,
    MoveHead, MoveToLocation, Position, RawScale, ReadAlignmentDivisor, ReadBlob, ReadBlobSize,
    ReadChannelWavelength, ReadHeadPosition, ReadHeadSpeed, ReadLampCompensation, ReadLampMode,
    ReadLampTemperature, ReadLampUsage, ReadModelName, ReadPlaqueReflectance, ReadSampleRate,
    ReadScaleFactors, ReadSerialNumber, ReadUvRatio, ReadVersion, ReadWhiteBaseline, ReadingCount,
    Request, Reset, RowScan, SampleRate, SerialSlot, SetHeadSpeed, SetLampMode, SetLed,
    SetSampleRate, StreamCommand, SwitchLampOff, TextReply, UvRatioIndex, VersionId, split_records,
};
use crate::protocol::event::Event;
use crate::protocol::frame::FrameStatus;
use crate::transport::{Clock, Transport};
use crate::units::{Band, Celsius, HeadSpeed, ScaleFactors, YTicks};

/// A method public to the crate's own integration tests with the feature `test-hooks`, and
/// crate-internal otherwise: it sets what the guards check against without a chart read.
macro_rules! test_hook {
    ($(#[$meta:meta])* fn $name:ident $($rest:tt)*) => {
        #[cfg(feature = "test-hooks")]
        $(#[$meta])*
        pub fn $name $($rest)*

        #[cfg(not(feature = "test-hooks"))]
        $(#[$meta])*
        pub(crate) fn $name $($rest)*
    };
}

/// The instrument in one session: the link, and what the driver knows about the
/// mechanism and the LED.
pub struct Instrument<T, C> {
    link: Link<T, C>,
    mechanism: Mechanism,
    led: Option<LedState>,
    led_unsupported: bool,
}

impl<T, C> fmt::Debug for Instrument<T, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Instrument")
            .field("link", &self.link)
            .field("mechanism", &self.mechanism)
            .field("led", &self.led)
            .field("led_unsupported", &self.led_unsupported)
            .finish()
    }
}

/// Records what arrived: events change the mechanism record and the LED, a stale reply
/// makes the head position unknown.
fn record_drained(mechanism: &mut Mechanism, led: &mut Option<LedState>, drained: &[Drained]) {
    for item in drained {
        match item {
            Drained::Event(event) => record_event(mechanism, led, *event),
            Drained::StaleReply { .. } => mechanism.apply_stale_reply(),
        }
    }
}

/// Steps 1 to 3 of the route: refuses on a dead session, drains and records the frames
/// left in the receive buffer, then checks the guards for `request`. Returns the link
/// ready to send. On an error nothing is sent.
///
/// It takes the instrument's fields one by one so that the link stays borrowed for the
/// send while the mechanism record is updated before it.
fn guarded<'a, T: Transport, C: Clock>(
    link: &'a mut Link<T, C>,
    mechanism: &mut Mechanism,
    led: &mut Option<LedState>,
    request: &Request,
) -> Result<Prepared<'a, T, C>, Error> {
    let prepared = link.prepare()?;
    record_drained(mechanism, led, prepared.drained());
    if let Err(refusal) = mechanism.check(request) {
        debug!("{request} refused: {refusal}");
        return Err(refusal.into());
    }
    Ok(prepared)
}

/// Records an event. A button hold also resets the LED (the firmware set it idle), so the
/// next LED setting is sent.
fn record_event(mechanism: &mut Mechanism, led: &mut Option<LedState>, event: Event) {
    mechanism.apply_event(event);
    if event == Event::ButtonHeld {
        *led = None;
    }
}

/// The error for a reply or stream status other than OK.
fn status_error(command: crate::protocol::command::Mnemonic, status: FrameStatus) -> Error {
    match status {
        FrameStatus::Error(status) if status.is_from_instrument() => {
            Error::Instrument { command, status }
        }
        _ => {
            let byte = status.byte();
            debug!("{command} answered status {byte:#04x}, which the driver does not expect");
            Error::Protocol(ProtocolError::UnexpectedStatus { command, status: byte })
        }
    }
}

impl<T: Transport, C: Clock> Instrument<T, C> {
    /// A new session over `transport`, timed by `clock`. Nothing is known about the
    /// mechanism; the sheet is as `sheet` says. Sends nothing.
    pub fn new(transport: T, clock: C, sheet: SheetAtStart) -> Self {
        Self {
            link: Link::new(transport, clock),
            mechanism: Mechanism::new(sheet),
            led: None,
            led_unsupported: false,
        }
    }

    /// Ends the session and gives back the transport and the clock.
    pub fn into_parts(self) -> (T, C) {
        self.link.into_parts()
    }

    /// The link.
    #[must_use]
    pub(crate) const fn link(&self) -> &Link<T, C> {
        &self.link
    }

    /// The failure that killed the session, if one did.
    #[must_use]
    pub const fn death(&self) -> Option<&FatalError> {
        self.link.death()
    }

    /// The mechanism record.
    #[must_use]
    pub const fn mechanism(&self) -> &Mechanism {
        &self.mechanism
    }

    /// The mechanism record, to set up a unit test's state directly.
    #[cfg(test)]
    pub(crate) const fn mechanism_mut_for_tests(&mut self) -> &mut Mechanism {
        &mut self.mechanism
    }

    /// The LED state last set and acknowledged, `None` if not known (at the session start
    /// and after a button hold).
    #[must_use]
    pub const fn led(&self) -> Option<LedState> {
        self.led
    }

    /// Whether an `IS` was answered with an error other than 0x14 in this session, so the
    /// LED is not used again until a new session.
    #[must_use]
    pub const fn led_unsupported(&self) -> bool {
        self.led_unsupported
    }

    /// Records that the LED is not to be used for the rest of the session.
    pub(crate) const fn mark_led_unsupported(&mut self) {
        self.led_unsupported = true;
    }

    /// Records again what a button hold made the firmware do, in case a command sent
    /// since the hold's event changed the record (a stream lights the lamp): no sheet
    /// gripped, the lamp off, the LED not known. Sends nothing.
    pub(crate) const fn record_hold_aftermath(&mut self) {
        self.mechanism.assume_no_sheet();
        self.mechanism.assume_lamp_off();
        self.led = None;
    }

    /// The events recorded.
    #[must_use]
    pub const fn events(&self) -> &EventLog {
        self.link.events()
    }

    /// The events recorded, to clear the ones acted on.
    pub(crate) const fn events_mut(&mut self) -> &mut EventLog {
        self.link.events_mut()
    }

    /// Whether the session is dead.
    #[must_use]
    pub const fn is_session_dead(&self) -> bool {
        self.link.is_dead()
    }

    /// Refuses on a dead session, before anything is sent. Sends nothing.
    ///
    /// # Errors
    ///
    /// [`Error::SessionDead`] with the failure that killed the session.
    pub(crate) fn ensure_alive(&self) -> Result<(), Error> {
        match self.link.death() {
            Some(cause) => Err(Error::SessionDead(cause.clone())),
            None => Ok(()),
        }
    }

    /// Checks, after an operation that tolerates failures, that the session did not die
    /// under it. Sends nothing.
    ///
    /// # Errors
    ///
    /// The failure that killed the session, as the command it killed reported it
    /// ([`Error::Transport`] or [`Error::Protocol`]), not [`Error::SessionDead`]: the
    /// operation that ends with this check is the one the session died under.
    pub(crate) fn ensure_survived(&self) -> Result<(), Error> {
        match self.link.death() {
            Some(cause) => Err(Error::from(cause.clone())),
            None => Ok(()),
        }
    }

    /// Runs a query whose failure is tolerated unless the session died: its value, or
    /// `None` if it failed with the session alive (logged as `what` not loaded). Sends
    /// what `query` sends.
    ///
    /// # Errors
    ///
    /// The failure that killed the session, if the query or one before it did (as
    /// [`Self::ensure_survived`]).
    pub(crate) fn soft_query<V>(
        &mut self,
        query: impl FnOnce(&mut Self) -> Result<V, Error>,
        what: &str,
    ) -> Result<Option<V>, Error> {
        match query(self) {
            Ok(value) => Ok(Some(value)),
            Err(error) => {
                self.ensure_survived()?;
                debug!("{what} failed ({error}), not loaded");
                Ok(None)
            }
        }
    }

    /// The clock's time.
    #[must_use]
    pub fn now(&self) -> Duration {
        self.link.now()
    }

    /// Waits on the clock.
    pub fn sleep(&mut self, duration: Duration) {
        self.link.sleep(duration);
    }

    /// Kills the session because the replies were found one out of step at its start.
    /// Returns the error to report.
    pub(crate) fn declare_out_of_step(&mut self) -> Error {
        self.link.declare_out_of_step()
    }

    // -----------------------------------------------------------------------------------
    // The mechanism record, as the layers above set it

    /// Uses the instrument's `SF` scale for the guards from now on.
    pub(crate) const fn set_scale_factors(&mut self, scale: ScaleFactors) {
        self.mechanism.set_scale(scale);
    }

    test_hook! {
        /// Runs `read` with reverse feeds and diagonal row scans allowed (a sheet read),
        /// and forbids them again when it returns, whatever it returns: they cannot stay
        /// allowed after the read.
        fn with_reverse_moves<R>(&mut self, read: impl FnOnce(&mut Self) -> R) -> R {
            self.mechanism.set_reverse_moves_allowed(true);
            let result = read(self);
            self.mechanism.set_reverse_moves_allowed(false);
            result
        }
    }

    test_hook! {
        /// Sets the highest Y a forward move may reach on the held sheet (a chart read
        /// sets it from the chart). Returns `false`, changing nothing, if no sheet is held.
        fn set_y_ceiling(&mut self, ceiling: YTicks) -> bool {
            self.mechanism.set_y_ceiling(ceiling)
        }
    }

    /// Records that a chart read succeeded on the held sheet.
    pub(crate) const fn mark_sheet_read(&mut self) {
        self.mechanism.mark_sheet_read();
    }

    /// Records that every `EP` of an eject failed.
    pub(crate) const fn mark_eject_failed(&mut self) {
        self.mechanism.mark_eject_failed();
    }

    /// Records that no sheet is gripped, without an `EP` (the caller says so).
    pub(crate) const fn assume_no_sheet(&mut self) {
        self.mechanism.assume_no_sheet();
    }

    /// Takes the lamp epoch flag (see [`Mechanism::lamp_epoch_pending`]).
    pub(crate) const fn take_lamp_epoch_pending(&mut self) -> bool {
        self.mechanism.take_lamp_epoch_pending()
    }

    /// Takes the count of lamp-off events in a sheet read.
    pub(crate) const fn take_lamp_off_events_in_read(&mut self) -> u32 {
        self.mechanism.take_lamp_off_events_in_read()
    }

    // -----------------------------------------------------------------------------------
    // The route of every command

    /// Sends a command and decodes its reply: drain, guard, send, reply, bookkeeping.
    ///
    /// # Errors
    ///
    /// [`Error::SessionDead`]; [`Error::Refused`] (nothing sent); a transport or framing
    /// failure (the session is then dead); [`Error::Instrument`] for a non-zero status;
    /// [`Error::Protocol`] for a reply of the wrong length or an unexpected status.
    pub fn command<F: CommandForm>(&mut self, form: F) -> Result<F::Reply, Error> {
        let command: Command = form.into();
        let prepared = guarded(
            &mut self.link,
            &mut self.mechanism,
            &mut self.led,
            &Request::Command(command),
        )?;
        let reply = prepared.exchange(&command)?;
        self.finish(form, &command, &reply)
    }

    /// Reads the next reply for `form` without sending anything (a reply to a command
    /// already answered once, read at the session start to get back in step), and records
    /// it as the reply to `form`. Every timeout is fatal.
    ///
    /// # Errors
    ///
    /// As [`Self::command`], except that nothing is refused.
    pub fn read_next_reply<F: CommandForm>(&mut self, form: F) -> Result<F::Reply, Error> {
        let command: Command = form.into();
        let reply = self.link.read_reply(command.reply_timeout())?;
        self.finish(form, &command, &reply)
    }

    /// Reads a reply that may not come for `form`, sending nothing: the session start's
    /// read for a stale reply. `Ok(None)` if nothing came (the session stays alive).
    ///
    /// # Errors
    ///
    /// As [`Self::read_next_reply`].
    pub fn read_next_reply_if_any<F: CommandForm>(
        &mut self,
        form: F,
    ) -> Result<Option<F::Reply>, Error> {
        let command: Command = form.into();
        match self.link.read_reply_if_any(command.reply_timeout())? {
            MaybeReply::Reply(reply) => self.finish(form, &command, &reply).map(Some),
            MaybeReply::Nothing { events } => {
                for event in events {
                    record_event(&mut self.mechanism, &mut self.led, event);
                }
                Ok(None)
            }
        }
    }

    /// Records a reply's events, updates the mechanism record, and decodes the reply.
    fn finish<F: CommandForm>(
        &mut self,
        form: F,
        command: &Command,
        reply: &Reply,
    ) -> Result<F::Reply, Error> {
        for event in &reply.events {
            record_event(&mut self.mechanism, &mut self.led, *event);
        }
        let request = Request::Command(*command);
        let button_held = self.link.events().button_held();
        let mnemonic = command.mnemonic();
        if reply.status != FrameStatus::Ok {
            let user_abort = reply.status.is_user_abort();
            self.mechanism.apply_reply(&request, Outcome::Failed { user_abort }, button_held);
            return Err(status_error(mnemonic, reply.status));
        }
        self.mechanism.apply_reply(&request, Outcome::Answered(&reply.payload), button_held);
        if let Command::SetLed(SetLed(state)) = *command {
            self.led = Some(state);
        }
        form.decode_reply(&reply.payload)
            .map_err(|error| ProtocolError::from_reply(mnemonic, error).into())
    }

    /// Runs a stream and splits its data into records of `N` bytes.
    fn stream<const N: usize>(&mut self, stream: StreamCommand) -> Result<Vec<[u8; N]>, Error> {
        let request = Request::Stream(stream);
        let mnemonic = stream.mnemonic();
        let prepared = guarded(&mut self.link, &mut self.mechanism, &mut self.led, &request)?;
        self.mechanism.note_stream_sent(&stream);
        let reply = prepared.stream(&stream)?;
        for event in &reply.events {
            record_event(&mut self.mechanism, &mut self.led, *event);
        }
        let button_held = self.link.events().button_held();
        match reply.end {
            StreamEnd::Complete(data) => {
                self.mechanism.apply_reply(&request, Outcome::Answered(&[]), button_held);
                split_records::<N>(&data).map_err(|length| {
                    ProtocolError::RecordLength { command: mnemonic, record_bytes: N, length }
                        .into()
                })
            }
            StreamEnd::TooLong => {
                self.mechanism.apply_reply(&request, Outcome::Answered(&[]), button_held);
                Err(ProtocolError::StreamTooLong {
                    command: mnemonic,
                    limit: crate::link::MAX_STREAM_BYTES,
                }
                .into())
            }
            StreamEnd::Failed { status } => {
                let user_abort = status.is_user_abort();
                self.mechanism.apply_reply(&request, Outcome::Failed { user_abort }, button_held);
                Err(status_error(mnemonic, status))
            }
        }
    }

    // -----------------------------------------------------------------------------------
    // Identity and constants (read-only queries; nothing moves)

    /// `MN`: the model name. Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn model_name(&mut self) -> Result<TextReply, Error> {
        self.command(ReadModelName)
    }

    /// `VI id`: a version string. Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn version(&mut self, id: VersionId) -> Result<TextReply, Error> {
        self.command(ReadVersion(id))
    }

    /// `SN slot`: a serial number. Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn serial_number(&mut self, slot: SerialSlot) -> Result<TextReply, Error> {
        self.command(ReadSerialNumber(slot))
    }

    /// `SF`: the raw scale factors. Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn scale_factors(&mut self) -> Result<RawScale, Error> {
        self.command(ReadScaleFactors)
    }

    /// `FS wl`: a channel's actual centre wavelength, nm x 100. Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn channel_wavelength(&mut self, band: Band) -> Result<u32, Error> {
        self.command(ReadChannelWavelength(band))
    }

    /// `LC wl`: a channel's lamp compensation coefficient x 1e7. Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn lamp_compensation(&mut self, band: Band) -> Result<u32, Error> {
        self.command(ReadLampCompensation(band))
    }

    /// `LW wl`: the white plaque's reflectance in a channel, percent x 1e6. Sends the
    /// query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn plaque_reflectance(&mut self, band: Band) -> Result<i32, Error> {
        self.command(ReadPlaqueReflectance(band))
    }

    /// `UR n`: a UV ratio x 1e7. Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn uv_ratio(&mut self, index: UvRatioIndex) -> Result<u32, Error> {
        self.command(ReadUvRatio(index))
    }

    /// `GC`: the protected blob's size, bytes. Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn blob_size(&mut self) -> Result<u16, Error> {
        self.command(ReadBlobSize)
    }

    /// `GC off len`: `length` bytes of the protected blob from `offset`. Sends the query
    /// only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`]; a reply of another length is an error.
    pub fn read_blob(&mut self, offset: u16, length: u16) -> Result<Vec<u8>, Error> {
        self.command(ReadBlob { offset, length })
    }

    /// `MT`: the lamp temperature. Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn lamp_temperature(&mut self) -> Result<Celsius, Error> {
        self.command(ReadLampTemperature)
    }

    /// `GG 00`: the lamp usage counter, the lamp's on time (the counter counts whole
    /// seconds). Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn lamp_usage(&mut self) -> Result<Duration, Error> {
        self.command(ReadLampUsage)
    }

    /// `XY`: the head position. Also refreshes the guards' record (and sets the Y floor
    /// after a grip). Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn head_position(&mut self) -> Result<Position, Error> {
        self.command(ReadHeadPosition)
    }

    /// `AF`: the divisor of alignment scan positions. Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn alignment_divisor(&mut self) -> Result<u8, Error> {
        self.command(ReadAlignmentDivisor)
    }

    /// `SS`: the factory 560 nm white count. Sends the query only.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn white_baseline(&mut self) -> Result<u16, Error> {
        self.command(ReadWhiteBaseline)
    }

    // -----------------------------------------------------------------------------------
    // LED and settings (nothing moves)

    /// `IS v`: sets the LED, whatever it shows now. Nothing moves.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn set_led(&mut self, state: LedState) -> Result<(), Error> {
        self.command(SetLed(state))
    }

    /// `HS v`, only if the head speed is not known to be `speed` already. Nothing moves.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn set_head_speed(&mut self, speed: HeadSpeed) -> Result<(), Error> {
        if self.mechanism.settings().head_speed == Some(Setting::Known(speed)) {
            return Ok(());
        }
        self.command(SetHeadSpeed(speed))
    }

    /// The head speed in force: the one last set or read, queried with `HS` only if it is
    /// not known. Nothing moves.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn head_speed(&mut self) -> Result<Setting<HeadSpeed>, Error> {
        match self.mechanism.settings().head_speed {
            Some(speed) => Ok(speed),
            None => self.command(ReadHeadSpeed).map(Setting::<HeadSpeed>::reported),
        }
    }

    /// `LM v`, only if the lamp mode is not known to be `mode` already. Nothing moves.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn set_lamp_mode(&mut self, mode: LampMode) -> Result<(), Error> {
        if self.mechanism.settings().lamp_mode == Some(Setting::Known(mode)) {
            return Ok(());
        }
        self.command(SetLampMode(mode))
    }

    /// The lamp mode in force: the one last set or read, queried with `LM` only if it is
    /// not known. Nothing moves.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn lamp_mode(&mut self) -> Result<Setting<LampMode>, Error> {
        match self.mechanism.settings().lamp_mode {
            Some(mode) => Ok(mode),
            None => self.command(ReadLampMode).map(Setting::<LampMode>::reported),
        }
    }

    /// `SR v`, only if the sample rate is not known to be `rate` already. Nothing moves.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn set_sample_rate(&mut self, rate: SampleRate) -> Result<(), Error> {
        if self.mechanism.settings().sample_rate == Some(Setting::Known(rate)) {
            return Ok(());
        }
        self.command(SetSampleRate(rate))
    }

    /// The sample rate in force: the one last set or read, queried with `SR` only if it
    /// is not known. Nothing moves.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn sample_rate(&mut self) -> Result<Setting<SampleRate>, Error> {
        match self.mechanism.settings().sample_rate {
            Some(rate) => Ok(rate),
            None => self.command(ReadSampleRate).map(Setting::<SampleRate>::reported),
        }
    }

    /// `LP 00`: switches the lamp off now. Nothing moves.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn switch_lamp_off(&mut self) -> Result<(), Error> {
        self.command(SwitchLampOff)
    }

    // -----------------------------------------------------------------------------------
    // Paper and head

    /// `GP`: grips the sheet and pulls it in by 2-3 mm. **Moves the paper** (the rollers
    /// run whether or not a sheet is in).
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn grip_sheet(&mut self) -> Result<(), Error> {
        self.command(GripSheet)
    }

    /// `EP`: pushes the sheet out. **Moves the paper.** Harmless with an empty feeder.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn eject_sheet(&mut self) -> Result<(), Error> {
        self.command(EjectSheet)
    }

    /// `MR`: the reset of unknown scope sent before each calibration. Nothing has been
    /// seen to move; the head position and the tracked settings become unknown.
    ///
    /// # Errors
    ///
    /// As [`Self::command`].
    pub fn reset(&mut self) -> Result<(), Error> {
        self.command(Reset)
    }

    /// `ML n`: **moves the head** to a fixed location; Y is unchanged. No pause follows
    /// here (the readings need about 30 ms to settle after it; the calibration waits).
    /// For `ML 04`, the optics cleaning position, the guards
    /// allow it only when the instrument is idle, and after it nothing mechanical
    /// but `ML 00` until an `ML 00` is answered.
    ///
    /// # Errors
    ///
    /// As [`Self::command`]; [`Error::Refused`] if a guard refuses (nothing sent).
    pub fn move_to_location(&mut self, location: Location) -> Result<(), Error> {
        self.command(MoveToLocation(location))
    }

    /// `MH dx dy`: **moves the head and the paper** relative to where they are. Guarded:
    /// needs a known position (`XY`), stays within the X travel, and feeds paper only with
    /// a sheet held, between its floor and ceiling.
    ///
    /// # Errors
    ///
    /// As [`Self::command`]; [`Error::Refused`] if a guard refuses (nothing sent).
    pub fn move_head_by(&mut self, head_move: HeadMove) -> Result<(), Error> {
        self.command(MoveHead(head_move))
    }

    // -----------------------------------------------------------------------------------
    // Streams

    /// `CS n`: n readings at the current position. Lights the lamp if the lamp mode is
    /// on; nothing moves. Returns the raw records, the stream's header record first.
    ///
    /// # Errors
    ///
    /// As [`Self::command`]; [`ProtocolError::StreamTooLong`] or
    /// [`ProtocolError::RecordLength`] for data that cannot be right.
    pub fn scan_stationary(
        &mut self,
        count: ReadingCount,
    ) -> Result<Vec<MeasurementRecord>, Error> {
        self.stream::<MEASUREMENT_RECORD_BYTES>(StreamCommand::Stationary(count))
    }

    /// `MS dx dy`: readings while the head **moves** by dx (and the paper by dy for a
    /// rotated sheet). Guarded like [`Self::move_head_by`]; a diagonal scan only inside a
    /// sheet read and within the 1 degree rotation. Returns the raw records, the header
    /// first. The head stops early at the firmware's X stop with a normal end.
    ///
    /// # Errors
    ///
    /// As [`Self::scan_stationary`]; [`Error::Refused`] if a guard refuses.
    pub fn scan_moving(&mut self, scan: RowScan) -> Result<Vec<MeasurementRecord>, Error> {
        self.stream::<MEASUREMENT_RECORD_BYTES>(StreamCommand::Moving(scan))
    }

    /// `AS 540 n dir 0`: one 540 nm reading per tick while the head or the paper
    /// **moves** n ticks in a direction. Lights the lamp. Guarded: a known position, the
    /// end inside the X travel and the Y rules, backwards only inside a sheet read.
    /// Returns the raw records (no header).
    ///
    /// # Errors
    ///
    /// As [`Self::scan_moving`].
    pub fn scan_alignment(&mut self, scan: AlignmentScan) -> Result<Vec<AlignmentRecord>, Error> {
        self.stream::<ALIGNMENT_RECORD_BYTES>(StreamCommand::Alignment(scan))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mechanism::{HeadPosition, Lamp, Refusal, Sheet, TrackedSettings, YFloor};
    use crate::protocol::command::{ScanDirection, TickOffset};
    use crate::protocol::status::InstrumentStatus;
    use crate::test_support::{Script, TestInstrument, event, frame, position, reply, start};
    use crate::transport::TransportError;
    use crate::units::{XTicks, YTicks};

    /// A sheet gripped at Y 274 with the chart ceiling at 2000 and the head at 0, 274.
    fn gripped() -> (Script, TestInstrument) {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[]);
        instrument.grip_sheet().unwrap();
        script.ok(&position(0, 274));
        instrument.head_position().unwrap();
        assert!(instrument.set_y_ceiling(YTicks::new(2000)));
        (script, instrument)
    }

    fn head_move(dx: i32, dy: i32) -> HeadMove {
        HeadMove::new(TickOffset::new(XTicks::new(dx), YTicks::new(dy))).unwrap()
    }

    #[test]
    fn a_grip_and_moves() {
        let (script, mut instrument) = gripped();
        assert_eq!(instrument.mechanism().y_floor(), Some(YTicks::new(274)));
        script.ok(&[]);
        instrument.move_head_by(head_move(10, 100)).unwrap();
        assert_eq!(
            instrument.mechanism().position(),
            HeadPosition::Known { x: XTicks::new(10), y: YTicks::new(374), uncertainty: 1 }
        );
        assert_eq!(script.sent(), ["GP", "XY", "MH 00 00 00 0a 00 00 00 64"]);
    }

    #[test]
    fn a_hold_already_buffered_is_seen_by_the_guards() {
        // The hold event came in behind the XY reply; the MH that follows is refused and
        // nothing is sent.
        let (script, mut instrument) = gripped();
        script.ok(&[]);
        instrument.set_led(LedState::Ready).unwrap();
        let mut bytes = reply(0, &position(300, 274));
        bytes.extend(event(0xFF, 4));
        script.packet(&bytes);
        instrument.head_position().unwrap();
        assert!(!instrument.events().button_held());
        let sent = script.writes().len();
        let error = instrument.move_head_by(head_move(300, 0)).unwrap_err();
        assert_eq!(
            error,
            Error::Refused(Refusal::PositionUnknown {
                command: crate::protocol::command::Mnemonic::Mh
            })
        );
        assert_eq!(script.writes().len(), sent);
        assert!(instrument.events().button_held());
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
        assert_eq!(
            (instrument.mechanism().y_floor(), instrument.mechanism().y_ceiling()),
            (None, None)
        );
        assert_eq!(instrument.led(), None);
        assert!(!instrument.is_session_dead());
    }

    #[test]
    fn a_stale_reply_makes_the_position_unknown() {
        let (script, mut instrument) = gripped();
        let mut bytes = reply(0, &position(0, 274));
        bytes.extend(reply(0, &position(0, 274)));
        script.packet(&bytes);
        instrument.head_position().unwrap();
        let sent = script.writes().len();
        assert!(matches!(
            instrument.move_head_by(head_move(5, 0)),
            Err(Error::Refused(Refusal::PositionUnknown { .. }))
        ));
        assert_eq!(script.writes().len(), sent);
        script.ok(&position(0, 274));
        instrument.head_position().unwrap();
        script.ok(&[]);
        instrument.move_head_by(head_move(5, 0)).unwrap();
    }

    #[test]
    fn settings_are_sent_only_to_change_them() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[]);
        script.ok(&[]);
        script.ok(&[]);
        instrument.set_head_speed(HeadSpeed::BASE).unwrap();
        instrument.set_lamp_mode(LampMode::On).unwrap();
        instrument.set_sample_rate(SampleRate::PerSecond100).unwrap();
        instrument.set_head_speed(HeadSpeed::BASE).unwrap();
        instrument.set_lamp_mode(LampMode::On).unwrap();
        instrument.set_sample_rate(SampleRate::PerSecond100).unwrap();
        assert_eq!(instrument.head_speed().unwrap(), Setting::Known(HeadSpeed::BASE));
        assert_eq!(instrument.lamp_mode().unwrap(), Setting::Known(LampMode::On));
        assert_eq!(instrument.sample_rate().unwrap(), Setting::Known(SampleRate::PerSecond100));
        assert_eq!(script.sent(), ["HS 03 e8", "LM 01", "SR 00 64"]);
        // MR forgets them: the next read queries, the next set sends.
        script.ok(&[]);
        instrument.reset().unwrap();
        script.ok(&[0x02, 0x93]);
        assert_eq!(instrument.head_speed().unwrap().ticks_per_second(), 659);
        assert_eq!(instrument.head_speed().unwrap().ticks_per_second(), 659);
        script.ok(&[]);
        instrument.set_head_speed(HeadSpeed::BASE).unwrap();
        assert_eq!(script.sent()[3..], ["MR", "HS", "HS 03 e8"]);
        // A failed set is sent again next time.
        script.status(0x04);
        assert!(instrument.set_head_speed(HeadSpeed::DEFAULT_ROW_MAX).is_err());
        assert_eq!(instrument.mechanism().settings().head_speed, None);
        assert_eq!(instrument.mechanism().settings().lamp_mode, None);
    }

    #[test]
    fn statuses_become_errors() {
        // A status the driver raises itself, or one above 0x7F, never reads as the driver's
        // own finding.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        for (status, expected) in [
            (
                0x93,
                Error::Protocol(ProtocolError::UnexpectedStatus {
                    command: crate::protocol::command::Mnemonic::Gp,
                    status: 0x93,
                }),
            ),
            (
                0x3A,
                Error::Protocol(ProtocolError::UnexpectedStatus {
                    command: crate::protocol::command::Mnemonic::Gp,
                    status: 0x3A,
                }),
            ),
            (
                0x04,
                Error::Instrument {
                    command: crate::protocol::command::Mnemonic::Gp,
                    status: InstrumentStatus::BadParameters,
                },
            ),
        ] {
            script.status(status);
            assert_eq!(instrument.grip_sheet().unwrap_err(), expected);
            // A GP that failed may have gripped a sheet: recorded as held, so a clean-up
            // ejects.
            assert!(instrument.mechanism().sheet().is_held());
            script.ok(&[]);
            instrument.eject_sheet().unwrap();
            assert!(!instrument.is_session_dead());
        }
        // 0x14: the firmware ejected by itself; nothing is recorded as held.
        script.status(0x14);
        let error = instrument.grip_sheet().unwrap_err();
        assert!(error.is_user_abort());
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
        assert!(instrument.events().user_abort_status());
    }

    #[test]
    fn replies_of_the_wrong_length() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[0, 1]);
        assert!(matches!(
            instrument.head_position(),
            Err(Error::Protocol(ProtocolError::ReplyLength { expected: 4, actual: 2, .. }))
        ));
        assert_eq!(instrument.mechanism().position(), HeadPosition::Unknown);
        script.ok(&[0; 5]);
        assert!(matches!(
            instrument.head_position(),
            Err(Error::Protocol(ProtocolError::ReplyTooLong { limit: 4, actual: 5, .. }))
        ));
        // An action's reply over 64 bytes is an error, but the action was done.
        script.ok(&[0; 65]);
        assert!(instrument.grip_sheet().is_err());
        assert!(
            matches!(instrument.mechanism().sheet(), Sheet::Held(held) if held.floor == YFloor::Pending)
        );
        assert!(!instrument.is_session_dead());
        script.ok(&position(0, 274));
        assert_eq!(instrument.head_position().unwrap().y, YTicks::new(274));
        assert_eq!(instrument.mechanism().y_floor(), Some(YTicks::new(274)));
    }

    #[test]
    fn the_led_is_tracked() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[]);
        instrument.set_led(LedState::Idle).unwrap();
        assert_eq!(instrument.led(), Some(LedState::Idle));
        script.status(0x01);
        assert!(instrument.set_led(LedState::Error).is_err());
        assert_eq!(instrument.led(), Some(LedState::Idle));
        script.ok(&[]);
        instrument.set_led(LedState::Idle).unwrap();
        assert_eq!(script.sent(), ["IS 00", "IS 02", "IS 00"]);
    }

    fn records(count: u8) -> Vec<u8> {
        let mut bytes = event(0x06, 1);
        for index in 0..count {
            bytes.extend(frame(0x06, 0, &[index; 40]));
        }
        bytes.extend(event(0x06, 2));
        bytes.extend(event(0xFF, 6));
        bytes
    }

    #[test]
    fn streams() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.bytes(&records(3));
        let scan = instrument.scan_stationary(ReadingCount::new(2).unwrap()).unwrap();
        assert_eq!(scan, [[0; 40], [1; 40], [2; 40]]);
        // The lamp mode is not known, so the scan may have lit the lamp.
        assert_eq!(instrument.mechanism().lamp(), Lamp::MayBeOn);
        // Data that is not a whole number of records.
        let mut bytes = event(0x06, 1);
        bytes.extend(frame(0x06, 0, &[0; 50]));
        bytes.extend(event(0x06, 2));
        script.bytes(&bytes);
        assert!(matches!(
            instrument.scan_stationary(ReadingCount::new(1).unwrap()),
            Err(Error::Protocol(ProtocolError::RecordLength { record_bytes: 40, length: 50, .. }))
        ));
        // A 0x14 data frame: an abort, the settings forgotten, the session alive.
        script.ok(&[]);
        instrument.set_head_speed(HeadSpeed::BASE).unwrap();
        script.bytes(&[event(0x06, 1), frame(0x06, 0x14, &[])].concat());
        assert!(
            instrument.scan_stationary(ReadingCount::new(1).unwrap()).unwrap_err().is_user_abort()
        );
        assert_eq!(instrument.mechanism().settings(), TrackedSettings::default());
        assert!(!instrument.is_session_dead());
    }

    #[test]
    fn guarded_scans() {
        let (script, mut instrument) = gripped();
        let right = AlignmentScan::new(ScanDirection::Right, 189).unwrap();
        let mut bytes = event(0x06, 1);
        for step in 1..=189_u16 {
            let [high, low] = (step * 8).to_be_bytes();
            bytes.extend(frame(0x06, 0, &[0x3A, 0xBF, 0, 0, high, low]));
        }
        bytes.extend(event(0x06, 2));
        script.bytes(&bytes);
        let alignment_records = instrument.scan_alignment(right).unwrap();
        assert_eq!(alignment_records.len(), 189);
        assert_eq!(alignment_records.first(), Some(&[0x3A, 0xBF, 0, 0, 0, 8]));
        // The scan moved the head: the next scan needs an XY.
        assert_eq!(instrument.mechanism().position(), HeadPosition::Unknown);
        let sent = script.writes().len();
        assert!(matches!(
            instrument.scan_alignment(right),
            Err(Error::Refused(Refusal::PositionUnknown { .. }))
        ));
        let row = RowScan::new(
            TickOffset::new(XTicks::new(600), YTicks::ZERO),
            HeadSpeed::DEFAULT_ROW_MAX,
        )
        .unwrap();
        assert!(instrument.scan_moving(row).is_err());
        assert_eq!(script.writes().len(), sent);
        script.ok(&position(189, 274));
        instrument.head_position().unwrap();
        script.bytes(&records(4));
        assert_eq!(instrument.scan_moving(row).unwrap().len(), 4);
        assert_eq!(script.sent().last().unwrap(), "MS 00 00 02 58 00 00 00 00");
    }

    #[test]
    fn reading_replies_without_sending() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        assert_eq!(instrument.read_next_reply_if_any(ReadModelName).unwrap(), None);
        assert!(!instrument.is_session_dead());
        script.ok(b"DTP70\0");
        assert_eq!(
            instrument.read_next_reply_if_any(ReadModelName).unwrap().unwrap().to_display_string(),
            "DTP70"
        );
        script.ok(b"X-Rite DTP70 Firmware Version: G718");
        assert!(
            instrument
                .read_next_reply(ReadVersion(VersionId::Firmware))
                .unwrap()
                .starts_with(b"X-Rite")
        );
        assert_eq!(script.writes().len(), 0);
        assert_eq!(instrument.declare_out_of_step(), Error::Protocol(ProtocolError::OutOfStep));
        assert!(matches!(instrument.model_name(), Err(Error::SessionDead(_))));
    }

    #[test]
    fn a_dead_session_sends_nothing() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.fail_read(TransportError::Timeout);
        assert!(instrument.model_name().unwrap_err().is_session_dead());
        for result in [
            instrument.eject_sheet(),
            instrument.switch_lamp_off(),
            instrument.set_led(LedState::Idle),
        ] {
            assert!(matches!(result, Err(Error::SessionDead(_))));
        }
        assert!(instrument.scan_stationary(ReadingCount::new(1).unwrap()).is_err());
        assert_eq!(script.sent(), ["MN"]);
    }

    #[test]
    fn constants_queries() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(&[0x20, 0x06, 0x0D, 0x83]);
        let raw = instrument.scale_factors().unwrap();
        let scale = ScaleFactors::from_raw(raw.x, raw.y).unwrap();
        instrument.set_scale_factors(scale);
        assert_eq!(instrument.mechanism().scale(), scale);
        script.ok(&49_950_u32.to_be_bytes());
        assert_eq!(instrument.channel_wavelength(Band::from_index(5).unwrap()).unwrap(), 49_950);
        script.ok(&[0x05, 0x00]);
        assert_eq!(instrument.blob_size().unwrap(), 0x500);
        script.ok(&vec![0; 0x500]);
        assert_eq!(instrument.read_blob(0, 0x500).unwrap().len(), 0x500);
        script.ok(&[0x01, 0xD9]);
        assert!((instrument.lamp_temperature().unwrap().get() - 29.5625).abs() < 1e-9);
        script.ok(&[8]);
        assert_eq!(instrument.alignment_divisor().unwrap(), 8);
        assert_eq!(script.sent(), ["SF", "FS 01 f4", "GC", "GC 00 00 05 00", "MT", "AF"]);
    }
}

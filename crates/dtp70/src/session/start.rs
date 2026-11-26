//! Session start, identity, initialisation and close.

use std::fmt;

use log::{debug, info};

use super::is_user_abort_status;
use super::page::{eject_sheet, finish_page};
use super::panel::{FirstPoll, HOLD_MAX_WAIT, poll_while_user_abort, set_led, wait_button_release};
use crate::error::{AbortSource, Error};
use crate::instrument::Instrument;
use crate::mechanism::{Lamp, SheetAtStart};
use crate::options::Options;
use crate::protocol::command::{
    LampMode, LedState, ReadModelName, ReadVersion, SampleRate, SerialSlot, TextReply, VersionId,
};
use crate::protocol::date_code::DateCode;
use crate::transport::{Clock, Transport, TransportError};
use crate::units::HeadSpeed;

/// The start of `MN`'s reply on a DTP70 (the reply is "DTP70" and a NUL).
const MODEL_NAME: &[u8] = b"DTP70";

/// The start of the `VI 01` reply ("X-Rite DTP70 Firmware Version: " and the version).
pub(super) const FIRMWARE_PREFIX: &[u8] = b"X-Rite";

/// Most further replies read at the session start while the reply taken for `MN`'s is not
/// the model name (replies an earlier session left queued). `MN` is never sent again for
/// them.
const STALE_REPLY_MAX_READS: u32 = 3;

/// Most times the identity and the constants are read while a button hold makes the
/// instrument answer 0x14.
pub(super) const INIT_ROUNDS: u32 = 3;

/// The model name `MN` answered at the session start, checked to be a DTP70. Given to
/// [`identify`], which needs the session start to have run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Model(String);

#[cfg(test)]
impl Model {
    /// A model name as if `MN` had answered `name`, for the session tests.
    pub(super) fn for_tests(name: &str) -> Self {
        Self(name.to_owned())
    }
}

impl fmt::Display for Model {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What the instrument says it is. A string is `None` if its query failed (that query is
/// optional: the session goes on without it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The model, from `MN` ("DTP70").
    pub model: String,
    /// The firmware version, from `VI 01` ("X-Rite DTP70 Firmware Version: G718").
    pub firmware_version: Option<String>,
    /// The boot version, from `VI 00`.
    pub boot_version: Option<String>,
    /// The instrument's serial number, from `SN 00`.
    pub serial_number: Option<String>,
}

impl Identity {
    /// The date code the firmware version ends in ("G718" is 2006-07-18), if there is a
    /// version and it ends in one.
    #[must_use]
    pub fn firmware_date(&self) -> Option<DateCode> {
        DateCode::of_version(self.firmware_version.as_deref()?)
    }

    /// The date code the boot version ends in, if there is a version and it ends in one.
    #[must_use]
    pub fn boot_date(&self) -> Option<DateCode> {
        DateCode::of_version(self.boot_version.as_deref()?)
    }
}

/// How far a session got, for [`close_session`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SessionStage {
    /// [`start_session`] succeeded; the initialisation did not finish.
    Started,
    /// [`finish_initialisation`] succeeded.
    Initialised,
}

/// How the instrument record should start for these options: with the eject at
/// initialisation on, a sheet an earlier session left gripped may still be there, so it
/// is recorded as held (a close before the initialisation ejects it); with it off, the
/// caller has said no sheet is in the instrument.
#[must_use]
pub(crate) const fn sheet_at_start(options: &Options) -> SheetAtStart {
    if options.eject_at_init { SheetAtStart::MayBeGripped } else { SheetAtStart::NotGripped }
}

/// Starts a session: sends `MN` and checks that the instrument is a DTP70. Read-only;
/// nothing moves.
///
/// A session that died on a reply timeout leaves the late reply queued, and the next
/// session would take it for its first command's and stay one reply out of step. So a
/// reply to `MN` that is not the model name is taken as stale and the next reply is
/// read, up to [`STALE_REPLY_MAX_READS`] times; `MN` is not sent again. A model name at
/// once gets no extra read (on macOS a read timeout sends a clear-halt). If the stale
/// reply was an earlier `MN`'s it passes as the model name and `VI 01` gets this `MN`'s
/// reply: [`identify`] catches that.
///
/// If a read for a further reply finds nothing (a clean timeout, which leaves the session
/// alive), the last reply was `MN`'s own: if it was status 0x14 (a button hold's 0x14
/// period), `MN` is sent again every 500 ms while it is answered 0x14, for at most
/// [`HOLD_MAX_WAIT`]; any other answer is `MN`'s result. This recovery has not run on the
/// instrument.
///
/// The events queued with stale replies belong to the earlier session and are
/// forgotten.
///
/// # Errors
///
/// `MN`'s error (a dead session among them: power-cycle the instrument);
/// [`AbortSource::ButtonStuck`] if `MN` is still answered 0x14 after [`HOLD_MAX_WAIT`];
/// [`Error::UnknownModel`] if the reply is not "DTP70".
pub(crate) fn start_session<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<Model, Error> {
    let mut answer = instrument.model_name();
    let mut reads: u32 = 0;
    let answer = loop {
        let is_model = matches!(&answer, Ok(reply) if reply.starts_with(MODEL_NAME));
        if instrument.is_session_dead() || is_model || reads >= STALE_REPLY_MAX_READS {
            break answer;
        }
        debug!(
            "the reply to MN is not a model name ({}): a stale reply from an earlier \
             session? Reading the next one",
            describe(&answer)
        );
        reads = reads.saturating_add(1);
        match instrument.read_next_reply_if_any(ReadModelName) {
            Ok(Some(reply)) => answer = Ok(reply),
            Err(error) => answer = Err(error),
            Ok(None) => {
                debug!(
                    "nothing behind the last reply to MN, so it was MN's own: the link \
                     is in step"
                );
                break if is_user_abort_status(&answer) {
                    ask_model_again_while_aborted(instrument)
                } else {
                    answer
                };
            }
        }
    };
    // Events queued with stale replies belong to the earlier session.
    instrument.events_mut().clear();
    let reply = answer.inspect_err(|error| match error {
        Error::Transport(TransportError::Timeout) => {
            debug!("no reply to MN: the DTP70 is not responding, power-cycle it and try again");
        }
        error => debug!("MN failed: {error}"),
    })?;
    if !reply.starts_with(MODEL_NAME) {
        debug!("MN answered '{reply}', not a DTP70");
        return Err(Error::UnknownModel { reply: reply.to_display_string() });
    }
    let model = Model(reply.to_display_string());
    debug!("communications OK, model '{model}'");
    Ok(model)
}

/// A reply for the log: its status or its text.
fn describe(answer: &Result<TextReply, Error>) -> String {
    match answer {
        Ok(reply) => format!("'{reply}'"),
        Err(error) => error.to_string(),
    }
}

/// Waits out a 0x14 answer to `MN` at the session start: sends `MN` again every 500 ms,
/// the first time after one interval, while it is answered 0x14, for at most
/// [`HOLD_MAX_WAIT`].
fn ask_model_again_while_aborted<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<TextReply, Error> {
    debug!("MN's own answer was 0x14 (button held?): asking again while it is 0x14");
    let polled =
        poll_while_user_abort(instrument, FirstPoll::AfterInterval, Instrument::model_name);
    match &polled.result {
        Err(Error::Aborted(AbortSource::ButtonStuck)) => {
            debug!(
                "MN still answered 0x14 after {} polls ({} s)",
                polled.polls,
                HOLD_MAX_WAIT.as_secs()
            );
        }
        _ => debug!("MN answered after {} polls", polled.polls),
    }
    polled.result
}

/// An optional query's text, or `None` if it failed with the session alive.
fn optional<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    query: impl FnOnce(&mut Instrument<T, C>) -> Result<TextReply, Error>,
    what: &str,
) -> Result<Option<String>, Error> {
    Ok(instrument.soft_query(query, what)?.map(|reply| reply.to_display_string()))
}

/// `VI 01`, failing softly, and the check that the replies are in step. If the reply is
/// the model name, the session start took a stale reply (an earlier `MN`'s) as `MN`'s
/// answer and `VI 01` got `MN`'s real reply: the next reply is read once (`VI 01`'s,
/// nothing sent) and must start with [`FIRMWARE_PREFIX`], else the session is killed as
/// out of step. A reply that is neither is only logged: other firmware may word it
/// differently. This recovery has not run on the instrument.
fn read_firmware_version<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<Option<String>, Error> {
    let mut answer = instrument.version(VersionId::Firmware);
    let model_again = matches!(&answer, Ok(reply) if reply.starts_with(MODEL_NAME));
    if model_again {
        debug!(
            "VI 01 answered with the model name: one reply out of step (a stale MN \
             reply at the session start). Reading the next one"
        );
        answer = instrument.read_next_reply(ReadVersion(VersionId::Firmware));
        if matches!(&answer, Ok(reply) if !reply.starts_with(FIRMWARE_PREFIX)) {
            return Err(instrument.declare_out_of_step());
        }
    } else if matches!(&answer, Ok(reply) if !reply.starts_with(FIRMWARE_PREFIX)) {
        debug!("the VI 01 reply does not start with 'X-Rite'");
    }
    optional(instrument, |_| answer, "VI 01")
}

/// The identity queries, each failing softly: `VI 01` (with its step check), `VI 00`,
/// `SN 00`.
fn read_identity<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    model: &Model,
) -> Result<Identity, Error> {
    let firmware_version = read_firmware_version(instrument)?;
    let boot_version = optional(instrument, |i| i.version(VersionId::Boot), "VI 00")?;
    let serial_number = optional(instrument, |i| i.serial_number(SerialSlot::Instrument), "SN 00")?;
    let identity =
        Identity { model: model.0.clone(), firmware_version, boot_version, serial_number };
    let unknown = "(not read)";
    info!("model:         {}", identity.model);
    info!("firmware:      {}", identity.firmware_version.as_deref().unwrap_or(unknown));
    info!("boot:          {}", identity.boot_version.as_deref().unwrap_or(unknown));
    info!("serial number: {}", identity.serial_number.as_deref().unwrap_or(unknown));
    Ok(identity)
}

/// Reads the identity, then has `load_constants` read the calibration constants: the
/// read-only queries of the initialisation. Nothing moves.
///
/// Sends `VI 01` (with the check that the replies are in step, see below), `VI 00`,
/// `SN 00`, then whatever `load_constants` sends. **The seam for the calibration
/// constants:** `load_constants` is the calibration layer's loader (`SF`, `FS`, `LC`,
/// `LW`, `UR`, `GC`, `MT`, `GG`, in its order). It should fail softly like the identity
/// queries (a constant not read is left not loaded) and return an error only for a dead
/// session; any error it returns ends the initialisation.
///
/// If `VI 01` answers with the model name, the session start took a stale reply as
/// `MN`'s: the next reply is read without sending anything and must start with
/// [`FIRMWARE_PREFIX`], else the session is killed as out of step.
///
/// A button hold during these queries makes the instrument answer 0x14 for a few
/// seconds, and an item answered 0x14 would stay unread for the session. So if any query
/// was answered 0x14 (or the hold's event came), the 0x14 period is waited out
/// ([`wait_button_release`], at most [`HOLD_MAX_WAIT`]) and everything is read again, at most
/// [`INIT_ROUNDS`] times. This has not run on the instrument. Returns the identity and
/// the constants of the last round.
///
/// # Errors
///
/// The error that killed the session ([`ProtocolError::OutOfStep`](crate::error::ProtocolError::OutOfStep)
/// among them); `load_constants`'s error; [`AbortSource::ButtonStuck`] if the 0x14
/// answers do not end.
pub(crate) fn identify<T: Transport, C: Clock, K>(
    instrument: &mut Instrument<T, C>,
    options: &Options,
    model: &Model,
    mut load_constants: impl FnMut(&mut Instrument<T, C>) -> Result<K, Error>,
) -> Result<(Identity, K), Error> {
    let mut round: u32 = 1;
    loop {
        let events = instrument.events_mut();
        events.clear_user_abort_status();
        events.clear_button_hold();
        let identity = read_identity(instrument, model)?;
        let constants = load_constants(instrument)?;
        if !instrument.events().release_wait_pending() {
            return Ok((identity, constants));
        }
        debug!(
            "a query was answered 0x14 (button held?): waiting for the release, then \
             reading again"
        );
        let released = wait_button_release(instrument, options);
        instrument.ensure_survived()?;
        if matches!(released, Err(Error::Aborted(AbortSource::ButtonStuck))) || round >= INIT_ROUNDS
        {
            debug!("still answered 0x14 after {round} rounds");
            return Err(AbortSource::ButtonStuck.into());
        }
        round = round.saturating_add(1);
    }
}

/// Finishes the initialisation, after [`identify`]:
///
/// 1. With [`Options::eject_at_init`] on, `EP` ([`eject_sheet`], which **moves the
///    paper**): nothing is known about the mechanism at a session start (after a power
///    cycle, or after a session that died with a sheet gripped), so the first page starts
///    from a known state with its own `GP`. `EP` with an empty feeder is harmless. A
///    failed eject is not an initialisation failure unless the session died; it leaves
///    the sheet recorded as [`Sheet::EjectFailed`](crate::mechanism::Sheet::EjectFailed),
///    so the next page ejects again before it grips. With the option off nothing is sent
///    and no sheet is recorded as held; if a sheet was left
///    gripped, the first page's `GP` lands on it, which has never been sent to the
///    instrument.
/// 2. `HS 1000`, `LM 1`, `SR 100`, the power-on values (an earlier session may have left
///    others), each sent only if not known to be in force.
/// 3. The LED idle (`IS 00`).
///
/// # Errors
///
/// The error that killed the session; the first setting's error.
pub(crate) fn finish_initialisation<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    options: &Options,
) -> Result<(), Error> {
    if options.eject_at_init {
        info!("initialisation: eject (EP) to start from a known state");
        if let Err(error) = eject_sheet(instrument) {
            debug!("the initialisation's eject failed: {error}");
        }
        instrument.ensure_survived()?;
    } else {
        info!("initialisation: no eject (no sheet assumed)");
        instrument.assume_no_sheet();
    }
    info!("initialisation: settings HS 1000, LM 1, SR 100");
    instrument.set_head_speed(HeadSpeed::BASE)?;
    instrument.set_lamp_mode(LampMode::On)?;
    instrument.set_sample_rate(SampleRate::PerSecond100)?;
    debug!("instrument initialised");
    info!("initialisation: LED idle (IS 00)");
    set_led(instrument, options, LedState::Idle)
}

/// Closes the session: if the lamp may be on or a sheet is held, finishes the page
/// ([`finish_page`]: `LP 00`, `EP`, which **moves the paper**); then, if the session got
/// to [`SessionStage::Initialised`], sets the LED idle (`IS 00`, if not already). Failures
/// are logged only. Sends nothing on a dead session.
pub(crate) fn close_session<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    options: &Options,
    stage: SessionStage,
) {
    if instrument.is_session_dead() {
        return;
    }
    let lamp_may_be_on = instrument.mechanism().lamp() == Lamp::MayBeOn;
    let sheet_held = instrument.mechanism().sheet().is_held();
    if lamp_may_be_on || sheet_held {
        debug!(
            "close: finishing the page (lamp may be on {lamp_may_be_on}, sheet held {sheet_held})"
        );
        if let Err(error) = finish_page(instrument) {
            debug!("close: {error}");
        }
    }
    if stage == SessionStage::Initialised && !instrument.is_session_dead() {
        info!("close: LED idle (IS 00 if not already)");
        // Nothing more is sent after this, so a death here needs no report.
        let _ = set_led(instrument, options, LedState::Idle);
    }
}

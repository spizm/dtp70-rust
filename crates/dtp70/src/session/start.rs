//! Session start, identity, initialisation and close.

use std::fmt;

use log::{debug, info};

use super::page::{eject_sheet, finish_page};
use super::panel::{FirstPoll, poll_while_user_abort, set_led, wait_button_release};
use super::{death_error, is_user_abort_status};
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
pub(crate) const MODEL_NAME: &[u8] = b"DTP70";

/// The start of the `VI 01` reply ("X-Rite DTP70 Firmware Version: " and the version).
pub(crate) const FIRMWARE_PREFIX: &[u8] = b"X-Rite";

/// Most further replies read at the session start while the reply taken for `MN`'s is not
/// the model name (replies an earlier session left queued). `MN` is never sent again for
/// them.
pub(crate) const STALE_REPLY_MAX_READS: u32 = 3;

/// Most times the identity and the constants are read while a button hold makes the
/// instrument answer 0x14.
pub(crate) const INIT_ROUNDS: u32 = 3;

/// The model name `MN` answered at the session start, checked to be a DTP70. Given to
/// [`identify`], which needs the session start to have run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Model(String);

impl Model {
    /// The model name, printable ("DTP70").
    #[cfg(test)]
    #[must_use]
    pub(crate) fn as_str(&self) -> &str {
        &self.0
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
/// period), `MN` is sent again every 500 ms while it is answered 0x14, for at most 20 s;
/// any other answer is `MN`'s result. This recovery has not run on the instrument.
///
/// The events queued with stale replies belong to the earlier session and are
/// forgotten.
///
/// # Errors
///
/// `MN`'s error (a dead session among them: power-cycle the instrument);
/// [`AbortSource::ButtonStuck`] if `MN` is still answered 0x14 after 20 s;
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
            "dtp70: the reply to MN is not a model name ({}): a stale reply from an earlier \
             session? Reading the next one",
            describe(&answer)
        );
        reads = reads.saturating_add(1);
        match instrument.read_next_reply_if_any(ReadModelName) {
            Ok(Some(reply)) => answer = Ok(reply),
            Err(error) => answer = Err(error),
            Ok(None) => {
                debug!(
                    "dtp70: nothing behind the last reply to MN, so it was MN's own: the link \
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
        Error::Transport(TransportError::Timeout) => debug!(
            "dtp70: no reply to MN: the DTP70 is not responding, power-cycle it and try again"
        ),
        error => debug!("dtp70: MN failed: {error}"),
    })?;
    if !reply.starts_with(MODEL_NAME) {
        debug!("dtp70: MN answered '{reply}', not a DTP70");
        return Err(Error::UnknownModel { reply: reply.to_display_string() });
    }
    let model = Model(reply.to_display_string());
    debug!("dtp70: communications OK, model '{model}'");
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
/// the first time after one interval, while it is answered 0x14, for at most 20 s.
fn ask_model_again_while_aborted<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
) -> Result<TextReply, Error> {
    debug!("dtp70: MN's own answer was 0x14 (button held?): asking again while it is 0x14");
    let polled =
        poll_while_user_abort(instrument, FirstPoll::AfterInterval, Instrument::model_name);
    match &polled.result {
        Err(Error::Aborted(AbortSource::ButtonStuck)) => {
            debug!("dtp70: MN still answered 0x14 after {} polls (20 s)", polled.polls);
        }
        _ => debug!("dtp70: MN answered after {} polls", polled.polls),
    }
    polled.result
}

/// An optional query's result: its text, or `None` if it failed with the session alive.
fn optional<T: Transport, C: Clock>(
    instrument: &Instrument<T, C>,
    answer: Result<TextReply, Error>,
    what: &str,
) -> Result<Option<String>, Error> {
    match answer {
        Ok(reply) => Ok(Some(reply.to_display_string())),
        Err(error) => {
            if let Some(death) = death_error(instrument) {
                return Err(death);
            }
            debug!("dtp70: {what} failed ({error}), not loaded");
            Ok(None)
        }
    }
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
            "dtp70: VI 01 answered with the model name: one reply out of step (a stale MN \
             reply at the session start). Reading the next one"
        );
        answer = instrument.read_next_reply(ReadVersion(VersionId::Firmware));
        if matches!(&answer, Ok(reply) if !reply.starts_with(FIRMWARE_PREFIX)) {
            return Err(instrument.declare_out_of_step());
        }
    } else if matches!(&answer, Ok(reply) if !reply.starts_with(FIRMWARE_PREFIX)) {
        debug!("dtp70: the VI 01 reply does not start with 'X-Rite'");
    }
    optional(instrument, answer, "VI 01")
}

/// The identity queries, each failing softly: `VI 01` (with its step check), `VI 00`,
/// `SN 00`.
fn read_identity<T: Transport, C: Clock>(
    instrument: &mut Instrument<T, C>,
    model: &Model,
) -> Result<Identity, Error> {
    let firmware_version = read_firmware_version(instrument)?;
    let answer = instrument.version(VersionId::Boot);
    let boot_version = optional(instrument, answer, "VI 00")?;
    let answer = instrument.serial_number(SerialSlot::Instrument);
    let serial_number = optional(instrument, answer, "SN 00")?;
    let identity =
        Identity { model: model.0.clone(), firmware_version, boot_version, serial_number };
    let unknown = "(not read)";
    info!("dtp70: model:         {}", identity.model);
    info!("dtp70: firmware:      {}", identity.firmware_version.as_deref().unwrap_or(unknown));
    info!("dtp70: boot:          {}", identity.boot_version.as_deref().unwrap_or(unknown));
    info!("dtp70: serial number: {}", identity.serial_number.as_deref().unwrap_or(unknown));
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
/// ([`wait_button_release`], at most 20 s) and everything is read again, at most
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
            "dtp70: a query was answered 0x14 (button held?): waiting for the release, then \
             reading again"
        );
        let released = wait_button_release(instrument, options);
        if let Some(death) = death_error(instrument) {
            return Err(death);
        }
        if matches!(released, Err(Error::Aborted(AbortSource::ButtonStuck))) || round >= INIT_ROUNDS
        {
            debug!("dtp70: still answered 0x14 after {round} rounds");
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
        info!("dtp70: initialisation: eject (EP) to start from a known state");
        if let Err(error) = eject_sheet(instrument) {
            debug!("dtp70: the initialisation's eject failed: {error}");
        }
        if let Some(death) = death_error(instrument) {
            return Err(death);
        }
    } else {
        info!("dtp70: initialisation: no eject (no sheet assumed)");
        instrument.assume_no_sheet();
    }
    info!("dtp70: initialisation: settings HS 1000, LM 1, SR 100");
    instrument.set_head_speed(HeadSpeed::BASE)?;
    instrument.set_lamp_mode(LampMode::On)?;
    instrument.set_sample_rate(SampleRate::PerSecond100)?;
    debug!("dtp70: instrument initialised");
    info!("dtp70: initialisation: LED idle (IS 00)");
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
            "dtp70: close: finishing the page (lamp may be on {lamp_may_be_on}, sheet held {sheet_held})"
        );
        if let Err(error) = finish_page(instrument) {
            debug!("dtp70: close: {error}");
        }
    }
    if stage == SessionStage::Initialised && !instrument.is_session_dead() {
        info!("dtp70: close: LED idle (IS 00 if not already)");
        // Nothing more is sent after this, so a death here needs no report.
        let _ = set_led(instrument, options, LedState::Idle);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use crate::error::ProtocolError;
    use crate::mechanism::Sheet;
    use crate::options::TriggerMode;
    use crate::protocol::command::{Mnemonic, QUERY_TIMEOUT};
    use crate::protocol::status::InstrumentStatus;
    use crate::session::page::start_page;
    use crate::session::panel::HOLD_MAX_WAIT;
    use crate::session::testing::{ScriptedOperator, TestInstrument, light_lamp, start, statuses};
    use crate::test_support::{Script, event, reply};

    const FIRMWARE: &[u8] = b"X-Rite DTP70 Firmware Version: G718";
    const BOOT: &[u8] = b"X-Rite DTP70 Boot Version: B101\0";
    const SERIAL: &[u8] = b"002367\0";

    /// A stand-in for the calibration layer's loader: one `SF`, failing softly.
    fn load_scale(instrument: &mut TestInstrument) -> Result<Option<(u16, u16)>, Error> {
        match instrument.scale_factors() {
            Ok(raw) => Ok(Some((raw.x, raw.y))),
            Err(_) if instrument.is_session_dead() => {
                Err(instrument.link().death().cloned().map(Error::from).unwrap())
            }
            Err(_) => Ok(None),
        }
    }

    fn identity_replies(script: &Script) {
        script.ok(FIRMWARE);
        script.ok(BOOT);
        script.ok(SERIAL);
        script.ok(&[0x20, 0x06, 0x0D, 0x83]);
    }

    fn model() -> Model {
        Model("DTP70".to_owned())
    }

    #[test]
    fn a_session_start() {
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.ok(b"DTP70\0");
        assert_eq!(start_session(&mut instrument).unwrap().as_str(), "DTP70");
        assert_eq!(script.sent(), ["MN"]);
        // A model name at once gets no extra read (no timeout, no clear-halt).
        assert_eq!(script.read_timeouts(), 0);
    }

    #[test]
    fn stale_replies_are_read_past() {
        // test_dtp70.c, stale replies: a 0x14 with event 4 in front, two of them, a stale
        // 4-byte reply; MN is sent once and no read times out.
        let stale: [Vec<u8>; 3] = [
            [event(0xFF, 4), reply(0x14, &[]), event(0xFF, 6)].concat(),
            [reply(0x14, &[]), event(0xFF, 6), reply(0x14, &[]), event(0xFF, 6)].concat(),
            [reply(0, &[0, 0, 0, 0]), event(0xFF, 6)].concat(),
        ];
        for bytes in stale {
            let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
            script.bytes(&bytes);
            script.ok(b"DTP70\0");
            assert_eq!(start_session(&mut instrument).unwrap().as_str(), "DTP70");
            assert_eq!(script.sent(), ["MN"]);
            assert_eq!(script.read_timeouts(), 0);
            // The earlier session's events are forgotten.
            assert_eq!(*instrument.events(), crate::link::EventLog::default());
            // In step: the next command gets its own reply.
            script.ok(FIRMWARE);
            assert!(instrument.version(VersionId::Firmware).unwrap().starts_with(FIRMWARE_PREFIX));
        }
    }

    #[test]
    fn more_than_three_stale_replies() {
        // test_dtp70.c: four stale replies: the start gives up, MN sent once.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        statuses(&script, 0x14, 4);
        script.ok(b"DTP70\0");
        assert_eq!(
            start_session(&mut instrument).unwrap_err(),
            Error::Instrument { command: Mnemonic::Mn, status: InstrumentStatus::UserAbort }
        );
        assert_eq!(script.sent(), ["MN"]);
        assert!(!instrument.is_session_dead());
    }

    #[test]
    fn mn_answered_0x14_by_the_instrument_itself() {
        // test_dtp70.c: MN answered 0x14 three times (a hold's 0x14 period): the read for a
        // further reply finds nothing (one timeout), MN is asked again every 500 ms.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.status(0x14);
        script.fail_read(TransportError::Timeout);
        statuses(&script, 0x14, 2);
        script.ok(b"DTP70\0");
        assert_eq!(start_session(&mut instrument).unwrap().as_str(), "DTP70");
        assert_eq!(script.sent(), ["MN", "MN", "MN", "MN"]);
        assert_eq!(script.read_timeouts(), 1);
        assert!(!instrument.is_session_dead());
        assert!(!instrument.events().release_wait_pending());
    }

    #[test]
    fn mn_answered_0x14_for_good() {
        // test_dtp70.c: give up after 20 s, the session not dead.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.status(0x14);
        script.fail_read(TransportError::Timeout);
        statuses(&script, 0x14, 60);
        let before = script.now();
        assert_eq!(start_session(&mut instrument).unwrap_err(), AbortSource::ButtonStuck.into());
        let sent = script.sent().len();
        assert!((30..=42).contains(&sent), "{sent} MN");
        assert_eq!(sent, 41);
        // The clean timeout of the read for a further reply, then 20 s of polls.
        assert_eq!(script.now().saturating_sub(before), QUERY_TIMEOUT + HOLD_MAX_WAIT);
        assert_eq!(script.read_timeouts(), 1);
        assert!(!instrument.is_session_dead());
    }

    #[test]
    fn one_answer_that_is_not_the_model() {
        // test_core.c, review fixes: that answer, not a dead session.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.ok(b"DTP41\0");
        script.fail_read(TransportError::Timeout);
        assert_eq!(
            start_session(&mut instrument).unwrap_err(),
            Error::UnknownModel { reply: "DTP41".to_owned() }
        );
        assert!(!instrument.is_session_dead());
        assert_eq!(script.sent(), ["MN"]);
        // MN answered 0x13: that status, not a dead session.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.status(0x13);
        script.fail_read(TransportError::Timeout);
        assert_eq!(
            start_session(&mut instrument).unwrap_err(),
            Error::Instrument { command: Mnemonic::Mn, status: InstrumentStatus::FirmwareRestart }
        );
        assert!(!instrument.is_session_dead());
        assert_eq!(script.sent(), ["MN"]);
    }

    #[test]
    fn a_partial_frame_behind_kills_the_session() {
        // test_core.c, review fixes: the probe's timeout after part of a frame kills.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.ok(b"DTP41\0");
        script.packet(&[0x02, 0, 0, 0, 6, 0, b'D']);
        assert_eq!(
            start_session(&mut instrument).unwrap_err(),
            Error::Transport(TransportError::Timeout)
        );
        assert!(instrument.is_session_dead());
        assert_eq!(script.sent(), ["MN"]);
    }

    #[test]
    fn no_reply_to_mn() {
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        assert_eq!(
            start_session(&mut instrument).unwrap_err(),
            Error::Transport(TransportError::Timeout)
        );
        assert!(instrument.is_session_dead());
        assert_eq!(script.sent(), ["MN"]);
    }

    #[test]
    fn the_identity() {
        // letter-sequence.txt, 1-5: MN, VI 1, VI 0, SN 0, then the constants (SF ...).
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.ok(b"DTP70\0");
        let model = start_session(&mut instrument).unwrap();
        identity_replies(&script);
        let (identity, scale) =
            identify(&mut instrument, &Options::default(), &model, load_scale).unwrap();
        assert_eq!(script.sent(), ["MN", "VI 01", "VI 00", "SN 00", "SF"]);
        assert_eq!(
            identity,
            Identity {
                model: "DTP70".to_owned(),
                firmware_version: Some("X-Rite DTP70 Firmware Version: G718".to_owned()),
                boot_version: Some("X-Rite DTP70 Boot Version: B101".to_owned()),
                serial_number: Some("002367".to_owned()),
            }
        );
        assert_eq!(scale, Some((0x2006, 0x0D83)));
    }

    #[test]
    fn the_identity_dates_come_from_the_version_strings() {
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.ok(b"DTP70\0");
        let model = start_session(&mut instrument).unwrap();
        identity_replies(&script);
        let (identity, _) =
            identify(&mut instrument, &Options::default(), &model, load_scale).unwrap();
        // "G718" is 2006-07-18 and "B101" 2001-01-01 (the vendor's RCI manual,
        // "Interpreting Date Codes").
        assert_eq!(
            identity.firmware_date().map(|date| date.to_string()).as_deref(),
            Some("2006-07-18")
        );
        assert_eq!(
            identity.boot_date().map(|date| date.to_string()).as_deref(),
            Some("2001-01-01")
        );
        let unknown =
            Identity { firmware_version: None, boot_version: Some("none".to_owned()), ..identity };
        assert_eq!((unknown.firmware_date(), unknown.boot_date()), (None, None));
    }

    #[test]
    fn identity_queries_fail_softly() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.status(0x01);
        script.status(0x04);
        script.ok(SERIAL);
        script.ok(&[0x20, 0x06, 0x0D, 0x83]);
        let (identity, _) =
            identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap();
        assert_eq!((identity.firmware_version, identity.boot_version), (None, None));
        assert_eq!(identity.serial_number.as_deref(), Some("002367"));
        assert_eq!(script.sent(), ["VI 01", "VI 00", "SN 00", "SF"]);
        // A firmware string in other words is kept, only logged.
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(b"Firmware G718");
        script.ok(BOOT);
        script.ok(SERIAL);
        script.ok(&[0x20, 0x06, 0x0D, 0x83]);
        let (identity, _) =
            identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap();
        assert_eq!(identity.firmware_version.as_deref(), Some("Firmware G718"));
    }

    #[test]
    fn a_query_that_kills_the_session_ends_the_identity() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(FIRMWARE);
        script.fail_read(TransportError::Disconnected);
        assert_eq!(
            identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap_err(),
            Error::Transport(TransportError::Disconnected)
        );
        assert_eq!(script.sent(), ["VI 01", "VI 00"]);
    }

    #[test]
    fn a_stale_mn_reply_caught_by_vi_01() {
        // The session start took an earlier MN's reply as its own: VI 01 gets this MN's
        // reply, and the next reply (VI 01's) is read without sending anything.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.ok(b"DTP70\0");
        script.ok(b"DTP70\0");
        let model = start_session(&mut instrument).unwrap();
        identity_replies(&script);
        let (identity, scale) =
            identify(&mut instrument, &Options::default(), &model, load_scale).unwrap();
        assert_eq!(script.sent(), ["MN", "VI 01", "VI 00", "SN 00", "SF"]);
        assert_eq!(
            identity.firmware_version.as_deref(),
            Some("X-Rite DTP70 Firmware Version: G718")
        );
        assert_eq!(identity.serial_number.as_deref(), Some("002367"));
        assert_eq!(scale, Some((0x2006, 0x0D83)));
    }

    #[test]
    fn still_out_of_step_kills_the_session() {
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.ok(b"DTP70\0");
        script.ok(b"002367\0");
        assert_eq!(
            identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap_err(),
            Error::Protocol(ProtocolError::OutOfStep)
        );
        assert!(instrument.is_session_dead());
        assert_eq!(script.sent(), ["VI 01"]);
        // Nothing moves afterwards: the initialisation sends nothing.
        assert!(finish_initialisation(&mut instrument, &Options::default()).is_err());
        close_session(&mut instrument, &Options::default(), SessionStage::Started);
        assert_eq!(script.sent(), ["VI 01"]);
    }

    #[test]
    fn a_hold_during_the_initialisation_is_waited_out_and_everything_read_again() {
        // test_core.c, review fixes: six replies 0x14 (four queries, two polls), then the
        // release, then everything read again.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        statuses(&script, 0x14, 6);
        script.ok(&[]);
        identity_replies(&script);
        let (identity, scale) =
            identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap();
        assert_eq!(
            script.sent(),
            [
                "VI 01", "VI 00", "SN 00", "SF", "IS 01", "IS 01", "IS 01", "VI 01", "VI 00",
                "SN 00", "SF"
            ]
        );
        assert_eq!(identity.serial_number.as_deref(), Some("002367"));
        assert_eq!(scale, Some((0x2006, 0x0D83)));
        assert!(!instrument.events().release_wait_pending());
    }

    #[test]
    fn a_hold_event_during_the_initialisation() {
        // The hold's event alone (no 0x14 answer) also makes everything read again; the
        // firmware's eject is recorded.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.ok(FIRMWARE);
        script.bytes(&[event(0xFF, 4), reply(0, BOOT), event(0xFF, 6)].concat());
        script.ok(SERIAL);
        script.ok(&[0x20, 0x06, 0x0D, 0x83]);
        script.ok(&[]);
        identity_replies(&script);
        identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap();
        assert_eq!(
            script.sent(),
            ["VI 01", "VI 00", "SN 00", "SF", "IS 01", "VI 01", "VI 00", "SN 00", "SF"]
        );
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
    }

    #[test]
    fn a_hold_that_lasts_three_rounds() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        for _ in 0..INIT_ROUNDS {
            script.ok(FIRMWARE);
            script.ok(BOOT);
            script.status(0x14);
            script.ok(&[0x20, 0x06, 0x0D, 0x83]);
            script.ok(&[]);
        }
        assert_eq!(
            identify(&mut instrument, &Options::default(), &model(), load_scale).unwrap_err(),
            AbortSource::ButtonStuck.into()
        );
        assert_eq!(script.sent().iter().filter(|command| *command == "VI 01").count(), 3);
        assert!(!instrument.is_session_dead());
    }

    #[test]
    fn the_loaders_error_ends_the_identity() {
        let (script, mut instrument) = start(SheetAtStart::NotGripped);
        script.ok(FIRMWARE);
        script.ok(BOOT);
        script.ok(SERIAL);
        let error = Error::Calibration(crate::error::CalibrationError::ConstantsNotLoaded);
        let returned = error.clone();
        assert_eq!(
            identify(&mut instrument, &Options::default(), &model(), |_| Err::<(), _>(
                returned.clone()
            ))
            .unwrap_err(),
            error
        );
    }

    #[test]
    fn the_end_of_the_initialisation() {
        // letter-sequence.txt, 60-64: EP, HS 1000, LM 1, SR 100, IS 0.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        statuses(&script, 0, 5);
        finish_initialisation(&mut instrument, &Options::default()).unwrap();
        assert_eq!(script.sent(), ["EP", "HS 03 e8", "LM 01", "SR 00 64", "IS 00"]);
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
        assert_eq!(instrument.led(), Some(LedState::Idle));
    }

    #[test]
    fn the_initialisation_without_its_eject() {
        // test_core.c, eject at initialisation off: the default's commands less EP, no
        // sheet recorded, and no EP at a close without a page.
        let options = Options { eject_at_init: false, ..Options::default() };
        let (script, mut instrument) = start(sheet_at_start(&options));
        statuses(&script, 0, 4);
        finish_initialisation(&mut instrument, &options).unwrap();
        assert_eq!(script.sent(), ["HS 03 e8", "LM 01", "SR 00 64", "IS 00"]);
        assert_eq!(instrument.mechanism().sheet(), Sheet::Out);
        close_session(&mut instrument, &options, SessionStage::Initialised);
        assert_eq!(script.sent().len(), 4);
        // Closed before the initialisation: no sheet assumed, so no EP either.
        let (script, mut instrument) = start(sheet_at_start(&options));
        close_session(&mut instrument, &options, SessionStage::Started);
        assert_eq!(script.writes().len(), 0);
    }

    #[test]
    fn a_failed_eject_at_the_initialisation_is_not_a_failure() {
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        statuses(&script, 0x01, 3);
        statuses(&script, 0, 4);
        finish_initialisation(&mut instrument, &Options::default()).unwrap();
        assert_eq!(script.sent(), ["EP", "EP", "EP", "HS 03 e8", "LM 01", "SR 00 64", "IS 00"]);
        assert_eq!(instrument.mechanism().sheet(), Sheet::EjectFailed);
        // An eject that kills the session is.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.fail_read(TransportError::Timeout);
        assert!(
            finish_initialisation(&mut instrument, &Options::default())
                .unwrap_err()
                .is_session_dead()
        );
        assert_eq!(script.sent(), ["EP"]);
    }

    #[test]
    fn a_failed_setting_fails_the_initialisation() {
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.ok(&[]);
        script.ok(&[]);
        script.status(0x04);
        assert!(matches!(
            finish_initialisation(&mut instrument, &Options::default()),
            Err(Error::Instrument { command: Mnemonic::Lm, .. })
        ));
        assert_eq!(script.sent(), ["EP", "HS 03 e8", "LM 01"]);
    }

    #[test]
    fn a_close() {
        // Before the initialisation, a sheet perhaps left gripped: EP, no IS.
        let options = Options::default();
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.ok(&[]);
        close_session(&mut instrument, &options, SessionStage::Started);
        assert_eq!(script.sent(), ["EP"]);
        // A dead session: nothing.
        let (script, mut instrument) = start(SheetAtStart::MayBeGripped);
        script.fail_read(TransportError::Timeout);
        assert!(instrument.model_name().is_err());
        close_session(&mut instrument, &options, SessionStage::Initialised);
        assert_eq!(script.sent(), ["MN"]);
    }

    /// The replies to queue for `count` `IS` commands: none with the LED off.
    fn led_replies(options: &Options, count: usize) -> usize {
        if options.use_led { count } else { 0 }
    }

    /// Runs the start-up and returns the instrument, the script cleared of it.
    fn started(options: &Options) -> (Script, TestInstrument, usize) {
        let (script, mut instrument) = start(sheet_at_start(options));
        script.ok(b"DTP70\0");
        identity_replies(&script);
        statuses(&script, 0, 4 + led_replies(options, 1));
        let model = start_session(&mut instrument).unwrap();
        identify(&mut instrument, options, &model, load_scale).unwrap();
        finish_initialisation(&mut instrument, options).unwrap();
        let sent = script.sent().len();
        (script, instrument, sent)
    }

    /// A page with the lamp lit, finished, the LED ready again, the session closed.
    fn one_page(options: &Options) -> Vec<String> {
        let (script, mut instrument, _) = started(options);
        statuses(&script, 0, led_replies(options, 1));
        script.ok(&472_u16.to_be_bytes());
        script.ok(&[]);
        let mut operator = ScriptedOperator::default();
        start_page(&mut instrument, options, &mut operator, TriggerMode::Program).unwrap();
        light_lamp(&script, &mut instrument);
        statuses(&script, 0, 2 + led_replies(options, 2));
        crate::session::page::finish_page(&mut instrument).unwrap();
        set_led(&mut instrument, options, LedState::Ready).unwrap();
        close_session(&mut instrument, options, SessionStage::Initialised);
        script.sent()
    }

    #[test]
    fn a_session_with_one_page() {
        // letter-sequence.txt: the start-up (1-5, 60-64), the page start (65-67), the finish
        // (193-194), and the close (324). No IS between GP and EP.
        let sent = one_page(&Options::default());
        assert_eq!(
            sent,
            [
                "MN", "VI 01", "VI 00", "SN 00", "SF", "EP", "HS 03 e8", "LM 01", "SR 00 64",
                "IS 00", "IS 01", "MT", "GP", "CS 00 01", "LP 00", "EP", "IS 00"
            ]
        );
        // The no-LED option drops every IS line and changes nothing else.
        let without_led = one_page(&Options { use_led: false, ..Options::default() });
        let expected: Vec<&String> =
            sent.iter().filter(|command| !command.starts_with("IS")).collect();
        assert_eq!(without_led.iter().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn a_close_after_a_page_left_held() {
        let options = Options::default();
        let (script, mut instrument, sent) = started(&options);
        statuses(&script, 0, 1);
        script.ok(&472_u16.to_be_bytes());
        script.ok(&[]);
        start_page(
            &mut instrument,
            &options,
            &mut ScriptedOperator::default(),
            TriggerMode::Program,
        )
        .unwrap();
        light_lamp(&script, &mut instrument);
        statuses(&script, 0, 3);
        close_session(&mut instrument, &options, SessionStage::Initialised);
        assert_eq!(
            script.sent()[sent..],
            ["IS 01", "MT", "GP", "CS 00 01", "LP 00", "EP", "IS 00"]
        );
    }
}

//! A session with the instrument for a command: opened unless the program
//! has been interrupted, and closed with the hold that keeps Ctrl-Z and a
//! second interrupt from stopping the program while it is open.

use dtp70::usb::DeviceSelector;
use dtp70::{Clock, Dtp70, Error, Options, Transport};

use crate::connect::Connect;
use crate::console::Console;
use crate::error::CliError;
use crate::signals::InstrumentHold;

/// A session with the instrument, and the hold that keeps Ctrl-Z and a
/// second interrupt from stopping the program while it is open
/// ([`crate::signals`]). Ended by [`close_session`].
#[derive(Debug)]
pub(crate) struct Session<T: Transport, C: Clock> {
    /// The instrument.
    pub(crate) dtp70: Dtp70<T, C>,
    /// Dropped after the session is closed.
    hold: InstrumentHold,
}

/// Opens the instrument and starts a session, unless the program has been
/// interrupted already; and if an interrupt comes while the session starts,
/// closes it again.
///
/// **Sends** what [`Connect::start`] sends, and the close's commands after an
/// interrupt.
///
/// # Errors
///
/// [`CliError::Interrupted`] (nothing sent, or the session closed again);
/// [`CliError::NoInstrument`] if the instrument cannot be opened or
/// initialised.
pub(crate) fn open_session<C: Connect, K: Console>(
    connect: &mut C,
    console: &mut K,
    selector: &DeviceSelector,
    options: Options,
) -> Result<Session<C::Transport, C::Clock>, CliError> {
    if console.interrupt_requested() {
        return Err(CliError::Interrupted { instrument_opened: false });
    }
    let hold = InstrumentHold::new();
    let dtp70 = connect.start(selector, options).map_err(CliError::NoInstrument)?;
    let session = Session { dtp70, hold };
    if console.interrupt_requested() {
        warn_on_close_error(close_session(session));
        return Err(CliError::Interrupted { instrument_opened: true });
    }
    Ok(session)
}

/// Ends a session: the lamp off if it may be on, a gripped sheet ejected,
/// the LED idle (see [`Dtp70::close`]); then the hold is let go.
pub(crate) fn close_session<T: Transport, C: Clock>(session: Session<T, C>) -> Result<(), Error> {
    let Session { dtp70, hold } = session;
    let closed = dtp70.close().map(drop);
    drop(hold);
    closed
}

/// Logs a failed close as a warning, unless the session was already dead (a
/// read has told the operator then).
pub(crate) fn warn_on_close_error(closed: Result<(), Error>) {
    match closed {
        Ok(()) => {}
        Err(error) if error.is_session_dead() => log::debug!("the session was dead: {error}"),
        Err(error) => log::warn!("closing the session: {error}"),
    }
}

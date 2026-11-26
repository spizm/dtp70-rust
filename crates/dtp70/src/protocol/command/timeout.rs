//! The reply timeouts: the two classes of a command answered by one reply, and the
//! constants a stream's timeout is computed from.

use std::time::Duration;

/// Reply timeout of a query or setting. The firmware stays silent for about 4.8 s while
/// it acts on a button hold, so a short timeout would kill a live session.
pub(crate) const QUERY_TIMEOUT: Duration = Duration::from_secs(12);

/// Reply timeout of a mechanical command (`GP`, `EP`, `ML`, `MH`, `MR`). No observed move
/// took a second.
const MOVE_TIMEOUT: Duration = Duration::from_secs(60);

/// `CS n` stream timeout: this base, plus [`STATIONARY_SCAN_PER_READING`] per reading.
pub(super) const STATIONARY_SCAN_BASE: Duration = Duration::from_secs(12);

/// `CS n` stream timeout added per reading.
pub(super) const STATIONARY_SCAN_PER_READING: Duration = Duration::from_millis(50);

/// `MS` stream timeout: this base, plus [`ROW_SCAN_TIMEOUT_FACTOR`] times the nominal
/// travel time.
pub(super) const ROW_SCAN_BASE: Duration = Duration::from_secs(10);

/// `MS` stream timeout: the factor on the nominal travel time |dx| / head speed.
pub(super) const ROW_SCAN_TIMEOUT_FACTOR: f64 = 2.0;

/// `AS n` stream timeout: this base, plus [`ALIGNMENT_SCAN_PER_STEP`] per step (the lamp
/// may have to light, and the speed is not known).
pub(super) const ALIGNMENT_SCAN_BASE: Duration = Duration::from_secs(15);

/// `AS n` stream timeout added per step.
pub(super) const ALIGNMENT_SCAN_PER_STEP: Duration = Duration::from_millis(100);

/// The reply timeout class of a command that is answered by one reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimeoutClass {
    /// A query or setting: 12 s (`QUERY_TIMEOUT`).
    Query,
    /// A mechanical command: 60 s (`MOVE_TIMEOUT`).
    Move,
}

impl TimeoutClass {
    /// The timeout.
    #[must_use]
    pub const fn duration(self) -> Duration {
        match self {
            Self::Query => QUERY_TIMEOUT,
            Self::Move => MOVE_TIMEOUT,
        }
    }
}

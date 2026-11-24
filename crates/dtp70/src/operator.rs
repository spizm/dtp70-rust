//! How the driver asks the application whether to start or to abort.
//!
//! While a sheet hold waits for its trigger, and between the steps of a page, the driver
//! polls an [`Operator`]. Each poll must return promptly; the driver sleeps between polls
//! itself. A running command always finishes: there is no abort command, so an abort
//! takes effect at the next step.

/// What the operator says while the driver waits for the trigger to start a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Armed {
    /// Keep waiting; asked again in 250 ms.
    #[default]
    Wait,
    /// Start the page.
    Trigger,
    /// Give up the wait; nothing moves.
    Abort,
}

/// What the operator says between two steps of a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Measuring {
    /// Go on.
    #[default]
    Continue,
    /// Abort the page: the lamp is switched off and the sheet ejected.
    Abort,
}

/// The application's side of a read: polled for the trigger and for aborts.
pub trait Operator {
    /// The driver waits for the trigger to start a page (asked every 250 ms).
    fn armed(&mut self) -> Armed {
        Armed::Wait
    }

    /// Whether [`armed`](Self::armed) can ever answer [`Armed::Trigger`]. A sheet hold
    /// that waits for the operator alone
    /// ([`TriggerMode::Operator`](crate::options::TriggerMode::Operator)) is refused for an
    /// operator that cannot, rather than wait for ever. The default is `false`: an
    /// operator that triggers says so.
    fn can_trigger(&self) -> bool {
        false
    }

    /// The trigger came and the page starts.
    fn triggered(&mut self) {}

    /// The driver is between two steps of a page: go on or abort?
    fn measuring(&mut self) -> Measuring {
        Measuring::Continue
    }
}

/// An operator that never triggers and never aborts: for reads started by the program
/// alone ([`TriggerMode::Program`](crate::options::TriggerMode::Program)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct NoOperator;

impl Operator for NoOperator {}

impl<O: Operator + ?Sized> Operator for &mut O {
    fn armed(&mut self) -> Armed {
        (**self).armed()
    }

    fn can_trigger(&self) -> bool {
        (**self).can_trigger()
    }

    fn triggered(&mut self) {
        (**self).triggered();
    }

    fn measuring(&mut self) -> Measuring {
        (**self).measuring()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_wait_and_continue() {
        let mut operator = NoOperator;
        assert_eq!(operator.armed(), Armed::Wait);
        assert!(!operator.can_trigger());
        assert_eq!(operator.measuring(), Measuring::Continue);
        let by_reference = &mut operator;
        by_reference.triggered();
        assert_eq!(by_reference.measuring(), Measuring::Continue);
    }
}

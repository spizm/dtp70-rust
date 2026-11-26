//! The bookkeeping: how events, replies and sent streams update the record.

use super::{
    CleaningPosition, HeadPosition, Lamp, Mechanism, Setting, Sheet, SheetBounds, TrackedSettings,
    YFloor,
};
use crate::protocol::command::{
    Command, LampMode, Location, MoveHead, MoveToLocation, Position, Request, SampleRate,
    SetHeadSpeed, SetLampMode, SetSampleRate, StreamCommand,
};
use crate::protocol::event::Event;
use crate::units::HeadSpeed;

/// How the instrument answered a command or stream, for the bookkeeping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome<'a> {
    /// Status 00, with the reply's payload (empty for a stream).
    Answered(&'a [u8]),
    /// A non-zero status. `user_abort` is set for 0x14, the answer during and after a
    /// button hold.
    Failed {
        /// Whether the status was 0x14.
        user_abort: bool,
    },
}

impl Mechanism {
    /// Records an event, as soon as it arrives.
    ///
    /// A button hold means the firmware has ejected any sheet, switched the lamp off and
    /// put the head back: no sheet, lamp off, head position and location unknown, and the
    /// tracked settings forgotten (they are not known to survive a hold). A lamp-off event
    /// starts a new lamp timer epoch and is counted if it comes inside a sheet read.
    pub(crate) fn apply_event(&mut self, event: Event) {
        match event {
            Event::ButtonPressed => {}
            Event::ButtonHeld => {
                self.sheet = Sheet::Out;
                self.lamp = Lamp::Off;
                self.position = HeadPosition::Unknown;
                self.location = None;
                self.forget_settings();
            }
            Event::LampOff => {
                self.lamp_epoch_pending = true;
                if self.reverse_moves_allowed {
                    self.lamp_off_events_in_read = self.lamp_off_events_in_read.saturating_add(1);
                }
            }
        }
    }

    /// Records a stale reply, found before a command was sent: the last exchange may have
    /// taken the wrong reply, so the head position is no longer trusted.
    pub(crate) const fn apply_stale_reply(&mut self) {
        self.position = HeadPosition::Unknown;
        self.location = None;
    }

    /// Records that a stream is about to be sent: a `CS` or `MS` with the lamp mode not
    /// known to be off lights the lamp, and so does every `AS`, whatever the lamp mode.
    pub(crate) fn note_stream_sent(&mut self, stream: &StreamCommand) {
        if self.settings.lamp_mode != Some(Setting::Known(LampMode::Off))
            || matches!(stream, StreamCommand::Alignment(_))
        {
            self.lamp = Lamp::MayBeOn;
        }
    }

    /// Updates the record once `request` has been answered, successfully or not.
    /// `button_held` says whether a button hold has been seen and not yet acknowledged:
    /// a `GP` that failed then is not taken to have gripped anything.
    ///
    /// - `XY` sets the position (and, after `GP`, the floor).
    /// - `MH` adds its move to a known position (a diagonal one adds a tick of
    ///   uncertainty); a failed `MH` makes the position unknown.
    /// - `ML`, `GP`, `EP`, `MR`, `MS` and `AS` make the position unknown. `ML` records its
    ///   location if answered; every other command that may move the head forgets it.
    ///   `ML 04`, answered or not, records that the head may be at the optics cleaning
    ///   position; only an `ML 00` answered clears that (not a button hold, an `XY` or a
    ///   stale reply).
    /// - `GP` answered grips the sheet (the floor pending the next `XY`); a `GP` failed
    ///   with a status other than 0x14, and no hold seen, records a sheet as held so that
    ///   the clean-up ejects: the grip runs whether or not a sheet is in.
    /// - `EP` forgets the sheet's bounds, and if answered, the sheet.
    /// - `LP 00` answered switches the lamp off and starts a lamp timer epoch.
    /// - `HS`, `LM` and `SR`, set or read, record the value; a failed set forgets it; a
    ///   change of `LM` starts a lamp timer epoch. `MR` forgets all three.
    /// - Status 0x14 (a button hold) forgets all three before anything else.
    pub(crate) fn apply_reply(
        &mut self,
        request: &Request,
        outcome: Outcome<'_>,
        button_held: bool,
    ) {
        let answered = matches!(outcome, Outcome::Answered(_));
        let user_abort = matches!(outcome, Outcome::Failed { user_abort: true });
        if user_abort {
            self.forget_settings();
        }

        match *request {
            Request::Command(Command::MoveToLocation(MoveToLocation(location))) => {
                self.location = answered.then_some(location);
                match location {
                    // Sent: it may have moved the head whatever the answer.
                    Location::OpticsCleaning => self.cleaning = CleaningPosition::MayBeThere,
                    Location::Park if answered => self.cleaning = CleaningPosition::NotSent,
                    _ => {}
                }
            }
            Request::Command(
                Command::MoveHead(_)
                | Command::GripSheet(_)
                | Command::EjectSheet(_)
                | Command::Reset(_),
            )
            | Request::Stream(StreamCommand::Moving(_) | StreamCommand::Alignment(_)) => {
                self.location = None;
            }
            Request::Command(_) | Request::Stream(StreamCommand::Stationary(_)) => {}
        }

        match *request {
            Request::Command(Command::ReadHeadPosition(_)) => {
                if let Outcome::Answered(reply) = outcome
                    && let Ok(position) = Position::decode(reply)
                {
                    self.record_position(position);
                }
            }
            Request::Command(Command::MoveHead(MoveHead(head_move))) => {
                self.position = match self.position {
                    HeadPosition::Known { x, y, uncertainty } if answered => {
                        let offset = head_move.offset();
                        match (x.checked_add(offset.x), y.checked_add(offset.y)) {
                            (Some(x), Some(y)) => HeadPosition::Known {
                                x,
                                y,
                                uncertainty: uncertainty
                                    .saturating_add(u32::from(head_move.is_diagonal())),
                            },
                            _ => HeadPosition::Unknown,
                        }
                    }
                    _ => HeadPosition::Unknown,
                };
            }
            Request::Command(Command::GripSheet(_)) => {
                self.apply_grip(answered, !user_abort && !button_held);
            }
            Request::Command(Command::EjectSheet(_)) => {
                self.position = HeadPosition::Unknown;
                self.location = None;
                self.sheet = match self.sheet {
                    _ if answered => Sheet::Out,
                    Sheet::Held(_) => Sheet::Held(SheetBounds::default()),
                    other @ (Sheet::Out | Sheet::EjectFailed) => other,
                };
            }
            Request::Command(Command::MoveToLocation(_))
            | Request::Stream(StreamCommand::Moving(_) | StreamCommand::Alignment(_)) => {
                self.position = HeadPosition::Unknown;
            }
            Request::Command(Command::Reset(_)) => {
                self.position = HeadPosition::Unknown;
                self.forget_settings();
            }
            Request::Command(Command::SwitchLampOff(_)) => {
                if answered {
                    self.lamp = Lamp::Off;
                    self.lamp_epoch_pending = true;
                }
            }
            Request::Command(
                command @ (Command::SetHeadSpeed(_)
                | Command::SetSampleRate(_)
                | Command::SetLampMode(_)
                | Command::ReadHeadSpeed(_)
                | Command::ReadSampleRate(_)
                | Command::ReadLampMode(_)),
            ) => self.apply_setting_reply(command, outcome),
            Request::Command(_) | Request::Stream(StreamCommand::Stationary(_)) => {}
        }
    }

    /// The bookkeeping of `HS`, `LM` and `SR`, set or read.
    fn apply_setting_reply(&mut self, command: Command, outcome: Outcome<'_>) {
        let answered = matches!(outcome, Outcome::Answered(_));
        match command {
            Command::SetHeadSpeed(SetHeadSpeed(speed)) => {
                self.settings.head_speed = answered.then_some(Setting::Known(speed));
            }
            Command::SetSampleRate(SetSampleRate(rate)) => {
                self.settings.sample_rate = answered.then_some(Setting::Known(rate));
            }
            Command::SetLampMode(SetLampMode(mode)) => {
                if answered && self.settings.lamp_mode != Some(Setting::Known(mode)) {
                    self.lamp_epoch_pending = true;
                }
                self.settings.lamp_mode = answered.then_some(Setting::Known(mode));
            }
            Command::ReadHeadSpeed(_) => {
                if let Outcome::Answered(&[high, low]) = outcome {
                    self.settings.head_speed =
                        Some(Setting::<HeadSpeed>::reported(u16::from_be_bytes([high, low])));
                }
            }
            Command::ReadSampleRate(_) => {
                if let Outcome::Answered(&[high, low]) = outcome {
                    self.settings.sample_rate =
                        Some(Setting::<SampleRate>::reported(u16::from_be_bytes([high, low])));
                }
            }
            Command::ReadLampMode(_) => {
                if let Outcome::Answered(&[mode]) = outcome {
                    self.settings.lamp_mode = Some(Setting::<LampMode>::reported(mode));
                }
            }
            _ => {}
        }
    }

    fn record_position(&mut self, position: Position) {
        self.position = HeadPosition::Known { x: position.x, y: position.y, uncertainty: 0 };
        if let Sheet::Held(bounds) = &mut self.sheet
            && bounds.floor == YFloor::Pending
        {
            bounds.floor = YFloor::At(position.y);
        }
    }

    /// `GP`: the position becomes unknown and a known floor is forgotten (a pending one
    /// stays pending); the sheet is held if `GP` was answered, or if it failed in a way
    /// that may have gripped one (`may_have_gripped`).
    fn apply_grip(&mut self, answered: bool, may_have_gripped: bool) {
        self.position = HeadPosition::Unknown;
        if let Sheet::Held(bounds) = &mut self.sheet {
            if let YFloor::At(_) = bounds.floor {
                bounds.floor = YFloor::Unknown;
            }
            bounds.read = false;
        }
        if answered {
            let ceiling = self.y_ceiling();
            self.sheet = Sheet::Held(SheetBounds { floor: YFloor::Pending, ceiling, read: false });
        } else if may_have_gripped && self.sheet == Sheet::Out {
            self.sheet = Sheet::Held(SheetBounds::default());
        }
    }

    fn forget_settings(&mut self) {
        self.settings = TrackedSettings::default();
    }
}

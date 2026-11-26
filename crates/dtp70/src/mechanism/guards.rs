//! The guards: the travel limits, [`Refusal`] and [`Mechanism::check`], which decides from
//! the record alone whether a move or scan may be sent.

use std::fmt;
use std::ops::RangeInclusive;

use super::{CleaningPosition, HeadPosition, Lamp, Mechanism};
use crate::protocol::command::{
    AlignmentScan, Command, FormError, Location, Mnemonic, MoveHead, MoveToLocation, Request,
    StreamCommand, TickOffset, TimeoutClass,
};
use crate::units::{Angle, AxisY, Millimetres, XSubTicks, XTicks, YTicks};

/// Lowest head X the driver ever commands, ticks (a margin of the driver's choosing; the
/// head reaches -2 at the dark reference).
pub(crate) const X_MIN: XTicks = XTicks::new(-10);

/// Highest head X the driver ever commands, ticks: one less than the firmware's stop at
/// 941.
pub(crate) const X_MAX: XTicks = XTicks::new(940);

/// Ticks the head may be off, in X or Y, after the single diagonal `MH` that moves it to a
/// chart point (counted like [`HeadPosition::Known`]'s `uncertainty`). Checks made before
/// such a move narrow the limits by this, as the guards will after it.
const MOVE_UNCERTAINTY_TICKS: u32 = 1;

/// Largest reverse (negative Y) feed of one move, mm. 20 mm was accepted by the unit and
/// repeatable; a driver rule.
const MAX_REVERSE_FEED_MM: f64 = 20.0;

/// Largest sheet rotation the driver accepts, either way: the limit of a diagonal row
/// scan, and the alignment's. 1 degree.
pub(crate) const MAX_SKEW: Angle = Angle::from_degrees(1.0);

/// Ticks added to a diagonal row scan's Y travel for the truncation of each axis to
/// ticks.
const DIAGONAL_ROUNDING_TICKS: i64 = 2;

/// Why the head may not go to a location now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Busy {
    /// A sheet is, or may be, gripped (also after an eject that failed).
    SheetHeld,
    /// A sheet read is in progress.
    ReadInProgress,
    /// The lamp may be on.
    LampMayBeOn,
}

impl fmt::Display for Busy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SheetHeld => "a sheet is or may be gripped (eject it first)",
            Self::ReadInProgress => "a sheet read is in progress",
            Self::LampMayBeOn => "the lamp may be on",
        })
    }
}

/// A move or scan the allow list or a guard refused. Nothing was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// The form itself is not on the allow list (or its magnitude is beyond the limit).
    Form(FormError),
    /// The head position is not known: no `XY` since the last command that moved the
    /// head where the driver cannot follow.
    PositionUnknown {
        /// The command refused.
        command: Mnemonic,
    },
    /// A reverse feed outside a sheet read.
    ReverseOutsideRead {
        /// The command refused.
        command: Mnemonic,
        /// The feed asked for.
        dy: YTicks,
    },
    /// The end X lies outside the travel limits, narrowed by the position's uncertainty.
    XOutOfRange {
        /// The command refused.
        command: Mnemonic,
        /// Where the head would end.
        to: XTicks,
        /// Lowest X allowed.
        min: XTicks,
        /// Highest X allowed.
        max: XTicks,
    },
    /// A move along the feed with no sheet held.
    NoSheet {
        /// The command refused.
        command: Mnemonic,
    },
    /// A reverse feed longer than the driver allows in one move.
    ReverseTooLong {
        /// The command refused.
        command: Mnemonic,
        /// The feed asked for.
        dy: YTicks,
        /// The longest reverse feed allowed.
        max: YTicks,
    },
    /// A reverse feed that would end below where `GP` left the sheet (or the floor is
    /// not known).
    BelowFloor {
        /// The command refused.
        command: Mnemonic,
        /// Where the paper would end.
        to: YTicks,
        /// The floor, if known.
        floor: Option<YTicks>,
    },
    /// A forward feed beyond the chart's end (or no chart is being read).
    AboveCeiling {
        /// The command refused.
        command: Mnemonic,
        /// Where the paper would end.
        to: YTicks,
        /// The ceiling, if set.
        ceiling: Option<YTicks>,
    },
    /// A diagonal row scan outside a sheet read, or feeding more than a 1 degree rotation
    /// needs.
    DiagonalScan {
        /// The feed asked for.
        dy: YTicks,
        /// The largest feed allowed for this row.
        max: YTicks,
    },
    /// A backward alignment scan outside a sheet read.
    BackwardScanOutsideRead,
    /// A move to a fixed location while the instrument is busy: `ML 04`, the optics
    /// cleaning position, is sent only with no sheet held, outside a sheet read and with
    /// the lamp off; the operator's park ([`Dtp70::park_head`](crate::Dtp70::park_head))
    /// only with no sheet held.
    MoveWhileBusy {
        /// Where the head was to go.
        location: Location,
        /// What is in the way.
        reason: Busy,
    },
    /// A mechanical command or a scan while the head may be at the optics cleaning
    /// position: only `ML 00` (and `ML 04` again) may move it until `ML 00` is answered.
    HeadAtCleaningPosition {
        /// The command refused.
        command: Mnemonic,
    },
}

impl Refusal {
    /// Whether a position guard refused (a move outside the safe range), rather than the
    /// allow list (a form never sent) or the optics cleaning position's rules.
    #[must_use]
    pub const fn is_position_guard(&self) -> bool {
        match self {
            Self::Form(form) => form.is_position_guard(),
            Self::MoveWhileBusy { .. } | Self::HeadAtCleaningPosition { .. } => false,
            _ => true,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        /// A refusal by a position guard: what the move would have done, between the
        /// guards' common opening and their hint.
        fn guard(f: &mut fmt::Formatter<'_>, detail: fmt::Arguments<'_>) -> fmt::Result {
            write!(
                f,
                "A DTP70 move outside the safe range was refused (nothing sent): {detail} - is \
                 the chart printed at 100% scale and placed where the chart file says?"
            )
        }
        match self {
            Self::Form(form) if !form.is_position_guard() => {
                write!(f, "Command not on the DTP70 driver's allow list (not sent): {form}")
            }
            Self::MoveWhileBusy { location, reason } => {
                write!(f, "The DTP70 head was not moved to {location}; nothing was sent: {reason}")
            }
            Self::HeadAtCleaningPosition { command } => write!(
                f,
                "{command} was refused (nothing sent): the DTP70 head may be at the optics \
                 cleaning position - park it first (ML 00)"
            ),
            Self::Form(form) => guard(f, format_args!("{form}")),
            Self::PositionUnknown { command } => {
                guard(f, format_args!("{command} with the head position unknown"))
            }
            Self::ReverseOutsideRead { command, dy } => {
                guard(f, format_args!("{command} feeds {dy} backwards outside a sheet read"))
            }
            Self::XOutOfRange { command, to, min, max } => guard(
                f,
                format_args!("{command} would end at {to}, outside {}..={}", min.get(), max.get()),
            ),
            Self::NoSheet { command } => {
                guard(f, format_args!("{command} feeds paper with no sheet held"))
            }
            Self::ReverseTooLong { command, dy, max } => {
                guard(f, format_args!("{command} feeds {dy} backwards, more than {max}"))
            }
            Self::BelowFloor { command, to, floor: Some(floor) } => {
                guard(f, format_args!("{command} would end at {to}, below the grip at {floor}"))
            }
            Self::BelowFloor { command, floor: None, .. } => {
                guard(f, format_args!("{command} feeds backwards with the grip position unknown"))
            }
            Self::AboveCeiling { command, to, ceiling: Some(ceiling) } => guard(
                f,
                format_args!("{command} would end at {to}, beyond the chart's end at {ceiling}"),
            ),
            Self::AboveCeiling { command, ceiling: None, .. } => {
                guard(f, format_args!("{command} feeds forwards with no chart being read"))
            }
            Self::DiagonalScan { dy, max } => guard(
                f,
                format_args!(
                    "a diagonal row scan feeding {dy} (at most {max}, and only inside a sheet read)"
                ),
            ),
            Self::BackwardScanOutsideRead => {
                guard(f, format_args!("a backward alignment scan outside a sheet read"))
            }
        }
    }
}

impl std::error::Error for Refusal {}

impl From<FormError> for Refusal {
    fn from(form: FormError) -> Self {
        Self::Form(form)
    }
}

/// The X travel limits narrowed by `margin` ticks at each end (empty once the margin
/// closes them).
fn x_travel(margin: u32) -> RangeInclusive<XTicks> {
    let margin = XTicks::new(i32::try_from(margin).unwrap_or(i32::MAX));
    X_MIN.saturating_add(margin)..=X_MAX.saturating_sub(margin)
}

/// The X travel narrowed by [`MOVE_UNCERTAINTY_TICKS`]: where a move to a chart point
/// may aim, so that a point inside it is not refused by the guards after that move.
#[must_use]
pub(crate) fn x_travel_after_move() -> RangeInclusive<XTicks> {
    x_travel(MOVE_UNCERTAINTY_TICKS)
}

/// Whether X is outside [`x_travel_after_move`]: the check made before a move to a chart
/// point.
#[must_use]
pub(crate) fn x_outside_travel_after_move(x: XTicks) -> bool {
    !x_travel_after_move().contains(&x)
}

/// A whole number of ticks from a computed `f64` (already floored or ceiled). Saturates;
/// NaN gives 0.
#[expect(clippy::cast_possible_truncation, reason = "a saturating float to integer cast")]
const fn whole_ticks(value: f64) -> i64 {
    value as i64
}

impl Mechanism {
    // -----------------------------------------------------------------------------------
    // Limits

    /// Whether X is outside the travel limits, narrowed by the position's uncertainty.
    #[must_use]
    pub fn x_outside_travel_limits(&self, x: XTicks) -> bool {
        !x_travel(self.uncertainty()).contains(&x)
    }

    /// Whether Y would be beyond the ceiling narrowed by [`MOVE_UNCERTAINTY_TICKS`]: the
    /// check made before a move to a chart point. With no ceiling set nothing is refused
    /// here (the guards then refuse every forward move).
    #[must_use]
    pub(crate) fn y_beyond_ceiling_after_move(&self, y: YTicks) -> bool {
        self.y_ceiling().is_some_and(|ceiling| {
            i64::from(y.get()) > i64::from(ceiling.get()) - i64::from(MOVE_UNCERTAINTY_TICKS)
        })
    }

    /// The longest reverse feed of one move: [`MAX_REVERSE_FEED_MM`] in whole ticks (189
    /// with the unit's scale).
    #[must_use]
    pub(crate) fn max_reverse_feed(&self) -> YTicks {
        let max_reverse_feed = Millimetres::new(MAX_REVERSE_FEED_MM);
        let ticks = whole_ticks(self.scale.to_ticks::<AxisY>(max_reverse_feed).get().floor());
        YTicks::new(i32::try_from(ticks).unwrap_or(i32::MAX))
    }

    /// The largest `|dy|` of a diagonal row scan with X travel `dx`: the Y travel of a row
    /// rotated by [`MAX_SKEW`], rounded up, plus [`DIAGONAL_ROUNDING_TICKS`]. A row
    /// the alignment accepts is never refused.
    #[must_use]
    pub(super) fn max_diagonal_dy(&self, dx: XTicks) -> YTicks {
        let x_travel = self.scale.to_mm(XSubTicks::new(f64::from(dx.unsigned_abs())));
        let travel_ticks = self.scale.to_ticks::<AxisY>(x_travel * MAX_SKEW.tan()).get();
        let ticks = whole_ticks(travel_ticks.ceil()) + DIAGONAL_ROUNDING_TICKS;
        YTicks::new(i32::try_from(ticks).unwrap_or(i32::MAX))
    }

    fn uncertainty(&self) -> u32 {
        match self.position {
            HeadPosition::Known { uncertainty, .. } => uncertainty,
            HeadPosition::Unknown => 0,
        }
    }

    // -----------------------------------------------------------------------------------
    // Guards

    /// Decides from the record alone whether `request` may be sent now. `MH`, `MS` and
    /// `AS` are guarded by position; their forms were checked when they were built. The
    /// optics cleaning position adds two rules, checked first:
    ///
    /// - `ML 04` only with no sheet held (nor one an eject failed to push out), outside a
    ///   sheet read, and with the lamp off;
    /// - while the head may be at the cleaning position, no stream and no mechanical
    ///   command (`GP`, `EP`, `MR`, `MH`, `ML 01` to `ML 03`); `ML 00` and `ML 04` are
    ///   allowed, and queries and settings.
    ///
    /// For `MH` and `MS` the rules are checked in this order: position known, reverse
    /// feed only inside a sheet read, end X in range, the Y rules (a sheet held, the
    /// reverse-feed size, the floor, the ceiling), and for a diagonal `MS` its limit. For
    /// `AS`: position known, end X in range, backward only inside a sheet read, the Y
    /// rules.
    ///
    /// # Errors
    ///
    /// The first rule the request breaks.
    pub fn check(&self, request: &Request) -> Result<(), Refusal> {
        self.check_cleaning_position(request)?;
        match *request {
            Request::Command(Command::MoveHead(MoveHead(head_move))) => {
                self.check_move(Mnemonic::Mh, head_move.offset())
            }
            Request::Stream(StreamCommand::Moving(scan)) => {
                self.check_move(Mnemonic::Ms, scan.travel())?;
                if scan.dy().is_zero() {
                    return Ok(());
                }
                let max = self.max_diagonal_dy(scan.dx());
                if !self.reverse_moves_allowed || scan.dy().unsigned_abs() > max.unsigned_abs() {
                    return Err(Refusal::DiagonalScan { dy: scan.dy(), max });
                }
                Ok(())
            }
            Request::Stream(StreamCommand::Alignment(scan)) => self.check_alignment_scan(scan),
            Request::Command(_) | Request::Stream(StreamCommand::Stationary(_)) => Ok(()),
        }
    }

    /// The optics cleaning position's rules (see [`Self::check`]).
    fn check_cleaning_position(&self, request: &Request) -> Result<(), Refusal> {
        if let Request::Command(Command::MoveToLocation(MoveToLocation(
            location @ Location::OpticsCleaning,
        ))) = *request
        {
            let reason = if self.sheet.is_held() {
                Some(Busy::SheetHeld)
            } else if self.reverse_moves_allowed {
                Some(Busy::ReadInProgress)
            } else if self.lamp == Lamp::MayBeOn {
                Some(Busy::LampMayBeOn)
            } else {
                None
            };
            return reason
                .map_or(Ok(()), |reason| Err(Refusal::MoveWhileBusy { location, reason }));
        }
        if self.cleaning == CleaningPosition::NotSent {
            return Ok(());
        }
        let mechanical = match *request {
            Request::Stream(_) => true,
            Request::Command(Command::MoveToLocation(MoveToLocation(location))) => {
                location != Location::Park
            }
            Request::Command(command) => command.timeout_class() == TimeoutClass::Move,
        };
        if mechanical {
            return Err(Refusal::HeadAtCleaningPosition { command: request.mnemonic() });
        }
        Ok(())
    }

    fn known_position(&self, command: Mnemonic) -> Result<(XTicks, YTicks, u32), Refusal> {
        match self.position {
            HeadPosition::Known { x, y, uncertainty } => Ok((x, y, uncertainty)),
            HeadPosition::Unknown => Err(Refusal::PositionUnknown { command }),
        }
    }

    fn check_x(command: Mnemonic, to: XTicks, uncertainty: u32) -> Result<(), Refusal> {
        let travel = x_travel(uncertainty);
        if !travel.contains(&to) {
            return Err(Refusal::XOutOfRange {
                command,
                to,
                min: *travel.start(),
                max: *travel.end(),
            });
        }
        Ok(())
    }

    fn check_move(&self, command: Mnemonic, offset: TickOffset) -> Result<(), Refusal> {
        let TickOffset { x: dx, y: dy } = offset;
        let (x, y, uncertainty) = self.known_position(command)?;
        if dy.is_negative() && !self.reverse_moves_allowed {
            return Err(Refusal::ReverseOutsideRead { command, dy });
        }
        Self::check_x(command, x.saturating_add(dx), uncertainty)?;
        self.check_y(command, dy, y.saturating_add(dy), uncertainty)
    }

    fn check_alignment_scan(&self, scan: AlignmentScan) -> Result<(), Refusal> {
        let command = Mnemonic::As;
        let (x, y, uncertainty) = self.known_position(command)?;
        let TickOffset { x: dx, y: dy } = scan.travel();
        Self::check_x(command, x.saturating_add(dx), uncertainty)?;
        if dy.is_negative() && !self.reverse_moves_allowed {
            return Err(Refusal::BackwardScanOutsideRead);
        }
        self.check_y(command, dy, y.saturating_add(dy), uncertainty)
    }

    /// The Y rules: any feed needs a held sheet; a reverse feed is at most
    /// [`Self::max_reverse_feed`] and ends no lower than the floor; a forward feed ends no
    /// higher than the ceiling. Floor and ceiling are narrowed by the uncertainty, and an
    /// unknown one refuses its direction.
    fn check_y(
        &self,
        command: Mnemonic,
        dy: YTicks,
        to: YTicks,
        uncertainty: u32,
    ) -> Result<(), Refusal> {
        if !dy.is_zero() && !self.sheet.is_held() {
            return Err(Refusal::NoSheet { command });
        }
        let margin = i64::from(uncertainty);
        let to_ticks = i64::from(to.get());
        if dy.is_negative() {
            let max = self.max_reverse_feed();
            if dy.unsigned_abs() > max.unsigned_abs() {
                return Err(Refusal::ReverseTooLong { command, dy, max });
            }
            let floor = self.y_floor();
            if floor.is_none_or(|floor| to_ticks < i64::from(floor.get()) + margin) {
                return Err(Refusal::BelowFloor { command, to, floor });
            }
        }
        if dy.is_positive() {
            let ceiling = self.y_ceiling();
            if ceiling.is_none_or(|ceiling| to_ticks > i64::from(ceiling.get()) - margin) {
                return Err(Refusal::AboveCeiling { command, to, ceiling });
            }
        }
        Ok(())
    }
}

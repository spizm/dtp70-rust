//! The driver's error types.
//!
//! One public [`Error`], whose variants say what kind of thing went wrong and carry typed
//! detail; each `Display` is a sentence a user can act on. The only number that survives
//! from the wire is the instrument's own status byte, inside [`InstrumentStatus`].
//!
//! This module names types of the layers below it (the transport's, the protocol's, the
//! mechanism's refusal) because the error carries them; it depends on nothing else.

use crate::mechanism::Refusal;
use crate::protocol::command::{FormError, Mnemonic, ReplyError};
use crate::protocol::frame::FramingLost;
use crate::protocol::status::{InstrumentStatus, UnexpectedStatusDetail};
use crate::transport::TransportError;
use crate::units::{
    Angle, Band, Celsius, ImplausibleScale, Millimetres, OutOfRange, XSubTicks, XTicks, YTicks,
};

/// Everything that can go wrong in the driver.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// USB failed while a reply was due, and the session died of it: from this moment
    /// nothing more is sent. Only the link makes this error, when it kills the session
    /// (there is no conversion from a [`TransportError`]), so the message's advice holds;
    /// a transport failure that does not end a session is never reported as one.
    #[error("{0} - power-cycle the DTP70 and try again")]
    Transport(TransportError),
    /// An earlier failure lost the framing, so nothing more is sent. The instrument
    /// must be power-cycled and a new session started.
    #[error("DTP70 communications lost earlier ({0}) - power-cycle the DTP70 and try again")]
    SessionDead(FatalError),
    /// A reply that cannot be right: framing lost, wrong length, an unexpected status.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    /// The instrument answered a command with a non-zero status.
    #[error("{status} (the DTP70 answered {command} with status {code:#04x})", code = .status.code())]
    Instrument {
        /// The command answered.
        command: Mnemonic,
        /// The status.
        status: InstrumentStatus,
    },
    /// The allow list or a guard refused a command; nothing was sent.
    #[error(transparent)]
    Refused(#[from] Refusal),
    /// The chart geometry failed a check.
    #[error(transparent)]
    Chart(#[from] ChartError),
    /// A calibration constant is missing or a calibration failed.
    #[error(transparent)]
    Calibration(#[from] CalibrationError),
    /// The chart could not be located on the sheet.
    #[error(transparent)]
    Alignment(#[from] AlignmentError),
    /// A patch could not be measured.
    #[error(transparent)]
    Measurement(#[from] MeasurementError),
    /// The page was aborted.
    #[error(transparent)]
    Aborted(#[from] AbortSource),
    /// The sheet could not be started, ejected or read.
    #[error(transparent)]
    Sheet(#[from] SheetError),
    /// The device did not answer the model query with "DTP70".
    #[error("Not a DTP70 (the model query answered \"{reply}\")")]
    UnknownModel {
        /// The reply, printable.
        reply: String,
    },
    /// An option was given a name or value it does not accept.
    #[error(transparent)]
    Option(#[from] OptionError),
    /// The instrument could not be found or opened over USB; nothing was sent to it.
    #[cfg(feature = "usb")]
    #[error(transparent)]
    Usb(#[from] crate::usb::UsbError),
}

impl Error {
    /// Whether the user or the operator stopped the work: a button press or hold, the
    /// operator's abort, or the instrument's "aborted by user" status.
    #[must_use]
    pub const fn is_user_abort(&self) -> bool {
        matches!(
            self,
            Self::Aborted(_)
                | Self::Instrument {
                    status: InstrumentStatus::UserAbort | InstrumentStatus::ScanCancelled,
                    ..
                }
        )
    }

    /// Whether the session is dead: nothing more is sent until the instrument is
    /// power-cycled and a new session started.
    #[must_use]
    pub const fn is_session_dead(&self) -> bool {
        matches!(
            self,
            Self::SessionDead(_)
                | Self::Transport(_)
                | Self::Protocol(ProtocolError::FramingLost(_) | ProtocolError::OutOfStep)
        )
    }

    /// Whether the read may succeed if the sheet is inserted again and the read
    /// repeated: the chart was not found where expected, a patch was missed, or a move
    /// left the safe range.
    #[must_use]
    pub const fn is_retryable_by_reinserting(&self) -> bool {
        match self {
            Self::Alignment(error) => !matches!(error, AlignmentError::NoAlignmentDivisor),
            Self::Measurement(_) => true,
            Self::Refused(refusal) => refusal.is_position_guard(),
            _ => false,
        }
    }
}

impl From<FatalError> for Error {
    fn from(error: FatalError) -> Self {
        match error {
            FatalError::Transport(error) => Self::Transport(error),
            FatalError::FramingLost(framing) => Self::Protocol(ProtocolError::FramingLost(framing)),
            FatalError::OutOfStep => Self::Protocol(ProtocolError::OutOfStep),
        }
    }
}

impl From<FormError> for Error {
    fn from(error: FormError) -> Self {
        Self::Refused(Refusal::Form(error))
    }
}

/// The failure that killed a session: after it, the instrument and the host may be out
/// of step, and only a power cycle is known to recover.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FatalError {
    /// A write or read failed, a write came up short, or a reply did not come in time.
    #[error(transparent)]
    Transport(TransportError),
    /// A frame declared an impossible size.
    #[error("reply framing lost: {0}")]
    FramingLost(FramingLost),
    /// The replies were found to be one out of step at the session start.
    #[error("replies out of step")]
    OutOfStep,
}

/// A reply or stream that cannot be right.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ProtocolError {
    /// A frame declared an impossible size. The session is dead.
    #[error("DTP70 reply framing lost ({0}) - power-cycle the DTP70 and try again")]
    FramingLost(FramingLost),
    /// The replies were found one out of step at the session start. The session is dead.
    #[error("DTP70 replies out of step - power-cycle the DTP70 and try again")]
    OutOfStep,
    /// A reply had fewer bytes than its command's reply must have.
    #[error(
        "Data from DTP70 didn't parse as expected (the {command} reply had {actual} bytes, \
         expected {expected})"
    )]
    ReplyLength {
        /// The command answered.
        command: Mnemonic,
        /// Bytes required.
        expected: usize,
        /// Bytes received.
        actual: usize,
    },
    /// A reply had more bytes than its command's reply can have. It was consumed whole.
    #[error(
        "DTP70 reply bigger than expected (the {command} reply had {actual} bytes, at most \
         {limit} expected)"
    )]
    ReplyTooLong {
        /// The command answered.
        command: Mnemonic,
        /// Most bytes allowed.
        limit: usize,
        /// Bytes received.
        actual: usize,
    },
    /// A stream's data passed the cap; the frames beyond it were read and dropped.
    #[error("DTP70 reply bigger than expected (the {command} stream passed {limit} bytes)")]
    StreamTooLong {
        /// The stream command.
        command: Mnemonic,
        /// The cap, bytes.
        limit: usize,
    },
    /// A stream's data is not a whole number of records.
    #[error(
        "Data from DTP70 didn't parse as expected (the {command} stream's {length} bytes are \
         not a whole number of {record_bytes}-byte records)"
    )]
    RecordLength {
        /// The stream command.
        command: Mnemonic,
        /// Bytes per record.
        record_bytes: usize,
        /// Bytes received.
        length: usize,
    },
    /// The instrument answered with a status the driver raises itself, or one of 0x80
    /// and above; none has been seen on the unit. For a status with bit 7 set, the
    /// message also gives the meaning of the bit and of the low seven bits.
    #[error(
        "Unexpected status from the DTP70 ({command} answered {status:#04x}{detail})",
        detail = UnexpectedStatusDetail(*.status)
    )]
    UnexpectedStatus {
        /// The command answered.
        command: Mnemonic,
        /// The status byte.
        status: u8,
    },
}

impl ProtocolError {
    /// The error for a reply that failed to decode.
    #[must_use]
    pub const fn from_reply(command: Mnemonic, error: ReplyError) -> Self {
        match error {
            ReplyError::Length { expected, actual } => {
                Self::ReplyLength { command, expected, actual }
            }
            ReplyError::TooLong { limit, actual } => Self::ReplyTooLong { command, limit, actual },
        }
    }
}

/// The chart geometry failed a check. Nothing was sent for the read.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ChartError {
    /// The chart describes no DTP70 geometry.
    #[error("The chart file has no DTP70 geometry: use a chart made for the DTP70")]
    NoGeometry,
    /// Check 1: a length of the grid is NaN or infinite.
    #[error(
        "DTP70 chart geometry invalid or doesn't fit the instrument: a grid argument is not a \
         finite number (NaN or infinite)"
    )]
    NotFinite,
    /// Check 2: the grid is rotated or staggered.
    #[error(
        "DTP70 chart geometry invalid or doesn't fit the instrument: the grid is rotated or \
         staggered (ay, px, aax and aay must be 0)"
    )]
    RotatedOrStaggered,
    /// Check 3: passes or steps outside 1 to their most.
    #[error(
        "DTP70 chart geometry invalid or doesn't fit the instrument: passes and steps must be \
         1..{max} (the chart has {passes} passes of {steps} steps)"
    )]
    GridSize {
        /// The passes (columns) given.
        passes: usize,
        /// The steps (rows) given.
        steps: usize,
        /// The most passes, and the most steps
        /// ([`MAX_COLS`](crate::chart::MAX_COLS), [`MAX_ROWS`](crate::chart::MAX_ROWS)).
        max: usize,
    },
    /// Check 4: the real patches are not 1 to passes x steps.
    #[error(
        "DTP70 chart geometry invalid or doesn't fit the instrument: npatch must be 1..passes \
         * steps (it is {patch_count}, the grid has {cells} cells)"
    )]
    PatchCount {
        /// The patch count given.
        patch_count: usize,
        /// Passes x steps.
        cells: usize,
    },
    /// Check 5: the pass pitch (the patch width) is outside its range.
    #[error(
        "DTP70 chart geometry invalid or doesn't fit the instrument: the pass pitch (patch \
         width) must be {}..{} mm (it is {:.2} mm)",
        .min.get(),
        .max.get(),
        .pitch.get()
    )]
    PassPitch {
        /// The pitch given.
        pitch: Millimetres,
        /// The smallest pitch accepted ([`MIN_PITCH`](crate::chart::MIN_PITCH)).
        min: Millimetres,
        /// The largest pitch accepted ([`MAX_PITCH`](crate::chart::MAX_PITCH)).
        max: Millimetres,
    },
    /// Check 6: the step pitch (the patch height) is outside its range.
    #[error(
        "DTP70 chart geometry invalid or doesn't fit the instrument: the step pitch (patch \
         height) must be {}..{} mm (it is {:.2} mm)",
        .min.get(),
        .max.get(),
        .pitch.get()
    )]
    StepPitch {
        /// The pitch given.
        pitch: Millimetres,
        /// The smallest pitch accepted ([`MIN_PITCH`](crate::chart::MIN_PITCH)).
        min: Millimetres,
        /// The largest pitch accepted ([`MAX_PITCH`](crate::chart::MAX_PITCH)).
        max: Millimetres,
    },
    /// Check 7: the grid starts nearer the leading edge than the shortest leader.
    #[error(
        "DTP70 chart geometry invalid or doesn't fit the instrument: the leader (grid top) \
         must be at least {} mm (the grid starts {:.1} mm from the leading edge)",
        .min.get(),
        .top.get()
    )]
    LeaderTooShort {
        /// The grid's top edge.
        top: Millimetres,
        /// The shortest leader accepted ([`MIN_LEADER`](crate::chart::MIN_LEADER)).
        min: Millimetres,
    },
    /// Check 8: the grid bottom plus the trailer is beyond the longest sheet the
    /// instrument takes.
    #[error(
        "DTP70 chart geometry invalid or doesn't fit the instrument: the grid bottom plus the \
         {} mm trailer is more than {} mm from the leading edge (longer than the longest \
         sheet the DTP70 takes); it is {:.1} mm",
        .trailer.get(),
        .max.get(),
        .end.get()
    )]
    LongerThanSheet {
        /// The grid bottom plus the trailer.
        end: Millimetres,
        /// The trailer ([`MIN_TRAILER`](crate::chart::MIN_TRAILER)).
        trailer: Millimetres,
        /// The longest sheet ([`MAX_SHEET_LENGTH`](crate::chart::MAX_SHEET_LENGTH)).
        max: Millimetres,
    },
    /// Check 9: a bar's outer edge (on a chart without bars, the grid's edge) is further
    /// from the centre line than half the widest sheet.
    #[error(
        "DTP70 chart geometry invalid or doesn't fit the instrument: {} is more than {} mm \
         from the sheet's centre line (wider than the widest sheet the DTP70 takes); {} \
         reach from {:.2} to {:.2} mm",
        .edges.one(),
        .max.get(),
        .edges.all(),
        .left.get(),
        .right.get()
    )]
    WiderThanSheet {
        /// Which edges were checked.
        edges: PrintedEdges,
        /// The left bar's outer edge, or the grid's left edge.
        left: Millimetres,
        /// The right bar's outer edge, or the grid's right edge.
        right: Millimetres,
        /// Half the widest sheet ([`MAX_HALF_WIDTH`](crate::chart::MAX_HALF_WIDTH)).
        max: Millimetres,
    },
    /// Check 10: at the nominal position the bars' outer edges (on a chart without bars,
    /// the grid's edges) lie outside the head's X range.
    #[error(
        "DTP70 chart geometry invalid or doesn't fit the instrument: {} lie outside the \
         head's X range ({} .. {} ticks); at the nominal position they reach {:.0} .. {:.0} \
         ticks",
        .edges.printed(),
        .min_x.get(),
        .max_x.get(),
        .left.get(),
        .right.get()
    )]
    OutsideHeadTravel {
        /// Which edges were checked.
        edges: PrintedEdges,
        /// The left bar's outer edge (or the grid's left edge), head X, not rounded.
        left: XSubTicks,
        /// The right bar's outer edge (or the grid's right edge), head X, not rounded.
        right: XSubTicks,
        /// The lowest head X of the travel.
        min_x: XTicks,
        /// The highest head X of the travel.
        max_x: XTicks,
    },
    /// Check 11: the patch width leaves no window for the readings.
    #[error(
        "DTP70 chart geometry invalid or doesn't fit the instrument: the patch width leaves \
         no window for readings with the HeadSlowdown and PatchExclusion tolerances (patch \
         width - {} mm spot - {} mm margin - both must be above 0); a {:.2} mm patch leaves \
         {:.2} mm",
        .aperture.get(),
        .margin.get(),
        .patch_width.get(),
        .window.get()
    )]
    NoPatchWindow {
        /// The patch width.
        patch_width: Millimetres,
        /// What the measuring spot, its margin and the tolerances leave of it.
        window: Millimetres,
        /// The diameter of the measuring spot, which the window leaves out.
        aperture: Millimetres,
        /// The margin the driver adds to the measuring spot, which the window leaves out as
        /// well.
        margin: Millimetres,
    },
    /// Check 12, a chart without bars: the layout does not have one level per cell and
    /// one left margin per row.
    #[error(
        "DTP70 chart without alignment bars: the patch layout has {levels} levels and \
         {margins} margins for a grid of {cells} cells in {rows} rows"
    )]
    PatchLayoutSize {
        /// Levels given.
        levels: usize,
        /// Left margins given.
        margins: usize,
        /// Cells of the grid.
        cells: usize,
        /// Rows of the grid.
        rows: usize,
    },
    /// Check 12, a chart without bars: a half of the first row has no patch known to be
    /// dark with a clearly lighter patch below it, so the top edge cannot be found there
    /// safely.
    #[error(
        "DTP70 chart without alignment bars: the {side} half of the first row has no patch \
         expected to read darker than {max_level} of the paper near 540 nm with a clearly \
         lighter patch below it in the second row, which the top edge is found on"
    )]
    NoTopEdgePatch {
        /// The half of the row.
        side: ChartSide,
        /// The highest level taken as dark ([`DARK_LEVEL`](crate::chart::DARK_LEVEL)).
        max_level: f64,
    },
    /// Check 12, a chart without bars: the grid's left edge at the first row, where the X
    /// origin is taken, cannot be scanned.
    #[error(
        "DTP70 chart without alignment bars: the X origin is taken at the grid's left edge \
         on the first row, which needs the patches within {:.1} mm of it expected to read \
         darker than {max_level} of the paper near 540 nm and {:.1} mm of clear paper left \
         of it",
        .reach.get(),
        .reach.get()
    )]
    NoXOrigin {
        /// How far the scans reach on each side of the edge.
        reach: Millimetres,
        /// The highest level taken as dark ([`DARK_LEVEL`](crate::chart::DARK_LEVEL)).
        max_level: f64,
    },
    /// Check 12, a chart without bars: no column's boundary between a row and the one
    /// before it differs enough for the alignment before the row.
    #[error(
        "DTP70 chart without alignment bars: no column has patches in rows {} and {} that \
         differ enough near 540 nm (darker + 0.05 at most {ratio} of lighter + 0.05) for the \
         alignment before row {}",
        .row,
        .row + 1,
        .row + 1
    )]
    NoRowEdge {
        /// The row, from 0.
        row: usize,
        /// The largest ratio accepted ([`ROW_EDGE_RATIO`](crate::chart::ROW_EDGE_RATIO)).
        ratio: f64,
    },
    /// A row, with its run-up, would take the head outside its X travel where the sheet
    /// lies (checked in the read, from the chart's position found on the sheet; nothing
    /// was sent for the row).
    #[error(
        "DTP70 chart geometry invalid or doesn't fit the instrument: a row would take the \
         head from X {} to {} ticks, outside its travel ({} .. {} ticks) - is the sheet \
         fed straight and centred?",
        .start_x.get(),
        .end_x.get(),
        .min_x.get(),
        .max_x.get()
    )]
    RowOutsideHeadTravel {
        /// Where the row would start.
        start_x: XTicks,
        /// Where it would end.
        end_x: XTicks,
        /// The lowest head X of the travel.
        min_x: XTicks,
        /// The highest head X of the travel.
        max_x: XTicks,
    },
}

/// A calibration constant is missing, or a calibration or one of its checks failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum CalibrationError {
    /// A calibration scan could not be averaged.
    #[error("DTP70 white/dark calibration failed (is the lamp working?)")]
    NoWhiteCalibration,
    /// The 560 nm white reads below 65 % of the factory baseline.
    #[error("Lamp brightness below tolerance")]
    LampDim,
    /// A channel reads below 500 counts on the white plaque.
    #[error("Calibration failed: a sensor channel reads too low on the white plaque")]
    SensorChannelLow,
    /// The dark reference reads above 2 %.
    #[error("Calibration failed: the dark reference reads above 2 %")]
    DarkReferenceHigh,
    /// The dark reference's mean in a band is NaN or infinite, so it cannot be judged
    /// against the 2 % limit.
    #[error(
        "Calibration failed: the dark reference gives no finite reading in the {band} band; \
         calibrate again"
    )]
    DarkReferenceNotFinite {
        /// The first band whose mean is not finite.
        band: Band,
    },
    /// The lamp went off, or its timer restarted, during the read.
    #[error("DTP70 lamp went off during the read")]
    LampReset,
    /// The lamp did not cool down within the wait.
    #[error("DTP70 lamp did not cool down - switch it off and let it cool")]
    CooldownTimeout,
    /// The UV filter state the caller required was not detected.
    #[error("UV filter verification failed")]
    UvFilterMismatch,
    /// The backer the caller required was not detected.
    #[error("Backer verification failed")]
    BackerMismatch,
    /// A channel's actual centre wavelength (`FS`) is not within 10 nm of its band, or
    /// does not exceed the previous channel's.
    #[error(
        "DTP70 channel wavelength implausible: the {band} channel reads {nanometres} nm (it \
         must be within 10 nm of nominal and above the channel before)"
    )]
    ImplausibleWavelength {
        /// The channel.
        band: Band,
        /// Its wavelength as read, nm.
        nanometres: f64,
    },
    /// A channel's plaque reflectance (`LW`) is outside 0.5 to 1.0.
    #[error(
        "DTP70 plaque reflectance implausible: the {band} channel reads {fraction} (expected \
         0.5 to 1.0)"
    )]
    ImplausiblePlaqueReflectance {
        /// The channel.
        band: Band,
        /// Its reflectance as read, a fraction.
        fraction: f64,
    },
    /// A diagonal entry of the cross-talk matrix is outside 0.5 to 1.5.
    #[error(
        "DTP70 cross-talk matrix implausible: the {band} diagonal entry is {value} (expected \
         0.5 to 1.5)"
    )]
    ImplausibleCrossTalk {
        /// The row.
        band: Band,
        /// The diagonal entry as read.
        value: f64,
    },
    /// The cross-talk matrix cannot be inverted.
    #[error("DTP70 cross-talk matrix is singular")]
    SingularCrossTalk,
    /// A constant needed for a read could not be read at start-up: its query failed (the
    /// failure was logged then).
    #[error("DTP70 calibration constants not loaded (the {constant} could not be read)")]
    ConstantNotRead {
        /// Which constant.
        constant: Constant,
    },
    /// The scale factors (`SF`) lie outside 0.5 to 2 times their nominal values.
    #[error(transparent)]
    ImplausibleScale(#[from] ImplausibleScale),
    /// The protected blob (`GC`) is too small to hold the cross-talk matrix, so it was not
    /// read.
    #[error(
        "DTP70 calibration constants not loaded (the protected blob has {size} bytes, too few \
         for the cross-talk matrix)"
    )]
    BlobTooSmall {
        /// The blob's size as the instrument reported it, bytes.
        size: u16,
    },
}

/// A calibration constant the driver needs for a read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Constant {
    /// `SF`: the scale factors, mm per tick.
    ScaleFactors,
    /// `FS`: the actual centre wavelength of each channel.
    ChannelWavelengths,
    /// `LW`: the white plaque's reflectance in each channel.
    PlaqueReflectance,
    /// The cross-talk matrix, in the protected blob (`GC`).
    CrossTalk,
}

impl std::fmt::Display for Constant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ScaleFactors => "scale factors (SF)",
            Self::ChannelWavelengths => "channel wavelengths (FS)",
            Self::PlaqueReflectance => "plaque reflectance (LW)",
            Self::CrossTalk => "cross-talk matrix (GC)",
        })
    }
}

/// The chart could not be located on the sheet.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum AlignmentError {
    /// An edge scan found no edge.
    #[error("No alignment edge found - is the chart printed at 100% scale and fed top edge first?")]
    NoEdge,
    /// An alignment mark was not found.
    #[error(
        "Alignment mark not found - is the chart printed at 100% scale and fed top edge first?"
    )]
    MarkNotFound,
    /// The chart's position could not be fitted.
    #[error("Alignment failed")]
    AlignmentFailed,
    /// A chart position converted to ticks with the chart mapping is not a finite number
    /// (the mapping found is not usable); nothing was sent for it.
    #[error("Alignment failed (a chart position mapped to no finite head position)")]
    PositionNotFinite,
    /// The head, or its readings, are not where a move put them.
    #[error("DTP70 head isn't where it was sent")]
    PositionMismatch,
    /// `AF` failed or returned 0.
    #[error("DTP70 AF query failed (needed for the edge scans)")]
    NoAlignmentDivisor,
    /// An edge scan's window, mapped to ticks before anything was sent, would take the
    /// head outside its X travel (narrowed by the tick a move to the window may leave) or
    /// past the chart's end. Nothing was sent.
    #[error(
        "A DTP70 move outside the safe range was refused (nothing sent): an edge scan over X \
         {} .. {} and Y {} .. {} ticks would leave X {} .. {}{} - is the chart printed at 100% \
         scale and placed where the chart file says?",
        .low_x.get(), .high_x.get(), .start_y.get(), .end_y.get(), .min_x.get(), .max_x.get(),
        ceiling_text(*.ceiling)
    )]
    EdgeWindowOutsideLimits {
        /// The lowest head X the scan would reach, its run-up included.
        low_x: XTicks,
        /// The highest head X the scan would reach, its run-up included.
        high_x: XTicks,
        /// Where the scan would start along the feed.
        start_y: YTicks,
        /// Where the scan would end along the feed.
        end_y: YTicks,
        /// The lowest head X allowed.
        min_x: XTicks,
        /// The highest head X allowed.
        max_x: XTicks,
        /// The highest Y allowed, if a chart set one.
        ceiling: Option<YTicks>,
    },
    /// The marks' top edges put the sheet at more rotation than the driver accepts.
    #[error(
        "Alignment failed: the sheet is rotated {:.2} degrees, more than {} - feed it again, \
         straight",
        .rotation.degrees(),
        .limit.degrees()
    )]
    SkewTooLarge {
        /// The rotation found.
        rotation: Angle,
        /// The largest rotation accepted, either way (1 degree).
        limit: Angle,
    },
    /// The left bar's outer edge read more than 2 mm apart in the two scan directions:
    /// one scan took another crossing (a mark, dirt, the paper edge).
    #[error(
        "Alignment failed: the left bar's outer edge reads {:.2} mm apart in the two scan \
         directions (at most 2 mm) - is anything printed or dirty beside the bar?",
        .offset.get()
    )]
    ForwardOffsetImplausible {
        /// The left to right edge less the right to left edge.
        offset: Millimetres,
    },
    /// An edge checked before a row is further from where the chart puts it than half the
    /// patch less the measuring spot and its margin. The mapping was not changed.
    #[error(
        "Maximum offset exceeded: the {axis} edge before a row is {:+.2} mm from where the \
         chart puts it (at most {:.2} mm) - did the sheet slip?",
        .offset.get(), .limit.get()
    )]
    RowOffsetExceeded {
        /// Which check measured it.
        axis: AlignmentAxis,
        /// Where the edge should be less where it was found.
        offset: Millimetres,
        /// The largest offset accepted.
        limit: Millimetres,
    },
}

/// " or pass Y n" for a ceiling, for the edge window message.
fn ceiling_text(ceiling: Option<YTicks>) -> String {
    ceiling.map_or_else(String::new, |ceiling| format!(" or pass Y {}", ceiling.get()))
}

/// What a chart has printed outermost across the feed, which checks 9 and 10 take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrintedEdges {
    /// The alignment bars' outer edges.
    Bars,
    /// The grid's own left and right edges: a chart without bars.
    Grid,
}

impl PrintedEdges {
    /// One of the edges, as a message names it.
    #[must_use]
    pub const fn one(self) -> &'static str {
        match self {
            Self::Bars => "an alignment bar's outer edge",
            Self::Grid => "an edge of the grid",
        }
    }

    /// Both edges, as a message names them.
    #[must_use]
    pub const fn all(self) -> &'static str {
        match self {
            Self::Bars => "the bars",
            Self::Grid => "the grid's edges",
        }
    }

    /// What is printed, as a message names it.
    #[must_use]
    pub const fn printed(self) -> &'static str {
        match self {
            Self::Bars => "the alignment bars",
            Self::Grid => "the grid's edges",
        }
    }
}

/// A half of a chart's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChartSide {
    /// The left half.
    Left,
    /// The right half.
    Right,
}

impl std::fmt::Display for ChartSide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Left => "left",
            Self::Right => "right",
        })
    }
}

/// The axis an alignment check before a row measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AlignmentAxis {
    /// Along the feed: a bar segment boundary (without bars, a boundary between two
    /// patches), scanned top to bottom.
    Y,
    /// Across the feed: the left bar's outer edge (without bars, the grid's left edge),
    /// scanned right to left.
    X,
}

impl std::fmt::Display for AlignmentAxis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Y => "row (Y)",
            Self::X => "bar (X)",
        })
    }
}

/// A patch could not be measured. The sheet was ejected.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum MeasurementError {
    /// A patch window held no readings.
    #[error(
        "A patch had no readings in its window - the sheet was ejected, check it and read it \
         again"
    )]
    EmptyPatch,
    /// A patch had fewer readings than `MinReads`.
    #[error(
        "A patch had fewer readings than MinReads - the sheet was ejected, check it and read it \
         again"
    )]
    TooFewReadings,
    /// The instrument skipped readings in a row and a patch got none.
    #[error(
        "The DTP70 skipped readings in a row and a patch got none - the sheet was ejected, read \
         it again"
    )]
    ReadingsSkipped,
    /// A measurement stream had no reading after its header record.
    #[error(
        "Data from DTP70 didn't parse as expected (a measurement stream had {records} \
         record(s), a header and at least one reading are needed)"
    )]
    StreamTooShort {
        /// The records received.
        records: usize,
    },
}

/// Who or what stopped the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AbortSource {
    /// The instrument's button was pressed.
    #[error("Aborted by the DTP70 button - the sheet was ejected")]
    ButtonPress,
    /// The instrument's button was held; the firmware ejected the sheet itself.
    #[error("Cancelled by holding the DTP70 button - the instrument ejected the sheet")]
    ButtonHold,
    /// The operator (the application) aborted.
    #[error("Aborted by user")]
    Operator,
    /// The instrument kept answering "aborted by user" for the hold wait (20 s).
    #[error(
        "DTP70 still answers 'aborted' (button held?) after {} s - release the button",
        crate::session::HOLD_MAX_WAIT.as_secs()
    )]
    ButtonStuck,
}

/// The sheet could not be started, ejected or read.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum SheetError {
    /// The lamp is too warm to start a page; nothing moved.
    #[error("DTP70 lamp too warm ({temperature}) - let it cool down")]
    LampTooHot {
        /// The lamp temperature read.
        temperature: Celsius,
    },
    /// Every eject attempt failed; the sheet may still be gripped.
    #[error(
        "The DTP70 did not eject the sheet - hold the DTP70 button to eject it, then try again"
    )]
    EjectFailed,
    /// The sheet held has been read already; nothing was sent.
    #[error("This DTP70 sheet has been read already - release it before reading again")]
    AlreadyRead,
}

/// An option was given a name or a value it does not accept.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum OptionError {
    /// No tolerance has this name.
    #[error("Unknown tolerance name \"{name}\"")]
    UnknownTolerance {
        /// The name given.
        name: String,
    },
    /// A tolerance value outside its range.
    #[error("Tolerance {name} {value} is outside {minimum}..={maximum}")]
    ToleranceOutOfRange {
        /// The tolerance's name.
        name: &'static str,
        /// The value given.
        value: f64,
        /// Smallest value accepted.
        minimum: f64,
        /// Largest value accepted.
        maximum: f64,
    },
    /// A tolerance that counts readings was given a fractional value.
    #[error("Tolerance {name} {value} is not a whole number")]
    ToleranceNotWhole {
        /// The tolerance's name.
        name: &'static str,
        /// The value given.
        value: f64,
    },
    /// A value outside its range, such as the maximum head speed.
    #[error(transparent)]
    OutOfRange(#[from] OutOfRange),
    /// The trigger mode waits for the operator, but the operator cannot trigger
    /// ([`Operator::can_trigger`](crate::operator::Operator::can_trigger)): the wait would
    /// never end. Nothing was sent.
    #[error(
        "The trigger mode waits for the operator, but this operator cannot start a page - \
         choose another trigger mode"
    )]
    OperatorCannotTrigger,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_sentences_from_the_user_guide() {
        let timeout = Error::Transport(TransportError::Timeout);
        assert_eq!(
            timeout.to_string(),
            "no reply from the DTP70 - power-cycle the DTP70 and try again"
        );
        assert!(timeout.is_session_dead());
        let dead = Error::SessionDead(FatalError::Transport(TransportError::Timeout));
        assert!(dead.to_string().starts_with("DTP70 communications lost earlier"));
        let aborted =
            Error::Instrument { command: Mnemonic::Xy, status: InstrumentStatus::UserAbort };
        assert_eq!(aborted.to_string(), "Aborted by user (the DTP70 answered XY with status 0x14)");
        assert!(aborted.is_user_abort());
        assert!(!aborted.is_session_dead());
        assert!(Error::Aborted(AbortSource::ButtonHold).is_user_abort());
        assert!(Error::Alignment(AlignmentError::NoEdge).is_retryable_by_reinserting());
        assert!(
            !Error::Alignment(AlignmentError::NoAlignmentDivisor).is_retryable_by_reinserting()
        );
    }

    #[test]
    fn fatal_errors_become_dead_session_errors() {
        let framing = FatalError::FramingLost(FramingLost { declared_length: 0x20000 });
        assert!(Error::from(framing).is_session_dead());
        assert!(Error::from(FatalError::OutOfStep).is_session_dead());
        let short = Error::from(FatalError::Transport(TransportError::ShortWrite {
            written: 3,
            length: 8,
        }));
        assert!(short.is_session_dead());
        assert!(
            !Error::Protocol(ProtocolError::ReplyLength {
                command: Mnemonic::Xy,
                expected: 4,
                actual: 2
            })
            .is_session_dead()
        );
    }

    #[test]
    fn a_stuck_button_gives_the_hold_wait() {
        assert_eq!(
            AbortSource::ButtonStuck.to_string(),
            "DTP70 still answers 'aborted' (button held?) after 20 s - release the button"
        );
    }

    #[test]
    fn chart_messages_give_their_limits() {
        // The limits are carried in the variants; the texts are as the user guide has them.
        let mm = Millimetres::new;
        let prefix = "DTP70 chart geometry invalid or doesn't fit the instrument: ";
        let cases = [
            (
                ChartError::GridSize { passes: 301, steps: 6, max: 300 },
                "passes and steps must be 1..300 (the chart has 301 passes of 6 steps)",
            ),
            (
                ChartError::PassPitch { pitch: mm(5.0), min: mm(6.0), max: mm(20.0) },
                "the pass pitch (patch width) must be 6..20 mm (it is 5.00 mm)",
            ),
            (
                ChartError::StepPitch { pitch: mm(21.0), min: mm(6.0), max: mm(20.0) },
                "the step pitch (patch height) must be 6..20 mm (it is 21.00 mm)",
            ),
            (
                ChartError::LeaderTooShort { top: mm(25.0), min: mm(30.5) },
                "the leader (grid top) must be at least 30.5 mm (the grid starts 25.0 mm from \
                 the leading edge)",
            ),
            (
                ChartError::LongerThanSheet { end: mm(381.5), trailer: mm(6.5), max: mm(381.0) },
                "the grid bottom plus the 6.5 mm trailer is more than 381 mm from the leading \
                 edge (longer than the longest sheet the DTP70 takes); it is 381.5 mm",
            ),
            (
                ChartError::WiderThanSheet {
                    edges: PrintedEdges::Bars,
                    left: mm(-115.0),
                    right: mm(25.0),
                    max: mm(112.5),
                },
                "an alignment bar's outer edge is more than 112.5 mm from the sheet's centre \
                 line (wider than the widest sheet the DTP70 takes); the bars reach from \
                 -115.00 to 25.00 mm",
            ),
            (
                ChartError::WiderThanSheet {
                    edges: PrintedEdges::Grid,
                    left: mm(-115.0),
                    right: mm(25.0),
                    max: mm(112.5),
                },
                "an edge of the grid is more than 112.5 mm from the sheet's centre line (wider \
                 than the widest sheet the DTP70 takes); the grid's edges reach from -115.00 to \
                 25.00 mm",
            ),
            (
                ChartError::OutsideHeadTravel {
                    edges: PrintedEdges::Bars,
                    left: XSubTicks::new(320.4),
                    right: XSubTicks::new(959.4),
                    min_x: XTicks::new(-10),
                    max_x: XTicks::new(940),
                },
                "the alignment bars lie outside the head's X range (-10 .. 940 ticks); at the \
                 nominal position they reach 320 .. 959 ticks",
            ),
            (
                ChartError::NoPatchWindow {
                    patch_width: mm(6.0),
                    window: mm(-0.4),
                    aperture: mm(3.2),
                    margin: mm(0.2),
                },
                "the patch width leaves no window for readings with the HeadSlowdown and \
                 PatchExclusion tolerances (patch width - 3.2 mm spot - 0.2 mm margin - both \
                 must be above 0); a 6.00 mm patch leaves -0.40 mm",
            ),
            (
                ChartError::RowOutsideHeadTravel {
                    start_x: XTicks::new(-30),
                    end_x: XTicks::new(900),
                    min_x: XTicks::new(-10),
                    max_x: XTicks::new(940),
                },
                "a row would take the head from X -30 to 900 ticks, outside its travel (-10 .. \
                 940 ticks) - is the sheet fed straight and centred?",
            ),
        ];
        for (error, reason) in cases {
            assert_eq!(error.to_string(), format!("{prefix}{reason}"));
        }
    }

    #[test]
    fn unexpected_statuses_explain_bit_7() {
        let high = ProtocolError::UnexpectedStatus { command: Mnemonic::Gp, status: 0x94 };
        assert_eq!(
            high.to_string(),
            "Unexpected status from the DTP70 (GP answered 0x94: bit 7 set (documented as \
             \"earlier errors are pending\"), low bits 0x14 Aborted by user)"
        );
        let driver = ProtocolError::UnexpectedStatus { command: Mnemonic::Gp, status: 0x3A };
        assert_eq!(driver.to_string(), "Unexpected status from the DTP70 (GP answered 0x3a)");
    }
}

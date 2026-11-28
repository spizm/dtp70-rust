//! Driver for the X-Rite DTP70 chart-reading spectrophotometer.
//!
//! The instrument only runs primitives: it grips and ejects a sheet, moves its head and
//! scans. Finding the chart, calibrating, cutting a scan into patches and converting raw
//! counts to reflectance are done here, on the host.
//!
//! # Reading a sheet
//!
//! A session is a [`Dtp70`]: [`Dtp70::open_usb`] (or [`Dtp70::start`] over any
//! [`Transport`] and [`Clock`]) identifies the instrument, reads its calibration constants
//! and initialises it. The chart is described as a [`ChartGrid`] and checked with
//! [`Dtp70::check_chart`]. [`Dtp70::hold_sheet`] waits for the trigger and grips the sheet;
//! [`HeldSheet::read`] reads the chart, calibrating as it goes, and returns a
//! [`SheetReading`]: a reflectance [`Spectrum`] per patch and the read's [`ReadInfo`].
//! [`HeldSheet::release`] ejects the sheet, and [`Dtp70::close`] ends the session. An
//! [`Operator`] is asked for the trigger and, between the steps of a read, whether to
//! abort. For cleaning, [`Dtp70::move_head_to_cleaning_position`] (`ML 04`) moves the head where the operator can reach the optics, and
//! [`Dtp70::park_head`] (`ML 00`) brings it back.
//!
//! ```no_run
//! use dtp70::usb::DeviceSelector;
//! use dtp70::{ChartAlignment, ChartGrid, ChartOffset, ChartPoint, Dtp70, NoOperator, Options};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // The Letter calibration sheet: 14 x 6 patches of 10 mm.
//! let grid = ChartGrid {
//!     passes: 14,
//!     steps: 6,
//!     patch_count: 84,
//!     origin: ChartPoint::new(-65.0, 165.0),
//!     pass_increment: ChartOffset::new(10.0, 0.0),
//!     pass_offset: ChartOffset::new(0.0, 0.0),
//!     step_increment: ChartOffset::new(0.0, 10.0),
//! };
//!
//! let mut dtp70 = Dtp70::open_usb(&DeviceSelector::Only, Options::default())?;
//! println!("{} {:?}", dtp70.identity().model, dtp70.identity().serial_number);
//! let chart = dtp70.check_chart(&grid, &ChartAlignment::Bars)?;
//!
//! // The default trigger starts at once; the operator is asked whether to abort.
//! let mut operator = NoOperator;
//! let mut sheet = dtp70.hold_sheet(&mut operator)?;
//! let reading = sheet.read(&chart, &mut operator)?;
//! sheet.release()?;
//!
//! for patch in reading.patches() {
//!     println!("{} {}: {:?}", patch.row, patch.col, patch.spectrum.fractions().as_array());
//! }
//! println!("rotation {:?}", reading.info().chart_found.map(|found| found.rotation.degrees()));
//! dtp70.close()?;
//! # Ok(())
//! # }
//! ```
//!
//! # Modules
//!
//! The crate root offers what a program needs. The modules below it are the driver's
//! layers, public where a program or a test may use them directly: the units, the
//! frames of reference, the transport, the protocol, the instrument with its guards, the
//! reflectance maths, the simulated instrument (feature `sim`) and the USB transport
//! (feature `usb`). The session, calibration, alignment and page-read layers are
//! internal; [`Dtp70`] is their interface. The design is described in
//! `docs/architecture.md` of the repository.

pub(crate) mod align;
pub(crate) mod calibration;
pub mod chart;
pub(crate) mod device;
pub mod error;
pub mod geometry;
pub mod instrument;
pub(crate) mod link;
pub mod mechanism;
pub mod operator;
pub mod options;
pub mod protocol;
pub(crate) mod scan;
pub(crate) mod session;
#[cfg(feature = "sim")]
pub mod sim;
pub mod spectral;
pub mod transport;
pub mod units;
#[cfg(feature = "usb")]
pub mod usb;

#[cfg(test)]
mod test_support;

pub use calibration::{
    BackerCheck, CalibrationConstants, CalibrationInfo, HealthCheck, LoadedConstants, UvFilterCheck,
};
pub use chart::{
    Chart, ChartAlignment, ChartGrid, ChartOffset, ChartPoint, PatchGrid, PatchLayout,
};
pub use device::{Dtp70, HeldSheet};
pub use error::{
    AbortSource, AlignmentAxis, AlignmentError, CalibrationError, ChartError, ChartSide, Constant,
    Error, FatalError, MeasurementError, OptionError, PrintedEdges, ProtocolError, SheetError,
};
pub use instrument::Instrument;
pub use mechanism::{Mechanism, Refusal, SheetAtStart};
pub use operator::{Armed, Measuring, NoOperator, Operator};
pub use options::{Backer, Options, RequiredDetection, Tolerance, Tolerances, TriggerMode};
pub use protocol::command::UvRatioIndex;
pub use protocol::date_code::DateCode;
pub use protocol::status::InstrumentStatus;
pub use scan::{
    ChartFound, Patch, PatchReadings, ReadInfo, ReadingsPerPatch, RowInfo, RowRescan, SheetReading,
};
pub use session::Identity;
pub use spectral::Spectrum;
pub use transport::{Clock, IoError, SystemClock, Transport, TransportError};
pub use units::{
    Angle, Band, Celsius, HeadSpeed, Millimetres, ScaleFactors, XSubTicks, XTicks, YSubTicks,
    YTicks,
};
#[cfg(feature = "usb")]
pub use usb::{DeviceInfo, DeviceSelector, UsbError, UsbTransport, list_devices};

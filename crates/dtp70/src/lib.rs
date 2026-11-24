//! Driver for the X-Rite DTP70 chart-reading spectrophotometer.
//!
//! The instrument only runs primitives: it grips and ejects a sheet, moves its
//! head and scans. Finding the chart, calibrating, cutting a scan into patches
//! and converting raw counts to reflectance are done here, on the host.
//!
//! The design is described in `docs/architecture.md` of the repository.

pub mod align;
pub mod calibration;
pub mod chart;
pub mod device;
pub mod error;
pub mod instrument;
pub mod link;
pub mod mechanism;
pub mod operator;
pub mod options;
pub mod protocol;
pub mod scan;
pub mod session;
#[cfg(feature = "sim")]
pub mod sim;
pub mod spectral;
pub mod transport;
pub mod units;
#[cfg(feature = "usb")]
pub mod usb;

#[cfg(test)]
mod test_support;

pub use chart::{Chart, ChartGrid, ChartPoint};
pub use error::{
    AbortSource, AlignmentAxis, AlignmentError, CalibrationError, ChartError, Error, FatalError,
    MeasurementError, OptionError, ProtocolError, SheetError,
};
pub use instrument::Instrument;
pub use link::Link;
pub use mechanism::{Mechanism, Refusal, SheetAtStart};
pub use operator::{Armed, Measuring, NoOperator, Operator};
pub use options::{
    Backer, Options, RequiredDetection, Tolerance, Tolerances, TriggerMode, UvIndex,
};
pub use protocol::status::InstrumentStatus;
pub use transport::{Clock, SystemClock, Transport, TransportError};
pub use units::{Band, Celsius, HeadSpeed, Millimetres, ScaleFactors, XTicks, YTicks};

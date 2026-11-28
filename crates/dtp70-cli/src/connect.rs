//! How a command gets an instrument.
//!
//! [`Connect`] is the one place the command opens anything: it lists the
//! instruments and starts a session with one. The real implementation,
//! `UsbConnect`, talks USB. A test, or `--simulate`, supplies
//! [`SimConnect`] (feature `simulate`), which starts a session on the
//! simulated instrument; the flows in [`crate::read`] and the other commands
//! are generic over `Connect`, so they run unchanged against either.

use dtp70::usb::{DeviceInfo, DeviceSelector, UsbError};
use dtp70::{Clock, Dtp70, Error, Options, SystemClock, Transport, UsbTransport};

use crate::chart::Chart;

/// Lists instruments and starts sessions.
pub trait Connect {
    /// What the session sends frames through.
    type Transport: Transport;
    /// What times the session.
    type Clock: Clock;

    /// Tells the connection which chart is about to be read, and which of
    /// its sheets (0-based, in the order they will be asked for), before any
    /// instrument is opened. The real instrument ignores it; the simulated
    /// one prints those pages of the chart and puts them in its feeder.
    fn prepare(&mut self, chart: &Chart, sheets: &[usize]) {
        let _ = (chart, sheets);
    }

    /// The DTP70s attached, without opening them.
    ///
    /// # Errors
    ///
    /// [`UsbError`] if the system cannot list its USB devices.
    fn devices(&mut self) -> Result<Vec<DeviceInfo>, UsbError>;

    /// Opens the instrument `selector` names and starts a session with it:
    /// everything [`Dtp70::start`] sends, which includes an `EP` that
    /// **moves the paper** unless `options` switch it off.
    ///
    /// # Errors
    ///
    /// [`Error::Usb`] if the instrument cannot be found or opened (nothing was
    /// sent); otherwise as [`Dtp70::start`].
    fn start(
        &mut self,
        selector: &DeviceSelector,
        options: Options,
    ) -> Result<Dtp70<Self::Transport, Self::Clock>, Error>;
}

/// The real instrument, over USB.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct UsbConnect;

impl Connect for UsbConnect {
    type Transport = UsbTransport;
    type Clock = SystemClock;

    fn devices(&mut self) -> Result<Vec<DeviceInfo>, UsbError> {
        dtp70::list_devices()
    }

    fn start(
        &mut self,
        selector: &DeviceSelector,
        options: Options,
    ) -> Result<Dtp70<UsbTransport, SystemClock>, Error> {
        Dtp70::open_usb(selector, options)
    }
}

#[cfg(feature = "simulate")]
pub use simulated::{SimConnect, printed_sheet};

#[cfg(feature = "simulate")]
mod simulated {
    use dtp70::sim::{PrintedChart, Reflectance, Sheet, SimulatedInstrument, synthetic_patch};
    use dtp70::{ChartAlignment, ChartOffset, ChartPoint};

    use super::{Chart, Connect, DeviceInfo, DeviceSelector, Dtp70, Error, Options, UsbError};
    use crate::colorimetry::Xyz;

    /// The bus the simulated instrument says it is on.
    const BUS: &str = "simulated";

    /// The serial number the simulated instrument says it has.
    const SERIAL: &str = "SIM0001";

    /// A simulated Letter sheet with a page of `chart` printed on it, `None`
    /// for a page the chart does not have.
    ///
    /// The chart's own grid is kept, so any chart is read where it says it
    /// is, and each patch is a neutral as light as the chart expects (a
    /// synthetic level when the chart has no expected XYZ). A chart without
    /// alignment bars (`DTP70_ALIGNMENT "PATCHES"`) is printed without them,
    /// each patch at the level its alignment is chosen from (relative to the
    /// paper).
    #[must_use]
    pub fn printed_sheet(chart: &Chart, page: usize) -> Option<Sheet> {
        printed_page(chart, page).map(|printed| Sheet::letter().with_chart(printed))
    }

    /// The page of `chart` as the simulated instrument prints it.
    fn printed_page(chart: &Chart, page: usize) -> Option<PrintedChart> {
        let sheet = chart.sheets().get(page)?;
        let grid = &sheet.grid;
        let paper = *Sheet::letter().paper();
        let truth: Vec<Reflectance> = chart
            .sheet_patches(page)
            .enumerate()
            .map(|(index, patch)| match (&sheet.alignment, patch.expected_xyz) {
                // A chart without bars is printed at the levels its alignment is chosen
                // from, relative to the simulated paper, so that it aligns as on paper.
                (ChartAlignment::Patches(layout), _) => {
                    let level = layout.levels().get(index).copied().flatten().unwrap_or(1.0);
                    Reflectance::from_fn(|band| (level * paper[band]).clamp(0.0, 1.0))
                }
                (ChartAlignment::Bars, Some(xyz)) => grey_of(xyz),
                (ChartAlignment::Bars, None) => {
                    synthetic_patch(index % grid.steps.max(1), index / grid.steps.max(1), 0)
                }
            })
            .collect();
        let steps = grid.steps.max(1);
        let printed = PrintedChart::grid(grid.passes, grid.steps);
        let printed = if sheet.has_bars() { printed } else { printed.without_bars() };
        Some(
            printed
                .pitch(ChartOffset::from_xy(
                    grid.pass_increment.x.abs(),
                    grid.step_increment.y.abs(),
                ))
                .top_left_at(ChartPoint::from_xy(
                    grid.origin.x - grid.pass_increment.x.abs() / 2.0,
                    grid.origin.y - grid.step_increment.y.abs() / 2.0,
                ))
                .patch_count(grid.patch_count)
                .patches_from_fn(move |row, column| {
                    truth
                        .get(column * steps + row)
                        .copied()
                        .unwrap_or_else(|| synthetic_patch(row, column, 0))
                }),
        )
    }

    /// The neutral spectrum with the lightness of an expected colour: a
    /// printed page whose patches differ in lightness, which is what the
    /// wrong-sheet check looks at.
    fn grey_of(xyz: Xyz) -> Reflectance {
        [(xyz.y / 100.0).clamp(0.02, 0.95); dtp70::Band::COUNT].into()
    }

    /// A session on a simulated instrument.
    ///
    /// Made [`SimConnect::new`], it serves a Letter calibration sheet, which
    /// matches the calibration chart of the repository. Made
    /// [`SimConnect::printing_the_chart`], it prints the chart it is told
    /// about ([`Connect::prepare`]) in its feeder, one sheet per page to be
    /// read, in the order they are asked for, with patches as light as the
    /// chart expects. Made
    /// [`SimConnect::with_instrument`], it uses an instrument a test has set
    /// up, and keeps a handle to it.
    #[derive(Debug)]
    pub struct SimConnect {
        instrument: SimulatedInstrument,
        prints_chart: bool,
        starts: usize,
        listings: usize,
    }

    impl SimConnect {
        /// The default simulated instrument, with its Letter calibration
        /// sheet in the feeder.
        #[must_use]
        pub fn new() -> Self {
            Self::with_instrument(SimulatedInstrument::new())
        }

        /// A connection that prints the chart it is read for.
        #[must_use]
        pub fn printing_the_chart() -> Self {
            Self { prints_chart: true, ..Self::new() }
        }

        /// A connection to an instrument a test has set up.
        #[must_use]
        pub fn with_instrument(instrument: SimulatedInstrument) -> Self {
            Self { instrument, prints_chart: false, starts: 0, listings: 0 }
        }

        /// The simulated instrument, to inspect or steer it.
        #[must_use]
        pub fn instrument(&self) -> SimulatedInstrument {
            self.instrument.clone()
        }

        /// How many sessions were started: 0 for a command that stopped
        /// before it opened the instrument.
        #[must_use]
        pub fn starts(&self) -> usize {
            self.starts
        }

        /// How many times the attached instruments were listed.
        #[must_use]
        pub fn listings(&self) -> usize {
            self.listings
        }

        fn info() -> DeviceInfo {
            DeviceInfo {
                bus_id: BUS.to_owned(),
                address: 1,
                serial_number: Some(SERIAL.to_owned()),
            }
        }
    }

    impl Default for SimConnect {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Connect for SimConnect {
        type Transport = SimulatedInstrument;
        type Clock = SimulatedInstrument;

        fn prepare(&mut self, chart: &Chart, sheets: &[usize]) {
            if self.prints_chart {
                let pages: Vec<Sheet> =
                    sheets.iter().filter_map(|&page| printed_sheet(chart, page)).collect();
                self.instrument.load_feeder(pages);
            }
        }

        fn devices(&mut self) -> Result<Vec<DeviceInfo>, UsbError> {
            self.listings += 1;
            Ok(vec![Self::info()])
        }

        fn start(
            &mut self,
            selector: &DeviceSelector,
            options: Options,
        ) -> Result<Dtp70<SimulatedInstrument, SimulatedInstrument>, Error> {
            let present = [Self::info()];
            let selected = match selector {
                DeviceSelector::Only => true,
                DeviceSelector::Serial(serial) => {
                    present.iter().any(|d| d.serial_number.as_deref() == Some(serial.as_str()))
                }
                DeviceSelector::Location { bus_id, address } => {
                    present.iter().any(|d| d.bus_id == *bus_id && d.address == *address)
                }
            };
            if !selected {
                return Err(UsbError::NoMatch {
                    wanted: selector.to_string(),
                    present: present.to_vec(),
                }
                .into());
            }
            self.starts += 1;
            Dtp70::start(self.instrument.clone(), self.instrument.clone(), options)
        }
    }
}

//! What `dtp70 info` reports: the identity, the calibration constants and
//! the settings of a session, as text or JSON.
//!
//! The JSON, with `null` for what the instrument did not say. The dates are ISO 8601 and
//! come from the date code a version string ends in (`null` if it has none);
//! `lamp_usage` is the lamp's on time in seconds, `lamp_on_hours` the same in hours:
//!
//! ```json
//! {
//!   "model": "DTP70",
//!   "firmware_version": "X-Rite DTP70 Firmware Version: G718",
//!   "firmware_date": "2006-07-18",
//!   "boot_version": "...",
//!   "boot_date": null,
//!   "serial_number": "002367",
//!   "initialised": true,
//!   "constants": {
//!     "scale_factors": { "loaded": true },
//!     "channel_wavelengths": { "loaded": false, "reason": "..." },
//!     "plaque_reflectance": { "loaded": true },
//!     "cross_talk": { "loaded": true },
//!     "lamp_temperature_c": 31.2,
//!     "lamp_usage": 4562,
//!     "lamp_on_hours": 1.2672222222222222
//!   },
//!   "settings": {
//!     "tolerances": [ { "name": "BarOffset", "value": 10.0 } ],
//!     "max_head_speed_ticks_per_second": 659,
//!     "led": true,
//!     "rescan_rows": true,
//!     "eject_at_init": true,
//!     "required_uv_index": null,
//!     "required_backer": null
//!   }
//! }
//! ```

use std::fmt;

use dtp70::{Backer, CalibrationError, Dtp70, Options, Tolerance, UvRatioIndex};
use dtp70::{Clock, LoadedConstants, Transport};
use serde::Serialize;

/// Seconds in an hour, to give the lamp's on time in hours.
const SECONDS_PER_HOUR: f64 = 3600.0;

/// What the text report shows for a value the instrument did not give.
const NOT_READ: &str = "(not read)";

/// The report of `dtp70 info`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InfoReport {
    /// The model, from `MN`.
    pub model: String,
    /// The firmware version, if the instrument said.
    pub firmware_version: Option<String>,
    /// The date the firmware version's date code gives, ISO 8601 (`2006-07-18`), if the
    /// version has one.
    pub firmware_date: Option<String>,
    /// The boot version, if the instrument said.
    pub boot_version: Option<String>,
    /// The date the boot version's date code gives, ISO 8601, if the version has one.
    pub boot_date: Option<String>,
    /// The serial number, if the instrument said.
    pub serial_number: Option<String>,
    /// Whether the session is initialised: always true for a report.
    pub initialised: bool,
    /// What the session read from the instrument.
    pub constants: ConstantsReport,
    /// The settings the session runs with.
    pub settings: SettingsReport,
}

/// Whether one calibration constant was read and is plausible.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConstantStatus {
    /// Whether the constant is loaded.
    pub loaded: bool,
    /// Why not, if it is not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ConstantStatus {
    fn of<T>(constant: &Result<T, CalibrationError>) -> Self {
        match constant {
            Ok(_) => Self { loaded: true, reason: None },
            Err(error) => Self { loaded: false, reason: Some(error.to_string()) },
        }
    }
}

/// The calibration constants read at the session start.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConstantsReport {
    /// `SF`.
    pub scale_factors: ConstantStatus,
    /// `FS`.
    pub channel_wavelengths: ConstantStatus,
    /// `LW`.
    pub plaque_reflectance: ConstantStatus,
    /// The cross-talk matrix of the protected blob.
    pub cross_talk: ConstantStatus,
    /// The lamp temperature at the start, if read, degrees Celsius.
    pub lamp_temperature_c: Option<f64>,
    /// The lamp's on time in seconds (`GG 00`), if read.
    pub lamp_usage: Option<u32>,
    /// The lamp's on time in hours: `lamp_usage` over 3600.
    pub lamp_on_hours: Option<f64>,
}

impl ConstantsReport {
    fn of(constants: &LoadedConstants) -> Self {
        Self {
            scale_factors: ConstantStatus::of(&constants.scale),
            channel_wavelengths: ConstantStatus::of(&constants.wavelengths),
            plaque_reflectance: ConstantStatus::of(&constants.plaque),
            cross_talk: ConstantStatus::of(&constants.cross_talk),
            lamp_temperature_c: constants.lamp_temperature.map(dtp70::Celsius::get),
            lamp_usage: constants.lamp_usage,
            lamp_on_hours: constants
                .lamp_usage
                .map(|seconds| f64::from(seconds) / SECONDS_PER_HOUR),
        }
    }
}

/// One navigation tolerance and its value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToleranceReport {
    /// The vendor's name.
    pub name: &'static str,
    /// The value in force.
    pub value: f64,
}

/// The settings of the session.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SettingsReport {
    /// The ten tolerances, in the customary order.
    pub tolerances: Vec<ToleranceReport>,
    /// The cap on the row scan head speed.
    pub max_head_speed_ticks_per_second: u16,
    /// Whether the LED is used.
    pub led: bool,
    /// Whether a row with an empty patch is scanned again.
    pub rescan_rows: bool,
    /// Whether the start-up ejected a gripped sheet.
    pub eject_at_init: bool,
    /// The UV filter state a calibration must detect, if any: `"0"` or `"1"`.
    pub required_uv_index: Option<&'static str>,
    /// The backer a calibration must detect, if any.
    pub required_backer: Option<&'static str>,
}

impl SettingsReport {
    fn of(options: &Options) -> Self {
        Self {
            tolerances: Tolerance::ALL
                .into_iter()
                .map(|tolerance| ToleranceReport {
                    name: tolerance.name(),
                    value: options.tolerances.get(tolerance),
                })
                .collect(),
            max_head_speed_ticks_per_second: options.max_head_speed.ticks_per_second(),
            led: options.use_led,
            rescan_rows: options.rescan_rows,
            eject_at_init: options.eject_at_init,
            required_uv_index: options.required.uv_index.map(|index| match index {
                UvRatioIndex::Zero => "0",
                UvRatioIndex::One => "1",
            }),
            required_backer: options.required.backer.map(|backer| match backer {
                Backer::Black => "black",
                Backer::White => "white",
            }),
        }
    }
}

impl InfoReport {
    /// What an initialised session says about itself.
    #[must_use]
    pub fn of<T: Transport, C: Clock>(dtp70: &Dtp70<T, C>) -> Self {
        let identity = dtp70.identity();
        Self {
            model: identity.model.clone(),
            firmware_version: identity.firmware_version.clone(),
            firmware_date: identity.firmware_date().map(|date| date.to_string()),
            boot_version: identity.boot_version.clone(),
            boot_date: identity.boot_date().map(|date| date.to_string()),
            serial_number: identity.serial_number.clone(),
            initialised: true,
            constants: ConstantsReport::of(dtp70.constants()),
            settings: SettingsReport::of(dtp70.options()),
        }
    }

    /// The report as JSON, pretty printed, ending in a newline.
    #[must_use]
    pub fn to_json(&self) -> String {
        // The report holds only strings, numbers and booleans.
        let mut json = serde_json::to_string_pretty(self).unwrap_or_default();
        json.push('\n');
        json
    }
}

impl fmt::Display for InfoReport {
    /// The report as text, a line per item, each ending in a newline.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = |value: &Option<String>| value.as_deref().unwrap_or(NOT_READ).to_owned();
        let version = |version: &Option<String>, date: &Option<String>| match date {
            Some(date) => format!("{} ({date})", text(version)),
            None => text(version),
        };
        let status = |status: &ConstantStatus| match &status.reason {
            None => "loaded".to_owned(),
            Some(reason) => format!("NOT LOADED: {reason}"),
        };
        let constants = &self.constants;
        let settings = &self.settings;
        writeln!(f, "Model:             {}", self.model)?;
        writeln!(f, "Firmware version:  {}", version(&self.firmware_version, &self.firmware_date))?;
        writeln!(f, "Boot version:      {}", version(&self.boot_version, &self.boot_date))?;
        writeln!(f, "Serial number:     {}", text(&self.serial_number))?;
        writeln!(f, "Initialised:       {}", yes_no(self.initialised))?;
        writeln!(f, "Calibration constants:")?;
        writeln!(f, "  Scale factors (SF):         {}", status(&constants.scale_factors))?;
        writeln!(f, "  Channel wavelengths (FS):   {}", status(&constants.channel_wavelengths))?;
        writeln!(f, "  Plaque reflectance (LW):    {}", status(&constants.plaque_reflectance))?;
        writeln!(f, "  Cross-talk matrix (GC):     {}", status(&constants.cross_talk))?;
        match constants.lamp_temperature_c {
            Some(degrees) => writeln!(f, "  Lamp temperature (MT):      {degrees:.1} C")?,
            None => writeln!(f, "  Lamp temperature (MT):      {NOT_READ}")?,
        }
        match (constants.lamp_usage, constants.lamp_on_hours) {
            (Some(seconds), Some(hours)) => {
                writeln!(f, "  Lamp on time (GG 00):       {seconds} s ({hours:.1} h)")?;
            }
            _ => writeln!(f, "  Lamp on time (GG 00):       {NOT_READ}")?,
        }
        writeln!(f, "Tolerances:")?;
        for tolerance in &settings.tolerances {
            writeln!(f, "  {:<16}{}", tolerance.name, tolerance.value)?;
        }
        writeln!(f, "Head speed cap:      {} ticks/s", settings.max_head_speed_ticks_per_second)?;
        writeln!(f, "LED:                 {}", if settings.led { "used" } else { "never set" })?;
        writeln!(f, "Rescan rows:         {}", yes_no(settings.rescan_rows))?;
        writeln!(f, "Start-up eject:      {}", yes_no(settings.eject_at_init))?;
        writeln!(f, "Required UV index:   {}", settings.required_uv_index.unwrap_or("any"))?;
        writeln!(f, "Required backer:     {}", settings.required_backer.unwrap_or("any"))
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(read: bool) -> InfoReport {
        let loaded = ConstantStatus { loaded: true, reason: None };
        let text = |value: &str| read.then(|| value.to_owned());
        InfoReport {
            model: "DTP70".to_owned(),
            firmware_version: text("X-Rite DTP70 Firmware Version: G718"),
            firmware_date: text("2006-07-18"),
            boot_version: text("X-Rite DTP70 Boot Version: B101"),
            boot_date: None,
            serial_number: text("002367"),
            initialised: read,
            constants: ConstantsReport {
                scale_factors: loaded.clone(),
                channel_wavelengths: ConstantStatus {
                    loaded: false,
                    reason: Some("no reply".to_owned()),
                },
                plaque_reflectance: loaded.clone(),
                cross_talk: loaded,
                lamp_temperature_c: read.then_some(31.25),
                lamp_usage: read.then_some(4562),
                lamp_on_hours: read.then_some(4562.0 / SECONDS_PER_HOUR),
            },
            settings: SettingsReport {
                tolerances: vec![
                    ToleranceReport { name: "BarOffset", value: 10.0 },
                    ToleranceReport { name: "RecalTime", value: 12.5 },
                ],
                max_head_speed_ticks_per_second: 659,
                led: read,
                rescan_rows: read,
                eject_at_init: !read,
                required_uv_index: read.then_some("1"),
                required_backer: read.then_some("white"),
            },
        }
    }

    #[test]
    fn the_text_report_line_by_line() {
        assert_eq!(
            report(true).to_string(),
            "Model:             DTP70\n\
             Firmware version:  X-Rite DTP70 Firmware Version: G718 (2006-07-18)\n\
             Boot version:      X-Rite DTP70 Boot Version: B101\n\
             Serial number:     002367\n\
             Initialised:       yes\n\
             Calibration constants:\n  \
             Scale factors (SF):         loaded\n  \
             Channel wavelengths (FS):   NOT LOADED: no reply\n  \
             Plaque reflectance (LW):    loaded\n  \
             Cross-talk matrix (GC):     loaded\n  \
             Lamp temperature (MT):      31.2 C\n  \
             Lamp on time (GG 00):       4562 s (1.3 h)\n\
             Tolerances:\n  \
             BarOffset       10\n  \
             RecalTime       12.5\n\
             Head speed cap:      659 ticks/s\n\
             LED:                 used\n\
             Rescan rows:         yes\n\
             Start-up eject:      no\n\
             Required UV index:   1\n\
             Required backer:     white\n"
        );
        assert_eq!(
            report(false).to_string(),
            "Model:             DTP70\n\
             Firmware version:  (not read)\n\
             Boot version:      (not read)\n\
             Serial number:     (not read)\n\
             Initialised:       no\n\
             Calibration constants:\n  \
             Scale factors (SF):         loaded\n  \
             Channel wavelengths (FS):   NOT LOADED: no reply\n  \
             Plaque reflectance (LW):    loaded\n  \
             Cross-talk matrix (GC):     loaded\n  \
             Lamp temperature (MT):      (not read)\n  \
             Lamp on time (GG 00):       (not read)\n\
             Tolerances:\n  \
             BarOffset       10\n  \
             RecalTime       12.5\n\
             Head speed cap:      659 ticks/s\n\
             LED:                 never set\n\
             Rescan rows:         no\n\
             Start-up eject:      yes\n\
             Required UV index:   any\n\
             Required backer:     any\n"
        );
    }
}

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
use std::time::Duration;

use dtp70::{Backer, CalibrationError, Celsius, Dtp70, Options, Tolerance, UvRatioIndex};
use dtp70::{Clock, LoadedConstants, Transport};
use serde::Serialize;
use serde::ser::{SerializeStruct, Serializer};

/// Seconds in an hour, to give the lamp's on time in hours.
const SECONDS_PER_HOUR: f64 = 3600.0;

/// What the text report shows for a value the instrument did not give.
const NOT_READ: &str = "(not read)";

/// The report of `dtp70 info`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct InfoReport {
    /// The model, from `MN`.
    pub(crate) model: String,
    /// The firmware version, if the instrument said.
    pub(crate) firmware_version: Option<String>,
    /// The date the firmware version's date code gives, ISO 8601 (`2006-07-18`), if the
    /// version has one.
    pub(crate) firmware_date: Option<String>,
    /// The boot version, if the instrument said.
    pub(crate) boot_version: Option<String>,
    /// The date the boot version's date code gives, ISO 8601, if the version has one.
    pub(crate) boot_date: Option<String>,
    /// The serial number, if the instrument said.
    pub(crate) serial_number: Option<String>,
    /// What the session read from the instrument.
    pub(crate) constants: ConstantsReport,
    /// The settings the session runs with.
    pub(crate) settings: SettingsReport,
}

/// Whether one calibration constant was read and is plausible.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct ConstantStatus {
    /// Whether the constant is loaded.
    pub(crate) loaded: bool,
    /// Why not, if it is not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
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
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ConstantsReport {
    /// `SF`.
    pub(crate) scale_factors: ConstantStatus,
    /// `FS`.
    pub(crate) channel_wavelengths: ConstantStatus,
    /// `LW`.
    pub(crate) plaque_reflectance: ConstantStatus,
    /// The cross-talk matrix of the protected blob.
    pub(crate) cross_talk: ConstantStatus,
    /// The lamp temperature at the start (`MT`), if read.
    pub(crate) lamp_temperature: Option<Celsius>,
    /// The lamp's on time (`GG 00`), if read.
    pub(crate) lamp_usage: Option<Duration>,
}

/// The lamp's on time in hours.
fn hours(usage: Duration) -> f64 {
    usage.as_secs_f64() / SECONDS_PER_HOUR
}

impl Serialize for ConstantsReport {
    /// The fields in order; the lamp temperature as `lamp_temperature_c` in degrees
    /// Celsius, the on time as `lamp_usage` in whole seconds and `lamp_on_hours`.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut report = serializer.serialize_struct("ConstantsReport", 7)?;
        report.serialize_field("scale_factors", &self.scale_factors)?;
        report.serialize_field("channel_wavelengths", &self.channel_wavelengths)?;
        report.serialize_field("plaque_reflectance", &self.plaque_reflectance)?;
        report.serialize_field("cross_talk", &self.cross_talk)?;
        report.serialize_field("lamp_temperature_c", &self.lamp_temperature.map(Celsius::get))?;
        report.serialize_field("lamp_usage", &self.lamp_usage.map(|usage| usage.as_secs()))?;
        report.serialize_field("lamp_on_hours", &self.lamp_usage.map(hours))?;
        report.end()
    }
}

impl ConstantsReport {
    fn of(constants: &LoadedConstants) -> Self {
        Self {
            scale_factors: ConstantStatus::of(&constants.scale),
            channel_wavelengths: ConstantStatus::of(&constants.wavelengths),
            plaque_reflectance: ConstantStatus::of(&constants.plaque),
            cross_talk: ConstantStatus::of(&constants.cross_talk),
            lamp_temperature: constants.lamp_temperature,
            lamp_usage: constants.lamp_usage,
        }
    }
}

/// One navigation tolerance and its value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct ToleranceReport {
    /// The vendor's name.
    pub(crate) name: &'static str,
    /// The value in force.
    pub(crate) value: f64,
}

/// The settings of the session.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct SettingsReport {
    /// The ten tolerances, in the customary order.
    pub(crate) tolerances: Vec<ToleranceReport>,
    /// The cap on the row scan head speed.
    pub(crate) max_head_speed_ticks_per_second: u16,
    /// Whether the LED is used.
    pub(crate) led: bool,
    /// Whether a row with an empty patch is scanned again.
    pub(crate) rescan_rows: bool,
    /// Whether the start-up ejected a gripped sheet.
    pub(crate) eject_at_init: bool,
    /// The UV filter state a calibration must detect, if any: `"0"` or `"1"`.
    pub(crate) required_uv_index: Option<&'static str>,
    /// The backer a calibration must detect, if any.
    pub(crate) required_backer: Option<&'static str>,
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
    pub(crate) fn of<T: Transport, C: Clock>(dtp70: &Dtp70<T, C>) -> Self {
        let identity = dtp70.identity();
        Self {
            model: identity.model.clone(),
            firmware_version: identity.firmware_version.clone(),
            firmware_date: identity.firmware_date().map(|date| date.to_string()),
            boot_version: identity.boot_version.clone(),
            boot_date: identity.boot_date().map(|date| date.to_string()),
            serial_number: identity.serial_number.clone(),
            constants: ConstantsReport::of(dtp70.constants()),
            settings: SettingsReport::of(dtp70.options()),
        }
    }

    /// The report as JSON, pretty printed, ending in a newline.
    #[must_use]
    pub(crate) fn to_json(&self) -> String {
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
        writeln!(f, "Calibration constants:")?;
        writeln!(f, "  Scale factors (SF):         {}", status(&constants.scale_factors))?;
        writeln!(f, "  Channel wavelengths (FS):   {}", status(&constants.channel_wavelengths))?;
        writeln!(f, "  Plaque reflectance (LW):    {}", status(&constants.plaque_reflectance))?;
        writeln!(f, "  Cross-talk matrix (GC):     {}", status(&constants.cross_talk))?;
        match constants.lamp_temperature {
            Some(temperature) => {
                writeln!(f, "  Lamp temperature (MT):      {:.1} C", temperature.get())?;
            }
            None => writeln!(f, "  Lamp temperature (MT):      {NOT_READ}")?,
        }
        match constants.lamp_usage {
            Some(usage) => writeln!(
                f,
                "  Lamp on time (GG 00):       {} s ({:.1} h)",
                usage.as_secs(),
                hours(usage)
            )?,
            None => writeln!(f, "  Lamp on time (GG 00):       {NOT_READ}")?,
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
            constants: ConstantsReport {
                scale_factors: loaded.clone(),
                channel_wavelengths: ConstantStatus {
                    loaded: false,
                    reason: Some("no reply".to_owned()),
                },
                plaque_reflectance: loaded.clone(),
                cross_talk: loaded,
                lamp_temperature: read.then_some(Celsius::new(31.25)),
                lamp_usage: read.then_some(Duration::from_secs(4562)),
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

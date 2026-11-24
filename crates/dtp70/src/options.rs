//! Options of a session: tolerances, trigger mode, speed cap, switches.

use std::time::Duration;

use crate::error::OptionError;
use crate::units::{HeadSpeed, Millimetres};

/// What starts a page when a sheet is to be held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TriggerMode {
    /// No wait: the sheet is gripped at once.
    #[default]
    Program,
    /// Wait for the operator's trigger ([`Operator::armed`](crate::operator::Operator::armed)).
    Operator,
    /// Wait for the operator's trigger or a press of the instrument's button.
    OperatorOrButton,
}

/// One of the ten chart navigation tolerances, under its customary name. The ranges are
/// safety limits of the driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tolerance {
    /// `BarOffset`, mm: single-bar marks only, unused by this driver.
    BarOffset,
    /// `PatchOffset`, mm: the outer-edge scan window is twice this.
    PatchOffset,
    /// `BarLocation`, mm: single-bar marks only, unused by this driver.
    BarLocation,
    /// `PatchLocation`, mm: the top-edge scan window is twice this.
    PatchLocation,
    /// `PatchExclusion`, mm: a head-speed margin; shrinks the patch window.
    PatchExclusion,
    /// `MinReads`: the fewest readings a real patch may be averaged from (a whole
    /// number).
    MinReads,
    /// `ExpectedReads`: the least readings per patch window; sets the head speed.
    ExpectedReads,
    /// `HeadSlowdown`, mm: a head-speed margin.
    HeadSlowdown,
    /// `RecalTime`, s: the longest interval between mid-page recalibrations.
    RecalTime,
    /// `InitRecalTime`, s: the first recalibration interval.
    InitRecalTime,
}

/// What a tolerance accepts.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ToleranceSpec {
    name: &'static str,
    default: f64,
    minimum: f64,
    maximum: f64,
    whole_number: bool,
}

impl Tolerance {
    /// Every tolerance, in the customary order.
    pub const ALL: [Self; 10] = [
        Self::BarOffset,
        Self::PatchOffset,
        Self::BarLocation,
        Self::PatchLocation,
        Self::PatchExclusion,
        Self::MinReads,
        Self::ExpectedReads,
        Self::HeadSlowdown,
        Self::RecalTime,
        Self::InitRecalTime,
    ];

    /// `PatchOffset` and `PatchLocation` are capped at their default, so edge scans and
    /// reverse feeds never reach further than with the defaults.
    const fn spec(self) -> ToleranceSpec {
        const fn spec(
            name: &'static str,
            default: f64,
            minimum: f64,
            maximum: f64,
        ) -> ToleranceSpec {
            ToleranceSpec { name, default, minimum, maximum, whole_number: false }
        }
        match self {
            Self::BarOffset => spec("BarOffset", 10.0, 0.0, 10.0),
            Self::PatchOffset => spec("PatchOffset", 10.0, 2.0, 10.0),
            Self::BarLocation => spec("BarLocation", 10.0, 0.0, 10.0),
            Self::PatchLocation => spec("PatchLocation", 10.0, 2.0, 10.0),
            Self::PatchExclusion => spec("PatchExclusion", 0.0, 0.0, 5.0),
            Self::MinReads => {
                ToleranceSpec { whole_number: true, ..spec("MinReads", 1.0, 1.0, 50.0) }
            }
            Self::ExpectedReads => spec("ExpectedReads", 3.0, 1.0, 50.0),
            Self::HeadSlowdown => spec("HeadSlowdown", 0.0, 0.0, 5.0),
            Self::RecalTime => spec("RecalTime", 12.0, 0.0, 600.0),
            Self::InitRecalTime => spec("InitRecalTime", 0.0, 0.0, 600.0),
        }
    }

    /// The tolerance's name, for example `"PatchOffset"`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.spec().name
    }

    /// The default value.
    #[must_use]
    pub const fn default_value(self) -> f64 {
        self.spec().default
    }

    /// The values accepted, inclusive.
    #[must_use]
    pub const fn range(self) -> (f64, f64) {
        let spec = self.spec();
        (spec.minimum, spec.maximum)
    }

    /// Whether only whole numbers are accepted.
    #[must_use]
    pub const fn whole_number(self) -> bool {
        self.spec().whole_number
    }

    /// The tolerance with this name (case-sensitive).
    ///
    /// # Errors
    ///
    /// [`OptionError::UnknownTolerance`].
    pub fn from_name(name: &str) -> Result<Self, OptionError> {
        Self::ALL
            .into_iter()
            .find(|tolerance| tolerance.name() == name)
            .ok_or_else(|| OptionError::UnknownTolerance { name: name.to_owned() })
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|&tolerance| tolerance == self).unwrap_or_default()
    }
}

/// The ten chart navigation tolerances. Each value lies in its tolerance's range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tolerances {
    values: [f64; 10],
}

impl Default for Tolerances {
    fn default() -> Self {
        Self { values: Tolerance::ALL.map(Tolerance::default_value) }
    }
}

impl Tolerances {
    /// One tolerance's value.
    #[must_use]
    pub fn get(&self, tolerance: Tolerance) -> f64 {
        self.values.get(tolerance.index()).copied().unwrap_or_else(|| tolerance.default_value())
    }

    /// Sets one tolerance.
    ///
    /// # Errors
    ///
    /// [`OptionError::ToleranceOutOfRange`] outside its range (NaN included);
    /// [`OptionError::ToleranceNotWhole`] for a fraction where a count is expected.
    /// The value is unchanged on an error.
    pub fn set(&mut self, tolerance: Tolerance, value: f64) -> Result<(), OptionError> {
        let spec = tolerance.spec();
        if !(value >= spec.minimum && value <= spec.maximum) {
            return Err(OptionError::ToleranceOutOfRange {
                name: spec.name,
                value,
                minimum: spec.minimum,
                maximum: spec.maximum,
            });
        }
        if spec.whole_number && value.fract() != 0.0 {
            return Err(OptionError::ToleranceNotWhole { name: spec.name, value });
        }
        if let Some(slot) = self.values.get_mut(tolerance.index()) {
            *slot = value;
        }
        Ok(())
    }

    /// Sets a tolerance by its name.
    ///
    /// # Errors
    ///
    /// [`OptionError::UnknownTolerance`], or as [`Self::set`].
    pub fn set_by_name(&mut self, name: &str, value: f64) -> Result<(), OptionError> {
        self.set(Tolerance::from_name(name)?, value)
    }

    /// `PatchOffset`: half the outer-edge scan window.
    #[must_use]
    pub fn patch_offset(&self) -> Millimetres {
        Millimetres(self.get(Tolerance::PatchOffset))
    }

    /// `PatchLocation`: half the top-edge scan window.
    #[must_use]
    pub fn patch_location(&self) -> Millimetres {
        Millimetres(self.get(Tolerance::PatchLocation))
    }

    /// `PatchExclusion`: a head-speed margin.
    #[must_use]
    pub fn patch_exclusion(&self) -> Millimetres {
        Millimetres(self.get(Tolerance::PatchExclusion))
    }

    /// `HeadSlowdown`: a head-speed margin.
    #[must_use]
    pub fn head_slowdown(&self) -> Millimetres {
        Millimetres(self.get(Tolerance::HeadSlowdown))
    }

    /// `MinReads`: the fewest readings a real patch may be averaged from.
    #[must_use]
    pub fn min_reads(&self) -> u32 {
        // A whole number in 1..=50 by construction.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a whole number in 1..=50"
        )]
        let reads = self.get(Tolerance::MinReads) as u32;
        reads
    }

    /// `ExpectedReads`: the least readings per patch window.
    #[must_use]
    pub fn expected_reads(&self) -> f64 {
        self.get(Tolerance::ExpectedReads)
    }

    /// `RecalTime`: the longest interval between mid-page recalibrations.
    #[must_use]
    pub fn recal_time(&self) -> Duration {
        Duration::from_secs_f64(self.get(Tolerance::RecalTime))
    }

    /// `InitRecalTime`: the first recalibration interval.
    #[must_use]
    pub fn init_recal_time(&self) -> Duration {
        Duration::from_secs_f64(self.get(Tolerance::InitRecalTime))
    }
}

/// The UV filter state a calibration may be required to detect. Which index means
/// "filter in" is inferred, not verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UvIndex {
    /// The white's R400/R700 ratio is nearer `UR 00`.
    Zero,
    /// The white's R400/R700 ratio is nearer `UR 01`.
    One,
}

/// The backer a calibration may be required to detect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Backer {
    /// A black backer.
    Black,
    /// A white backer.
    White,
}

/// What the calibration must detect, if anything; a read that detects otherwise fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RequiredDetection {
    /// The UV filter state required, if any.
    pub uv_index: Option<UvIndex>,
    /// The backer required, if any.
    pub backer: Option<Backer>,
}

/// The options of a session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// The chart navigation tolerances.
    pub tolerances: Tolerances,
    /// What starts a page.
    pub trigger: TriggerMode,
    /// The cap on a page's row head speed (default 659 ticks/s, the fastest row speed
    /// run on the unit; [`HeadSpeed::MAX`] is no cap).
    pub max_head_speed: HeadSpeed,
    /// Whether the LED is used. Off: `IS` is never sent; the button still works.
    pub use_led: bool,
    /// Whether a row with an empty patch is scanned again, slower.
    pub rescan_rows: bool,
    /// Whether the initialisation ejects (`EP`) so the first page starts from a known
    /// state. Off: nothing is sent and no sheet is assumed in the instrument (if a session
    /// that died left one gripped, the first page's `GP` lands on it, which has never
    /// been sent to the instrument).
    pub eject_at_init: bool,
    /// What the calibration must detect.
    pub required: RequiredDetection,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tolerances: Tolerances::default(),
            trigger: TriggerMode::Program,
            max_head_speed: HeadSpeed::DEFAULT_ROW_MAX,
            use_led: true,
            rescan_rows: true,
            eject_at_init: true,
            required: RequiredDetection::default(),
        }
    }
}

impl Options {
    /// Sets the cap on the row head speed, ticks/s.
    ///
    /// # Errors
    ///
    /// [`OptionError::OutOfRange`] outside 50..=1000.
    pub fn set_max_head_speed(&mut self, ticks_per_second: u16) -> Result<(), OptionError> {
        self.max_head_speed = HeadSpeed::new(ticks_per_second)?;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn names_defaults_and_ranges() {
        // driver-architecture.md section 7.2 and dtp70_core.c's tolerance table.
        let expected = [
            ("BarOffset", 10.0, 0.0, 10.0),
            ("PatchOffset", 10.0, 2.0, 10.0),
            ("BarLocation", 10.0, 0.0, 10.0),
            ("PatchLocation", 10.0, 2.0, 10.0),
            ("PatchExclusion", 0.0, 0.0, 5.0),
            ("MinReads", 1.0, 1.0, 50.0),
            ("ExpectedReads", 3.0, 1.0, 50.0),
            ("HeadSlowdown", 0.0, 0.0, 5.0),
            ("RecalTime", 12.0, 0.0, 600.0),
            ("InitRecalTime", 0.0, 0.0, 600.0),
        ];
        let tolerances = Tolerances::default();
        for (tolerance, (name, default, minimum, maximum)) in
            Tolerance::ALL.into_iter().zip(expected)
        {
            assert_eq!(tolerance.name(), name);
            assert_eq!(Tolerance::from_name(name).unwrap(), tolerance);
            assert_eq!(tolerances.get(tolerance), default);
            assert_eq!(tolerance.range(), (minimum, maximum));
            assert_eq!(tolerance.whole_number(), name == "MinReads");
        }
        assert_eq!(tolerances.recal_time(), Duration::from_secs(12));
        assert_eq!(tolerances.min_reads(), 1);
        let options = Options::default();
        assert_eq!(options.max_head_speed.ticks_per_second(), 659);
        assert!(options.use_led && options.rescan_rows && options.eject_at_init);
        assert_eq!(options.trigger, TriggerMode::Program);
    }

    #[test]
    fn values_are_validated() {
        let mut tolerances = Tolerances::default();
        assert!(matches!(
            tolerances.set_by_name("Nonsense", 1.0),
            Err(OptionError::UnknownTolerance { .. })
        ));
        assert!(matches!(
            tolerances.set(Tolerance::PatchOffset, 1.9),
            Err(OptionError::ToleranceOutOfRange { .. })
        ));
        assert!(tolerances.set(Tolerance::PatchOffset, f64::NAN).is_err());
        // MinReads is a count (test_core.c, review fixes).
        assert!(matches!(
            tolerances.set(Tolerance::MinReads, 3.5),
            Err(OptionError::ToleranceNotWhole { .. })
        ));
        assert_eq!(tolerances.min_reads(), 1);
        tolerances.set_by_name("MinReads", 3.0).unwrap();
        assert_eq!(tolerances.min_reads(), 3);
        tolerances.set(Tolerance::RecalTime, 600.0).unwrap();
        assert_eq!(tolerances.recal_time(), Duration::from_secs(600));

        let mut options = Options::default();
        assert!(options.set_max_head_speed(49).is_err());
        assert!(options.set_max_head_speed(1001).is_err());
        options.set_max_head_speed(1000).unwrap();
        assert_eq!(options.max_head_speed, HeadSpeed::MAX);
    }
}

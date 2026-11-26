//! Quantities the driver computes with: ticks, millimetres, speeds, temperatures, bands.
//!
//! The instrument counts positions in integer **ticks**, separately per axis: X is the
//! head's travel across the sheet, Y the paper's travel along the feed. A tick on one
//! axis is not a tick on the other (0.25018 mm against 0.10556 mm on the unit), so the
//! two are different types, [`XTicks`] and [`YTicks`], converted to and from
//! [`Millimetres`] only through [`ScaleFactors`]. A position computed between whole ticks
//! (an edge found between two readings) is a [`SubTicks`] of the same axis.

use std::fmt;
use std::hash::Hash;
use std::marker::PhantomData;
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

/// A value outside the range a quantity allows. Nothing was sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{quantity} {value} is outside {range}")]
pub struct OutOfRange {
    /// What the value is, for example "head speed".
    pub quantity: &'static str,
    /// The value given.
    pub value: i64,
    /// The values allowed, in words, for example "50..=1000 ticks/s".
    pub range: String,
}

mod sealed {
    pub trait Sealed {}
}

/// One of the two axes of the mechanism. Implemented by [`AxisX`] and [`AxisY`] only.
pub trait Axis:
    sealed::Sealed + Copy + Eq + Ord + Hash + fmt::Debug + Default + Send + Sync + 'static
{
    /// "X" or "Y", for messages.
    const NAME: &'static str;

    /// This axis's millimetres per tick from a pair of scale factors.
    fn mm_per_tick(scale: &ScaleFactors) -> f64;
}

/// The head axis, across the feed. Positive X moves the head to the right as the user
/// faces the instrument; X 0 is the park position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct AxisX;

/// The paper axis, along the feed. Positive Y feeds the paper further into the
/// instrument; Y is 0 with no sheet gripped and 274 ticks after a grip on the unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct AxisY;

impl sealed::Sealed for AxisX {}
impl sealed::Sealed for AxisY {}

impl Axis for AxisX {
    const NAME: &'static str = "X";

    fn mm_per_tick(scale: &ScaleFactors) -> f64 {
        scale.x_mm_per_tick
    }
}

impl Axis for AxisY {
    const NAME: &'static str = "Y";

    fn mm_per_tick(scale: &ScaleFactors) -> f64 {
        scale.y_mm_per_tick
    }
}

/// A signed count of ticks on one axis: a position or a distance.
///
/// Arithmetic is checked: positions come from the wire and offsets from chart files, so
/// a sum that would overflow is `None` rather than a wrap or a panic.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Ticks<A: Axis> {
    count: i32,
    axis: PhantomData<A>,
}

/// Ticks on the head axis (across the feed).
pub type XTicks = Ticks<AxisX>;

/// Ticks on the paper axis (along the feed).
pub type YTicks = Ticks<AxisY>;

impl<A: Axis> Ticks<A> {
    /// No ticks.
    pub const ZERO: Self = Self::new(0);

    /// A tick count.
    #[must_use]
    pub const fn new(count: i32) -> Self {
        Self { count, axis: PhantomData }
    }

    /// The count as an integer.
    #[must_use]
    pub const fn get(self) -> i32 {
        self.count
    }

    /// The sum, or `None` if it would overflow.
    #[must_use]
    pub const fn checked_add(self, other: Self) -> Option<Self> {
        match self.count.checked_add(other.count) {
            Some(count) => Some(Self::new(count)),
            None => None,
        }
    }

    /// The sum, clamped to the `i32` range.
    #[must_use]
    pub const fn saturating_add(self, other: Self) -> Self {
        Self::new(self.count.saturating_add(other.count))
    }

    /// The difference, clamped to the `i32` range.
    #[must_use]
    pub const fn saturating_sub(self, other: Self) -> Self {
        Self::new(self.count.saturating_sub(other.count))
    }

    /// The distance between two counts, as an unsigned count (no overflow).
    #[must_use]
    pub const fn abs_diff(self, other: Self) -> u32 {
        self.count.abs_diff(other.count)
    }

    /// The magnitude, as an unsigned count (no overflow for `i32::MIN`).
    #[must_use]
    pub const fn unsigned_abs(self) -> u32 {
        self.count.unsigned_abs()
    }

    /// Whether the count is zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.count == 0
    }

    /// Whether the count is below zero.
    #[must_use]
    pub const fn is_negative(self) -> bool {
        self.count < 0
    }

    /// Whether the count is above zero.
    #[must_use]
    pub const fn is_positive(self) -> bool {
        self.count > 0
    }
}

/// The same text as [`Display`](fmt::Display): the axis marker has nothing to show.
impl<A: Axis> fmt::Debug for Ticks<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl<A: Axis> fmt::Display for Ticks<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} ticks", self.count, A::NAME)
    }
}

impl<A: Axis> From<i16> for Ticks<A> {
    fn from(count: i16) -> Self {
        Self::new(i32::from(count))
    }
}

/// A position or distance on one axis in ticks, not whole: an edge found between two
/// readings, or a chart position converted to ticks before it is truncated.
#[derive(Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct SubTicks<A: Axis> {
    ticks: f64,
    axis: PhantomData<A>,
}

/// Sub-tick positions on the head axis (across the feed).
pub type XSubTicks = SubTicks<AxisX>;

/// Sub-tick positions on the paper axis (along the feed).
pub type YSubTicks = SubTicks<AxisY>;

impl<A: Axis> SubTicks<A> {
    /// A position of `ticks` ticks.
    #[must_use]
    pub const fn new(ticks: f64) -> Self {
        Self { ticks, axis: PhantomData }
    }

    /// The position as a number of ticks.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.ticks
    }

    /// The whole part, rounded toward zero (still a sub-tick value).
    #[must_use]
    pub fn trunc(self) -> Self {
        Self::new(self.ticks.trunc())
    }
}

/// The same text as [`Display`](fmt::Display): the axis marker has nothing to show.
impl<A: Axis> fmt::Debug for SubTicks<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl<A: Axis> fmt::Display for SubTicks<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} ticks", self.ticks, A::NAME)
    }
}

impl<A: Axis> From<Ticks<A>> for SubTicks<A> {
    fn from(ticks: Ticks<A>) -> Self {
        Self::new(f64::from(ticks.get()))
    }
}

impl<A: Axis> Add for SubTicks<A> {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self::new(self.ticks + other.ticks)
    }
}

impl<A: Axis> Sub for SubTicks<A> {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self::new(self.ticks - other.ticks)
    }
}

/// A length in millimetres. Positions on the sheet and sizes of the chart are in mm;
/// moves are in ticks, converted through [`ScaleFactors`].
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct Millimetres(f64);

impl Millimetres {
    /// A length of `mm` millimetres.
    #[must_use]
    pub const fn new(mm: f64) -> Self {
        Self(mm)
    }

    /// The length as a number of millimetres.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }

    /// The magnitude.
    #[must_use]
    pub const fn abs(self) -> Self {
        Self(self.0.abs())
    }

    /// The larger of the two lengths (the other if one is NaN).
    #[must_use]
    pub const fn max(self, other: Self) -> Self {
        Self(self.0.max(other.0))
    }

    /// The smaller of the two lengths (the other if one is NaN).
    #[must_use]
    pub const fn min(self, other: Self) -> Self {
        Self(self.0.min(other.0))
    }
}

impl Add for Millimetres {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(self.0 + other.0)
    }
}

impl Sub for Millimetres {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self(self.0 - other.0)
    }
}

impl Neg for Millimetres {
    type Output = Self;

    fn neg(self) -> Self {
        Self(-self.0)
    }
}

impl Mul<f64> for Millimetres {
    type Output = Self;

    fn mul(self, factor: f64) -> Self {
        Self(self.0 * factor)
    }
}

impl Div<f64> for Millimetres {
    type Output = Self;

    fn div(self, divisor: f64) -> Self {
        Self(self.0 / divisor)
    }
}

impl AddAssign for Millimetres {
    fn add_assign(&mut self, other: Self) {
        self.0 += other.0;
    }
}

impl SubAssign for Millimetres {
    fn sub_assign(&mut self, other: Self) {
        self.0 -= other.0;
    }
}

impl fmt::Display for Millimetres {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} mm", self.0)
    }
}

/// An angle: the sheet's rotation the alignment fits, or a limit on it. Held in radians,
/// the unit the fit computes in; degrees are derived.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct Angle {
    radians: f64,
}

impl Angle {
    /// No rotation.
    pub const ZERO: Self = Self::from_radians(0.0);

    /// An angle of `radians` radians.
    #[must_use]
    pub const fn from_radians(radians: f64) -> Self {
        Self { radians }
    }

    /// An angle of `degrees` degrees.
    #[must_use]
    pub const fn from_degrees(degrees: f64) -> Self {
        Self::from_radians(degrees.to_radians())
    }

    /// The angle in radians.
    #[must_use]
    pub const fn radians(self) -> f64 {
        self.radians
    }

    /// The angle in degrees.
    #[must_use]
    pub const fn degrees(self) -> f64 {
        self.radians.to_degrees()
    }

    /// The sine.
    #[must_use]
    pub fn sin(self) -> f64 {
        self.radians.sin()
    }

    /// The cosine.
    #[must_use]
    pub fn cos(self) -> f64 {
        self.radians.cos()
    }

    /// The tangent.
    #[must_use]
    pub fn tan(self) -> f64 {
        self.radians.tan()
    }
}

/// The `SF` scale factors were read but lie outside 0.5 to 2 times the nominal values,
/// so they are not used.
#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
#[error(
    "DTP70 scale factors implausible: {x_mm_per_tick} mm per X tick, {y_mm_per_tick} mm per \
     Y tick (expected 0.5 to 2 times 0.25018 and 0.10556)"
)]
pub struct ImplausibleScale {
    /// The X value read, mm per tick.
    pub x_mm_per_tick: f64,
    /// The Y value read, mm per tick.
    pub y_mm_per_tick: f64,
}

/// Millimetres per tick on each axis: the instrument's `SF` constants, or the nominal
/// values until they are read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaleFactors {
    x_mm_per_tick: f64,
    y_mm_per_tick: f64,
}

impl ScaleFactors {
    /// The scale of the unit the driver was developed on (`SF` raw 0x2006 and 0x0D83).
    /// The guards use it until `SF` is loaded.
    pub(crate) const NOMINAL: Self = Self { x_mm_per_tick: 0.25018, y_mm_per_tick: 0.10556 };

    /// Divisor of the raw `SF` values: mm per tick = raw / 32768.
    const RAW_DIVISOR: f64 = 32768.0;

    /// Smallest accepted `SF` value, as a factor of the nominal one (a driver rule).
    const MIN_FACTOR: f64 = 0.5;

    /// Largest accepted `SF` value, as a factor of the nominal one (a driver rule).
    const MAX_FACTOR: f64 = 2.0;

    /// The scale from the raw `SF` reply (u16 X, u16 Y; mm per tick = raw / 32768),
    /// accepted only if each axis lies within 0.5 to 2 times its nominal value.
    ///
    /// # Errors
    ///
    /// [`ImplausibleScale`] if either axis lies outside that range.
    pub fn from_raw(x_raw: u16, y_raw: u16) -> Result<Self, ImplausibleScale> {
        let x_mm_per_tick = f64::from(x_raw) / Self::RAW_DIVISOR;
        let y_mm_per_tick = f64::from(y_raw) / Self::RAW_DIVISOR;
        let plausible = |value: f64, nominal: f64| {
            value >= Self::MIN_FACTOR * nominal && value <= Self::MAX_FACTOR * nominal
        };
        if plausible(x_mm_per_tick, Self::NOMINAL.x_mm_per_tick)
            && plausible(y_mm_per_tick, Self::NOMINAL.y_mm_per_tick)
        {
            Ok(Self { x_mm_per_tick, y_mm_per_tick })
        } else {
            Err(ImplausibleScale { x_mm_per_tick, y_mm_per_tick })
        }
    }

    /// Millimetres per X tick.
    #[must_use]
    pub const fn x_mm_per_tick(&self) -> f64 {
        self.x_mm_per_tick
    }

    /// Millimetres per Y tick.
    #[must_use]
    pub const fn y_mm_per_tick(&self) -> f64 {
        self.y_mm_per_tick
    }

    /// A position or distance on axis `A`, whole ticks or not, in millimetres: ticks x mm
    /// per tick.
    #[must_use]
    pub fn to_mm<A: Axis>(&self, ticks: impl Into<SubTicks<A>>) -> Millimetres {
        Millimetres::new(ticks.into().get() * A::mm_per_tick(self))
    }

    /// A length in millimetres as ticks on axis `A`, not truncated: mm / mm per tick.
    #[must_use]
    pub fn to_ticks<A: Axis>(&self, length: Millimetres) -> SubTicks<A> {
        SubTicks::new(length.get() / A::mm_per_tick(self))
    }
}

impl Default for ScaleFactors {
    fn default() -> Self {
        Self::NOMINAL
    }
}

/// The head speed setting `HS`, in ticks per second: the speed of row scans and of the
/// instrument's head moves. The driver sends 50 to 1000 (a driver rule; 1000 is the documented
/// maximum setting, the power-on value and the fastest ever set on the unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HeadSpeed(u16);

impl HeadSpeed {
    /// The slowest speed the driver sends, ticks/s.
    pub(crate) const MIN: Self = Self(50);

    /// The fastest speed the driver sends, ticks/s: the instrument's documented maximum
    /// setting and the power-on value.
    pub(crate) const MAX: Self = Self(1000);

    /// The speed of every move and alignment scan outside a page's rows, and the
    /// power-on value the driver sets at start-up, ticks/s.
    pub const BASE: Self = Self(1000);

    /// The default cap on the row head speed, ticks/s: the fastest row speed run on the
    /// unit (164.9 mm/s).
    pub const DEFAULT_ROW_MAX: Self = Self(659);

    /// A head speed of `ticks_per_second`.
    ///
    /// # Errors
    ///
    /// [`OutOfRange`] outside 50..=1000.
    pub fn new(ticks_per_second: u16) -> Result<Self, OutOfRange> {
        if (Self::MIN.0..=Self::MAX.0).contains(&ticks_per_second) {
            Ok(Self(ticks_per_second))
        } else {
            Err(Self::out_of_range(i64::from(ticks_per_second)))
        }
    }

    /// The error for a head speed of `ticks_per_second` outside [`Self::MIN`] to
    /// [`Self::MAX`].
    pub(crate) fn out_of_range(ticks_per_second: i64) -> OutOfRange {
        OutOfRange {
            quantity: "head speed",
            value: ticks_per_second,
            range: format!("{}..={} ticks/s", Self::MIN.0, Self::MAX.0),
        }
    }

    /// The speed, ticks per second.
    #[must_use]
    pub const fn ticks_per_second(self) -> u16 {
        self.0
    }
}

impl fmt::Display for HeadSpeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ticks/s", self.0)
    }
}

/// A temperature in degrees Celsius.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct Celsius(f64);

impl Celsius {
    /// A temperature of `degrees` Celsius.
    #[must_use]
    pub const fn new(degrees: f64) -> Self {
        Self(degrees)
    }

    /// Degrees per count of the lamp temperature (`MT` reply, stream header word 17).
    const LAMP_DEGREES_PER_COUNT: f64 = 0.0625;

    /// The lamp temperature from its raw count (`MT` reply or stream header word 17).
    #[must_use]
    pub fn from_lamp_count(count: u16) -> Self {
        Self(f64::from(count) * Self::LAMP_DEGREES_PER_COUNT)
    }

    /// The temperature, degrees Celsius.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl fmt::Display for Celsius {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.1} C", self.0)
    }
}

/// One of the sixteen spectral bands, 400 to 700 nm in steps of 20 nm. Band `i` is
/// channel `i` of a reading and has the nominal centre 400 + 20 i nm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Band(u8);

impl Band {
    /// Number of bands (channels of a reading).
    pub const COUNT: usize = 16;

    /// Nominal centre of band 0, nm.
    pub const FIRST_NM: u16 = 400;

    /// Band spacing, nm.
    pub const STEP_NM: u16 = 20;

    /// The band every alignment scan (`AS`) samples: 540 nm.
    pub(crate) const ALIGNMENT: Self = Self(7);

    /// The band the factory white baseline (`SS`) is given for: 560 nm.
    pub(crate) const WHITE_BASELINE: Self = Self(8);

    /// Every band, shortest wavelength first.
    pub const ALL: [Self; Self::COUNT] = [
        Self(0),
        Self(1),
        Self(2),
        Self(3),
        Self(4),
        Self(5),
        Self(6),
        Self(7),
        Self(8),
        Self(9),
        Self(10),
        Self(11),
        Self(12),
        Self(13),
        Self(14),
        Self(15),
    ];

    /// The band with this index, 0..16.
    #[must_use]
    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    /// The band whose nominal centre is `wavelength_nm`.
    ///
    /// # Errors
    ///
    /// [`OutOfRange`] unless the wavelength is 400..=700 nm in steps of 20.
    pub fn from_wavelength_nm(wavelength_nm: u16) -> Result<Self, OutOfRange> {
        let offset = wavelength_nm.checked_sub(Self::FIRST_NM);
        offset
            .filter(|offset| offset % Self::STEP_NM == 0)
            .and_then(|offset| Self::from_index(usize::from(offset / Self::STEP_NM)))
            .ok_or_else(|| {
                let [first, .., last] = Self::ALL;
                OutOfRange {
                    quantity: "band wavelength",
                    value: i64::from(wavelength_nm),
                    range: format!(
                        "{}..={} nm in steps of {}",
                        first.wavelength_nm(),
                        last.wavelength_nm(),
                        Self::STEP_NM
                    ),
                }
            })
    }

    /// The band's index, 0..16.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// The band's nominal centre, nm.
    #[must_use]
    pub const fn wavelength_nm(self) -> u16 {
        Self::FIRST_NM + Self::STEP_NM * self.0 as u16
    }
}

impl fmt::Display for Band {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} nm", self.wavelength_nm())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_arithmetic_is_checked() {
        let x = XTicks::new(i32::MAX);
        assert_eq!(x.checked_add(XTicks::new(1)), None);
        assert_eq!(XTicks::new(i32::MIN).unsigned_abs(), 2_147_483_648);
        assert_eq!(format!("{}", YTicks::new(274)), "274 Y ticks");
    }

    #[test]
    fn scale_factors_from_the_unit() {
        // SF raw 0x2006 and 0x0D83, measured on the unit.
        let scale = ScaleFactors::from_raw(0x2006, 0x0D83).unwrap();
        assert!((scale.x_mm_per_tick() - 0.250_183).abs() < 1e-6);
        assert!((scale.y_mm_per_tick() - 0.105_56).abs() < 1e-5);
        assert!((scale.to_mm(XTicks::new(32)).get() - 8.0).abs() < 0.01);
    }

    #[test]
    fn sub_ticks_and_angles() {
        let scale = ScaleFactors::NOMINAL;
        let edge = XSubTicks::new(418.54);
        assert_eq!(edge.trunc(), XSubTicks::new(418.0));
        assert_eq!(XSubTicks::from(XTicks::new(-9)), XSubTicks::new(-9.0));
        assert_eq!(format!("{}", YSubTicks::new(1.5)), "1.5 Y ticks");
        assert_eq!(scale.to_mm(XSubTicks::new(4.0)).get(), 4.0 * 0.25018);
        assert_eq!(scale.to_mm(XTicks::new(4)), scale.to_mm(XSubTicks::new(4.0)));
        assert_eq!(scale.to_ticks::<AxisY>(Millimetres::new(20.0)).get(), 20.0 / 0.10556);
        assert_eq!(XSubTicks::new(1.25) + XSubTicks::new(2.5), XSubTicks::new(3.75));
        // Whole degrees survive the round trip through radians.
        assert_eq!(Angle::from_degrees(1.0).degrees(), 1.0);
        assert_eq!(
            Angle::from_radians(0.5_f64.to_radians()).degrees(),
            0.5_f64.to_radians().to_degrees()
        );
        assert_eq!(Angle::ZERO.sin(), 0.0);
    }

    #[test]
    fn scale_factors_outside_half_to_twice_nominal_are_refused() {
        // 0.5 x nominal X is 4099 raw; one below is refused.
        assert!(ScaleFactors::from_raw(4098, 0x0D83).is_err());
        assert!(ScaleFactors::from_raw(0x2006, 0).is_err());
        assert!(ScaleFactors::from_raw(0x2006, 2 * 0x0D83 + 2).is_err());
        assert!(ScaleFactors::from_raw(2 * 0x2006 - 2, 0x0D83).is_ok());
        assert!(ScaleFactors::from_raw(2 * 0x2006, 0x0D83).is_err());
    }

    #[test]
    fn head_speed_range() {
        assert!(HeadSpeed::new(49).is_err());
        assert_eq!(HeadSpeed::new(50).unwrap(), HeadSpeed::MIN);
        assert_eq!(HeadSpeed::new(1000).unwrap(), HeadSpeed::MAX);
        assert!(HeadSpeed::new(1001).is_err());
        assert_eq!(HeadSpeed::DEFAULT_ROW_MAX.ticks_per_second(), 659);
    }

    #[test]
    fn lamp_temperature() {
        // MT 0x01D9 = 29.56 C, measured on the unit.
        assert!((Celsius::from_lamp_count(0x01D9).get() - 29.5625).abs() < 1e-12);
    }

    #[test]
    fn bands() {
        assert_eq!(Band::ALL.len(), 16);
        assert_eq!(Band::ALL[15].wavelength_nm(), 700);
        assert_eq!(Band::ALIGNMENT.wavelength_nm(), 540);
        assert_eq!(Band::WHITE_BASELINE.wavelength_nm(), 560);
        for band in Band::ALL {
            assert_eq!(Band::from_wavelength_nm(band.wavelength_nm()).unwrap(), band);
        }
        for wavelength in [0, 380, 399, 410, 702, 720, u16::MAX] {
            assert!(Band::from_wavelength_nm(wavelength).is_err(), "{wavelength}");
        }
        assert_eq!(Band::from_index(16), None);
    }
}

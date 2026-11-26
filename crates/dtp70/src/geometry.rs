//! Points and offsets in millimetres, tagged with their frame of reference, and the rigid
//! transforms between frames.
//!
//! The driver's frames are [`InstrumentFrame`] and [`ChartFrame`]; the simulated sheet
//! adds its own. A [`Point`] is a position in one frame, an [`Offset`] a displacement in
//! it; the two frames of a rigid transform are part of its type, so a point is converted
//! only by a transform from its own frame. Pure: no I/O.

use std::fmt;
use std::marker::PhantomData;
use std::ops::{Add, Sub};

use crate::units::{Angle, Millimetres};

/// The seal of [`Frame`]: only this crate declares frames.
pub(crate) mod sealed {
    /// Implemented by the crate's frames only.
    pub trait Sealed {}
}

/// A frame of reference: [`InstrumentFrame`], [`ChartFrame`] or one of the simulated
/// sheet's. Sealed.
pub trait Frame: sealed::Sealed + Copy + PartialEq + Default {
    /// The frame's name, for `Debug`.
    const NAME: &'static str;
}

/// The instrument's frame in mm: head X (across the feed, positive to the right) and
/// paper Y (along the feed, positive into the instrument), each axis's ticks times its
/// mm per tick, from the instrument's (0, 0).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct InstrumentFrame;

/// The chart's frame: the sheet printed side up and fed top edge first; x in mm from the
/// sheet's centre line, positive to the right (a chart's left half is negative); y in mm
/// from the leading (top) edge, positive into the sheet. Chart geometry is given in it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ChartFrame;

impl sealed::Sealed for InstrumentFrame {}
impl sealed::Sealed for ChartFrame {}

impl Frame for InstrumentFrame {
    const NAME: &'static str = "instrument";
}

impl Frame for ChartFrame {
    const NAME: &'static str = "chart";
}

/// A point in frame `F`, mm.
#[derive(Clone, Copy, PartialEq, Default)]
pub struct Point<F: Frame> {
    /// Across the feed.
    pub x: Millimetres,
    /// Along the feed.
    pub y: Millimetres,
    frame: PhantomData<F>,
}

impl<F: Frame> Point<F> {
    /// The point (`x_mm`, `y_mm`).
    #[must_use]
    pub const fn new(x_mm: f64, y_mm: f64) -> Self {
        Self::from_xy(Millimetres::new(x_mm), Millimetres::new(y_mm))
    }

    /// The point (`x`, `y`).
    #[must_use]
    pub const fn from_xy(x: Millimetres, y: Millimetres) -> Self {
        Self { x, y, frame: PhantomData }
    }

    /// The point `offset` away from the frame's origin.
    #[must_use]
    pub const fn from_origin(offset: Offset<F>) -> Self {
        Self::from_xy(offset.x, offset.y)
    }

    /// The offset of the point from the frame's origin.
    #[must_use]
    pub const fn to_offset(self) -> Offset<F> {
        Offset::from_xy(self.x, self.y)
    }
}

impl<F: Frame> fmt::Debug for Point<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Point")
            .field("frame", &F::NAME)
            .field("x", &self.x)
            .field("y", &self.y)
            .finish()
    }
}

/// A displacement in frame `F`, from one point to another, mm.
#[derive(Clone, Copy, PartialEq, Default)]
pub struct Offset<F: Frame> {
    /// Across the feed.
    pub x: Millimetres,
    /// Along the feed.
    pub y: Millimetres,
    frame: PhantomData<F>,
}

impl<F: Frame> Offset<F> {
    /// The offset (`x_mm`, `y_mm`).
    #[must_use]
    pub const fn new(x_mm: f64, y_mm: f64) -> Self {
        Self::from_xy(Millimetres::new(x_mm), Millimetres::new(y_mm))
    }

    /// The offset (`x`, `y`).
    #[must_use]
    pub const fn from_xy(x: Millimetres, y: Millimetres) -> Self {
        Self { x, y, frame: PhantomData }
    }

    /// The length, mm: `sqrt(x x + y y)`.
    fn length_mm(self) -> f64 {
        let (x, y) = (self.x.get(), self.y.get());
        (x * x + y * y).sqrt()
    }
}

impl<F: Frame> fmt::Debug for Offset<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Offset")
            .field("frame", &F::NAME)
            .field("x", &self.x)
            .field("y", &self.y)
            .finish()
    }
}

/// The point moved by an offset.
impl<F: Frame> Add<Offset<F>> for Point<F> {
    type Output = Self;

    fn add(self, offset: Offset<F>) -> Self {
        Self::from_xy(self.x + offset.x, self.y + offset.y)
    }
}

/// The point moved back by an offset.
impl<F: Frame> Sub<Offset<F>> for Point<F> {
    type Output = Self;

    fn sub(self, offset: Offset<F>) -> Self {
        Self::from_xy(self.x - offset.x, self.y - offset.y)
    }
}

/// The offset from `other` to `self`.
impl<F: Frame> Sub for Point<F> {
    type Output = Offset<F>;

    fn sub(self, other: Self) -> Offset<F> {
        Offset::from_xy(self.x - other.x, self.y - other.y)
    }
}

/// The difference of two offsets.
impl<F: Frame> Sub for Offset<F> {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self::from_xy(self.x - other.x, self.y - other.y)
    }
}

/// Shortest direction [`Rigid::fitting`] accepts, mm.
const FIT_MIN_LENGTH: Millimetres = Millimetres::new(1e-9);

/// A rigid transform from frame `From` to frame `To`: a rotation about `From`'s origin,
/// then a translation that puts that origin at [`Rigid::origin`]. No scale.
///
/// With `R(a) = [[cos a, -sin a], [sin a, cos a]]`, a point `p` maps to
/// `R(rotation) . p + origin`; an offset is only rotated. A positive rotation turns
/// `From`'s x axis toward `To`'s +y. The inverse undoes the translation first, then the
/// rotation: `R(-rotation) . (q - origin)`.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Rigid<From: Frame, To: Frame> {
    rotation: Angle,
    // The rotation's cosine and sine, kept with it: a transform is applied far more often
    // than it is made (the simulated aperture applies one about 113 times per reading).
    cos: f64,
    sin: f64,
    origin: Point<To>,
    from: PhantomData<From>,
}

impl<From: Frame, To: Frame> Rigid<From, To> {
    /// The transform rotating by `rotation` and putting `From`'s origin at `origin`.
    #[must_use]
    pub(crate) fn new(rotation: Angle, origin: Point<To>) -> Self {
        Self { rotation, cos: rotation.cos(), sin: rotation.sin(), origin, from: PhantomData }
    }

    /// The transform rotating by `rotation` that puts `from` exactly on `to`: its origin
    /// is `to` less the rotated `from`.
    #[must_use]
    pub(crate) fn placing(rotation: Angle, from: Point<From>, to: Point<To>) -> Self {
        let (cos, sin) = (rotation.cos(), rotation.sin());
        let origin = to - rotate(cos, sin, from.to_offset());
        Self { rotation, cos, sin, origin, from: PhantomData }
    }

    /// The transform whose rotation turns direction `along` of `From` onto direction
    /// `toward` of `To`, placing `from` exactly on `to`. The rotation's sine is
    /// `(along_x toward_y - along_y toward_x) / (|toward| |along|)`, clamped to -1..1.
    /// `None` if either direction is shorter than 1e-9 mm.
    #[must_use]
    pub(crate) fn fitting(
        from: Point<From>,
        along: Offset<From>,
        to: Point<To>,
        toward: Offset<To>,
    ) -> Option<Self> {
        let toward_length_mm = toward.length_mm();
        let along_length_mm = along.length_mm();
        if toward_length_mm < FIT_MIN_LENGTH.get() || along_length_mm < FIT_MIN_LENGTH.get() {
            return None;
        }
        let (toward_x, toward_y) = (toward.x.get(), toward.y.get());
        let (along_x, along_y) = (along.x.get(), along.y.get());
        let sin_angle = ((toward_y * along_x - toward_x * along_y)
            / (toward_length_mm * along_length_mm))
            .clamp(-1.0, 1.0);
        Some(Self::placing(Angle::from_radians(sin_angle.asin()), from, to))
    }

    /// The rotation.
    #[must_use]
    pub(crate) const fn rotation(&self) -> Angle {
        self.rotation
    }

    /// The rotation's cosine.
    #[must_use]
    pub(crate) const fn cos(&self) -> f64 {
        self.cos
    }

    /// The rotation's sine.
    #[must_use]
    pub(crate) const fn sin(&self) -> f64 {
        self.sin
    }

    /// Where `From`'s origin lies in `To`.
    #[must_use]
    pub(crate) const fn origin(&self) -> Point<To> {
        self.origin
    }

    /// The same transform with the origin moved by `by`.
    #[must_use]
    pub(crate) fn shifted(self, by: Offset<To>) -> Self {
        Self { origin: self.origin + by, ..self }
    }

    /// A point of `From` in `To`: rotated, then translated.
    #[must_use]
    pub(crate) fn apply(&self, point: Point<From>) -> Point<To> {
        self.origin + self.apply_offset(point.to_offset())
    }

    /// An offset of `From` in `To`: rotated only, `(x cos - y sin, x sin + y cos)`.
    #[must_use]
    pub(crate) fn apply_offset(&self, offset: Offset<From>) -> Offset<To> {
        rotate(self.cos, self.sin, offset)
    }

    /// A point of `To` back in `From`: its offset from the origin, rotated back.
    #[must_use]
    pub(crate) fn apply_inverse(&self, point: Point<To>) -> Point<From> {
        Point::from_origin(self.apply_inverse_offset(point - self.origin))
    }

    /// An offset of `To` back in `From`: rotated back only.
    #[must_use]
    pub(crate) fn apply_inverse_offset(&self, offset: Offset<To>) -> Offset<From> {
        let Offset { x, y, .. } = offset;
        Offset::from_xy(x * self.cos + y * self.sin, x * -self.sin + y * self.cos)
    }
}

/// `offset` of one frame rotated into another's axes by the rotation with cosine `cos`
/// and sine `sin`: `(x cos - y sin, x sin + y cos)`.
fn rotate<From: Frame, To: Frame>(cos: f64, sin: f64, offset: Offset<From>) -> Offset<To> {
    let Offset { x, y, .. } = offset;
    Offset::from_xy(x * cos - y * sin, x * sin + y * cos)
}

impl<From: Frame, To: Frame> fmt::Debug for Rigid<From, To> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rigid")
            .field("from", &From::NAME)
            .field("to", &To::NAME)
            .field("rotation", &self.rotation)
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Chart = Point<ChartFrame>;
    type Instrument = Point<InstrumentFrame>;

    #[test]
    fn points_and_offsets() {
        let from = Chart::new(-75.0, 160.0);
        let to = Chart::new(75.0, 159.5);
        assert_eq!(to - from, Offset::new(150.0, -0.5));
        assert_eq!(from + (to - from), to);
        assert_eq!(to - (to - from), from);
        assert_eq!(Chart::from_origin(from.to_offset()), from);
        assert_eq!(
            format!("{from:?}"),
            "Point { frame: \"chart\", x: Millimetres(-75.0), y: Millimetres(160.0) }"
        );
    }

    #[test]
    fn a_rigid_transform_and_its_inverse() {
        let rigid = Rigid::<InstrumentFrame, ChartFrame>::new(
            Angle::from_degrees(0.5),
            Chart::new(-128.7, -2.1),
        );
        let point = Instrument::new(54.9, 161.6);
        let (cos, sin) = (rigid.cos(), rigid.sin());
        assert_eq!((cos, sin), (rigid.rotation().cos(), rigid.rotation().sin()));
        // R . p + origin.
        let chart = rigid.apply(point);
        assert_eq!(chart.x.get(), -128.7 + (54.9 * cos - 161.6 * sin));
        assert_eq!(chart.y.get(), -2.1 + (54.9 * sin + 161.6 * cos));
        let back = rigid.apply_inverse(chart);
        assert!((back.x - point.x).abs().get() < 1e-12 && (back.y - point.y).abs().get() < 1e-12);
        // An offset is rotated, not translated.
        let offset = rigid.apply_offset(Offset::new(150.0, 0.0));
        assert_eq!((offset.x.get(), offset.y.get()), (150.0 * cos, 150.0 * sin));
        let back = rigid.apply_inverse_offset(offset);
        assert!((back.x.get() - 150.0).abs() < 1e-12 && back.y.get().abs() < 1e-12);
        // Placing puts the one point exactly on the other; a shift moves the origin.
        let placed = Rigid::<InstrumentFrame, ChartFrame>::placing(rigid.rotation(), point, chart);
        assert!((placed.origin() - rigid.origin()).x.abs().get() < 1e-12);
        let shifted = rigid.shifted(Offset::new(0.25, -0.5));
        assert_eq!(shifted.origin(), Chart::new(-128.7 + 0.25, -2.1 - 0.5));
        assert_eq!(shifted.rotation(), rigid.rotation());
    }

    #[test]
    fn a_fit_turns_one_direction_onto_another() {
        let truth = Rigid::<InstrumentFrame, ChartFrame>::new(
            Angle::from_degrees(0.5),
            Chart::new(-128.7, -2.1),
        );
        let (q1, q2) = (Instrument::new(54.9, 161.6), Instrument::new(205.1, 159.0));
        let (p1, p2) = (truth.apply(q1), truth.apply(q2));
        let fitted = Rigid::fitting(q1, q2 - q1, p1, p2 - p1).unwrap();
        assert!((fitted.rotation().degrees() - 0.5).abs() < 1e-9);
        let landed = fitted.apply(q1) - p1;
        assert!(landed.x.abs().get() < 1e-12 && landed.y.abs().get() < 1e-12);
        assert_eq!(Rigid::fitting(q1, Offset::default(), p1, p2 - p1), None);
        assert_eq!(Rigid::fitting(q1, q2 - q1, p1, Offset::default()), None);
    }
}

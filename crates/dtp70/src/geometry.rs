//! Points and offsets in millimetres, tagged with their frame of reference, and the rigid
//! transforms between frames.
//!
//! Three frames are used, all in mm:
//!
//! - [`InstrumentFrame`]: head X and paper Y, ticks times the scale factors, from the
//!   instrument's (0, 0).
//! - [`ChartFrame`]: x from the sheet's centre line, positive to the right; y from the
//!   leading (top) edge, positive into the sheet. Chart geometry is given in it.
//! - [`PaperFrame`]: the simulated sheet's own, from its left and leading edges.
//!
//! A [`Point`] is a position in one frame, an [`Offset`] a displacement in it; the two
//! frames of a [`Rigid`] transform are part of its type, so a point is converted only by
//! a transform from its own frame. Pure: no I/O.

use std::fmt;
use std::hash::Hash;
use std::marker::PhantomData;
use std::ops::{Add, Sub};

use crate::units::{Angle, Millimetres};

mod sealed {
    pub trait Sealed {}
}

/// A frame of reference. Implemented by [`InstrumentFrame`], [`ChartFrame`] and
/// [`PaperFrame`] only.
pub trait Frame:
    sealed::Sealed + Copy + Eq + Hash + fmt::Debug + Default + Send + Sync + 'static
{
    /// The frame's name, for `Debug`.
    const NAME: &'static str;
}

/// The instrument's frame in mm: head X (across the feed, positive to the right) and
/// paper Y (along the feed, positive into the instrument), each axis's ticks times its
/// mm per tick, from the instrument's (0, 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct InstrumentFrame;

/// The chart's frame: the sheet printed side up and fed top edge first; x in mm from the
/// sheet's centre line, positive to the right (a chart's left half is negative); y in mm
/// from the leading (top) edge, positive into the sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ChartFrame;

/// The simulated sheet's frame: x in mm from the sheet's left edge, y in mm from its
/// leading edge, positive into the sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PaperFrame;

impl sealed::Sealed for InstrumentFrame {}
impl sealed::Sealed for ChartFrame {}
impl sealed::Sealed for PaperFrame {}

impl Frame for InstrumentFrame {
    const NAME: &'static str = "instrument";
}

impl Frame for ChartFrame {
    const NAME: &'static str = "chart";
}

impl Frame for PaperFrame {
    const NAME: &'static str = "paper";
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

/// A rigid transform from frame `From` to frame `To`: a rotation about `From`'s origin,
/// then a translation that puts that origin at [`Rigid::origin`]. No scale.
///
/// With `R(a) = [[cos a, -sin a], [sin a, cos a]]`, a point `p` maps to
/// `R(rotation) . p + origin`; an offset is only rotated. A positive rotation turns
/// `From`'s x axis toward `To`'s +y. The inverse undoes the translation first, then the
/// rotation: `R(-rotation) . (q - origin)`.
#[derive(Clone, Copy, PartialEq)]
pub struct Rigid<From: Frame, To: Frame> {
    rotation: Angle,
    cos: f64,
    sin: f64,
    origin: Point<To>,
    from: PhantomData<From>,
}

impl<From: Frame, To: Frame> Rigid<From, To> {
    /// The transform rotating by `rotation` and putting `From`'s origin at `origin`.
    #[must_use]
    pub fn new(rotation: Angle, origin: Point<To>) -> Self {
        Self { rotation, cos: rotation.cos(), sin: rotation.sin(), origin, from: PhantomData }
    }

    /// The transform rotating by `rotation` that puts `from` exactly on `to`: its origin
    /// is `to` less the rotated `from`.
    #[must_use]
    pub fn placing(rotation: Angle, from: Point<From>, to: Point<To>) -> Self {
        let mut rigid = Self::new(rotation, to);
        rigid.origin = to - rigid.rotate(from.x, from.y);
        rigid
    }

    /// The rotation.
    #[must_use]
    pub const fn rotation(&self) -> Angle {
        self.rotation
    }

    /// Where `From`'s origin lies in `To`.
    #[must_use]
    pub const fn origin(&self) -> Point<To> {
        self.origin
    }

    /// The same transform with the origin moved by `by`.
    #[must_use]
    pub fn shifted(self, by: Offset<To>) -> Self {
        Self { origin: self.origin + by, ..self }
    }

    /// A point of `From` in `To`: rotated, then translated.
    #[must_use]
    pub fn apply(&self, point: Point<From>) -> Point<To> {
        self.origin_plus(self.rotate(point.x, point.y))
    }

    /// An offset of `From` in `To`: rotated only.
    #[must_use]
    pub fn apply_offset(&self, offset: Offset<From>) -> Offset<To> {
        self.rotate(offset.x, offset.y)
    }

    /// A point of `To` back in `From`: its offset from the origin, rotated back.
    #[must_use]
    pub fn apply_inverse(&self, point: Point<To>) -> Point<From> {
        let Offset { x, y, .. } = self.apply_inverse_offset(point - self.origin);
        Point::from_xy(x, y)
    }

    /// An offset of `To` back in `From`: rotated back only.
    #[must_use]
    pub fn apply_inverse_offset(&self, offset: Offset<To>) -> Offset<From> {
        let Offset { x, y, .. } = offset;
        Offset::from_xy(x * self.cos + y * self.sin, x * -self.sin + y * self.cos)
    }

    /// (`x`, `y`) of `From` rotated into `To`'s axes:
    /// `(x cos - y sin, x sin + y cos)`.
    fn rotate(&self, x: Millimetres, y: Millimetres) -> Offset<To> {
        Offset::from_xy(x * self.cos - y * self.sin, x * self.sin + y * self.cos)
    }

    /// The origin moved by a rotated vector: `rotated + origin`, per axis.
    fn origin_plus(&self, rotated: Offset<To>) -> Point<To> {
        Point::from_xy(rotated.x + self.origin.x, rotated.y + self.origin.y)
    }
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
        let (cos, sin) = (rigid.cos, rigid.sin);
        // R . p + origin, in that order.
        let chart = rigid.apply(point);
        assert_eq!(chart.x.get(), 54.9 * cos - 161.6 * sin + -128.7);
        assert_eq!(chart.y.get(), 54.9 * sin + 161.6 * cos + -2.1);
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
}

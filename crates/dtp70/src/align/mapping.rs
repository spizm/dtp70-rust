//! The chart mapping between chart mm and instrument ticks, and its rigid fit. Pure.
//!
//! With `v = (X ticks x SFx, Y ticks x SFy)`, the instrument position in mm
//! ([`InstrumentFrame`]), and `R(a) = [[cos a, -sin a], [sin a, cos a]]`:
//!
//! ```text
//! chart mm = R(rotation) . v + offset
//! ticks    = trunc(R(-rotation) . (chart mm - offset) / SF)
//! ```
//!
//! That is, the scale (ticks to instrument mm) followed by a [`Rigid`] transform from the
//! instrument frame to the chart frame. `offset` is the chart point at instrument (0, 0).
//! A positive rotation turns the instrument X axis toward chart +y: a head move of +1 mm
//! in X is (cos a, sin a) mm on the chart. There is no scale term: `SF` is the only scale.
//! Every conversion to ticks truncates toward zero.

use crate::chart::{ChartOffset, ChartPoint, nominal_centre_line_x};
use crate::error::{AlignmentError, Error};
use crate::geometry::{ChartFrame, InstrumentFrame, Offset, Point, Rigid};
use crate::protocol::command::{Position, TickOffset};
use crate::units::{
    Angle, Axis, Millimetres, ScaleFactors, SubTicks, Ticks, XSubTicks, XTicks, YSubTicks,
};

/// An instrument position in ticks, not truncated: where an edge was found.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct SubTickPosition {
    /// Head X.
    pub x: XSubTicks,
    /// Paper Y.
    pub y: YSubTicks,
}

impl SubTickPosition {
    /// The position with both coordinates truncated toward zero, to whole ticks.
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if a coordinate is not a finite number of ticks.
    pub(crate) fn trunc(self) -> Result<Position, NotFiniteTicks> {
        Ok(Position { x: truncate(self.x)?, y: truncate(self.y)? })
    }
}

impl From<Position> for SubTickPosition {
    fn from(position: Position) -> Self {
        Self { x: position.x.into(), y: position.y.into() }
    }
}

// The scale step between instrument ticks and instrument mm, each axis by its own mm per
// tick: the first half of the mapping, and all of an edge window's conversion. Here and
// not in `units`, which comes before the geometry and the protocol's types.
impl ScaleFactors {
    /// A position in ticks, whole or not, in instrument mm.
    #[must_use]
    pub(crate) fn point_mm(&self, position: SubTickPosition) -> Point<InstrumentFrame> {
        Point::from_xy(self.to_mm(position.x), self.to_mm(position.y))
    }

    /// An instrument point in whole ticks, truncated toward zero.
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if a coordinate is not a finite number of ticks.
    pub(crate) fn whole_position(
        &self,
        point: Point<InstrumentFrame>,
    ) -> Result<Position, NotFiniteTicks> {
        Ok(Position { x: self.whole_ticks(point.x)?, y: self.whole_ticks(point.y)? })
    }

    /// An instrument offset in whole ticks, truncated toward zero.
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if a length is not a finite number of ticks.
    pub(crate) fn whole_offset(
        &self,
        offset: Offset<InstrumentFrame>,
    ) -> Result<TickOffset, NotFiniteTicks> {
        Ok(TickOffset { x: self.whole_ticks(offset.x)?, y: self.whole_ticks(offset.y)? })
    }

    /// A length on axis `A` in whole ticks, truncated toward zero: mm / mm per tick.
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if the length is not a finite number of ticks.
    pub(crate) fn whole_ticks<A: Axis>(
        &self,
        length: Millimetres,
    ) -> Result<Ticks<A>, NotFiniteTicks> {
        truncate(self.to_ticks(length))
    }
}

/// A chart position or length converted to ticks is not a finite number: the mapping or
/// the input is unusable, and nothing may be sent for it.
#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
#[error("a chart position converted to {ticks} ticks")]
pub(crate) struct NotFiniteTicks {
    /// The value converted.
    pub(crate) ticks: f64,
}

impl From<NotFiniteTicks> for Error {
    fn from(_: NotFiniteTicks) -> Self {
        AlignmentError::PositionNotFinite.into()
    }
}

/// Whole ticks from a computed position, truncated toward zero. A finite value beyond the
/// `i32` range saturates: such a move is far beyond the moves' magnitude limit, which
/// refuses it before anything is sent.
///
/// # Errors
///
/// [`NotFiniteTicks`] for NaN or an infinity.
#[expect(clippy::cast_possible_truncation, reason = "a truncating, saturating conversion")]
fn truncate<A: Axis>(ticks: SubTicks<A>) -> Result<Ticks<A>, NotFiniteTicks> {
    let ticks = ticks.get();
    if ticks.is_finite() { Ok(Ticks::new(ticks as i32)) } else { Err(NotFiniteTicks { ticks }) }
}

/// The mapping between chart mm and instrument ticks: the instrument's scale, then a
/// rigid transform (a rotation and a translation) from instrument mm to chart mm. Set to
/// the nominal origin from the plaque, fitted to the marks by the page alignment, and
/// shifted by the corrections before each row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChartMapping {
    rigid: Rigid<InstrumentFrame, ChartFrame>,
    scale: ScaleFactors,
}

impl ChartMapping {
    /// The mapping with chart point `offset` at instrument (0, 0), rotated by `rotation`.
    #[must_use]
    pub(crate) fn new(offset: ChartPoint, rotation: Angle, scale: ScaleFactors) -> Self {
        Self { rigid: Rigid::new(rotation, offset), scale }
    }

    /// The nominal mapping before the alignment, from the white plaque's head X: the
    /// sheet's centre line at the plaque plus 122 mm, the leading edge at Y 0, no
    /// rotation.
    #[must_use]
    pub(crate) fn nominal(plaque_x: XTicks, scale: ScaleFactors) -> Self {
        let offset =
            ChartPoint::from_xy(-nominal_centre_line_x(plaque_x, &scale), Millimetres::new(0.0));
        Self::new(offset, Angle::ZERO, scale)
    }

    /// The chart point at instrument (0, 0).
    #[must_use]
    pub(crate) const fn offset(&self) -> ChartPoint {
        self.rigid.origin()
    }

    /// The rotation: a positive one turns the instrument X axis toward chart +y.
    #[must_use]
    pub(crate) const fn rotation(&self) -> Angle {
        self.rigid.rotation()
    }

    /// The scale the mapping converts with.
    #[must_use]
    pub(crate) const fn scale(&self) -> ScaleFactors {
        self.scale
    }

    /// The same mapping with the offset moved by `by`: a correction.
    #[must_use]
    pub(crate) fn shifted(&self, by: ChartOffset) -> Self {
        Self { rigid: self.rigid.shifted(by), scale: self.scale }
    }

    /// An instrument position to chart coordinates.
    #[must_use]
    pub(crate) fn to_chart(self, point: impl Into<SubTickPosition>) -> ChartPoint {
        self.rigid.apply(self.scale.point_mm(point.into()))
    }

    /// A chart point to the instrument position, truncated toward zero: its offset from
    /// the mapping's origin, rotated back, then scaled.
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if a coordinate is not a finite number of ticks.
    pub(crate) fn to_instrument(self, point: ChartPoint) -> Result<Position, NotFiniteTicks> {
        self.scale.whole_position(self.rigid.apply_inverse(point))
    }

    /// A chart offset to an instrument offset: rotated, not translated, truncated toward
    /// zero.
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if a coordinate is not a finite number of ticks.
    pub(crate) fn chart_offset_to_instrument(
        &self,
        offset: ChartOffset,
    ) -> Result<TickOffset, NotFiniteTicks> {
        self.scale.whole_offset(self.rigid.apply_inverse_offset(offset))
    }

    /// The chart y, at chart x `x`, of the points the head reaches at instrument Y `y`:
    /// the inverse of [`Self::to_instrument`]'s Y for a fixed chart x, not truncated. A
    /// solve across the two frames: x is given on the chart, y on the instrument.
    #[must_use]
    pub(crate) fn chart_y_at_instrument_y(&self, x: Millimetres, y: YSubTicks) -> Millimetres {
        let offset = self.offset();
        offset.y + (self.scale.to_mm(y) + (x - offset.x) * self.rigid.sin()) / self.rigid.cos()
    }

    /// The rigid fit (rotation and translation, no scale) that maps the instrument
    /// points `q1`, `q2` to the chart points `p1`, `p2`: the rotation turns `dv = q2 - q1`
    /// (in mm) onto `du = p2 - p1`, and the translation then puts `q1` exactly on `p1`
    /// ([`Rigid::fitting`]). `None` if either vector is shorter than 1e-9 mm.
    #[must_use]
    pub(crate) fn fit(
        scale: ScaleFactors,
        p1: ChartPoint,
        p2: ChartPoint,
        q1: SubTickPosition,
        q2: SubTickPosition,
    ) -> Option<Self> {
        let du = p2 - p1;
        // Each axis's difference in ticks, then in mm.
        let dv = Offset::from_xy(scale.to_mm(q2.x - q1.x), scale.to_mm(q2.y - q1.y));
        let rigid = Rigid::fitting(scale.point_mm(q1), dv, p1, du)?;
        Some(Self { rigid, scale })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::unit_scale;
    use crate::units::YTicks;

    fn point(x: f64, y: f64) -> SubTickPosition {
        SubTickPosition { x: XSubTicks::new(x), y: YSubTicks::new(y) }
    }

    #[test]
    fn a_position_that_is_not_a_finite_number_is_refused() {
        // NaN truncated to 0 would pass the move guards as a short move: it is an error.
        let scale = unit_scale();
        let mapping = ChartMapping::new(ChartPoint::new(0.0, 0.0), Angle::ZERO, scale);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(mapping.to_instrument(ChartPoint::new(bad, 10.0)).is_err());
            assert!(mapping.chart_offset_to_instrument(ChartOffset::new(1.0, bad)).is_err());
            assert!(scale.whole_offset(Offset::new(bad, 1.0)).is_err());
        }
        let broken = ChartMapping::new(
            ChartPoint::new(0.0, 0.0),
            Angle::from_radians(f64::NAN),
            unit_scale(),
        );
        assert_eq!(
            Error::from(broken.to_instrument(ChartPoint::new(1.0, 1.0)).unwrap_err()),
            Error::Alignment(AlignmentError::PositionNotFinite)
        );
        // A finite value beyond the i32 range saturates, for the magnitude limit to refuse.
        let lengths = scale.whole_offset(Offset::new(1e12, 0.0)).unwrap();
        assert_eq!(lengths.x, XTicks::new(i32::MAX));
    }

    #[test]
    fn the_nominal_mapping_of_the_letter_sheet() {
        // letter-sequence.txt: from the plaque (X 32, Y 274) the top edge scan of the
        // left mark of the calibration sheet starts at chart (-75, 150): MH 187 1146.
        let mapping = ChartMapping::nominal(XTicks::new(32), unit_scale());
        assert!((mapping.offset().x.get() + 130.006).abs() < 0.001);
        let start = mapping.to_instrument(ChartPoint::new(-75.0, 150.0)).unwrap();
        assert_eq!((start.x.get() - 32, start.y.get() - 274), (187, 1146));
        let right = mapping.to_instrument(ChartPoint::new(75.0, 150.0)).unwrap();
        assert_eq!(right.x, XTicks::new(819));
        // The window: 20 mm of Y is 189 ticks.
        let window = mapping.scale().whole_offset(Offset::new(0.0, 20.0));
        assert_eq!(window, Ok(TickOffset { x: XTicks::ZERO, y: YTicks::new(189) }));
        // Truncation is toward zero on both sides.
        let window = mapping.scale().whole_offset(Offset::new(-20.0, 0.0));
        assert_eq!(window.unwrap().x, XTicks::new(-79));
    }

    #[test]
    fn round_trips() {
        let scale = unit_scale();
        let mapping =
            ChartMapping::new(ChartPoint::new(-129.2, -1.4), Angle::from_degrees(0.4), scale);
        for (x, y) in [(500.0, 1400.0), (32.0, 274.0), (-9.0, 2800.0)] {
            let chart =
                mapping.to_chart(SubTickPosition { x: XSubTicks::new(x), y: YSubTicks::new(y) });
            let back = mapping.to_instrument(chart).unwrap();
            // Truncation of a value a rounding error below the whole tick may give one
            // less.
            assert!((f64::from(back.x.get()) - x).abs() <= 1.0, "{back:?}");
            assert!((f64::from(back.y.get()) - y).abs() <= 1.0, "{back:?}");
            // The Y inverse at a fixed chart x.
            let y_mm = mapping.chart_y_at_instrument_y(chart.x, YSubTicks::new(y));
            let yt = mapping
                .chart_offset_to_instrument(ChartPoint::from_xy(chart.x, y_mm) - mapping.offset())
                .unwrap()
                .y;
            assert!((f64::from(yt.get()) - y).abs() <= 1.0);
        }
        // A row toward +X on a positively rotated sheet feeds back: dy = -dx sin a.
        let row = mapping.chart_offset_to_instrument(ChartOffset::new(150.0, 0.0)).unwrap();
        assert!(row.x.get() > 0 && row.y.get() < 0);
    }

    #[test]
    fn sub_tick_positions_truncate_toward_zero_to_positions() {
        let position = point(418.54, -0.5).trunc().unwrap();
        assert_eq!(position, Position { x: XTicks::new(418), y: YTicks::new(0) });
        assert_eq!(SubTickPosition::from(position), point(418.0, 0.0));
        assert_eq!(point(-9.9, 274.0).trunc().unwrap().x, XTicks::new(-9));
        assert!(point(f64::NAN, 0.0).trunc().is_err());
        assert!(point(0.0, f64::INFINITY).trunc().is_err());
    }

    #[test]
    fn the_y_inverse_is_exact() {
        // The inverse of to_instrument's Y, at 0.5 degrees.
        let mapping = ChartMapping::new(
            ChartPoint::new(-100.0, -28.0),
            Angle::from_degrees(0.5),
            unit_scale(),
        );
        for x in [-100.0, -50.0, 0.0, 50.0, 100.0] {
            let y =
                mapping.chart_y_at_instrument_y(Millimetres::new(x), YSubTicks::new(1000.0)).get();
            let (sin, cos) = (mapping.rotation().sin(), mapping.rotation().cos());
            let yt = (-sin * (x - mapping.offset().x.get()) + cos * (y - mapping.offset().y.get()))
                / unit_scale().y_mm_per_tick();
            assert!((yt - 1000.0).abs() < 1e-9);
        }
    }

    #[test]
    fn the_fit_recovers_a_rotation_and_translation() {
        let scale = unit_scale();
        let truth =
            ChartMapping::new(ChartPoint::new(-128.7, -2.1), Angle::from_degrees(0.5), scale);
        // Two instrument points and where the truth maps them.
        let q1 = point(219.4, 1531.2);
        let q2 = point(819.9, 1505.7);
        let p1 = truth.to_chart(q1);
        let p2 = truth.to_chart(q2);
        let fitted = ChartMapping::fit(scale, p1, p2, q1, q2).unwrap();
        assert!((fitted.rotation().degrees() - 0.5).abs() < 1e-9);
        assert!((fitted.offset().x.get() + 128.7).abs() < 1e-9);
        assert!((fitted.offset().y.get() + 2.1).abs() < 1e-9);
        // q1 lands exactly on p1.
        let back = fitted.to_chart(q1);
        assert!((back.x.get() - p1.x.get()).abs() < 1e-12);
        assert!((back.y.get() - p1.y.get()).abs() < 1e-12);
        // A zero-length vector fails.
        assert_eq!(ChartMapping::fit(scale, p1, p1, q1, q2), None);
        assert_eq!(ChartMapping::fit(scale, p1, p2, q1, q1), None);
        // Shifts add to the offset and keep the rotation.
        let shifted = fitted.shifted(ChartOffset::new(0.25, -0.5));
        assert!((shifted.offset().x.get() - fitted.offset().x.get() - 0.25).abs() < 1e-12);
        assert_eq!(shifted.rotation(), fitted.rotation());
    }

    #[test]
    fn the_fit_at_the_marks_of_a_level_sheet() {
        // Marks 150 mm apart on the top line found at the same Y: no rotation, and the
        // translation puts the left one on its chart point.
        let scale = unit_scale();
        let fitted = ChartMapping::fit(
            scale,
            ChartPoint::new(-75.0, 160.0),
            ChartPoint::new(75.0, 160.0),
            point(219.0, 1529.25),
            point(819.0, 1529.25),
        )
        .unwrap();
        assert_eq!(fitted.rotation(), Angle::ZERO);
        assert!((fitted.offset().x.get() - (-75.0 - 219.0 * scale.x_mm_per_tick())).abs() < 1e-12);
        assert!(
            (fitted.offset().y.get() - (160.0 - 1529.25 * scale.y_mm_per_tick())).abs() < 1e-12
        );
    }
}

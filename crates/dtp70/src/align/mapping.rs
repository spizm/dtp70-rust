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
use crate::protocol::command::Position;
use crate::units::{
    Angle, Axis, Millimetres, ScaleFactors, SubTicks, Ticks, XSubTicks, XTicks, YSubTicks, YTicks,
};

/// Shortest vector the rigid fit accepts, mm.
const FIT_MIN_LENGTH_MM: f64 = 1e-9;

/// An instrument position in ticks, not truncated: where an edge was found.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct InstrumentPoint {
    /// Head X.
    pub x: XSubTicks,
    /// Paper Y.
    pub y: YSubTicks,
}

impl InstrumentPoint {
    /// The point with both coordinates truncated toward zero, to whole ticks.
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if a coordinate is not a finite number of ticks.
    pub(crate) fn trunc(self) -> Result<Position, NotFiniteTicks> {
        Ok(Position { x: truncate(self.x)?, y: truncate(self.y)? })
    }

    /// The point in instrument mm: each axis's ticks times its mm per tick.
    #[must_use]
    fn in_mm(self, scale: &ScaleFactors) -> Point<InstrumentFrame> {
        Point::from_xy(scale.to_mm(self.x), scale.to_mm(self.y))
    }
}

impl From<Position> for InstrumentPoint {
    fn from(position: Position) -> Self {
        Self { x: position.x.into(), y: position.y.into() }
    }
}

/// A displacement of the head and the paper in whole ticks: a row's travel, an edge
/// window's length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct TickOffset {
    /// Head X.
    pub x: XTicks,
    /// Paper Y.
    pub y: YTicks,
}

impl TickOffset {
    /// Instrument mm in ticks, truncated toward zero: each axis divided by its mm per
    /// tick.
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if a length is not a finite number of ticks.
    fn from_mm(
        x: Millimetres,
        y: Millimetres,
        scale: &ScaleFactors,
    ) -> Result<Self, NotFiniteTicks> {
        Ok(Self { x: truncate(scale.to_ticks(x))?, y: truncate(scale.to_ticks(y))? })
    }

    /// Chart lengths scaled to ticks on each axis on its own, truncated toward zero: the
    /// lengths of an edge window, which the mapping neither rotates nor translates.
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if a length is not a finite number of ticks.
    pub(crate) fn scaled_per_axis(
        lengths: ChartOffset,
        scale: &ScaleFactors,
    ) -> Result<Self, NotFiniteTicks> {
        Self::from_mm(lengths.x, lengths.y, scale)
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
    pub(crate) fn to_chart(self, point: impl Into<InstrumentPoint>) -> ChartPoint {
        self.rigid.apply(point.into().in_mm(&self.scale))
    }

    /// A chart point to the instrument position, truncated toward zero: its offset from
    /// the mapping's origin, rotated back.
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if a coordinate is not a finite number of ticks.
    pub(crate) fn to_instrument(self, point: ChartPoint) -> Result<Position, NotFiniteTicks> {
        let Point { x, y, .. } = self.rigid.apply_inverse(point);
        let TickOffset { x, y } = TickOffset::from_mm(x, y, &self.scale)?;
        Ok(Position { x, y })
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
        let Offset { x, y, .. } = self.rigid.apply_inverse_offset(offset);
        TickOffset::from_mm(x, y, &self.scale)
    }

    /// The chart y, at chart x `x`, of the points the head reaches at instrument Y `y`:
    /// the inverse of [`Self::to_instrument`]'s Y for a fixed chart x, not truncated. A
    /// solve across the two frames: x is given on the chart, y on the instrument.
    #[must_use]
    pub(crate) fn chart_y_at_instrument_y(&self, x: Millimetres, y: YSubTicks) -> Millimetres {
        let offset = self.offset();
        let rotation = self.rotation();
        offset.y + (self.scale.to_mm(y) + (x - offset.x) * rotation.sin()) / rotation.cos()
    }

    /// The rigid fit (rotation and translation, no scale) that maps the instrument
    /// points `q1`, `q2` to the chart points `p1`, `p2`. With `du = p2 - p1` and
    /// `dv = q2 - q1` in mm, the rotation is the angle from `dv` to `du`, its sine
    /// `(dv_x du_y - dv_y du_x) / (|du| |dv|)` clamped to -1..1; the translation then puts
    /// `q1` exactly on `p1`. `None` if either vector is shorter than 1e-9 mm.
    #[must_use]
    #[expect(clippy::similar_names, reason = "the x and y of one quantity")]
    pub(crate) fn fit(
        scale: ScaleFactors,
        p1: ChartPoint,
        p2: ChartPoint,
        q1: InstrumentPoint,
        q2: InstrumentPoint,
    ) -> Option<Self> {
        let chart_dx_mm = (p2.x - p1.x).get();
        let chart_dy_mm = (p2.y - p1.y).get();
        let instrument_dx_mm = scale.to_mm(q2.x - q1.x).get();
        let instrument_dy_mm = scale.to_mm(q2.y - q1.y).get();
        let chart_length_mm = (chart_dx_mm * chart_dx_mm + chart_dy_mm * chart_dy_mm).sqrt();
        let instrument_length_mm =
            (instrument_dx_mm * instrument_dx_mm + instrument_dy_mm * instrument_dy_mm).sqrt();
        if chart_length_mm < FIT_MIN_LENGTH_MM || instrument_length_mm < FIT_MIN_LENGTH_MM {
            return None;
        }

        let sin_angle = ((chart_dy_mm * instrument_dx_mm - chart_dx_mm * instrument_dy_mm)
            / (chart_length_mm * instrument_length_mm))
            .clamp(-1.0, 1.0);
        let rotation = Angle::from_radians(sin_angle.asin());
        Some(Self { rigid: Rigid::placing(rotation, q1.in_mm(&scale), p1), scale })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::unit_scale;

    fn point(x: f64, y: f64) -> InstrumentPoint {
        InstrumentPoint { x: XSubTicks::new(x), y: YSubTicks::new(y) }
    }

    #[test]
    fn a_position_that_is_not_a_finite_number_is_refused() {
        // NaN truncated to 0 would pass the move guards as a short move: it is an error.
        let scale = unit_scale();
        let mapping = ChartMapping::new(ChartPoint::new(0.0, 0.0), Angle::ZERO, scale);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(mapping.to_instrument(ChartPoint::new(bad, 10.0)).is_err());
            assert!(mapping.chart_offset_to_instrument(ChartOffset::new(1.0, bad)).is_err());
            assert!(TickOffset::scaled_per_axis(ChartOffset::new(bad, 1.0), &scale).is_err());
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
        let lengths = TickOffset::scaled_per_axis(ChartOffset::new(1e12, 0.0), &scale).unwrap();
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
        let window = TickOffset::scaled_per_axis(ChartOffset::new(0.0, 20.0), &mapping.scale());
        assert_eq!(window, Ok(TickOffset { x: XTicks::ZERO, y: YTicks::new(189) }));
        // Truncation is toward zero on both sides.
        let window = TickOffset::scaled_per_axis(ChartOffset::new(-20.0, 0.0), &mapping.scale());
        assert_eq!(window.unwrap().x, XTicks::new(-79));
    }

    #[test]
    fn round_trips() {
        let scale = unit_scale();
        let mapping =
            ChartMapping::new(ChartPoint::new(-129.2, -1.4), Angle::from_degrees(0.4), scale);
        for (x, y) in [(500.0, 1400.0), (32.0, 274.0), (-9.0, 2800.0)] {
            let chart =
                mapping.to_chart(InstrumentPoint { x: XSubTicks::new(x), y: YSubTicks::new(y) });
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
    fn instrument_points_truncate_toward_zero_to_positions() {
        let position = point(418.54, -0.5).trunc().unwrap();
        assert_eq!(position, Position { x: XTicks::new(418), y: YTicks::new(0) });
        assert_eq!(InstrumentPoint::from(position), point(418.0, 0.0));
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

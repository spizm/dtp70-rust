//! The chart mapping between chart mm and instrument ticks, and its rigid fit. Pure.
//!
//! With `v = (X ticks x SFx, Y ticks x SFy)`, the instrument position in mm, and
//! `R(a) = [[cos a, -sin a], [sin a, cos a]]`:
//!
//! ```text
//! chart mm = R(rotation) . v + offset
//! ticks    = trunc(R(-rotation) . (chart mm - offset) / SF)
//! ```
//!
//! `offset` is the chart point at instrument (0, 0). A positive rotation turns the
//! instrument X axis toward chart +y: a head move of +1 mm in X is (cos a, sin a) mm on
//! the chart. There is no scale term: `SF` is the only scale. Every conversion to ticks
//! truncates toward zero.

use crate::chart::{ChartPoint, nominal_centre_line_x};
use crate::error::{AlignmentError, Error};
use crate::protocol::command::Position;
use crate::units::{Millimetres, ScaleFactors, XTicks, YTicks};

/// Shortest vector the rigid fit accepts, mm.
const FIT_MIN_LENGTH_MM: f64 = 1e-9;

/// Degrees in a half turn, for radians to degrees.
const DEGREES_PER_HALF_TURN: f64 = 180.0;

/// An instrument position in ticks, not truncated: where an edge was found.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct InstrumentPoint {
    /// Head X, ticks.
    pub x_ticks: f64,
    /// Paper Y, ticks.
    pub y_ticks: f64,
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

/// Whole ticks from a computed `f64`, truncated toward zero. A finite value beyond the
/// `i32` range saturates: such a move is far beyond the moves' magnitude limit, which
/// refuses it before anything is sent.
///
/// # Errors
///
/// [`NotFiniteTicks`] for NaN or an infinity.
#[expect(clippy::cast_possible_truncation, reason = "a truncating, saturating conversion")]
fn truncate(ticks: f64) -> Result<i32, NotFiniteTicks> {
    if ticks.is_finite() { Ok(ticks as i32) } else { Err(NotFiniteTicks { ticks }) }
}

/// The mapping between chart mm and instrument ticks: a rotation and a translation, with
/// the instrument's scale. Set to the nominal origin from the plaque, fitted to the marks
/// by the page alignment, and shifted by the corrections before each row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChartMapping {
    offset_x_mm: f64,
    offset_y_mm: f64,
    rotation_rad: f64,
    cos_rotation: f64,
    sin_rotation: f64,
    scale: ScaleFactors,
}

impl ChartMapping {
    /// The mapping with chart point `offset` at instrument (0, 0), rotated by
    /// `rotation_rad`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn new(offset: ChartPoint, rotation_rad: f64, scale: ScaleFactors) -> Self {
        Self::from_parts(offset.x.get(), offset.y.get(), rotation_rad, scale)
    }

    #[expect(clippy::similar_names, reason = "the x and y of one quantity")]
    fn from_parts(
        offset_x_mm: f64,
        offset_y_mm: f64,
        rotation_rad: f64,
        scale: ScaleFactors,
    ) -> Self {
        Self {
            offset_x_mm,
            offset_y_mm,
            rotation_rad,
            cos_rotation: rotation_rad.cos(),
            sin_rotation: rotation_rad.sin(),
            scale,
        }
    }

    /// The nominal mapping before the alignment, from the white plaque's head X: the
    /// sheet's centre line at the plaque plus 122 mm, the leading edge at Y 0, no
    /// rotation.
    #[must_use]
    pub(crate) fn nominal(plaque_x: XTicks, scale: ScaleFactors) -> Self {
        Self::from_parts(-nominal_centre_line_x(plaque_x, &scale).get(), 0.0, 0.0, scale)
    }

    /// The chart point at instrument (0, 0).
    #[must_use]
    pub(crate) const fn offset(&self) -> ChartPoint {
        ChartPoint { x: Millimetres::new(self.offset_x_mm), y: Millimetres::new(self.offset_y_mm) }
    }

    /// The rotation, radians.
    #[cfg(test)]
    #[must_use]
    const fn rotation_rad(&self) -> f64 {
        self.rotation_rad
    }

    /// The rotation, degrees.
    #[must_use]
    pub(crate) fn rotation_deg(&self) -> f64 {
        self.rotation_rad * DEGREES_PER_HALF_TURN / std::f64::consts::PI
    }

    /// The scale the mapping converts with.
    #[must_use]
    pub(crate) const fn scale(&self) -> ScaleFactors {
        self.scale
    }

    /// The same mapping with the offset moved by (`dx`, `dy`): a correction.
    #[must_use]
    pub(crate) fn shifted(&self, dx: Millimetres, dy: Millimetres) -> Self {
        Self::from_parts(
            self.offset_x_mm + dx.get(),
            self.offset_y_mm + dy.get(),
            self.rotation_rad,
            self.scale,
        )
    }

    /// An instrument position to chart coordinates.
    #[must_use]
    #[expect(clippy::similar_names, reason = "the x and y of one quantity")]
    pub(crate) fn instrument_to_chart(&self, point: InstrumentPoint) -> ChartPoint {
        let instrument_x_mm = point.x_ticks * self.scale.x_mm_per_tick();
        let instrument_y_mm = point.y_ticks * self.scale.y_mm_per_tick();
        ChartPoint::new(
            self.cos_rotation * instrument_x_mm - self.sin_rotation * instrument_y_mm
                + self.offset_x_mm,
            self.sin_rotation * instrument_x_mm
                + self.cos_rotation * instrument_y_mm
                + self.offset_y_mm,
        )
    }

    /// A chart point to the instrument position, truncated toward zero: its offset from
    /// the mapping's origin, rotated ([`Self::chart_offset_to_instrument`]).
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if a coordinate is not a finite number of ticks.
    pub(crate) fn chart_to_instrument(
        &self,
        point: ChartPoint,
    ) -> Result<Position, NotFiniteTicks> {
        let (x, y) = self.chart_offset_to_instrument(
            Millimetres::new(point.x.get() - self.offset_x_mm),
            Millimetres::new(point.y.get() - self.offset_y_mm),
        )?;
        Ok(Position { x, y })
    }

    /// A chart offset to an instrument offset: rotated, not translated, truncated toward
    /// zero.
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if a coordinate is not a finite number of ticks.
    #[expect(clippy::similar_names, reason = "the x and y of one quantity")]
    pub(crate) fn chart_offset_to_instrument(
        &self,
        dx: Millimetres,
        dy: Millimetres,
    ) -> Result<(XTicks, YTicks), NotFiniteTicks> {
        let (dx_mm, dy_mm) = (dx.get(), dy.get());
        Ok((
            XTicks::new(truncate(
                (self.cos_rotation * dx_mm + self.sin_rotation * dy_mm)
                    / self.scale.x_mm_per_tick(),
            )?),
            YTicks::new(truncate(
                (-self.sin_rotation * dx_mm + self.cos_rotation * dy_mm)
                    / self.scale.y_mm_per_tick(),
            )?),
        ))
    }

    /// Chart lengths to ticks per axis: not rotated or translated, truncated toward zero.
    ///
    /// # Errors
    ///
    /// [`NotFiniteTicks`] if a length is not a finite number of ticks.
    pub(crate) fn chart_length_to_ticks(
        &self,
        dx: Millimetres,
        dy: Millimetres,
    ) -> Result<(XTicks, YTicks), NotFiniteTicks> {
        Ok((
            XTicks::new(truncate(dx.get() / self.scale.x_mm_per_tick())?),
            YTicks::new(truncate(dy.get() / self.scale.y_mm_per_tick())?),
        ))
    }

    /// The chart y, at chart x `x`, of the points the head reaches at instrument Y
    /// `y_ticks`: the inverse of [`Self::chart_to_instrument`]'s Y for a fixed chart x,
    /// not truncated.
    #[must_use]
    pub(crate) fn chart_y_at_instrument_y(&self, x: Millimetres, y_ticks: f64) -> Millimetres {
        Millimetres::new(
            self.offset_y_mm
                + (y_ticks * self.scale.y_mm_per_tick()
                    + self.sin_rotation * (x.get() - self.offset_x_mm))
                    / self.cos_rotation,
        )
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
        let chart_dx_mm = p2.x.get() - p1.x.get();
        let chart_dy_mm = p2.y.get() - p1.y.get();
        let instrument_dx_mm = (q2.x_ticks - q1.x_ticks) * scale.x_mm_per_tick();
        let instrument_dy_mm = (q2.y_ticks - q1.y_ticks) * scale.y_mm_per_tick();
        let chart_length_mm = (chart_dx_mm * chart_dx_mm + chart_dy_mm * chart_dy_mm).sqrt();
        let instrument_length_mm =
            (instrument_dx_mm * instrument_dx_mm + instrument_dy_mm * instrument_dy_mm).sqrt();
        if chart_length_mm < FIT_MIN_LENGTH_MM || instrument_length_mm < FIT_MIN_LENGTH_MM {
            return None;
        }

        let sin_angle = ((chart_dy_mm * instrument_dx_mm - chart_dx_mm * instrument_dy_mm)
            / (chart_length_mm * instrument_length_mm))
            .clamp(-1.0, 1.0);
        let angle_rad = sin_angle.asin();
        let rotation = Self::from_parts(0.0, 0.0, angle_rad, scale);

        let instrument_x1_mm = q1.x_ticks * scale.x_mm_per_tick();
        let instrument_y1_mm = q1.y_ticks * scale.y_mm_per_tick();
        Some(Self::from_parts(
            p1.x.get()
                - (rotation.cos_rotation * instrument_x1_mm
                    - rotation.sin_rotation * instrument_y1_mm),
            p1.y.get()
                - (rotation.sin_rotation * instrument_x1_mm
                    + rotation.cos_rotation * instrument_y1_mm),
            angle_rad,
            scale,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::unit_scale;

    #[test]
    fn a_position_that_is_not_a_finite_number_is_refused() {
        // NaN truncated to 0 would pass the move guards as a short move: it is an error.
        let mapping = ChartMapping::new(ChartPoint::new(0.0, 0.0), 0.0, unit_scale());
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(mapping.chart_to_instrument(ChartPoint::new(bad, 10.0)).is_err());
            assert!(
                mapping
                    .chart_offset_to_instrument(Millimetres::new(1.0), Millimetres::new(bad))
                    .is_err()
            );
            assert!(
                mapping
                    .chart_length_to_ticks(Millimetres::new(bad), Millimetres::new(1.0))
                    .is_err()
            );
        }
        let broken = ChartMapping::new(ChartPoint::new(0.0, 0.0), f64::NAN, unit_scale());
        assert_eq!(
            Error::from(broken.chart_to_instrument(ChartPoint::new(1.0, 1.0)).unwrap_err()),
            Error::Alignment(AlignmentError::PositionNotFinite)
        );
        // A finite value beyond the i32 range saturates, for the magnitude limit to refuse.
        let (dx, _) =
            mapping.chart_length_to_ticks(Millimetres::new(1e12), Millimetres::new(0.0)).unwrap();
        assert_eq!(dx, XTicks::new(i32::MAX));
    }

    #[test]
    fn the_nominal_mapping_of_the_letter_sheet() {
        // letter-sequence.txt: from the plaque (X 32, Y 274) the top edge scan of the
        // left mark of the calibration sheet starts at chart (-75, 150): MH 187 1146.
        let mapping = ChartMapping::nominal(XTicks::new(32), unit_scale());
        assert!((mapping.offset().x.get() + 130.006).abs() < 0.001);
        let start = mapping.chart_to_instrument(ChartPoint::new(-75.0, 150.0)).unwrap();
        assert_eq!((start.x.get() - 32, start.y.get() - 274), (187, 1146));
        let right = mapping.chart_to_instrument(ChartPoint::new(75.0, 150.0)).unwrap();
        assert_eq!(right.x, XTicks::new(819));
        // The window: 20 mm of Y is 189 ticks.
        let (dx, dy) =
            mapping.chart_length_to_ticks(Millimetres::new(0.0), Millimetres::new(20.0)).unwrap();
        assert_eq!((dx, dy), (XTicks::ZERO, YTicks::new(189)));
        // Truncation is toward zero on both sides.
        let (dx, _) =
            mapping.chart_length_to_ticks(Millimetres::new(-20.0), Millimetres::new(0.0)).unwrap();
        assert_eq!(dx, XTicks::new(-79));
    }

    #[test]
    fn round_trips() {
        let scale = unit_scale();
        let mapping = ChartMapping::new(ChartPoint::new(-129.2, -1.4), 0.4_f64.to_radians(), scale);
        for (x, y) in [(500.0, 1400.0), (32.0, 274.0), (-9.0, 2800.0)] {
            let chart = mapping.instrument_to_chart(InstrumentPoint { x_ticks: x, y_ticks: y });
            let back = mapping.chart_to_instrument(chart).unwrap();
            // Truncation of a value a rounding error below the whole tick may give one
            // less.
            assert!((f64::from(back.x.get()) - x).abs() <= 1.0, "{back:?}");
            assert!((f64::from(back.y.get()) - y).abs() <= 1.0, "{back:?}");
            // The Y inverse at a fixed chart x.
            let y_mm = mapping.chart_y_at_instrument_y(chart.x, y);
            let (_, yt) = mapping
                .chart_offset_to_instrument(
                    Millimetres::new(chart.x.get() - mapping.offset().x.get()),
                    Millimetres::new(y_mm.get() - mapping.offset().y.get()),
                )
                .unwrap();
            assert!((f64::from(yt.get()) - y).abs() <= 1.0);
        }
        // A row toward +X on a positively rotated sheet feeds back: dy = -dx sin a.
        let (dx, dy) = mapping
            .chart_offset_to_instrument(Millimetres::new(150.0), Millimetres::new(0.0))
            .unwrap();
        assert!(dx.get() > 0 && dy.get() < 0);
    }

    #[test]
    fn the_y_inverse_is_exact() {
        // The inverse of chart_to_instrument's Y, at 0.5 degrees.
        let mapping =
            ChartMapping::new(ChartPoint::new(-100.0, -28.0), 0.5_f64.to_radians(), unit_scale());
        for x in [-100.0, -50.0, 0.0, 50.0, 100.0] {
            let y = mapping.chart_y_at_instrument_y(Millimetres::new(x), 1000.0).get();
            let yt = (-mapping.sin_rotation * (x - mapping.offset_x_mm)
                + mapping.cos_rotation * (y - mapping.offset_y_mm))
                / unit_scale().y_mm_per_tick();
            assert!((yt - 1000.0).abs() < 1e-9);
        }
    }

    #[test]
    fn the_fit_recovers_a_rotation_and_translation() {
        let scale = unit_scale();
        let truth = ChartMapping::new(ChartPoint::new(-128.7, -2.1), 0.5_f64.to_radians(), scale);
        // Two instrument points and where the truth maps them.
        let q1 = InstrumentPoint { x_ticks: 219.4, y_ticks: 1531.2 };
        let q2 = InstrumentPoint { x_ticks: 819.9, y_ticks: 1505.7 };
        let p1 = truth.instrument_to_chart(q1);
        let p2 = truth.instrument_to_chart(q2);
        let fitted = ChartMapping::fit(scale, p1, p2, q1, q2).unwrap();
        assert!((fitted.rotation_deg() - 0.5).abs() < 1e-9);
        assert!((fitted.offset().x.get() + 128.7).abs() < 1e-9);
        assert!((fitted.offset().y.get() + 2.1).abs() < 1e-9);
        // q1 lands exactly on p1.
        let back = fitted.instrument_to_chart(q1);
        assert!((back.x.get() - p1.x.get()).abs() < 1e-12);
        assert!((back.y.get() - p1.y.get()).abs() < 1e-12);
        // A zero-length vector fails.
        assert_eq!(ChartMapping::fit(scale, p1, p1, q1, q2), None);
        assert_eq!(ChartMapping::fit(scale, p1, p2, q1, q1), None);
        // Shifts add to the offset and keep the rotation.
        let shifted = fitted.shifted(Millimetres::new(0.25), Millimetres::new(-0.5));
        assert!((shifted.offset().x.get() - fitted.offset().x.get() - 0.25).abs() < 1e-12);
        assert_eq!(shifted.rotation_rad(), fitted.rotation_rad());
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
            InstrumentPoint { x_ticks: 219.0, y_ticks: 1529.25 },
            InstrumentPoint { x_ticks: 819.0, y_ticks: 1529.25 },
        )
        .unwrap();
        assert_eq!(fitted.rotation_rad(), 0.0);
        assert!((fitted.offset().x.get() - (-75.0 - 219.0 * scale.x_mm_per_tick())).abs() < 1e-12);
        assert!(
            (fitted.offset().y.get() - (160.0 - 1529.25 * scale.y_mm_per_tick())).abs() < 1e-12
        );
    }
}

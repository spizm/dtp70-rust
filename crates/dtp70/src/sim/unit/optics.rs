//! The lamp and the optics: the lamp's state, timer, drift and usage, the lamp at a
//! stream's start, what the measuring spot sees on the sheet or at a fixed location, and
//! the counts that makes.

use std::time::Duration;

use crate::chart::APERTURE;
use crate::geometry::{InstrumentFrame, Offset, Point};
use crate::protocol::command::Location;
use crate::sim::sheet::{Reflectance, Sheet};
use crate::sim::wire::TOKEN_LAMP_OFF;
use crate::spectral::PerBand;
use crate::units::Band;

use super::{HeadPosition, Unit};

/// Half the side of the measuring spot's sampling grid, in steps: points at
/// (i x r / 6, j x r / 6) mm from the centre, `r` the spot's radius (half of
/// [`APERTURE`], 1.6 mm), -6 <= i, j <= 6, within a circle of 6 steps. The spot is the
/// instrument's, without the margin the driver adds to it. The offsets are computed as
/// `i * r / 6.0`, in that order: another order moves counts by a last bit, and with them
/// the snapshot `tests/fixtures/letter-replay.txt`.
const APERTURE_STEPS: i32 = 6;

impl Unit {
    // -----------------------------------------------------------------------------------
    // The lamp

    pub(super) fn switch_lamp(&mut self, on: bool, at: Duration) {
        if self.lamp.on {
            self.lamp.on_time =
                self.lamp.on_time.saturating_add(at.saturating_sub(self.lamp.changed_at));
        }
        self.lamp.on = on;
        self.lamp.changed_at = at;
    }

    /// The lamp goes off (its timer restarts even if it was off already).
    pub(super) fn switch_lamp_off(&mut self, at: Duration) {
        self.switch_lamp(false, at);
    }

    /// Seconds since the lamp last changed state, at `at`.
    pub(super) fn lamp_seconds(&self, at: Duration) -> f64 {
        at.saturating_sub(self.lamp.changed_at).as_secs_f64()
    }

    /// The lamp's light left at `at`, as a fraction of a fresh lamp's.
    pub(super) fn lamp_drift(&self, at: Duration) -> f64 {
        1.0 - self.optics.lamp_drift_per_second * self.lamp_seconds(at)
    }

    /// Whole seconds of lamp-on time by `at`, for `GG`.
    pub(super) fn lamp_usage(&self, at: Duration) -> u32 {
        let mut on_time = self.lamp.on_time;
        if self.lamp.on {
            on_time = on_time.saturating_add(at.saturating_sub(self.lamp.changed_at));
        }
        let usage = self.constants.lamp_usage.saturating_add(on_time);
        u32::try_from(usage.as_secs()).unwrap_or(u32::MAX)
    }

    /// The lamp at a stream's start, `at`: `LM 1` lights it (an `AS` lights it whatever
    /// `LM`), `LM 0` puts it out for a `CS` or `MS`. Returns the events to send before
    /// the stream and when its data starts.
    pub(super) fn lamp_for_stream(
        &mut self,
        at: Duration,
        lights_whatever_mode: bool,
    ) -> (Vec<u8>, Duration) {
        if !self.lamp.on && (self.lamp_mode == 1 || lights_whatever_mode) {
            self.switch_lamp(true, at);
            return (Vec::new(), at.saturating_add(self.timing.lamp_lighting));
        }
        if self.lamp.on && self.lamp_mode == 0 && !lights_whatever_mode {
            self.switch_lamp_off(at);
            return (vec![TOKEN_LAMP_OFF], at);
        }
        (Vec::new(), at)
    }

    // -----------------------------------------------------------------------------------
    // Optics

    /// The instrument point at head position `head`: each axis's ticks times the
    /// simulated mechanism's mm per tick.
    pub(super) fn head_point(&self, head: HeadPosition) -> Point<InstrumentFrame> {
        Point::new(
            f64::from(head.x) * self.mechanics.x_mm_per_tick,
            f64::from(head.y) * self.mechanics.y_mm_per_tick,
        )
    }

    /// The mean reflectance under the measuring spot centred at head position `head`.
    pub(super) fn aperture(&self, head: HeadPosition) -> Reflectance {
        let view = self.gripped_sheet().map(Sheet::view);
        let centre = self.head_point(head);
        let beyond = self.optics.beyond_sheet;
        let radius_mm = (APERTURE * 0.5).get();
        let steps = f64::from(APERTURE_STEPS);
        // Each band's sum is taken over the sample points in this order, from 0.
        let mut sums = PerBand::<f64>::default();
        let mut points = 0_u32;
        for i in -APERTURE_STEPS..=APERTURE_STEPS {
            for j in -APERTURE_STEPS..=APERTURE_STEPS {
                if i * i + j * j > APERTURE_STEPS * APERTURE_STEPS {
                    continue;
                }
                points += 1;
                // What the sample point sees: a surface of the sheet, nothing without one.
                if let Some(view) = view {
                    let sample = centre
                        + Offset::new(
                            f64::from(i) * radius_mm / steps,
                            f64::from(j) * radius_mm / steps,
                        );
                    let surface = view.surface(view.paper_point(sample));
                    for band in Band::ALL {
                        sums[band] += view.reflectance(surface, band, beyond);
                    }
                } else {
                    for band in Band::ALL {
                        sums[band] += beyond;
                    }
                }
            }
        }
        let points = f64::from(points);
        sums.map(|sum| sum / points)
    }

    /// The reflectance a reading sees in every band at head position `head`: a fixed
    /// location's own, else the sheet's under the measuring spot.
    pub(super) fn seen(&self, head: HeadPosition) -> Reflectance {
        match self.location {
            Some(Location::DarkReference) => {
                PerBand::new([self.optics.dark_reference; Band::COUNT])
            }
            Some(Location::Plaque) => self.optics.plaque,
            Some(Location::Backer) => PerBand::new([self.optics.backer; Band::COUNT]),
            Some(Location::Park | Location::OpticsCleaning) | None => self.aperture(head),
        }
    }

    /// Counts of a band seeing reflectance `reflectance` at `at`.
    pub(super) fn counts(&self, reflectance: f64, band: Band, at: Duration) -> f64 {
        let lit = if self.lamp.on { self.lamp_drift(at) } else { 0.0 };
        let dark = self.optics.dark_counts;
        let white = self.optics.white_counts[band];
        let plaque = self.optics.plaque[band];
        dark + lit * reflectance / plaque * (white - dark)
    }
}

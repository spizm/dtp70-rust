//! The lamp and the optics: the lamp's state, timer, drift and usage, the lamp at a
//! stream's start, what the aperture sees on the sheet or at a fixed location, and the
//! counts that makes.

use std::time::Duration;

use crate::protocol::command::Location;
use crate::sim::sheet::{Reflectance, Sheet};
use crate::sim::wire::TOKEN_LAMP_OFF;
use crate::spectral::PerBand;
use crate::units::Band;

use super::Unit;

/// Half the side of the measuring aperture's sampling grid, in steps: points at
/// (i x 1.7 / 6, j x 1.7 / 6) mm from the centre, -6 <= i, j <= 6, within a circle of 6
/// steps (a 3.4 mm aperture). The offsets are computed as `i * 1.7 / 6.0`, in that order:
/// another order moves counts by a last bit, and with them the snapshot
/// `tests/fixtures/letter-replay.txt`.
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
        let seconds = u32::try_from(on_time.as_secs()).unwrap_or(u32::MAX);
        self.constants.lamp_usage_seconds.saturating_add(seconds)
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

    /// The mean reflectance under the aperture centred at head (`x`, `y`) ticks.
    pub(super) fn aperture(&self, x: i32, y: i32) -> Reflectance {
        let view = self.gripped_sheet().map(Sheet::view);
        let centre_x = f64::from(x) * self.mechanics.x_mm_per_tick;
        let centre_y = f64::from(y) * self.mechanics.y_mm_per_tick;
        let beyond = self.optics.beyond_sheet;
        // What each sample point sees: a surface of the sheet, none without a sheet.
        let mut surfaces = Vec::new();
        for i in -APERTURE_STEPS..=APERTURE_STEPS {
            for j in -APERTURE_STEPS..=APERTURE_STEPS {
                if i * i + j * j > APERTURE_STEPS * APERTURE_STEPS {
                    continue;
                }
                surfaces.push(view.map(|view| {
                    let (paper_x, paper_y) = view.paper_point(
                        centre_x + f64::from(i) * 1.7 / 6.0,
                        centre_y + f64::from(j) * 1.7 / 6.0,
                    );
                    view.surface(paper_x, paper_y)
                }));
            }
        }
        let points = surfaces.len() as f64;
        // Each band's sum is taken over the points in the order above, from 0.
        PerBand::from_fn(|band| {
            let sum = surfaces.iter().fold(0.0, |sum, surface| {
                sum + match (&view, surface) {
                    (Some(view), Some(surface)) => view.reflectance(*surface, band, beyond),
                    _ => beyond,
                }
            });
            sum / points
        })
    }

    /// The reflectance a reading sees in every band at head (`x`, `y`): a fixed location's
    /// own, else the sheet's under the aperture.
    pub(super) fn seen(&self, x: i32, y: i32) -> Reflectance {
        match self.location {
            Some(Location::DarkReference) => {
                PerBand::new([self.optics.dark_reference; Band::COUNT])
            }
            Some(Location::Plaque) => self.optics.plaque,
            Some(Location::Backer) => PerBand::new([self.optics.backer; Band::COUNT]),
            Some(Location::Park | Location::OpticsCleaning) | None => self.aperture(x, y),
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

//! What the simulated unit is: its factory data, its optics, its mechanics and its timing.
//!
//! The defaults are the simulated instrument's reference configuration, the one the golden
//! sequences in `tests/fixtures/` were recorded with. Where the real unit is known to
//! differ, the field's documentation says so; a field that gives no figure for the unit
//! holds the reference configuration's own value, not one measured on the unit.
//! [`Timing::unit`] gives the timing measured on the unit.

use std::time::Duration;

use crate::units::Band;

/// The factory data and identity the unit reports. Every field is the payload of a
/// status 00 reply (or the source of one), as sent on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Constants {
    /// `MN`: "DTP70" and a NUL, as on the unit.
    pub model: Vec<u8>,
    /// `VI 0`, `VI 1`, `VI 2`: the unit's boot, firmware and application strings.
    pub versions: [Vec<u8>; 3],
    /// `SN 0` to `SN 3`: the unit's serial numbers.
    pub serial_numbers: [Vec<u8>; 4],
    /// `SF`: raw X and Y, mm per tick = value / 32768 (8198 and 3459, close to the unit's
    /// 0x2006 and 0x0D83). Only the reply: the mechanism's own scale is
    /// [`Mechanics::x_mm_per_tick`] and [`Mechanics::y_mm_per_tick`].
    pub scale_raw: [u16; 2],
    /// `FS wl`: actual centre wavelength x 100 per band (nominal less 0.5 nm; the unit's
    /// differ by up to 2.7 nm).
    pub channel_wavelength: [u32; Band::COUNT],
    /// `LC wl`: lamp compensation x 1e7 per band (0.99375, as on the unit).
    pub lamp_compensation: [u32; Band::COUNT],
    /// `LW wl`: plaque reflectance in percent x 1e6 per band (78.45 % at 400 nm, rising
    /// 0.04 % per nm).
    pub plaque_reflectance: [i32; Band::COUNT],
    /// `UR 0`, `UR 1`: UV ratios x 1e7 (0.3616 and 0.2220, as on the unit).
    pub uv_ratio: [u32; 2],
    /// The protected blob `GC` reads: 1280 bytes, zero but for an identity cross-talk
    /// matrix (1e7 on the diagonal) at 0x100.
    pub blob: Vec<u8>,
    /// `AF`: the divisor of alignment scan positions (8, as on the unit).
    pub alignment_divisor: u8,
    /// `SS`: the 560 nm white baseline (15961, as on the unit).
    pub white_baseline: u16,
    /// `GG 0` before the lamp has been lit in the simulation, seconds (4562, as on the
    /// unit). The counter then adds the whole seconds the lamp is on.
    pub lamp_usage_seconds: u32,
    /// `MT`: the lamp temperature count, 0.0625 C each (0x01D9 = 29.56 C, as on the unit),
    /// unless replies were queued.
    pub lamp_temperature: u16,
    /// Word 17 of a stream's header record: the lamp temperature count (481 = 30.06 C).
    pub header_temperature: u16,
}

/// Bytes of the default protected blob.
pub const BLOB_BYTES: usize = 0x500;

/// Offset of the cross-talk matrix in the default blob.
pub const MATRIX_OFFSET: usize = 0x100;

impl Default for Constants {
    fn default() -> Self {
        let mut blob = vec![0_u8; BLOB_BYTES];
        if let Some(matrix) = blob.get_mut(MATRIX_OFFSET..) {
            for (index, chunk) in matrix.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let value: i32 =
                    if index / Band::COUNT == index % Band::COUNT { 10_000_000 } else { 0 };
                chunk.copy_from_slice(&value.to_be_bytes());
            }
        }
        let per_band = |value: fn(u32) -> u32| -> [u32; Band::COUNT] {
            std::array::from_fn(|band| value(400 + 20 * u32::try_from(band).unwrap_or(0)))
        };
        Self {
            model: b"DTP70\0".to_vec(),
            versions: [
                b"X-Rite DTP70 Boot Version: G718".to_vec(),
                b"X-Rite DTP70 Firmware Version: G718".to_vec(),
                b"X-Rite DTP70 Firmware Version: G718".to_vec(),
            ],
            serial_numbers: [
                b"002367".to_vec(),
                b"770350000003".to_vec(),
                b"319640000004".to_vec(),
                b"002367".to_vec(),
            ],
            scale_raw: [8198, 3459],
            channel_wavelength: per_band(|nm| nm * 100 - 50),
            lamp_compensation: [9_937_500; Band::COUNT],
            plaque_reflectance: per_band(|nm| 78_450_000 + (nm - 400) * 40_000)
                .map(|value| i32::try_from(value).unwrap_or(i32::MAX)),
            uv_ratio: [3_616_000, 2_220_000],
            blob,
            alignment_divisor: 8,
            white_baseline: 15961,
            lamp_usage_seconds: 4562,
            lamp_temperature: 0x01D9,
            header_temperature: 481,
        }
    }
}

/// How the optics turn what is under the aperture into counts.
///
/// A reading of a channel is `dark + lit x drift x R / plaque x (white - dark)` counts:
/// `R` the reflectance under the 3.4 mm aperture (or at a fixed location), `plaque` the
/// plaque's reflectance, `white` the plaque's counts, `lit` 1 with the lamp on and 0 off,
/// `drift` = 1 - [`Self::lamp_drift_per_second`] x the seconds since the lamp changed
/// state.
#[derive(Debug, Clone, PartialEq)]
pub struct Optics {
    /// Counts of each channel on the plaque with a fresh lamp (the unit's white).
    pub white_counts: [f64; Band::COUNT],
    /// The plaque's true reflectance per band (the `LW` default / 1e8).
    pub plaque: [f64; Band::COUNT],
    /// Counts of a reading with no light.
    pub dark_counts: f64,
    /// The dark offsets of a stream's header record (those of five streams on the unit).
    pub header_dark_offsets: [i16; Band::COUNT],
    /// Reflectance at the dark reference, `ML 2` (0.8 %; the unit reads 0.6 to 1.0 %).
    pub dark_reference: f64,
    /// Reflectance at the backer check position, `ML 3` (0.05, a black backer; the unit's
    /// backer reads white, about 0.92).
    pub backer: f64,
    /// Reflectance seen where no sheet is under the aperture.
    pub beyond_sheet: f64,
    /// Fraction of its light the lamp loses per second after it changes state.
    pub lamp_drift_per_second: f64,
    /// Side sensor (word 16 of a reading) with a fresh lamp; it drifts with the lamp.
    pub side_sensor_lit: f64,
    /// Side sensor with the lamp off.
    pub side_sensor_dark: u16,
}

impl Default for Optics {
    fn default() -> Self {
        Self {
            white_counts: [
                2193.0, 9193.0, 10410.0, 13207.0, 16091.0, 14401.0, 16527.0, 18022.0, 13781.0,
                17593.0, 17259.0, 18103.0, 21681.0, 17982.0, 15288.0, 16759.0,
            ],
            plaque: std::array::from_fn(|band| {
                (78_450_000.0 + band as f64 * 20.0 * 40_000.0) / 1e8
            }),
            dark_counts: 150.0,
            header_dark_offsets: [-48, -35, -2, -6, -15, -9, 0, 0, 0, -1, 6, -1, -3, 0, -1, -15],
            dark_reference: 0.008,
            backer: 0.05,
            beyond_sheet: 0.05,
            lamp_drift_per_second: 0.0002,
            side_sensor_lit: 53400.0,
            side_sensor_dark: 490,
        }
    }
}

/// Where a diagonal move (`MH` with dx and dy both non-zero) ends. The unit sometimes
/// ends one a tick off the target; the variants other than `Exact` model that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiagonalMoves {
    /// Exactly at the target.
    #[default]
    Exact,
    /// One tick short in X.
    XOneShort,
    /// One tick further in Y.
    YOneFurther,
}

/// The mechanism's geometry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mechanics {
    /// The true mm per X tick (8198 / 32768).
    pub x_mm_per_tick: f64,
    /// The true mm per Y tick (3459 / 32768).
    pub y_mm_per_tick: f64,
    /// The firmware's right X stop, ticks (941 on the unit): a row scan stops there.
    pub x_stop: i32,
    /// Y after `GP`, ticks (274 on the unit).
    pub grip_y: i32,
    /// Where diagonal moves end.
    pub diagonal_moves: DiagonalMoves,
}

impl Default for Mechanics {
    fn default() -> Self {
        Self {
            x_mm_per_tick: 8198.0 / 32768.0,
            y_mm_per_tick: 3459.0 / 32768.0,
            x_stop: 941,
            grip_y: 274,
            diagonal_moves: DiagonalMoves::Exact,
        }
    }
}

/// How an alignment scan (`AS`) stamps its records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AlignmentStamps {
    /// Record `i` (from 0) is read at the start plus `i` ticks and stamped `i x AF`: the
    /// reference configuration (the golden sequences were recorded with it), not what the
    /// unit does.
    #[default]
    FromStart,
    /// Record `i` is read at the start plus `i + 1` ticks and stamped `(i + 1) x AF`, as
    /// the unit does.
    FirstStep,
}

/// How the instrument's output is cut into the 64-byte packets the host reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Packets {
    /// Every packet holds as many of the bytes waiting as fit, across frames, as on the
    /// unit (a reply and its event 6 share a packet).
    #[default]
    Packed,
    /// Every packet ends at a frame boundary, as separate USB transfers do.
    FrameAligned,
}

/// How long things take, in virtual time.
///
/// The defaults are the reference configuration's times, so that the lamp's drift and the
/// recalibration intervals of a page read match the golden sequences. [`Timing::unit`]
/// gives the times measured on the unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// From a command's arrival to its reply (or a stream's first frame): 50 ms (the
    /// unit answers a query in under 10 ms).
    pub reply_latency: Duration,
    /// Extra delay of a stream's first frame when the lamp has to light: none (0.3 s on
    /// the unit).
    pub lamp_lighting: Duration,
    /// `GP`: 90 ms, as on the unit.
    pub grip: Duration,
    /// `EP`: 350 ms, as on the unit from Y 274.
    pub eject: Duration,
    /// `ML`: 200 ms (0.13 to 0.30 s on the unit).
    pub location_move: Duration,
    /// Added to an `MH`'s travel time (|dx| + |dy|) / `HS`: 20 ms.
    pub move_settle: Duration,
    /// Time per `AS` step: 10 ms; `None` for one tick at the head speed (189 steps take
    /// about 0.25 s at `HS` 1000 on the unit).
    pub alignment_step: Option<Duration>,
    /// How long the firmware stays silent while it acts on a button hold before it
    /// answers the pending command with 0x14: 4.8 s, as on the unit.
    pub hold_silence: Duration,
}

impl Timing {
    /// The times measured on the unit, where known (each field's documentation gives the
    /// unit's figure); the others as in the default.
    #[must_use]
    pub const fn unit() -> Self {
        Self {
            reply_latency: Duration::from_millis(5),
            lamp_lighting: Duration::from_millis(300),
            grip: Duration::from_millis(90),
            eject: Duration::from_millis(350),
            location_move: Duration::from_millis(200),
            move_settle: Duration::from_millis(20),
            alignment_step: None,
            hold_silence: Duration::from_millis(4800),
        }
    }
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            reply_latency: Duration::from_millis(50),
            lamp_lighting: Duration::ZERO,
            grip: Duration::from_millis(90),
            eject: Duration::from_millis(350),
            location_move: Duration::from_millis(200),
            move_settle: Duration::from_millis(20),
            alignment_step: Some(Duration::from_millis(10)),
            hold_silence: Duration::from_millis(4800),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_reference_configuration() {
        let constants = Constants::default();
        // As the fields' documentation gives them: FS nominal less 0.5 nm (39950 at
        // 400 nm, 69950 at 700 nm), LW 78.45 % rising 0.04 % per nm (90.45 % at 700 nm).
        assert_eq!(constants.channel_wavelength[0], 39_950);
        assert_eq!(constants.channel_wavelength[15], 69_950);
        assert_eq!(constants.plaque_reflectance[15], 90_450_000);
        assert_eq!(constants.blob.len(), 1280);
        assert_eq!(&constants.blob[0x100..0x104], &10_000_000_i32.to_be_bytes());
        assert_eq!(&constants.blob[0x104..0x108], &[0; 4]);
        assert_eq!(&constants.blob[0x100 + 4 * 17..0x100 + 4 * 18], &10_000_000_i32.to_be_bytes());
        assert_eq!(constants.versions[1].len(), 35);
        let optics = Optics::default();
        assert!((optics.plaque[15] - 0.9045).abs() < 1e-12);
    }
}

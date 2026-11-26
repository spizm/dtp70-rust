//! Where a chart lies on its paper.
//!
//! A sheet is fed top edge first and read row by row across the feed, each
//! row found by the alignment bars beside the grid. [`PageLayout`] places the
//! largest grid of square, gapless patches the paper takes:
//!
//! - **along the feed**: a leader of at least [`LEADER_MM`] with nothing
//!   printed in it, the rows, then a trailer that holds the pass letters and
//!   the page label ([`PageLayout::trailer_mm`]). Paper left over is split
//!   between the leader and the trailer;
//! - **across the feed**: a lane of clear paper of at least [`MIN_LANE_MM`]
//!   outside each bar, a bar one patch wide on each side, and between them
//!   as many passes as fit. The grid is centred unless that puts the centre
//!   of the right bar more than [`RIGHT_BAR_CENTRE_LIMIT_MM`] from the
//!   sheet's centre line; it is then moved left, as far as the left lane
//!   allows. If that still leaves the right bar's centre more than
//!   [`MAX_RIGHT_BAR_CENTRE_MM`] out, where the head's reach ends, passes
//!   are left out until it is not.
//!
//! Lengths are mm in the device frame: x from the centre line of the sheet as
//! fed, positive to the right; y from the leading (top) edge.
//!
//! Pure: no I/O.

use std::fmt;
use std::str::FromStr;

use dtp70::chart::{MAX_HALF_WIDTH_MM, MAX_PITCH_MM, MAX_SHEET_LENGTH_MM, MIN_PITCH_MM};
use thiserror::Error;

/// Narrowest sheet the instrument takes, mm (the vendor's figure).
pub const MIN_SHEET_WIDTH_MM: f64 = 88.9;

/// Widest sheet the instrument takes, mm (the vendor's figure).
pub const MAX_SHEET_WIDTH_MM: f64 = 2.0 * MAX_HALF_WIDTH_MM;

/// Shortest sheet the instrument takes, mm (the vendor's figure).
pub const MIN_SHEET_LENGTH_MM: f64 = 139.7;

/// Paper left clear above the grid, mm, at least. The head grips the sheet
/// about 29 mm down the page and the first edge scan starts 10 mm above the
/// grid, so 40 mm gives that scan clean paper. The driver itself accepts
/// 30.5 mm.
pub const LEADER_MM: f64 = 40.0;

/// Clear paper outside each alignment bar, mm, at least. A layout rule: the
/// vendor asks for 6.35 mm.
pub const MIN_LANE_MM: f64 = 10.0;

/// Farthest the centre of the right bar is put from the centre line when the
/// left lane leaves a choice, mm. The head stops about 105 mm right of the
/// centre line and a row runs 15 mm past the bar's centre, and a sheet can
/// lie several mm off centre in the feeder.
pub const RIGHT_BAR_CENTRE_LIMIT_MM: f64 = 80.0;

/// Farthest the centre of the right bar may be from the centre line, mm. A
/// row runs 15.26 mm past that centre and must end about 104.9 mm right of
/// the centre line at the latest; beyond 89.65 mm the driver shortens the
/// run, and it refuses a row whose bar it cannot reach. At 90 mm a sheet may
/// lie almost 15 mm to the right of where it should before that happens. A
/// layout rule: passes are left out to keep it.
pub const MAX_RIGHT_BAR_CENTRE_MM: f64 = 90.0;

/// Height of a line of labels below the grid (the pass letters, and the page
/// label under them), mm.
pub const LABEL_LINE_MM: f64 = 4.0;

/// Shortest trailer below the grid, mm. The driver counts on 6.5 mm of paper
/// after the last row.
pub const MIN_TRAILER_MM: f64 = 7.0;

/// The default patch size, mm: the size the instrument's users report the
/// best results with.
pub const DEFAULT_PATCH_MM: f64 = 10.0;

/// The default margin, mm: what a printer is taken not to print on.
pub const DEFAULT_MARGIN_MM: f64 = 6.0;

/// Largest margin accepted, mm.
pub const MAX_MARGIN_MM: f64 = 50.0;

/// Slack when counting how many patches fit, in patches, so that rounding
/// cannot lose a row or a pass that fits exactly.
const FIT_SLACK: f64 = 1e-6;

/// A sheet of paper as it is fed: short edge first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Paper {
    /// Across the feed, mm.
    pub width_mm: f64,
    /// Along the feed, mm.
    pub length_mm: f64,
}

impl Paper {
    /// ISO A4, 210 x 297 mm.
    pub const A4: Self = Self { width_mm: 210.0, length_mm: 297.0 };
    /// ISO A5, 148 x 210 mm.
    pub const A5: Self = Self { width_mm: 148.0, length_mm: 210.0 };
    /// US Letter, 8.5 x 11 in.
    pub const LETTER: Self = Self { width_mm: 215.9, length_mm: 279.4 };
    /// US Legal, 8.5 x 14 in.
    pub const LEGAL: Self = Self { width_mm: 215.9, length_mm: 355.6 };
}

impl fmt::Display for Paper {
    /// `215.9 x 279.4 mm`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} x {} mm", self.width_mm, self.length_mm)
    }
}

impl FromStr for Paper {
    type Err = String;

    /// A paper by name (`a4`, `a5`, `letter`, `legal`, any case) or by size
    /// in mm, `WIDTHxLENGTH` (`100x200`, `215.9x279.4`).
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.to_ascii_lowercase().as_str() {
            "a4" => return Ok(Self::A4),
            "a5" => return Ok(Self::A5),
            "letter" => return Ok(Self::LETTER),
            "legal" => return Ok(Self::LEGAL),
            _ => {}
        }
        let size = text.split_once(['x', 'X']).and_then(|(width, length)| {
            Some(Self {
                width_mm: width.trim().parse().ok()?,
                length_mm: length.trim().parse().ok()?,
            })
        });
        size.ok_or_else(|| {
            format!("'{text}' is not a4, a5, letter, legal or a size in mm such as 210x297")
        })
    }
}

/// A paper, patch size or margin no chart can be laid out with.
#[derive(Debug, Clone, Copy, PartialEq, Error)]
#[non_exhaustive]
pub enum LayoutError {
    /// The instrument does not take a sheet of this size.
    #[error(
        "paper of {paper} cannot be used: the DTP70 takes sheets {MIN_SHEET_WIDTH_MM} to \
         {MAX_SHEET_WIDTH_MM} mm wide and {MIN_SHEET_LENGTH_MM} to {MAX_SHEET_LENGTH_MM} mm long, \
         fed short edge first (trim a larger sheet)"
    )]
    PaperSize {
        /// The paper asked for.
        paper: Paper,
    },
    /// The patch size is outside what the driver reads.
    #[error("a patch size of {patch_mm} mm is out of range ({MIN_PITCH_MM} to {MAX_PITCH_MM} mm)")]
    PatchSize {
        /// The size asked for.
        patch_mm: f64,
    },
    /// The margin is negative, not a number or too large.
    #[error("a margin of {margin_mm} mm is out of range (0 to {MAX_MARGIN_MM} mm)")]
    Margin {
        /// The margin asked for.
        margin_mm: f64,
    },
    /// No pass fits between the bars.
    #[error(
        "paper {width_mm} mm wide is too narrow for two alignment bars and one pass of \
         {patch_mm} mm patches with {lane_mm} mm of clear paper outside each bar"
    )]
    TooNarrow {
        /// The paper's width.
        width_mm: f64,
        /// The patch size.
        patch_mm: f64,
        /// The lane outside each bar.
        lane_mm: f64,
    },
}

/// How many whole patches of `patch_mm` fit in `space_mm`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the quotient is finite, not negative and at most 381 / 6"
)]
fn patches_in(space_mm: f64, patch_mm: f64) -> usize {
    (space_mm / patch_mm + FIT_SLACK).floor().max(0.0) as usize
}

/// The grid of a full sheet and where it lies on the paper.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageLayout {
    paper: Paper,
    patch_mm: f64,
    lane_mm: f64,
    passes: usize,
    steps: usize,
    grid_left_mm: f64,
    grid_top_mm: f64,
}

impl PageLayout {
    /// Lays out the largest grid of `patch_mm` square patches on `paper`.
    /// `margin_mm` is what the printer cannot print on: the lanes beside the
    /// bars are at least that wide, and the labels end that far above the
    /// trailing edge.
    ///
    /// # Errors
    ///
    /// A [`LayoutError`] if the instrument does not take the paper, the patch
    /// size or margin is out of range, or no pass fits between the bars.
    pub fn new(paper: Paper, patch_mm: f64, margin_mm: f64) -> Result<Self, LayoutError> {
        if !(MIN_SHEET_WIDTH_MM..=MAX_SHEET_WIDTH_MM).contains(&paper.width_mm)
            || !(MIN_SHEET_LENGTH_MM..=MAX_SHEET_LENGTH_MM).contains(&paper.length_mm)
        {
            return Err(LayoutError::PaperSize { paper });
        }
        if !(MIN_PITCH_MM..=MAX_PITCH_MM).contains(&patch_mm) {
            return Err(LayoutError::PatchSize { patch_mm });
        }
        if !(0.0..=MAX_MARGIN_MM).contains(&margin_mm) {
            return Err(LayoutError::Margin { margin_mm });
        }

        // Across the feed: the bars' outer edges stay between the lanes.
        let lane_mm = margin_mm.max(MIN_LANE_MM);
        let leftmost_mm = lane_mm - 0.5 * paper.width_mm;
        let rightmost_mm = 0.5 * paper.width_mm - lane_mm;
        let fitting = patches_in(rightmost_mm - leftmost_mm, patch_mm).saturating_sub(2);
        if fitting == 0 {
            return Err(LayoutError::TooNarrow { width_mm: paper.width_mm, patch_mm, lane_mm });
        }
        // Where the left bar's outer edge goes for a number of passes: centred, or
        // moved left for the right bar, as far as the left lane allows.
        let place = |passes: usize| {
            let span_mm = (passes + 2) as f64 * patch_mm;
            let right_outer_limit_mm = RIGHT_BAR_CENTRE_LIMIT_MM + 0.5 * patch_mm;
            let centred_mm = -0.5 * span_mm;
            let left_outer_mm = centred_mm.min(right_outer_limit_mm - span_mm).max(leftmost_mm);
            let right_centre_mm = left_outer_mm + span_mm - 0.5 * patch_mm;
            (left_outer_mm, right_centre_mm)
        };
        // The most passes whose right bar the head still reaches; one pass at least.
        let passes = (1..=fitting)
            .rev()
            .find(|&passes| place(passes).1 <= MAX_RIGHT_BAR_CENTRE_MM + FIT_SLACK)
            .unwrap_or(1);
        let (left_outer_mm, _) = place(passes);

        // Along the feed: the rows between the leader and the trailer, what is left
        // over split between the two.
        let trailer_mm = (margin_mm + 2.0 * LABEL_LINE_MM).max(MIN_TRAILER_MM);
        let room_mm = paper.length_mm - LEADER_MM - trailer_mm;
        // At least two rows fit whatever the paper, patch and margin: the shortest paper
        // less the leader and the longest trailer takes two of the largest patches.
        const {
            assert!(
                MIN_SHEET_LENGTH_MM - LEADER_MM - (MAX_MARGIN_MM + 2.0 * LABEL_LINE_MM)
                    >= 2.0 * MAX_PITCH_MM
            );
        }
        let steps = patches_in(room_mm, patch_mm);
        let spare_mm = (room_mm - steps as f64 * patch_mm).max(0.0);

        Ok(Self {
            paper,
            patch_mm,
            lane_mm,
            passes,
            steps,
            grid_left_mm: left_outer_mm + patch_mm,
            grid_top_mm: LEADER_MM + 0.5 * spare_mm,
        })
    }

    /// The paper.
    #[must_use]
    pub const fn paper(&self) -> Paper {
        self.paper
    }

    /// The side of a patch, the pitch of the grid on both axes and the width
    /// of a bar, mm.
    #[must_use]
    pub const fn patch_mm(&self) -> f64 {
        self.patch_mm
    }

    /// The clear paper kept outside each bar, mm: the margin, or
    /// [`MIN_LANE_MM`] if that is more.
    #[must_use]
    pub const fn lane_mm(&self) -> f64 {
        self.lane_mm
    }

    /// Passes (columns) on a full sheet.
    #[must_use]
    pub const fn passes(&self) -> usize {
        self.passes
    }

    /// Steps (rows) in every pass.
    #[must_use]
    pub const fn steps(&self) -> usize {
        self.steps
    }

    /// Patches on a full sheet.
    #[must_use]
    pub const fn patches_per_sheet(&self) -> usize {
        self.passes * self.steps
    }

    /// The grid's left edge, x: where the left bar ends. The same on every
    /// sheet, a short last sheet included.
    #[must_use]
    pub const fn grid_left_mm(&self) -> f64 {
        self.grid_left_mm
    }

    /// The grid's top edge, y: the leader.
    #[must_use]
    pub const fn grid_top_mm(&self) -> f64 {
        self.grid_top_mm
    }

    /// The grid's bottom edge, y: where the labels start.
    #[must_use]
    pub fn grid_bottom_mm(&self) -> f64 {
        self.grid_top_mm + self.steps as f64 * self.patch_mm
    }

    /// Paper below the grid, mm.
    #[must_use]
    pub fn trailer_mm(&self) -> f64 {
        self.paper.length_mm - self.grid_bottom_mm()
    }

    /// The centre of the first patch (pass 0, step 0): `XY_ORIGIN`.
    #[must_use]
    pub fn origin_mm(&self) -> (f64, f64) {
        (self.grid_left_mm + 0.5 * self.patch_mm, self.grid_top_mm + 0.5 * self.patch_mm)
    }

    /// The left edge of a pass, x.
    #[must_use]
    pub fn pass_left_mm(&self, pass: usize) -> f64 {
        self.grid_left_mm + pass as f64 * self.patch_mm
    }

    /// The top edge of a step, y.
    #[must_use]
    pub fn step_top_mm(&self, step: usize) -> f64 {
        self.grid_top_mm + step as f64 * self.patch_mm
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(paper: Paper, patch_mm: f64) -> PageLayout {
        PageLayout::new(paper, patch_mm, DEFAULT_MARGIN_MM).unwrap()
    }

    fn close(found: f64, expected: f64) -> bool {
        (found - expected).abs() < 1e-9
    }

    #[test]
    fn the_layouts_on_letter_and_a4() {
        // Paper, patch, passes x steps, XY_ORIGIN, as docs/reference.md gives them.
        // Letter at 10 mm is the layout read on the instrument (the fixture
        // xerox-c600-rgb.ti2); A4 and 20 mm patches have not been printed and read.
        for (paper, patch, passes, steps, origin) in [
            (Paper::LETTER, 10.0, 17, 22, (-82.95, 47.7)),
            (Paper::A4, 10.0, 17, 24, (-80.0, 46.5)),
            (Paper::LETTER, 20.0, 7, 11, (-60.0, 52.7)),
        ] {
            let layout = layout(paper, patch);
            assert_eq!((layout.passes(), layout.steps()), (passes, steps), "{paper}");
            let (x, y) = layout.origin_mm();
            assert!(close(x, origin.0) && close(y, origin.1), "{paper}: {x} {y}");
        }
        // Letter: bars -97.95 .. -87.95 and 82.05 .. 92.05, trailer 14 mm and half
        // the 5.4 mm left over.
        let letter = layout(Paper::LETTER, 10.0);
        assert!(close(letter.grid_left_mm(), -87.95));
        assert!(close(letter.pass_left_mm(17), 82.05));
        assert!(close(letter.grid_bottom_mm(), 262.7));
        assert!(close(letter.trailer_mm(), 16.7));
        assert_eq!(letter.patches_per_sheet(), 374);
    }

    #[test]
    fn every_layout_keeps_the_lanes_and_the_leader() {
        let papers = [
            Paper::A4,
            Paper::A5,
            Paper::LETTER,
            Paper::LEGAL,
            Paper { width_mm: MIN_SHEET_WIDTH_MM, length_mm: MIN_SHEET_LENGTH_MM },
            Paper { width_mm: MAX_SHEET_WIDTH_MM, length_mm: MAX_SHEET_LENGTH_MM },
        ];
        for paper in papers {
            for patch in [6.0, 7.3, 10.0, 13.0, 20.0] {
                for margin in [0.0, 6.0, 12.5] {
                    let layout = PageLayout::new(paper, patch, margin).unwrap();
                    let lane = margin.max(MIN_LANE_MM);
                    let left_outer = layout.grid_left_mm() - patch;
                    let right_outer = layout.pass_left_mm(layout.passes()) + patch;
                    let what = format!("{paper}, {patch} mm, margin {margin}");
                    assert!(left_outer >= lane - paper.width_mm / 2.0 - 1e-9, "{what}");
                    assert!(right_outer <= paper.width_mm / 2.0 - lane + 1e-9, "{what}");
                    assert!(layout.grid_top_mm() >= LEADER_MM, "{what}");
                    let right_centre = right_outer - 0.5 * patch;
                    assert!(right_centre <= MAX_RIGHT_BAR_CENTRE_MM + 1e-6, "{what}");
                    let trailer = (margin + 2.0 * LABEL_LINE_MM).max(MIN_TRAILER_MM);
                    assert!(layout.trailer_mm() >= trailer - 1e-9, "{what}");
                    // One more row or pass would not fit.
                    assert!(layout.trailer_mm() - trailer < 2.0 * patch, "{what}");
                }
            }
        }
    }

    #[test]
    fn the_right_bar_is_kept_near_the_centre_line() {
        // 100 mm wide with 6 mm patches: 11 passes fit centred, the right bar's
        // centre 36 mm out. Nothing is moved.
        let narrow = layout(Paper { width_mm: 100.0, length_mm: 200.0 }, 6.0);
        assert_eq!(narrow.passes(), 11);
        assert!(close(narrow.grid_left_mm(), -33.0));
        // Letter with 20 mm patches centres exactly at the limit (bar centre 80 mm).
        let wide = layout(Paper::LETTER, 20.0);
        assert!(close(wide.pass_left_mm(wide.passes()) + 10.0, RIGHT_BAR_CENTRE_LIMIT_MM));
        // The widest sheet with 10 mm patches: 18 passes fit between the lanes, but
        // moved left to the lane their right bar's centre is at 92.5 mm, beyond the
        // head's reach. 17 are laid out, moved left to the lane: the centre at 82.5 mm.
        let widest = layout(Paper { width_mm: 225.0, length_mm: 297.0 }, 10.0);
        assert_eq!(widest.passes(), 17);
        assert!(close(widest.grid_left_mm() - 10.0, -102.5));
        assert!(close(widest.pass_left_mm(17) + 5.0, 82.5));
        // 6 mm patches on it: 32 fit (centre 98.5 mm); 30 are laid out (86.5 mm).
        let small = layout(Paper { width_mm: 225.0, length_mm: 297.0 }, 6.0);
        assert_eq!(small.passes(), 30);
        assert!(close(small.pass_left_mm(30) + 3.0, 86.5));
    }

    #[test]
    fn refusals() {
        let new = |paper, patch, margin| PageLayout::new(paper, patch, margin).unwrap_err();
        assert!(matches!(
            new(Paper { width_mm: 297.0, length_mm: 420.0 }, 10.0, 6.0),
            LayoutError::PaperSize { .. }
        ));
        assert!(matches!(
            new(Paper { width_mm: f64::NAN, length_mm: 297.0 }, 10.0, 6.0),
            LayoutError::PaperSize { .. }
        ));
        assert!(matches!(new(Paper::A4, 5.9, 6.0), LayoutError::PatchSize { .. }));
        assert!(matches!(new(Paper::A4, f64::NAN, 6.0), LayoutError::PatchSize { .. }));
        assert!(matches!(new(Paper::A4, 10.0, -1.0), LayoutError::Margin { .. }));
        assert!(matches!(new(Paper::A4, 10.0, f64::INFINITY), LayoutError::Margin { .. }));
        // 88.9 mm less two 30 mm lanes leaves 28.9 mm: no room for three 10 mm columns.
        let narrow = Paper { width_mm: MIN_SHEET_WIDTH_MM, length_mm: 200.0 };
        assert!(matches!(new(narrow, 10.0, 30.0), LayoutError::TooNarrow { .. }));
        // The shortest paper with the largest patch and margin still takes two rows.
        let short = Paper { width_mm: 200.0, length_mm: MIN_SHEET_LENGTH_MM };
        assert_eq!(PageLayout::new(short, MAX_PITCH_MM, MAX_MARGIN_MM).unwrap().steps(), 2);
    }

    #[test]
    fn papers_parse() {
        assert_eq!("a4".parse(), Ok(Paper::A4));
        assert_eq!("Letter".parse(), Ok(Paper::LETTER));
        assert_eq!("LEGAL".parse(), Ok(Paper::LEGAL));
        assert_eq!("a5".parse(), Ok(Paper::A5));
        assert_eq!("215.9x279.4".parse(), Ok(Paper::LETTER));
        assert_eq!(" 100 X 200".parse(), Ok(Paper { width_mm: 100.0, length_mm: 200.0 }));
        for bad in ["", "a3", "210", "210x", "x297", "210 by 297"] {
            assert!(bad.parse::<Paper>().is_err(), "{bad:?}");
        }
        assert_eq!(Paper::LETTER.to_string(), "215.9 x 279.4 mm");
    }
}

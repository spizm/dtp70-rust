//! Where a chart lies on its paper.
//!
//! A sheet is fed top edge first and read row by row across the feed, each
//! row found by the alignment bars beside the grid. `PageLayout` places the
//! largest grid of square, gapless patches the paper takes:
//!
//! - **along the feed**: a leader of at least `LEADER` with nothing
//!   printed in it, the rows, then a trailer that holds the pass letters and
//!   the page label. Paper left over is split
//!   between the leader and the trailer;
//! - **across the feed**: a lane of clear paper of at least `MIN_LANE`
//!   outside each bar, a bar one patch wide on each side, and between them
//!   as many passes as fit. The grid is centred unless that puts the centre
//!   of the right bar more than `RIGHT_BAR_CENTRE_LIMIT` from the
//!   sheet's centre line; it is then moved left, as far as the left lane
//!   allows. If that still leaves the right bar's centre more than
//!   `MAX_RIGHT_BAR_CENTRE` out, where the head's reach ends, passes
//!   are left out until it is not.
//!
//! Lengths are in the device frame: x from the centre line of the sheet as
//! fed, positive to the right; y from the leading (top) edge.
//!
//! Pure: no I/O.

use std::fmt;
use std::str::FromStr;

use dtp70::Millimetres;
use dtp70::chart::{MAX_HALF_WIDTH, MAX_PITCH, MAX_SHEET_LENGTH, MIN_PITCH};
use thiserror::Error;

/// Narrowest sheet the instrument takes (the vendor's figure).
pub(crate) const MIN_SHEET_WIDTH: Millimetres = Millimetres::new(88.9);

/// Widest sheet the instrument takes (the vendor's figure).
pub(crate) const MAX_SHEET_WIDTH: Millimetres = Millimetres::new(2.0 * MAX_HALF_WIDTH.get());

/// Shortest sheet the instrument takes (the vendor's figure).
pub(crate) const MIN_SHEET_LENGTH: Millimetres = Millimetres::new(139.7);

/// Paper left clear above the grid, at least. The head grips the sheet
/// about 29 mm down the page and the first edge scan starts 10 mm above the
/// grid, so 40 mm gives that scan clean paper. The driver itself accepts
/// 30.5 mm.
pub(crate) const LEADER: Millimetres = Millimetres::new(40.0);

/// Clear paper outside each alignment bar, at least. A layout rule: the
/// vendor asks for 6.35 mm.
pub(crate) const MIN_LANE: Millimetres = Millimetres::new(10.0);

/// Farthest the centre of the right bar is put from the centre line when the
/// left lane leaves a choice. The head stops about 105 mm right of the
/// centre line and a row runs 15 mm past the bar's centre, and a sheet can
/// lie several mm off centre in the feeder.
pub(crate) const RIGHT_BAR_CENTRE_LIMIT: Millimetres = Millimetres::new(80.0);

/// Farthest the centre of the right bar may be from the centre line. A
/// row runs 15.26 mm past that centre and must end about 104.9 mm right of
/// the centre line at the latest; beyond 89.65 mm the driver shortens the
/// run, and it refuses a row whose bar it cannot reach. At 90 mm a sheet may
/// lie almost 15 mm to the right of where it should before that happens. A
/// layout rule: passes are left out to keep it.
pub(crate) const MAX_RIGHT_BAR_CENTRE: Millimetres = Millimetres::new(90.0);

/// Height of a line of labels below the grid (the pass letters, and the page
/// label under them).
pub(crate) const LABEL_LINE: Millimetres = Millimetres::new(4.0);

/// Shortest trailer below the grid of a chart made here. The driver counts on
/// 6.5 mm of paper after the last row (its `MIN_TRAILER`).
pub(crate) const GENERATED_TRAILER: Millimetres = Millimetres::new(7.0);

/// The default patch size: the size the instrument's users report the
/// best results with.
pub(crate) const DEFAULT_PATCH: Millimetres = Millimetres::new(10.0);

/// The default margin: what a printer is taken not to print on.
pub(crate) const DEFAULT_MARGIN: Millimetres = Millimetres::new(6.0);

/// Largest margin accepted.
pub(crate) const MAX_MARGIN: Millimetres = Millimetres::new(50.0);

/// Slack when counting how many patches fit, in patches, so that rounding
/// cannot lose a row or a pass that fits exactly.
const FIT_SLACK: f64 = 1e-6;

/// A sheet of paper as it is fed: short edge first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Paper {
    /// Across the feed.
    pub width: Millimetres,
    /// Along the feed.
    pub length: Millimetres,
}

impl Paper {
    /// ISO A4, 210 x 297 mm.
    pub(crate) const A4: Self = Self::new(210.0, 297.0);
    /// ISO A5, 148 x 210 mm.
    pub(crate) const A5: Self = Self::new(148.0, 210.0);
    /// US Letter, 8.5 x 11 in.
    pub const LETTER: Self = Self::new(215.9, 279.4);
    /// US Legal, 8.5 x 14 in.
    pub(crate) const LEGAL: Self = Self::new(215.9, 355.6);

    /// A paper `width_mm` across the feed and `length_mm` along it.
    #[must_use]
    pub const fn new(width_mm: f64, length_mm: f64) -> Self {
        Self { width: Millimetres::new(width_mm), length: Millimetres::new(length_mm) }
    }
}

impl fmt::Display for Paper {
    /// `215.9 x 279.4 mm`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} x {} mm", self.width.get(), self.length.get())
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
            Some(Self::new(width.trim().parse().ok()?, length.trim().parse().ok()?))
        });
        size.ok_or_else(|| {
            format!("'{text}' is not a4, a5, letter, legal or a size in mm such as 210x297")
        })
    }
}

/// A paper, patch size or margin no chart can be laid out with.
#[derive(Debug, Clone, Copy, PartialEq, Error)]
#[non_exhaustive]
pub(crate) enum LayoutError {
    /// The instrument does not take a sheet of this size.
    #[error(
        "paper of {paper} cannot be used: the DTP70 takes sheets {min_width} to {max_width} \
         mm wide and {min_length} to {max_length} mm long, fed short edge first (trim a \
         larger sheet)",
        min_width = MIN_SHEET_WIDTH.get(),
        max_width = MAX_SHEET_WIDTH.get(),
        min_length = MIN_SHEET_LENGTH.get(),
        max_length = MAX_SHEET_LENGTH.get()
    )]
    PaperSize {
        /// The paper asked for.
        paper: Paper,
    },
    /// The patch size is outside what the driver reads.
    #[error(
        "a patch size of {patch} is out of range ({min} to {max} mm)",
        min = MIN_PITCH.get(),
        max = MAX_PITCH.get()
    )]
    PatchSize {
        /// The size asked for.
        patch: Millimetres,
    },
    /// The margin is negative, not a number or too large.
    #[error("a margin of {margin} is out of range (0 to {MAX_MARGIN})")]
    Margin {
        /// The margin asked for.
        margin: Millimetres,
    },
    /// No pass fits between the bars.
    #[error(
        "paper {width} wide is too narrow for two alignment bars and one pass of {patch} \
         patches with {lane} of clear paper outside each bar"
    )]
    TooNarrow {
        /// The paper's width.
        width: Millimetres,
        /// The patch size.
        patch: Millimetres,
        /// The lane outside each bar.
        lane: Millimetres,
    },
}

/// How many whole patches of side `patch` fit in `space`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the quotient is finite, not negative and at most 381 / 6"
)]
fn patches_in(space: Millimetres, patch: Millimetres) -> usize {
    (space.get() / patch.get() + FIT_SLACK).floor().max(0.0) as usize
}

/// The grid of a full sheet and where it lies on the paper.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PageLayout {
    paper: Paper,
    patch: Millimetres,
    lane: Millimetres,
    passes: usize,
    steps: usize,
    grid_left: Millimetres,
    grid_top: Millimetres,
}

impl PageLayout {
    /// Lays out the largest grid of square patches of side `patch` on `paper`.
    /// `margin` is what the printer cannot print on: the lanes beside the
    /// bars are at least that wide, and the labels end that far above the
    /// trailing edge.
    ///
    /// # Errors
    ///
    /// A [`LayoutError`] if the instrument does not take the paper, the patch
    /// size or margin is out of range, or no pass fits between the bars.
    pub(crate) fn new(
        paper: Paper,
        patch: Millimetres,
        margin: Millimetres,
    ) -> Result<Self, LayoutError> {
        if !(MIN_SHEET_WIDTH..=MAX_SHEET_WIDTH).contains(&paper.width)
            || !(MIN_SHEET_LENGTH..=MAX_SHEET_LENGTH).contains(&paper.length)
        {
            return Err(LayoutError::PaperSize { paper });
        }
        if !(MIN_PITCH..=MAX_PITCH).contains(&patch) {
            return Err(LayoutError::PatchSize { patch });
        }
        if !(Millimetres::new(0.0)..=MAX_MARGIN).contains(&margin) {
            return Err(LayoutError::Margin { margin });
        }

        // Across the feed: the bars' outer edges stay between the lanes.
        let lane = margin.max(MIN_LANE);
        let leftmost = lane - paper.width * 0.5;
        let rightmost = paper.width * 0.5 - lane;
        let fitting = patches_in(rightmost - leftmost, patch).saturating_sub(2);
        if fitting == 0 {
            return Err(LayoutError::TooNarrow { width: paper.width, patch, lane });
        }
        // Where the left bar's outer edge goes for a number of passes: centred, or
        // moved left for the right bar, as far as the left lane allows.
        let place = |passes: usize| {
            let span = patch * (passes + 2) as f64;
            let right_outer_limit = RIGHT_BAR_CENTRE_LIMIT + patch * 0.5;
            let centred = span * -0.5;
            let left_outer = centred.min(right_outer_limit - span).max(leftmost);
            let right_centre = left_outer + span - patch * 0.5;
            (left_outer, right_centre)
        };
        // The most passes whose right bar the head still reaches; one pass at least.
        let passes = (1..=fitting)
            .rev()
            .find(|&passes| place(passes).1 <= MAX_RIGHT_BAR_CENTRE + Millimetres::new(FIT_SLACK))
            .unwrap_or(1);
        let (left_outer, _) = place(passes);

        // Along the feed: the rows between the leader and the trailer, what is left
        // over split between the two.
        let trailer = (margin + LABEL_LINE * 2.0).max(GENERATED_TRAILER);
        let room = paper.length - LEADER - trailer;
        // At least two rows fit whatever the paper, patch and margin: the shortest paper
        // less the leader and the longest trailer takes two of the largest patches.
        const {
            assert!(
                MIN_SHEET_LENGTH.get() - LEADER.get() - (MAX_MARGIN.get() + 2.0 * LABEL_LINE.get())
                    >= 2.0 * MAX_PITCH.get()
            );
        }
        let steps = patches_in(room, patch);
        let spare = (room - patch * steps as f64).max(Millimetres::new(0.0));

        Ok(Self {
            paper,
            patch,
            lane,
            passes,
            steps,
            grid_left: left_outer + patch,
            grid_top: LEADER + spare * 0.5,
        })
    }

    /// The paper.
    #[must_use]
    pub(crate) const fn paper(&self) -> Paper {
        self.paper
    }

    /// The side of a patch, the pitch of the grid on both axes and the width
    /// of a bar.
    #[must_use]
    pub(crate) const fn patch(&self) -> Millimetres {
        self.patch
    }

    /// The clear paper kept outside each bar: the margin, or [`MIN_LANE`] if
    /// that is more.
    #[must_use]
    pub(crate) const fn lane(&self) -> Millimetres {
        self.lane
    }

    /// Passes (columns) on a full sheet.
    #[must_use]
    pub(crate) const fn passes(&self) -> usize {
        self.passes
    }

    /// Steps (rows) in every pass.
    #[must_use]
    pub(crate) const fn steps(&self) -> usize {
        self.steps
    }

    /// The grid's left edge, x: where the left bar ends. The same on every
    /// sheet, a short last sheet included.
    #[must_use]
    pub(crate) const fn grid_left(&self) -> Millimetres {
        self.grid_left
    }

    /// The grid's bottom edge, y: where the labels start.
    #[must_use]
    pub(crate) fn grid_bottom(&self) -> Millimetres {
        self.grid_top + self.patch * self.steps as f64
    }

    /// The centre of the first patch (pass 0, step 0), x and y: `XY_ORIGIN`.
    #[must_use]
    pub(crate) fn origin(&self) -> (Millimetres, Millimetres) {
        (self.grid_left + self.patch * 0.5, self.grid_top + self.patch * 0.5)
    }

    /// The left edge of a pass, x.
    #[must_use]
    pub(crate) fn pass_left(&self, pass: usize) -> Millimetres {
        self.grid_left + self.patch * pass as f64
    }

    /// The top edge of a step, y.
    #[must_use]
    pub(crate) fn step_top(&self, step: usize) -> Millimetres {
        self.grid_top + self.patch * step as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mm(length: f64) -> Millimetres {
        Millimetres::new(length)
    }

    fn layout(paper: Paper, patch: f64) -> PageLayout {
        PageLayout::new(paper, mm(patch), DEFAULT_MARGIN).unwrap()
    }

    /// Paper below the grid, mm.
    fn trailer_mm(layout: &PageLayout) -> f64 {
        (layout.paper.length - layout.grid_bottom()).get()
    }

    fn close(found: Millimetres, expected: f64) -> bool {
        (found.get() - expected).abs() < 1e-9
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
            let (x, y) = layout.origin();
            assert!(close(x, origin.0) && close(y, origin.1), "{paper}: {x} {y}");
        }
        // Letter: bars -97.95 .. -87.95 and 82.05 .. 92.05, trailer 14 mm and half
        // the 5.4 mm left over.
        let letter = layout(Paper::LETTER, 10.0);
        assert!(close(letter.grid_left(), -87.95));
        assert!(close(letter.pass_left(17), 82.05));
        assert!(close(letter.grid_bottom(), 262.7));
        assert!((trailer_mm(&letter) - 16.7).abs() < 1e-9);
        assert_eq!(letter.passes() * letter.steps(), 374);
    }

    #[test]
    fn every_layout_keeps_the_lanes_and_the_leader() {
        let papers = [
            Paper::A4,
            Paper::A5,
            Paper::LETTER,
            Paper::LEGAL,
            Paper { width: MIN_SHEET_WIDTH, length: MIN_SHEET_LENGTH },
            Paper { width: MAX_SHEET_WIDTH, length: MAX_SHEET_LENGTH },
        ];
        for paper in papers {
            for patch in [6.0, 7.3, 10.0, 13.0, 20.0] {
                for margin in [0.0, 6.0, 12.5] {
                    let layout = PageLayout::new(paper, mm(patch), mm(margin)).unwrap();
                    let lane = margin.max(MIN_LANE.get());
                    let width = paper.width.get();
                    let left_outer = layout.grid_left().get() - patch;
                    let right_outer = layout.pass_left(layout.passes()).get() + patch;
                    let what = format!("{paper}, {patch} mm, margin {margin}");
                    assert!(left_outer >= lane - width / 2.0 - 1e-9, "{what}");
                    assert!(right_outer <= width / 2.0 - lane + 1e-9, "{what}");
                    assert!(layout.grid_top >= LEADER, "{what}");
                    let right_centre = right_outer - 0.5 * patch;
                    assert!(right_centre <= MAX_RIGHT_BAR_CENTRE.get() + 1e-6, "{what}");
                    let trailer = (margin + 2.0 * LABEL_LINE.get()).max(GENERATED_TRAILER.get());
                    assert!(trailer_mm(&layout) >= trailer - 1e-9, "{what}");
                    // One more row or pass would not fit.
                    assert!(trailer_mm(&layout) - trailer < 2.0 * patch, "{what}");
                }
            }
        }
    }

    #[test]
    fn the_right_bar_is_kept_near_the_centre_line() {
        // 100 mm wide with 6 mm patches: 11 passes fit centred, the right bar's
        // centre 36 mm out. Nothing is moved.
        let narrow = layout(Paper::new(100.0, 200.0), 6.0);
        assert_eq!(narrow.passes(), 11);
        assert!(close(narrow.grid_left(), -33.0));
        // Letter with 20 mm patches centres exactly at the limit (bar centre 80 mm).
        let wide = layout(Paper::LETTER, 20.0);
        assert!(close(wide.pass_left(wide.passes()) + mm(10.0), RIGHT_BAR_CENTRE_LIMIT.get()));
        // The widest sheet with 10 mm patches: 18 passes fit between the lanes, but
        // moved left to the lane their right bar's centre is at 92.5 mm, beyond the
        // head's reach. 17 are laid out, moved left to the lane: the centre at 82.5 mm.
        let widest = layout(Paper::new(225.0, 297.0), 10.0);
        assert_eq!(widest.passes(), 17);
        assert!(close(widest.grid_left() - mm(10.0), -102.5));
        assert!(close(widest.pass_left(17) + mm(5.0), 82.5));
        // 6 mm patches on it: 32 fit (centre 98.5 mm); 30 are laid out (86.5 mm).
        let small = layout(Paper::new(225.0, 297.0), 6.0);
        assert_eq!(small.passes(), 30);
        assert!(close(small.pass_left(30) + mm(3.0), 86.5));
    }

    #[test]
    fn refusals() {
        let new = |paper, patch, margin| PageLayout::new(paper, mm(patch), mm(margin)).unwrap_err();
        assert!(matches!(new(Paper::new(297.0, 420.0), 10.0, 6.0), LayoutError::PaperSize { .. }));
        assert!(matches!(
            new(Paper::new(f64::NAN, 297.0), 10.0, 6.0),
            LayoutError::PaperSize { .. }
        ));
        assert!(matches!(new(Paper::A4, 5.9, 6.0), LayoutError::PatchSize { .. }));
        assert!(matches!(new(Paper::A4, f64::NAN, 6.0), LayoutError::PatchSize { .. }));
        assert!(matches!(new(Paper::A4, 10.0, -1.0), LayoutError::Margin { .. }));
        assert!(matches!(new(Paper::A4, 10.0, f64::INFINITY), LayoutError::Margin { .. }));
        // 88.9 mm less two 30 mm lanes leaves 28.9 mm: no room for three 10 mm columns.
        let narrow = Paper { width: MIN_SHEET_WIDTH, length: mm(200.0) };
        assert!(matches!(new(narrow, 10.0, 30.0), LayoutError::TooNarrow { .. }));
        // The shortest paper with the largest patch and margin still takes two rows.
        let short = Paper { width: mm(200.0), length: MIN_SHEET_LENGTH };
        assert_eq!(PageLayout::new(short, MAX_PITCH, MAX_MARGIN).unwrap().steps(), 2);
    }

    #[test]
    fn papers_parse() {
        assert_eq!("a4".parse(), Ok(Paper::A4));
        assert_eq!("Letter".parse(), Ok(Paper::LETTER));
        assert_eq!("LEGAL".parse(), Ok(Paper::LEGAL));
        assert_eq!("a5".parse(), Ok(Paper::A5));
        assert_eq!("215.9x279.4".parse(), Ok(Paper::LETTER));
        assert_eq!(" 100 X 200".parse(), Ok(Paper::new(100.0, 200.0)));
        for bad in ["", "a3", "210", "210x", "x297", "210 by 297"] {
            assert!(bad.parse::<Paper>().is_err(), "{bad:?}");
        }
        assert_eq!(Paper::LETTER.to_string(), "215.9 x 279.4 mm");
    }
}

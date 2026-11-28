//! `dtp70 target`: a DTP70 chart for a target printed without alignment
//! bars, made from the `.ti2` `ArgyllCMS` ships for it.
//!
//! The patches (ids, locations, device values, expected XYZ) are taken from
//! that file as they are; what is added is how the target lies when it is
//! fed: the `XY_` geometry, `DTP70_ALIGNMENT "PATCHES"` and the clear paper
//! left of the grid (`DTP70_LEFT_MARGIN`), as [`crate::chart`] reads them.
//! The geometry is the target's as measured; the position of the grid on
//! the sheet fed (the target taped to a longer carrier sheet) is the user's,
//! with defaults for the recommended mounting. Pure: no files.

use clap::ValueEnum;
use dtp70::Millimetres;
use thiserror::Error;

use crate::cgats::{Cell, Document, Keyword, Table};
use crate::chart::{TARGET_INSTRUMENT, count_keyword, location_scheme};
use crate::generate::pdf::MM_PER_POINT;
use crate::generate::xy;

/// A target `dtp70 target` knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TargetKind {
    /// The GretagMacbeth Eye-One (i1) Scan Target 1.4: 16 x 18 patches,
    /// ArgyllCMS's `ref/i1_RGB_Scan_1.4.ti2`
    #[expect(
        clippy::doc_markdown,
        reason = "this doc comment is the help text of the value, which names a maker and a program as they are written"
    )]
    #[value(name = "i1-scan-1.4")]
    I1Scan14,
}

/// How a target's grid lies when it is fed, and what lies beside it: what `dtp70
/// target` adds to the target's own `.ti2`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TargetGeometry {
    /// The target's name.
    name: &'static str,
    /// Passes (`PASSES_IN_STRIPS2`), across the feed.
    passes: usize,
    /// Steps per pass (`STEPS_IN_PASS`), along the feed.
    steps: usize,
    /// The pitch across the feed, mm.
    pitch_x: f64,
    /// The pitch along the feed, mm.
    pitch_y: f64,
    /// Whether the passes run right to left as the target is fed.
    passes_reversed: bool,
    /// Whether the steps run toward the leading edge as the target is fed.
    steps_reversed: bool,
    /// The clear paper left of the grid, mm, per run of rows from the leading edge:
    /// (rows, margin), the runs adding up to `steps`.
    left_margins: &'static [(usize, f64)],
    /// Where the grid lies on the sheet fed when the target is mounted as recommended.
    recommended: Mounting,
    /// How the target is fed, as the operator is told.
    feeding: &'static str,
}

/// The i1 Scan Target 1.4 fed R end first, printed side up: the numbers 1 to 16 across
/// the feed (passes, left to right), the letters A to R along it (steps, R at the leading
/// edge, so the steps run toward it). Measured on a 300 dpi scan of one target: pitches
/// 9.514 and 11.987 mm (27 and 34 points, as Argyll's `.cht` for it has them); 28.4 mm of
/// paper left of the grid beside rows R to H (25 mm kept, for trimming), the title's
/// nearest stroke 5.0 mm from the grid beside rows G to A (4.5 mm kept). Recommended
/// mounting: the grid top 40 mm from the leading edge, as `dtp70 chart` lays its own
/// charts out, and the grid centred (16 passes of 27 points are 6 inches, 152.4 mm).
const I1_SCAN_1_4: TargetGeometry = TargetGeometry {
    name: "Eye-One (i1) Scan Target 1.4",
    passes: 16,
    steps: 18,
    pitch_x: 27.0 * MM_PER_POINT,
    pitch_y: 34.0 * MM_PER_POINT,
    passes_reversed: false,
    steps_reversed: true,
    left_margins: &[(11, 25.0), (7, 4.5)],
    recommended: Mounting { grid_top: Millimetres::new(40.0), grid_left: Millimetres::new(-76.2) },
    feeding: "R end first, printed side up",
};

/// Where the target's grid lies on the sheet fed, mm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mounting {
    /// The grid's top edge from the leading edge of the sheet fed.
    pub grid_top: Millimetres,
    /// The grid's left edge from the sheet's centre line (negative: left of
    /// it).
    pub grid_left: Millimetres,
}

/// The target's `.ti2` is not the one `dtp70 target` expects.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum TargetError {
    /// The file is not that target's `.ti2`.
    #[error("this is not ArgyllCMS's .ti2 of the {target}: {reason}")]
    NotTheTarget {
        /// The target expected.
        target: &'static str,
        /// What does not match.
        reason: String,
    },
}

impl TargetKind {
    /// The target's layout.
    const fn geometry(self) -> &'static TargetGeometry {
        match self {
            Self::I1Scan14 => &I1_SCAN_1_4,
        }
    }

    /// The target's name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.geometry().name
    }

    /// Where the grid lies when the target is mounted as recommended.
    #[must_use]
    pub const fn recommended_mounting(self) -> Mounting {
        self.geometry().recommended
    }

    /// How the target is fed, such as "R end first, printed side up".
    #[must_use]
    pub const fn feeding(self) -> &'static str {
        self.geometry().feeding
    }

    /// The DTP70 chart of the target mounted as `mounting` says, from the
    /// target's own `.ti2`: its first table with `TARGET_INSTRUMENT`,
    /// `ORIGINATOR` and `DESCRIPTOR` replaced and the geometry added.
    ///
    /// # Errors
    ///
    /// [`TargetError::NotTheTarget`] if `source` is not that `.ti2`.
    pub fn chart(self, source: &Document, mounting: Mounting) -> Result<Document, TargetError> {
        let geometry = self.geometry();
        let not_it = |reason: String| TargetError::NotTheTarget { target: self.name(), reason };
        if source.identifier != "CTI2" {
            return Err(not_it(format!("it starts with {}, not CTI2", source.identifier)));
        }
        let table = source.first_table().ok_or_else(|| not_it("it has no table".into()))?;
        geometry.check_source(table).map_err(not_it)?;

        let left_margins: Vec<String> = geometry
            .left_margins
            .iter()
            .flat_map(|&(rows, margin)| std::iter::repeat_n(format!("{margin}"), rows))
            .collect();
        let replaced = ["TARGET_INSTRUMENT", "ORIGINATOR", "DESCRIPTOR"];
        let (origin, pass_increment, step_increment) = geometry.xy(mounting);
        let added = [
            Keyword::new("DESCRIPTOR", format!("{}, laid out for the DTP70", self.name())),
            Keyword::new("ORIGINATOR", "dtp70 target"),
            Keyword::new("TARGET_INSTRUMENT", TARGET_INSTRUMENT),
            Keyword::new("XY_ORIGIN", origin),
            Keyword::new("XY_PASS_INCREMENT", pass_increment),
            Keyword::new("XY_STEP_INCREMENT", step_increment),
            Keyword::new("DTP70_ALIGNMENT", "PATCHES"),
            Keyword::new("DTP70_LEFT_MARGIN", left_margins.join(" ")),
        ];
        let keywords = added
            .into_iter()
            .chain(
                table
                    .keywords()
                    .iter()
                    .filter(|keyword| !replaced.contains(&keyword.name.as_str()))
                    .cloned(),
            )
            .collect();
        let mut chart = Table::new(keywords, table.fields().to_vec())
            .map_err(|error| not_it(error.to_string()))?;
        for row in table.rows() {
            chart.push_row(row.clone()).map_err(|error| not_it(error.to_string()))?;
        }
        Ok(Document { identifier: "CTI2".to_owned(), tables: vec![chart] })
    }
}

impl TargetGeometry {
    /// The `XY_ORIGIN`, `XY_PASS_INCREMENT` and `XY_STEP_INCREMENT` values of the grid
    /// mounted as `mounting` says. The origin is the centre of the first patch in reading
    /// order (pass 0, step 0), which a reversed index puts at the far end of its axis; a
    /// reversed index's increment is negative.
    fn xy(&self, mounting: Mounting) -> (String, String, String) {
        let mm = Millimetres::new;
        let first = |count: usize, reversed: bool| if reversed { count as f64 - 0.5 } else { 0.5 };
        let signed = |pitch: f64, reversed: bool| if reversed { -pitch } else { pitch };
        let origin = xy(
            mounting.grid_left + mm(self.pitch_x * first(self.passes, self.passes_reversed)),
            mounting.grid_top + mm(self.pitch_y * first(self.steps, self.steps_reversed)),
        );
        (
            origin,
            xy(mm(signed(self.pitch_x, self.passes_reversed)), mm(0.0)),
            xy(mm(0.0), mm(signed(self.pitch_y, self.steps_reversed))),
        )
    }

    /// Whether `table` is this target's: its steps and passes, the expected XYZ, and one
    /// patch at every location of the grid, read with the table's own index patterns
    /// (`STRIP_INDEX_PATTERN`, `PATCH_INDEX_PATTERN`, `INDEX_ORDER`). The reason if not.
    fn check_source(&self, table: &Table) -> Result<(), String> {
        let count_is = |name: &str, wanted: usize| match count_keyword(table, name, usize::MAX) {
            Some(count) if count == wanted => Ok(()),
            _ => Err(format!("{name} is {:?}, not \"{wanted}\"", table.keyword(name))),
        };
        count_is("STEPS_IN_PASS", self.steps)?;
        count_is("PASSES_IN_STRIPS2", self.passes)?;
        for field in ["SAMPLE_ID", "XYZ_X", "XYZ_Y", "XYZ_Z"] {
            if table.field_index(field).is_none() {
                return Err(format!("it has no {field} field"));
            }
        }
        let location = table
            .field_index("SAMPLE_LOC")
            .ok_or_else(|| "it has no SAMPLE_LOC field".to_owned())?;
        let scheme = location_scheme(table).map_err(|error| error.to_string())?;
        let mut seen = vec![false; self.passes * self.steps];
        for row in table.rows() {
            let name = row.get(location).and_then(Cell::as_text).unwrap_or_default();
            let cell = scheme
                .indexes(&name)
                .filter(|&(pass, step)| pass < self.passes && step < self.steps)
                .map(|(pass, step)| pass * self.steps + step)
                .ok_or_else(|| format!("it has a patch at '{name}'"))?;
            match seen.get_mut(cell) {
                Some(slot) if !*slot => *slot = true,
                _ => return Err(format!("it has two patches at '{name}'")),
            }
        }
        if seen.iter().all(|&seen| seen) {
            Ok(())
        } else {
            Err(format!(
                "it has {} patches, not one at each of its {} locations",
                table.rows().len(),
                seen.len()
            ))
        }
    }
}

/// The text of a `.ti2` laid out as `ArgyllCMS`'s `ref/i1_RGB_Scan_1.4.ti2` (its
/// keywords, `KEYWORD` lines and tabs) with synthetic values, its first `patches`
/// patches (288 for all): every device value 50, and X = Y = Z dark on the R row and on
/// number 1 of every second row from R (the rows an X check is made before), one of nine
/// levels elsewhere, so that every row boundary of the target fed R end first has an
/// edge. For tests and demonstrations: no patch data of the real target.
#[cfg(any(test, feature = "simulate"))]
#[must_use]
pub fn synthetic_i1_ti2(patches: usize) -> String {
    use std::fmt::Write as _;

    let mut text = String::from(
        "CTI2\t\t\t\t\t\t\t\n\t\t\t\t\t\t\t\n\
         DESCRIPTOR \"Argyll Calibration Target chart information 2 for Eye-One Scan Target 1.4\"\n\
         ORIGINATOR \"Argyll printtarg\"         \t\n\
         CREATED \"Wed Sep 12 00:02:26 2007\"      \t\n\
         KEYWORD \"TARGET_INSTRUMENT\"          \t\n\
         TARGET_INSTRUMENT \"GretagMacbeth i1 Pro\"\t\n\
         KEYWORD \"COLOR_REP\"          \t\nCOLOR_REP \"RGB\"          \t\n\
         KEYWORD \"STEPS_IN_PASS\"          \t\nSTEPS_IN_PASS \"18\"          \t\n\
         KEYWORD \"PASSES_IN_STRIPS2\"          \t\nPASSES_IN_STRIPS2 \"16\"          \t\n\
         KEYWORD \"STRIP_INDEX_PATTERN\"          \t\n\
         STRIP_INDEX_PATTERN \"0-9,@-9,@-9;1-999\"\t\n\
         KEYWORD \"PATCH_INDEX_PATTERN\"          \t\n\
         PATCH_INDEX_PATTERN \"A-Z, A-Z\"\t\n\
         KEYWORD \"INDEX_ORDER\"          \t\nINDEX_ORDER \"PATCH_THEN_STRIP\"          \t\n\
         KEYWORD \"SAMPLE_LOC\"          \t\n\
         NUMBER_OF_FIELDS 8          \t\nBEGIN_DATA_FORMAT           \t\n\
         SAMPLE_ID SAMPLE_LOC RGB_R RGB_G RGB_B XYZ_X XYZ_Y XYZ_Z    \t\n\
         END_DATA_FORMAT           \t\n\t\n",
    );
    // Writing to a String cannot fail.
    let _ = writeln!(text, "NUMBER_OF_SETS\t{patches}\t\t\t\t\t\t\nBEGIN_DATA\t\t\t\t\t\t\t");
    let locations = (0_u32..18)
        .zip('A'..='R')
        .flat_map(|(letter, name)| (1_u32..=16).map(move |number| (letter, name, number)));
    for (id, (letter, name, number)) in (1..=patches).zip(locations) {
        // Rows from the leading edge, R first; columns from number 1.
        let (row, col) = (17 - letter, number - 1);
        let mut k = (row * 7 + col * 11 + (row * col) % 5) % 9;
        if row == 0 || (col == 0 && row.is_multiple_of(2)) {
            k %= 4;
        }
        let y = (0.03 + 0.1 * f64::from(k)) * 90.0;
        let _ = writeln!(text, "{id}\t\"{name}{number}\"  \t50\t50\t50\t{y}\t{y}\t{y}");
    }
    text.push_str("END_DATA\t\t\t\t\t\t\t\n");
    text
}

#[cfg(test)]
mod tests;

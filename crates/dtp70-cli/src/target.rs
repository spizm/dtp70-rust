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
use crate::chart::TARGET_INSTRUMENT;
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

/// One point, mm: the unit of the target's printed grid.
const POINT: f64 = 25.4 / 72.0;

/// The i1 Scan Target 1.4 fed R end first, printed side up: the numbers 1 to
/// 16 across the feed (passes, left to right), the letters A to R along it
/// (steps, R at the leading edge, so the steps run toward it).
mod i1 {
    use super::POINT;

    /// Passes: the numbers.
    pub(super) const PASSES: usize = 16;
    /// Steps: the letters.
    pub(super) const STEPS: usize = 18;
    /// The pitch across the feed, mm: 27 points, as Argyll's `.cht` for the
    /// target has it; 9.514 mm measured on a 300 dpi scan of one target.
    pub(super) const PITCH_X: f64 = 27.0 * POINT;
    /// The pitch along the feed, mm: 34 points; 11.987 mm measured.
    pub(super) const PITCH_Y: f64 = 34.0 * POINT;
    /// The rows (from the leading edge, R first) beside which the paper left
    /// of the grid is clear: R to H. On the target measured, 28.4 mm of paper
    /// lie left of the grid.
    pub(super) const CLEAR_ROWS: usize = 11;
    /// Clear paper left of the grid beside rows R to H, mm: the target's 28.4
    /// less a margin for trimming.
    pub(super) const CLEAR_MARGIN: f64 = 25.0;
    /// Clear paper left of the grid beside rows G to A, mm: the title's
    /// nearest stroke is 5.0 mm from the grid on the target measured.
    pub(super) const TITLE_MARGIN: f64 = 4.5;
}

/// Where the target's grid lies on the sheet fed, mm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mounting {
    /// The grid's top edge from the leading edge of the sheet fed.
    pub grid_top: Millimetres,
    /// The grid's left edge from the sheet's centre line (negative: left of
    /// it).
    pub grid_left: Millimetres,
}

impl Mounting {
    /// The recommended mounting: the grid top 40 mm from the leading edge,
    /// as `dtp70 chart` lays its own charts out, and the grid centred (16
    /// passes of 27 points are 6 inches, 152.4 mm).
    pub const RECOMMENDED: Self =
        Self { grid_top: Millimetres::new(40.0), grid_left: Millimetres::new(-76.2) };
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
    /// The target's name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::I1Scan14 => "Eye-One (i1) Scan Target 1.4",
        }
    }

    /// The DTP70 chart of the target mounted as `mounting` says, from the
    /// target's own `.ti2`: its first table with `TARGET_INSTRUMENT`,
    /// `ORIGINATOR` and `DESCRIPTOR` replaced and the geometry added.
    ///
    /// # Errors
    ///
    /// [`TargetError::NotTheTarget`] if `source` is not that `.ti2`.
    pub fn chart(self, source: &Document, mounting: Mounting) -> Result<Document, TargetError> {
        let not_it = |reason: String| TargetError::NotTheTarget { target: self.name(), reason };
        if source.identifier != "CTI2" {
            return Err(not_it(format!("it starts with {}, not CTI2", source.identifier)));
        }
        let table = source.first_table().ok_or_else(|| not_it("it has no table".into()))?;
        check_i1(table).map_err(not_it)?;

        let left_margins: Vec<String> = (0..i1::STEPS)
            .map(|row| if row < i1::CLEAR_ROWS { i1::CLEAR_MARGIN } else { i1::TITLE_MARGIN })
            .map(|margin| format!("{margin}"))
            .collect();
        // XY_ORIGIN is the centre of A1: number 1 at the left, A the last row.
        let mm = Millimetres::new;
        let origin_x = mounting.grid_left + mm(i1::PITCH_X / 2.0);
        let origin_y = mounting.grid_top + mm(i1::PITCH_Y * (i1::STEPS as f64 - 0.5));
        let replaced = ["TARGET_INSTRUMENT", "ORIGINATOR", "DESCRIPTOR"];
        let added = [
            Keyword::new("DESCRIPTOR", format!("{}, laid out for the DTP70", self.name())),
            Keyword::new("ORIGINATOR", "dtp70 target"),
            Keyword::new("TARGET_INSTRUMENT", TARGET_INSTRUMENT),
            Keyword::new("XY_ORIGIN", xy(origin_x, origin_y)),
            Keyword::new("XY_PASS_INCREMENT", xy(mm(i1::PITCH_X), mm(0.0))),
            Keyword::new("XY_STEP_INCREMENT", xy(mm(0.0), mm(-i1::PITCH_Y))),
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

/// Whether `table` is the i1 Scan Target 1.4's: 18 steps of 16 passes,
/// letters for the steps and numbers for the passes, every location from A1
/// to R16 once, and the expected XYZ. The reason if not.
fn check_i1(table: &Table) -> Result<(), String> {
    let keyword_is = |name: &str, wanted: &str| {
        let value = table.keyword(name).map(str::trim);
        if value == Some(wanted) {
            Ok(())
        } else {
            Err(format!("{name} is {value:?}, not \"{wanted}\""))
        }
    };
    keyword_is("STEPS_IN_PASS", "18")?;
    keyword_is("PASSES_IN_STRIPS2", "16")?;
    keyword_is("INDEX_ORDER", "PATCH_THEN_STRIP")?;
    keyword_is("PATCH_INDEX_PATTERN", "A-Z, A-Z")?;
    for field in ["SAMPLE_ID", "XYZ_X", "XYZ_Y", "XYZ_Z"] {
        if table.field_index(field).is_none() {
            return Err(format!("it has no {field} field"));
        }
    }
    let location =
        table.field_index("SAMPLE_LOC").ok_or_else(|| "it has no SAMPLE_LOC field".to_owned())?;
    let mut seen = vec![false; i1::PASSES * i1::STEPS];
    for row in table.rows() {
        let name = row.get(location).and_then(Cell::as_text).unwrap_or_default();
        let cell = i1_cell(&name).ok_or_else(|| format!("it has a patch at '{name}'"))?;
        match seen.get_mut(cell) {
            Some(slot) if !*slot => *slot = true,
            _ => return Err(format!("it has two patches at '{name}'")),
        }
    }
    if seen.iter().all(|&seen| seen) {
        Ok(())
    } else {
        Err(format!("it has {} patches, not one at each of A1 to R16", table.rows().len()))
    }
}

/// The index of an i1 location, `A1` to `R16`: letter major.
fn i1_cell(location: &str) -> Option<usize> {
    let mut chars = location.chars();
    let letter = chars.next().filter(char::is_ascii_uppercase)?;
    let step = usize::from(u8::try_from(letter).ok()? - b'A');
    let number: usize = chars.as_str().parse().ok()?;
    (step < i1::STEPS && (1..=i1::PASSES).contains(&number)).then(|| step * i1::PASSES + number - 1)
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

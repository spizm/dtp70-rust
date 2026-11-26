//! The patches to print, read from a `.ti1`.
//!
//! A `.ti1` is the CGATS file `ArgyllCMS`'s `targen` writes: identifier
//! `CTI1`, the keyword `COLOR_REP` naming the device's colour space, and a
//! first table with one row per patch: `SAMPLE_ID`, the device values in
//! percent and, as `targen` writes them, the expected `XYZ_X`, `XYZ_Y` and
//! `XYZ_Z`. Later tables (the colours of other instruments' spacers) are not
//! used.

use thiserror::Error;

use super::pdf::Fill;
use crate::cgats::{Cell, Document, Keyword, ParseError, Table};
use crate::chart::PADDING_ID;
use crate::colorimetry::Xyz;

/// The identifier line of a `.ti1`.
pub(crate) const TI1_IDENTIFIER: &str = "CTI1";

/// Most patches a `.ti1` may have: a sanity limit, well above any real chart.
/// What a chart can hold on a given paper is checked when it is laid out.
pub(crate) const MAX_PATCHES: usize = 100_000;

/// How far outside 0 to 100 percent a device value may be and still be taken
/// as the limit it rounds to.
const PERCENT_SLACK: f64 = 1e-3;

/// The keywords of a `.ti1` that go into the `.ti2`, in the order
/// `printtarg` writes them. `COLOR_REP` follows them.
const CARRIED_KEYWORDS: [&str; 10] = [
    "SINGLE_DIM_STEPS",
    "COMP_GREY_STEPS",
    "MULTI_DIM_STEPS",
    "FULL_SPREAD_PATCHES",
    "ACCURATE_EXPECTED_VALUES",
    "APPROX_WHITE_POINT",
    "TOTAL_INK_LIMIT",
    "FINAL_TOTAL_INK_LIMIT",
    "TEXT_SPACER_TOTAL_INK_LIMIT",
    "FINAL_TEXT_SPACER_TOTAL_INK_LIMIT",
];

/// The fields of the expected XYZ.
pub(super) const XYZ_FIELDS: [&str; 3] = ["XYZ_X", "XYZ_Y", "XYZ_Z"];

/// A device colour space a chart can be printed in: a `COLOR_REP` whose
/// values map onto one of the device colour spaces of a print file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorModel {
    /// `W`: one additive channel, 100 is white.
    White,
    /// `K`: one ink, 100 is black.
    Black,
    /// `RGB` and `iRGB`: 100, 100, 100 is white.
    Rgb,
    /// `CMY`: three inks.
    Cmy,
    /// `CMYK`: four inks.
    Cmyk,
}

impl ColorModel {
    /// The model of a `COLOR_REP`, or `None` for one that cannot be printed
    /// (more than four inks, or not a device space).
    #[must_use]
    pub(crate) fn from_color_rep(color_rep: &str) -> Option<Self> {
        match color_rep {
            "W" => Some(Self::White),
            "K" => Some(Self::Black),
            "RGB" | "iRGB" => Some(Self::Rgb),
            "CMY" => Some(Self::Cmy),
            "CMYK" => Some(Self::Cmyk),
            _ => None,
        }
    }

    /// The device fields of the model, in the order of its channels.
    #[must_use]
    pub(crate) const fn fields(self) -> &'static [&'static str] {
        match self {
            Self::White => &["GRAY_W"],
            Self::Black => &["GRAY_K"],
            Self::Rgb => &["RGB_R", "RGB_G", "RGB_B"],
            Self::Cmy => &["CMY_C", "CMY_M", "CMY_Y"],
            Self::Cmyk => &["CMYK_C", "CMYK_M", "CMYK_Y", "CMYK_K"],
        }
    }

    /// The colour space of the print file, as the summary names it.
    #[must_use]
    pub(crate) const fn print_space(self) -> &'static str {
        match self {
            Self::White | Self::Black => "DeviceGray",
            Self::Rgb => "DeviceRGB",
            Self::Cmy | Self::Cmyk => "DeviceCMYK",
        }
    }

    /// The colour device values (percent, in the order of
    /// [`ColorModel::fields`]) are printed as. A missing value is taken as 0.
    #[must_use]
    pub(crate) fn fill(self, percent: &[f64]) -> Fill {
        let channel =
            |index: usize| percent.get(index).map_or(0.0, |value| (value / 100.0).clamp(0.0, 1.0));
        match self {
            Self::White => Fill::Gray(channel(0)),
            Self::Black => Fill::Gray(1.0 - channel(0)),
            Self::Rgb => Fill::Rgb([channel(0), channel(1), channel(2)]),
            Self::Cmy => Fill::Cmyk([channel(0), channel(1), channel(2), 0.0]),
            Self::Cmyk => Fill::Cmyk([channel(0), channel(1), channel(2), channel(3)]),
        }
    }

    /// The colour of the alignment bars and the labels: the black of the
    /// space. With black ink that ink alone, so that no ink limit is passed;
    /// with three inks and no black, as much of each as `ink_limit_percent`
    /// (the total of the inks, if the patch set has a limit) allows.
    #[must_use]
    pub(crate) fn mark(self, ink_limit_percent: Option<f64>) -> Fill {
        match self {
            Self::White | Self::Black => Fill::Gray(0.0),
            Self::Rgb => Fill::Rgb([0.0; 3]),
            Self::Cmy => {
                let each = ink_limit_percent.map_or(1.0, |limit| (limit / 300.0).clamp(0.0, 1.0));
                Fill::Cmyk([each, each, each, 0.0])
            }
            Self::Cmyk => Fill::Cmyk([0.0, 0.0, 0.0, 1.0]),
        }
    }
}

/// A `.ti1` that cannot be made into a chart. Every message names the
/// keyword, field or patch at fault.
#[derive(Debug, Clone, PartialEq, Error)]
#[non_exhaustive]
pub enum PatchSetError {
    /// The text is not a CGATS file.
    #[error("not a readable CGATS file: {0}")]
    Syntax(#[from] ParseError),
    /// The file is CGATS but not a `.ti1`.
    #[error("not a .ti1 file (it starts with {found}, not {TI1_IDENTIFIER})")]
    NotTi1 {
        /// The identifier found.
        found: String,
    },
    /// The first table has no rows (or there is no table).
    #[error("the file has no patches")]
    NoPatches,
    /// More patches than a chart can hold.
    #[error("the file has {count} patches; at most {MAX_PATCHES} are read")]
    TooManyPatches {
        /// Patches in the file.
        count: usize,
    },
    /// `COLOR_REP` is missing.
    #[error("the file has no COLOR_REP keyword")]
    NoColorRep,
    /// The colour space is one the print file cannot carry.
    #[error(
        "COLOR_REP \"{color_rep}\" cannot be printed: charts are made for W, K, RGB, iRGB, CMY \
         and CMYK devices"
    )]
    UnsupportedColorRep {
        /// The keyword's value.
        color_rep: String,
    },
    /// A field the chart needs is missing.
    #[error("the file has no {field} field")]
    MissingField {
        /// The field name.
        field: &'static str,
    },
    /// A patch has the id that marks a padding patch, which a read leaves out
    /// of its result.
    #[error(
        "patch {patch}: SAMPLE_ID 0 marks a padding patch, which a read leaves out of its \
         result: number the patches from 1"
    )]
    PaddingId {
        /// The 1-based position of the patch in the file.
        patch: usize,
    },
    /// A device or `XYZ_` value is not a number.
    #[error("patch {patch}: the value of {field} is not a number")]
    NotANumber {
        /// The 1-based position of the patch in the file.
        patch: usize,
        /// The field.
        field: &'static str,
    },
    /// A device value is not a percentage.
    #[error("patch {patch}: the value of {field}, {value}, is not within 0 to 100 percent")]
    OutOfRange {
        /// The 1-based position of the patch in the file.
        patch: usize,
        /// The field.
        field: &'static str,
        /// Its value.
        value: f64,
    },
}

/// One patch to print.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TargetPatch {
    /// `SAMPLE_ID`, as the `.ti1` has it.
    pub(crate) id: Cell,
    /// The device values in percent, 0 to 100, in the order of
    /// [`ColorModel::fields`].
    pub(crate) device: Vec<f64>,
    /// The expected XYZ (percent), if the `.ti1` has the three fields.
    pub(crate) expected_xyz: Option<Xyz>,
}

/// The patches of a `.ti1` and what the `.ti2` carries over from it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PatchSet {
    color_rep: String,
    model: ColorModel,
    carried_keywords: Vec<Keyword>,
    patches: Vec<TargetPatch>,
}

/// The column of a field the chart needs.
fn column(table: &Table, field: &'static str) -> Result<usize, PatchSetError> {
    table.field_index(field).ok_or(PatchSetError::MissingField { field })
}

impl PatchSet {
    /// Reads the patches from the text of a `.ti1`.
    ///
    /// # Errors
    ///
    /// A [`PatchSetError`]: the text is not CGATS or not a `.ti1`; it has no
    /// patches or too many; `COLOR_REP` is missing or names a space that
    /// cannot be printed; `SAMPLE_ID` or a device field is missing; a value
    /// is not a number, or a device value not a percentage.
    pub(crate) fn parse(text: &str) -> Result<Self, PatchSetError> {
        let document = Document::parse(text)?;
        if document.identifier != TI1_IDENTIFIER {
            return Err(PatchSetError::NotTi1 { found: document.identifier });
        }
        let table = document.first_table().filter(|table| !table.rows().is_empty());
        let table = table.ok_or(PatchSetError::NoPatches)?;
        if table.rows().len() > MAX_PATCHES {
            return Err(PatchSetError::TooManyPatches { count: table.rows().len() });
        }
        let color_rep = table.keyword("COLOR_REP").ok_or(PatchSetError::NoColorRep)?.to_owned();
        let model = ColorModel::from_color_rep(&color_rep)
            .ok_or_else(|| PatchSetError::UnsupportedColorRep { color_rep: color_rep.clone() })?;

        let id_column = column(table, "SAMPLE_ID")?;
        let device_columns = model
            .fields()
            .iter()
            .map(|&field| Ok((field, column(table, field)?)))
            .collect::<Result<Vec<_>, PatchSetError>>()?;
        // All three or none: a chart with part of an XYZ could not be checked with it.
        let xyz_columns: Option<Vec<(&'static str, usize)>> = XYZ_FIELDS
            .iter()
            .map(|&field| table.field_index(field).map(|column| (field, column)))
            .collect();

        let mut patches = Vec::with_capacity(table.rows().len());
        for (index, row) in table.rows().iter().enumerate() {
            let patch = index + 1;
            let number = |&(field, column): &(&'static str, usize)| {
                // `to_number`: so that the patch named is the one at fault, not the
                // first of a column one bad cell has made text.
                row.get(column)
                    .and_then(Cell::to_number)
                    .filter(|value| value.is_finite())
                    .ok_or(PatchSetError::NotANumber { patch, field })
            };
            let device = device_columns
                .iter()
                .map(|entry| {
                    let value = number(entry)?;
                    if !(-PERCENT_SLACK..=100.0 + PERCENT_SLACK).contains(&value) {
                        return Err(PatchSetError::OutOfRange { patch, field: entry.0, value });
                    }
                    Ok(value.clamp(0.0, 100.0))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let expected_xyz = match xyz_columns.as_deref() {
                Some([x, y, z]) => Some(Xyz { x: number(x)?, y: number(y)?, z: number(z)? }),
                _ => None,
            };
            let id = row
                .get(id_column)
                .filter(|id| id.as_text().as_deref() != Some(PADDING_ID))
                .cloned()
                .ok_or(PatchSetError::PaddingId { patch })?;
            patches.push(TargetPatch { id, device, expected_xyz });
        }

        let carried_keywords = CARRIED_KEYWORDS
            .iter()
            .filter_map(|&name| Some(Keyword::new(name, table.keyword(name)?)))
            .collect();
        Ok(Self { color_rep, model, carried_keywords, patches })
    }

    /// `COLOR_REP`, as the `.ti1` has it.
    #[must_use]
    pub(crate) fn color_rep(&self) -> &str {
        &self.color_rep
    }

    /// The colour of the alignment bars and the labels: the black of the
    /// patches' space, within the patch set's `TOTAL_INK_LIMIT` if it has one.
    #[must_use]
    pub(crate) fn mark(&self) -> Fill {
        let limit = self
            .carried_keywords
            .iter()
            .find(|keyword| keyword.name == "TOTAL_INK_LIMIT")
            .and_then(|keyword| keyword.value.trim().parse::<f64>().ok())
            .filter(|limit| limit.is_finite());
        self.model.mark(limit)
    }

    /// The colour model the patches are printed in.
    #[must_use]
    pub(crate) const fn model(&self) -> ColorModel {
        self.model
    }

    /// The keywords the `.ti2` carries over (`APPROX_WHITE_POINT`,
    /// `TOTAL_INK_LIMIT`, ...), in the order `printtarg` writes them.
    #[must_use]
    pub(crate) fn carried_keywords(&self) -> &[Keyword] {
        &self.carried_keywords
    }

    /// The patches in the order of the file.
    #[must_use]
    pub(crate) fn patches(&self) -> &[TargetPatch] {
        &self.patches
    }

    /// Whether the patches have an expected XYZ, which a read's wrong-sheet
    /// check needs.
    #[must_use]
    pub(crate) fn has_expected_xyz(&self) -> bool {
        // All patches have one or none has: the fields are the table's.
        self.patches.first().is_some_and(|patch| patch.expected_xyz.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ti1(keywords: &str, fields: &str, rows: &[&str]) -> String {
        format!(
            "CTI1   \n\n{keywords}\nNUMBER_OF_FIELDS {}\nBEGIN_DATA_FORMAT\n{fields}\n\
             END_DATA_FORMAT\n\nNUMBER_OF_SETS {}\nBEGIN_DATA\n{}\nEND_DATA\n",
            fields.split_whitespace().count(),
            rows.len(),
            rows.join("\n"),
        )
    }

    const RGB_FIELDS: &str = "SAMPLE_ID RGB_R RGB_G RGB_B XYZ_X XYZ_Y XYZ_Z";

    #[test]
    fn a_targen_file_is_read() {
        let text = ti1(
            "ORIGINATOR \"Argyll targen\"\nAPPROX_WHITE_POINT \"95.1 100.0 108.8\"\n\
             COLOR_REP \"iRGB\"\nWHITE_COLOR_PATCHES \"4\"\nTOTAL_INK_LIMIT \"300.0\"\n\
             SINGLE_DIM_STEPS \"11\"\n",
            RGB_FIELDS,
            &["1 100.0000 100.0000 100.0000 95.10649 100.0000 108.8440", "2 0 50 100.0005 1 2 3"],
        );
        let set = PatchSet::parse(&text).unwrap();
        assert_eq!((set.color_rep(), set.model()), ("iRGB", ColorModel::Rgb));
        assert!(set.has_expected_xyz());
        let [white, other] = set.patches() else { panic!("two patches") };
        assert_eq!(white.id, Cell::Integer(1));
        assert_eq!(white.device, [100.0, 100.0, 100.0]);
        assert_eq!(white.expected_xyz, Some(Xyz { x: 95.10649, y: 100.0, z: 108.844 }));
        // A value a rounding hair over the limit is the limit.
        assert_eq!(other.device, [0.0, 50.0, 100.0]);
        // printtarg's order, not the file's; what is not carried is left out.
        let carried: Vec<_> = set.carried_keywords().iter().map(|k| k.name.as_str()).collect();
        assert_eq!(carried, ["SINGLE_DIM_STEPS", "APPROX_WHITE_POINT", "TOTAL_INK_LIMIT"]);
    }

    #[test]
    fn xyz_is_optional_and_later_tables_are_ignored() {
        let mut text =
            ti1("COLOR_REP \"CMYK\"\n", "SAMPLE_ID CMYK_C CMYK_M CMYK_Y CMYK_K", &["1 0 0 0 100"]);
        text.push_str(&ti1("DENSITY_EXTREME_VALUES \"8\"\n", "INDEX CMYK_C", &["0 100"]));
        let set = PatchSet::parse(&text).unwrap();
        assert_eq!(set.model(), ColorModel::Cmyk);
        assert!(!set.has_expected_xyz());
        assert_eq!(set.patches().len(), 1);
    }

    #[test]
    fn refusals_name_what_is_wrong() {
        let parse = |text: &str| PatchSet::parse(text).unwrap_err();
        assert!(matches!(parse("CTI1\nCOLOR_REP \"unclosed\n"), PatchSetError::Syntax(_)));
        assert_eq!(parse("nothing"), PatchSetError::NotTi1 { found: "nothing".into() });
        let not_ti1 =
            ti1("COLOR_REP \"RGB\"\n", RGB_FIELDS, &["1 0 0 0 0 0 0"]).replace("CTI1", "CTI2");
        assert_eq!(parse(&not_ti1), PatchSetError::NotTi1 { found: "CTI2".into() });
        assert_eq!(parse(&ti1("", RGB_FIELDS, &["1 0 0 0 0 0 0"])), PatchSetError::NoColorRep);
        assert_eq!(
            parse(&ti1("COLOR_REP \"CMYKOG\"\n", RGB_FIELDS, &["1 0 0 0 0 0 0"])),
            PatchSetError::UnsupportedColorRep { color_rep: "CMYKOG".into() }
        );
        assert_eq!(
            parse(&ti1("COLOR_REP \"CMYK\"\n", RGB_FIELDS, &["1 0 0 0 0 0 0"])),
            PatchSetError::MissingField { field: "CMYK_C" }
        );
        assert_eq!(
            parse(&ti1("COLOR_REP \"RGB\"\n", "RGB_R RGB_G RGB_B", &["0 0 0"])),
            PatchSetError::MissingField { field: "SAMPLE_ID" }
        );
        assert_eq!(
            parse(&ti1("COLOR_REP \"RGB\"\n", RGB_FIELDS, &["1 0 0 0 0 0 0", "2 0 x 0 0 0 0"])),
            PatchSetError::NotANumber { patch: 2, field: "RGB_G" }
        );
        assert_eq!(
            parse(&ti1("COLOR_REP \"RGB\"\n", RGB_FIELDS, &["1 0 0 100.5 0 0 0"])),
            PatchSetError::OutOfRange { patch: 1, field: "RGB_B", value: 100.5 }
        );
        assert_eq!(
            parse(&ti1("COLOR_REP \"RGB\"\n", RGB_FIELDS, &["1 0 0 0 0 y 0"])),
            PatchSetError::NotANumber { patch: 1, field: "XYZ_Y" }
        );
    }

    #[test]
    fn a_patch_with_the_padding_id_is_refused() {
        let text = ti1("COLOR_REP \"RGB\"\n", RGB_FIELDS, &["0 0 0 0 0 0 0", "1 0 0 0 0 0 0"]);
        assert_eq!(PatchSet::parse(&text).unwrap_err(), PatchSetError::PaddingId { patch: 1 });
    }

    #[test]
    fn three_ink_bars_keep_to_the_ink_limit() {
        assert_eq!(ColorModel::Cmy.mark(None), Fill::Cmyk([1.0, 1.0, 1.0, 0.0]));
        assert_eq!(ColorModel::Cmy.mark(Some(240.0)), Fill::Cmyk([0.8, 0.8, 0.8, 0.0]));
        assert_eq!(ColorModel::Cmy.mark(Some(400.0)), Fill::Cmyk([1.0, 1.0, 1.0, 0.0]));
        assert_eq!(ColorModel::Cmyk.mark(Some(240.0)), Fill::Cmyk([0.0, 0.0, 0.0, 1.0]));
        let fields = "SAMPLE_ID CMY_C CMY_M CMY_Y";
        let limited = ti1("COLOR_REP \"CMY\"\nTOTAL_INK_LIMIT \"240.0\"\n", fields, &["1 0 0 0"]);
        assert_eq!(PatchSet::parse(&limited).unwrap().mark(), Fill::Cmyk([0.8, 0.8, 0.8, 0.0]));
        let free = ti1("COLOR_REP \"CMY\"\n", fields, &["1 0 0 0"]);
        assert_eq!(PatchSet::parse(&free).unwrap().mark(), Fill::Cmyk([1.0, 1.0, 1.0, 0.0]));
    }

    #[test]
    fn device_values_become_print_colours() {
        assert_eq!(ColorModel::White.fill(&[25.0]), Fill::Gray(0.25));
        assert_eq!(ColorModel::Black.fill(&[25.0]), Fill::Gray(0.75));
        assert_eq!(ColorModel::Rgb.fill(&[100.0, 50.0, 0.0]), Fill::Rgb([1.0, 0.5, 0.0]));
        assert_eq!(ColorModel::Cmy.fill(&[100.0, 50.0, 0.0]), Fill::Cmyk([1.0, 0.5, 0.0, 0.0]));
        assert_eq!(
            ColorModel::Cmyk.fill(&[0.0, 10.0, 20.0, 30.0]),
            Fill::Cmyk([0.0, 0.1, 0.2, 0.3])
        );
        // Out of range and missing values cannot leave the space.
        assert_eq!(ColorModel::Rgb.fill(&[150.0, -5.0]), Fill::Rgb([1.0, 0.0, 0.0]));
        for model in [
            ColorModel::White,
            ColorModel::Black,
            ColorModel::Rgb,
            ColorModel::Cmy,
            ColorModel::Cmyk,
        ] {
            // The mark is the black of the space the patches are printed in.
            assert_eq!(
                std::mem::discriminant(&model.mark(None)),
                std::mem::discriminant(&model.fill(&[0.0; 4])),
                "{model:?}"
            );
        }
    }
}

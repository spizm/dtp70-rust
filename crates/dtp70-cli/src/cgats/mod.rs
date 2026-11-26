//! The CGATS text format of `ArgyllCMS` `.ti2` (chart) and `.ti3` (measurement)
//! files: a reader and a writer.
//!
//! A file is an identifier line (`CTI2`, `CTI3`, ...) and one or more
//! [`Table`]s. A table has keywords (a name and a text value), a list of
//! fields (column names) and rows of [`Cell`]s:
//!
//! ```text
//! CTI3
//! NAME "value"
//! NUMBER_OF_FIELDS 3
//! BEGIN_DATA_FORMAT
//! SAMPLE_ID SAMPLE_LOC RGB_R
//! END_DATA_FORMAT
//! NUMBER_OF_SETS 1
//! BEGIN_DATA
//! 1 "A1" 100.0000
//! END_DATA
//! ```
//!
//! A keyword value is bare or quoted; a quoted string holds a quote as two
//! quotes; `#` starts a comment outside quotes; lines end in LF or CRLF;
//! numbers use a decimal point. `KEYWORD name` declarations are skipped.
//!
//! The reader takes untrusted text: every failure is a [`ParseError`] with
//! the line number and what is wrong. The writer produces the layout
//! Argyll's own writer produces, so a file read and written again is
//! identical when Argyll wrote it.

mod number;
mod parse;
mod write;

use std::borrow::Cow;

pub use number::{NotANumber, NotFinite, format_real, parse_numbers};
pub(crate) use number::{NumberToken, classify_number};
pub use parse::{ParseError, ParseProblem};
use thiserror::Error;
pub use write::quote;

/// A parsed or constructed CGATS file.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    /// The first line of the file: `CTI2`, `CTI3`, and so on.
    pub identifier: String,
    /// The tables, in file order. A `.ti2` made by `printtarg` has one; a
    /// second holds a calibration.
    pub tables: Vec<Table>,
}

/// One keyword of a table: a name and its text value (without quotes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keyword {
    /// The keyword name, for example `XY_ORIGIN`.
    pub name: String,
    /// Its value with the quotes removed, for example `-82.950000 47.700000`.
    pub value: String,
}

impl Keyword {
    /// A keyword with a value.
    pub fn new(name: &str, value: impl Into<String>) -> Self {
        Self { name: name.to_owned(), value: value.into() }
    }
}

/// One value of a table row. Each cell knows how it is written, so a row
/// cannot disagree with its own formatting.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    /// A real number, written with 6 significant digits ([`format_real`]).
    Real(f64),
    /// A whole number, written as it is.
    Integer(i64),
    /// Text, written bare when it can be (no white space, quote or `#`).
    Text(String),
    /// Text, always written in quotes (`SAMPLE_LOC`).
    Quoted(String),
}

impl Cell {
    /// The number of a [`Cell::Real`] or [`Cell::Integer`] cell.
    #[must_use]
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Self::Real(value) => Some(*value),
            Self::Integer(value) => Some(*value as f64),
            Self::Text(_) | Self::Quoted(_) => None,
        }
    }

    /// The number the cell's text spells, whatever kind its column was given:
    /// one cell that is not a number makes a whole column text, and this
    /// still reads the cells of it that are numbers. Quoted text is not a
    /// number.
    #[must_use]
    pub fn to_number(&self) -> Option<f64> {
        match self {
            Self::Text(text) => match classify_number(text)? {
                NumberToken::Integer(value) => Some(value as f64),
                NumberToken::Real(value) => Some(value),
            },
            _ => self.as_number(),
        }
    }

    /// The cell as text: the text of a text cell, or a whole number written
    /// out. A real number gives `None`.
    #[must_use]
    pub fn as_text(&self) -> Option<Cow<'_, str>> {
        match self {
            Self::Text(text) | Self::Quoted(text) => Some(Cow::Borrowed(text)),
            Self::Integer(value) => Some(Cow::Owned(value.to_string())),
            Self::Real(_) => None,
        }
    }
}

/// A row was pushed onto a table with the wrong number of cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a row of {found} cells does not fit a table of {expected} fields")]
pub struct RowLengthError {
    /// The number of fields of the table.
    pub expected: usize,
    /// The number of cells of the row.
    pub found: usize,
}

/// A keyword or field name that cannot be written to a file.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{name:?} is not a usable CGATS name: it is empty, or holds white space, a quote or #")]
pub struct NameError {
    /// The refused name.
    pub name: String,
}

/// Refuses a keyword or field name that would make the written file
/// unreadable: empty, or holding white space, a quote or `#`.
fn check_name(name: &str) -> Result<(), NameError> {
    if name.is_empty() || name.chars().any(|c| c.is_ascii_whitespace() || c == '"' || c == '#') {
        return Err(NameError { name: name.to_owned() });
    }
    Ok(())
}

/// A table: keywords, field names and rows.
///
/// Every row has one cell per field; [`Table::push_row`] keeps that true.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    keywords: Vec<Keyword>,
    fields: Vec<String>,
    rows: Vec<Vec<Cell>>,
}

impl Table {
    /// Makes a table with no rows.
    ///
    /// # Errors
    ///
    /// [`NameError`] if a keyword or field name is empty or holds white
    /// space, a quote or `#`, which would make the written file unreadable.
    pub fn new(keywords: Vec<Keyword>, fields: Vec<String>) -> Result<Self, NameError> {
        keywords
            .iter()
            .map(|k| k.name.as_str())
            .chain(fields.iter().map(String::as_str))
            .try_for_each(check_name)?;
        Ok(Self { keywords, fields, rows: Vec::new() })
    }

    /// Appends a keyword after the others.
    ///
    /// # Errors
    ///
    /// [`NameError`] if its name is empty or holds white space, a quote or
    /// `#`.
    pub fn push_keyword(&mut self, keyword: Keyword) -> Result<(), NameError> {
        check_name(&keyword.name)?;
        self.keywords.push(keyword);
        Ok(())
    }

    /// Appends a row.
    ///
    /// # Errors
    ///
    /// [`RowLengthError`] if the row does not have one cell per field.
    pub fn push_row(&mut self, row: Vec<Cell>) -> Result<(), RowLengthError> {
        if row.len() != self.fields.len() {
            return Err(RowLengthError { expected: self.fields.len(), found: row.len() });
        }
        self.rows.push(row);
        Ok(())
    }

    /// The keywords in file order (a name can repeat).
    #[must_use]
    pub fn keywords(&self) -> &[Keyword] {
        &self.keywords
    }

    /// The value of the first keyword of that name.
    #[must_use]
    pub fn keyword(&self, name: &str) -> Option<&str> {
        self.keywords.iter().find(|k| k.name == name).map(|k| k.value.as_str())
    }

    /// The field (column) names in file order.
    #[must_use]
    pub fn fields(&self) -> &[String] {
        &self.fields
    }

    /// The position of the first field of that name.
    #[must_use]
    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f == name)
    }

    /// The rows (the CGATS "sets"), each with one cell per field.
    #[must_use]
    pub fn rows(&self) -> &[Vec<Cell>] {
        &self.rows
    }

    /// The cell of a row and a field.
    #[must_use]
    pub fn cell(&self, row: usize, field: usize) -> Option<&Cell> {
        self.rows.get(row)?.get(field)
    }
}

impl Document {
    /// Reads a document from text.
    ///
    /// A byte order mark is ignored. A table starts with its first keyword
    /// and ends with its `END_DATA`; the identifier may be repeated before
    /// each following table.
    ///
    /// # Errors
    ///
    /// [`ParseError`] with the line number: no identifier, a keyword without
    /// a value, a data row cut short, a missing `END_DATA`, a
    /// `NUMBER_OF_FIELDS` or `NUMBER_OF_SETS` that does not match what the
    /// table holds, data before the field list, a field list with no data
    /// after it, an unclosed quote, a number out of range.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        parse::parse(text)
    }

    /// Writes the document as Argyll writes it: the identifier padded to 7
    /// characters, keywords with quoted values, the field list, and the rows
    /// with a space after every value.
    ///
    /// # Errors
    ///
    /// [`NotFinite`] if a real cell is NaN or infinite.
    pub fn to_text(&self) -> Result<String, NotFinite> {
        write::to_text(self)
    }

    /// The first table, where the data of a `.ti2` and a `.ti3` is.
    #[must_use]
    pub fn first_table(&self) -> Option<&Table> {
        self.tables.first()
    }
}

#[cfg(test)]
mod tests;

//! Writing a [`Document`] as Argyll does.

use std::fmt::Write as _;

use super::{Cell, Document, NotFinite, Table, format_real};

/// Width the identifier line is padded to.
const IDENTIFIER_WIDTH: usize = 7;

/// A string in quotes, a quote in it doubled.
#[must_use]
pub fn quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        if c == '"' {
            quoted.push('"');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

/// Whether a string can be written without quotes: not empty, and no white
/// space, quote or comment character.
fn can_be_bare(text: &str) -> bool {
    !text.is_empty()
        && !text.chars().any(|c| c.is_ascii_whitespace() || c == '\x0b' || c == '"' || c == '#')
}

/// Writes one cell followed by a space.
fn write_cell(out: &mut String, cell: &Cell) -> Result<(), NotFinite> {
    match cell {
        Cell::Real(value) => out.push_str(&format_real(*value)?),
        Cell::Integer(value) => {
            let _ = write!(out, "{value}");
        }
        Cell::Text(text) if can_be_bare(text) => out.push_str(text),
        Cell::Text(text) | Cell::Quoted(text) => out.push_str(&quote(text)),
    }
    out.push(' ');
    Ok(())
}

/// Writes one table: keywords, field list, rows.
fn write_table(out: &mut String, table: &Table) -> Result<(), NotFinite> {
    for keyword in table.keywords() {
        let _ = writeln!(out, "{} {}", keyword.name, quote(&keyword.value));
    }
    let _ = writeln!(out, "\nNUMBER_OF_FIELDS {}\nBEGIN_DATA_FORMAT", table.fields().len());
    for field in table.fields() {
        let _ = write!(out, "{field} ");
    }
    let _ = write!(out, "\nEND_DATA_FORMAT\n\nNUMBER_OF_SETS {}\nBEGIN_DATA\n", table.rows().len());
    for row in table.rows() {
        for cell in row {
            write_cell(out, cell)?;
        }
        out.push('\n');
    }
    out.push_str("END_DATA\n");
    Ok(())
}

/// The text of a whole document.
pub(super) fn to_text(document: &Document) -> Result<String, NotFinite> {
    let mut out = String::new();
    for (index, table) in document.tables.iter().enumerate() {
        let _ = write!(out, "{:<width$}\n\n", document.identifier, width = IDENTIFIER_WIDTH);
        write_table(&mut out, table)?;
        if index + 1 < document.tables.len() {
            out.push('\n');
        }
    }
    Ok(out)
}

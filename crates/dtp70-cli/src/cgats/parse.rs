//! Reading CGATS text.

use std::iter::Peekable;
use std::str::Chars;

use thiserror::Error;

use super::{Cell, Document, Keyword, NumberToken, Table, classify_number};

/// The largest `NUMBER_OF_FIELDS` or `NUMBER_OF_SETS` accepted.
const MAX_COUNT: usize = 100_000_000;

/// The UTF-8 byte order mark some editors put first.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// Text that is not a well formed CGATS file, and where.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("line {line}: {problem}")]
pub struct ParseError {
    /// The line (counting from 1) where the problem was found.
    pub(crate) line: usize,
    /// What is wrong.
    pub(crate) problem: ParseProblem,
}

/// What is wrong with a CGATS text. See [`ParseError`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub(crate) enum ParseProblem {
    /// Nothing but white space and comments.
    #[error("the file is empty: it has no CGATS identifier such as CTI2 or CTI3")]
    Empty,
    /// The first token is in quotes.
    #[error("the identifier on the first line must not be in quotes")]
    QuotedIdentifier,
    /// A `"` with no closing `"`.
    #[error("a quoted string is not closed")]
    UnterminatedString,
    /// The text ends right after a keyword name.
    #[error("the keyword {name} has no value: the file ends after it")]
    KeywordWithoutValue {
        /// The keyword.
        name: String,
    },
    /// The text ends in the middle of a count, a field list or the data.
    #[error("the file ends inside {what}")]
    UnexpectedEnd {
        /// What was being read: "the field list", "the data (there is no `END_DATA`)".
        what: &'static str,
    },
    /// `NUMBER_OF_FIELDS` or `NUMBER_OF_SETS` without a usable number.
    #[error("{keyword} must be followed by a whole number, not {found:?}")]
    BadCount {
        /// The keyword.
        keyword: &'static str,
        /// What followed it.
        found: String,
    },
    /// A second `BEGIN_DATA_FORMAT` in one table.
    #[error("a second field list in one table")]
    SecondFieldList,
    /// `BEGIN_DATA` with no fields declared.
    #[error("BEGIN_DATA comes before any field list (BEGIN_DATA_FORMAT)")]
    DataBeforeFields,
    /// The field list is not as long as `NUMBER_OF_FIELDS` says.
    #[error("NUMBER_OF_FIELDS is {declared} but the table lists {found} fields")]
    FieldCountMismatch {
        /// The declared count.
        declared: usize,
        /// The fields listed.
        found: usize,
    },
    /// The data does not have as many rows as `NUMBER_OF_SETS` says.
    #[error("NUMBER_OF_SETS is {declared} but the table holds {found}")]
    SetCountMismatch {
        /// The declared count.
        declared: usize,
        /// The rows found.
        found: usize,
    },
    /// The last row is cut short.
    #[error("the last data row has {found} of {expected} values")]
    ShortRow {
        /// Values in the last row.
        found: usize,
        /// Fields of the table.
        expected: usize,
    },
    /// A word that has no place here (a quoted keyword, a stray `END_DATA`).
    #[error("unexpected {token:?}")]
    Unexpected {
        /// The token.
        token: String,
    },
    /// A table has a field list but the file ends before `BEGIN_DATA`.
    #[error("the last table ends before BEGIN_DATA")]
    MissingData,
    /// A number too large to be a finite real.
    #[error("the number {token} is out of range")]
    NumberOutOfRange {
        /// The token.
        token: String,
    },
}

/// One token: a quoted string (quotes removed) or a bare word.
struct Token {
    text: String,
    quoted: bool,
    line: usize,
}

impl Token {
    fn is_word(&self, word: &str) -> bool {
        !self.quoted && self.text == word
    }
}

/// Splits text into tokens, counting lines.
struct Scanner<'a> {
    chars: Peekable<Chars<'a>>,
    line: usize,
}

/// C's `isspace` in the C locale.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        Self { chars: text.chars().peekable(), line: 1 }
    }

    /// The next token, skipping white space and comments; `None` at the end.
    fn next_token(&mut self) -> Result<Option<Token>, ParseError> {
        loop {
            match self.chars.peek() {
                None => return Ok(None),
                Some('\n') => {
                    self.line += 1;
                    self.chars.next();
                }
                Some('#') => while self.chars.next_if(|&c| c != '\n').is_some() {},
                Some(&c) if is_space(c) => {
                    self.chars.next();
                }
                Some(_) => break,
            }
        }
        let line = self.line;
        let mut text = String::new();
        if self.chars.next_if_eq(&'"').is_some() {
            loop {
                match self.chars.next() {
                    None => return Err(scanner_error(line, ParseProblem::UnterminatedString)),
                    Some('"') => {
                        if self.chars.next_if_eq(&'"').is_none() {
                            break;
                        }
                        text.push('"');
                    }
                    Some(c) => {
                        if c == '\n' {
                            self.line += 1;
                        }
                        text.push(c);
                    }
                }
            }
            return Ok(Some(Token { text, quoted: true, line }));
        }
        while let Some(c) = self.chars.next_if(|&c| !is_space(c) && c != '#') {
            text.push(c);
        }
        Ok(Some(Token { text, quoted: false, line }))
    }
}

/// An error at a line.
fn scanner_error(line: usize, problem: ParseProblem) -> ParseError {
    ParseError { line, problem }
}

/// A data cell before its column's kind is known.
struct RawCell {
    text: String,
    quoted: bool,
    number: Option<NumberToken>,
}

/// Reads a `NUMBER_OF_FIELDS` or `NUMBER_OF_SETS` count.
fn read_count(scanner: &mut Scanner<'_>, keyword: &'static str) -> Result<usize, ParseError> {
    let line = scanner.line;
    let Some(token) = scanner.next_token()? else {
        return Err(scanner_error(line, ParseProblem::UnexpectedEnd { what: "a NUMBER_OF count" }));
    };
    let count = if token.quoted { None } else { token.text.parse::<usize>().ok() };
    match count {
        Some(count) if count <= MAX_COUNT => Ok(count),
        _ => Err(scanner_error(token.line, ParseProblem::BadCount { keyword, found: token.text })),
    }
}

/// A table being read.
#[derive(Default)]
struct TableReader {
    keywords: Vec<Keyword>,
    fields: Vec<String>,
    declared_fields: Option<usize>,
    declared_sets: Option<usize>,
    rows: Vec<Vec<Cell>>,
}

impl TableReader {
    /// The field list, after `BEGIN_DATA_FORMAT`, up to `END_DATA_FORMAT`.
    fn read_field_list(&mut self, scanner: &mut Scanner<'_>) -> Result<(), ParseError> {
        if !self.fields.is_empty() {
            return Err(scanner_error(scanner.line, ParseProblem::SecondFieldList));
        }
        loop {
            let Some(token) = scanner.next_token()? else {
                return Err(scanner_error(
                    scanner.line,
                    ParseProblem::UnexpectedEnd { what: "the field list" },
                ));
            };
            if token.is_word("END_DATA_FORMAT") {
                break;
            }
            self.fields.push(token.text);
        }
        match self.declared_fields {
            Some(declared) if declared != self.fields.len() => Err(scanner_error(
                scanner.line,
                ParseProblem::FieldCountMismatch { declared, found: self.fields.len() },
            )),
            _ => Ok(()),
        }
    }

    /// The data after `BEGIN_DATA`, up to `END_DATA`.
    fn read_data(&mut self, scanner: &mut Scanner<'_>) -> Result<(), ParseError> {
        let width = self.fields.len();
        if width == 0 {
            return Err(scanner_error(scanner.line, ParseProblem::DataBeforeFields));
        }
        let mut raw = Vec::new();
        loop {
            let Some(token) = scanner.next_token()? else {
                return Err(scanner_error(
                    scanner.line,
                    ParseProblem::UnexpectedEnd { what: "the data (there is no END_DATA)" },
                ));
            };
            if token.is_word("END_DATA") {
                break;
            }
            let number = if token.quoted { None } else { classify_number(&token.text) };
            if let Some(NumberToken::Real(value)) = number
                && !value.is_finite()
            {
                return Err(scanner_error(
                    token.line,
                    ParseProblem::NumberOutOfRange { token: token.text },
                ));
            }
            raw.push(RawCell { text: token.text, quoted: token.quoted, number });
        }
        let partial = raw.len() % width;
        if partial != 0 {
            return Err(scanner_error(
                scanner.line,
                ParseProblem::ShortRow { found: partial, expected: width },
            ));
        }
        let sets = raw.len() / width;
        match self.declared_sets {
            Some(declared) if declared != sets => {
                return Err(scanner_error(
                    scanner.line,
                    ParseProblem::SetCountMismatch { declared, found: sets },
                ));
            }
            _ => {}
        }
        self.rows = settle(raw, width);
        Ok(())
    }

    fn finish(self) -> Table {
        Table { keywords: self.keywords, fields: self.fields, rows: self.rows }
    }
}

/// How the cells of one column are written, judged from all of them: quoted
/// if any cell was quoted, else text if any bare cell was not a number, else
/// real if any number had a point or an exponent, else integer.
#[derive(Clone, Copy)]
enum ColumnKind {
    Quoted,
    Text,
    Real,
    Integer,
}

/// Gives every cell of every column its [`Cell`] kind.
fn settle(raw: Vec<RawCell>, width: usize) -> Vec<Vec<Cell>> {
    let mut kinds = vec![ColumnKind::Integer; width];
    for row in raw.chunks_exact(width) {
        for (kind, cell) in kinds.iter_mut().zip(row) {
            *kind = match (*kind, cell.quoted, cell.number) {
                (ColumnKind::Quoted, ..) | (_, true, _) => ColumnKind::Quoted,
                (ColumnKind::Text, ..) | (_, false, None) => ColumnKind::Text,
                (ColumnKind::Real, ..) | (_, false, Some(NumberToken::Real(_))) => ColumnKind::Real,
                (ColumnKind::Integer, _, Some(NumberToken::Integer(_))) => ColumnKind::Integer,
            };
        }
    }
    let mut rows = Vec::with_capacity(raw.len() / width.max(1));
    let mut cells = raw.into_iter();
    loop {
        let row: Vec<Cell> = cells
            .by_ref()
            .take(width)
            .zip(&kinds)
            .map(|(cell, kind)| match (kind, cell.number) {
                (ColumnKind::Real, Some(NumberToken::Real(value))) => Cell::Real(value),
                (ColumnKind::Real, Some(NumberToken::Integer(value))) => Cell::Real(value as f64),
                (ColumnKind::Integer, Some(NumberToken::Integer(value))) => Cell::Integer(value),
                (ColumnKind::Quoted, _) => Cell::Quoted(cell.text),
                _ => Cell::Text(cell.text),
            })
            .collect();
        if row.is_empty() {
            return rows;
        }
        rows.push(row);
    }
}

/// Reads one table, starting from its first token. Returns the table and
/// whether the data was read (a table with a field list ends with its data).
fn read_table(scanner: &mut Scanner<'_>, first: Token) -> Result<Table, ParseError> {
    let mut reader = TableReader::default();
    let mut next = Some(first);
    while let Some(token) = next.take() {
        if token.is_word("NUMBER_OF_FIELDS") {
            reader.declared_fields = Some(read_count(scanner, "NUMBER_OF_FIELDS")?);
        } else if token.is_word("NUMBER_OF_SETS") {
            reader.declared_sets = Some(read_count(scanner, "NUMBER_OF_SETS")?);
        } else if token.is_word("BEGIN_DATA_FORMAT") {
            reader.read_field_list(scanner)?;
        } else if token.is_word("BEGIN_DATA") {
            reader.read_data(scanner)?;
            return Ok(reader.finish());
        } else if token.quoted || token.is_word("END_DATA") || token.is_word("END_DATA_FORMAT") {
            return Err(scanner_error(token.line, ParseProblem::Unexpected { token: token.text }));
        } else {
            let Some(value) = scanner.next_token()? else {
                return Err(scanner_error(
                    token.line,
                    ParseProblem::KeywordWithoutValue { name: token.text },
                ));
            };
            // `KEYWORD name` declares a non-standard keyword; it is not one.
            if token.text != "KEYWORD" {
                reader.keywords.push(Keyword { name: token.text, value: value.text });
            }
        }
        next = scanner.next_token()?;
    }
    if reader.fields.is_empty() {
        Ok(reader.finish())
    } else {
        Err(scanner_error(scanner.line, ParseProblem::MissingData))
    }
}

/// Reads a whole document.
pub(super) fn parse(text: &str) -> Result<Document, ParseError> {
    let text = text.strip_prefix(BYTE_ORDER_MARK).unwrap_or(text);
    let mut scanner = Scanner::new(text);
    let Some(identifier) = scanner.next_token()? else {
        return Err(scanner_error(scanner.line, ParseProblem::Empty));
    };
    if identifier.quoted {
        return Err(scanner_error(identifier.line, ParseProblem::QuotedIdentifier));
    }
    let mut document = Document { identifier: identifier.text, tables: Vec::new() };
    while let Some(token) = scanner.next_token()? {
        let repeats_identifier = !token.quoted
            && !document.tables.is_empty()
            && token.text.eq_ignore_ascii_case(&document.identifier);
        if repeats_identifier {
            continue;
        }
        document.tables.push(read_table(&mut scanner, token)?);
    }
    Ok(document)
}

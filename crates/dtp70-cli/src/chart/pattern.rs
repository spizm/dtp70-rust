//! Location names. A `.ti2`'s `SAMPLE_LOC` names a patch by its pass ("A",
//! "AB") and its step ("1", "22"), in the order `INDEX_ORDER` gives. How the
//! names are spelled is given by two index patterns, as Argyll's `printtarg`
//! writes them (`STRIP_INDEX_PATTERN`, default `A-Z, A-Z`;
//! `PATCH_INDEX_PATTERN`, default `0-9,@-9,@-9;1-999`):
//!
//! - comma separated digits, the least significant first; a digit is a list
//!   of characters and ranges such as `A-Z` (a space is a character too:
//!   ` A-Z` lets the digit be blank);
//! - `@` stands for `0` in a digit that may be left out when it leads
//!   (`@-9`: "7" is "007");
//! - after a `;`, comma separated ranges `first-last` of the values that are
//!   used, numbered on from 0 in that order (`1-999`: "1" is index 0).

/// Digits of an index pattern (Argyll's have 2 or 3).
const MAX_DIGITS: usize = 10;

/// Characters one digit can take.
const MAX_SYMBOLS: usize = 128;

/// Value ranges after the `;`.
const MAX_RANGES: usize = 16;

/// Longest text of one range bound.
const MAX_BOUND_CHARS: usize = 63;

/// The blank a digit may be.
const BLANK: char = ' ';

/// Stands for a `0` that may be left out when leading.
const ZERO_MARK: char = '@';

/// An index pattern that does not parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BadPattern;

/// One digit of an index pattern.
#[derive(Debug, Default)]
struct Digit {
    /// The characters it can be; the position in the list is the value.
    symbols: Vec<char>,
    /// A leading `0` may be written as nothing (`@`).
    zero_may_be_blank: bool,
    /// The value of a 1 in this digit.
    weight: usize,
}

/// A range of the values in use (after the `;` of a pattern).
#[derive(Debug)]
struct Range {
    first_value: usize,
    last_value: usize,
    first_index: usize,
}

/// A parsed index pattern.
#[derive(Debug)]
pub(super) struct IndexPattern {
    /// `digits[0]` is the least significant.
    digits: Vec<Digit>,
    /// The values in use; none means all.
    ranges: Vec<Range>,
    /// How many indexes the pattern spells.
    index_count: usize,
}

/// A cursor over the characters of a pattern.
struct Cursor<'a> {
    chars: &'a [char],
    position: usize,
}

impl Cursor<'_> {
    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.position + offset).copied()
    }

    fn advance(&mut self, count: usize) {
        self.position += count;
    }
}

impl Digit {
    /// Adds the characters `first..=last` (`@` is a `0` that may be blank).
    fn add_symbols(&mut self, first: char, last: char) -> Result<(), BadPattern> {
        let mut unmark = |c: char| {
            if c == ZERO_MARK {
                self.zero_may_be_blank = true;
                '0'
            } else {
                c
            }
        };
        let (first, last) = (unmark(first), unmark(last));
        if last < first {
            return Err(BadPattern);
        }
        for c in first..=last {
            if self.symbols.len() >= MAX_SYMBOLS {
                return Err(BadPattern);
            }
            self.symbols.push(c);
        }
        Ok(())
    }
}

impl IndexPattern {
    /// Parses a pattern.
    pub(super) fn parse(text: &str) -> Result<Self, BadPattern> {
        let chars: Vec<char> = text.chars().collect();
        let mut cursor = Cursor { chars: &chars, position: 0 };
        let mut digits = Vec::new();
        while cursor.peek(0).is_some_and(|c| c != ';') {
            if digits.len() >= MAX_DIGITS {
                return Err(BadPattern);
            }
            let mut digit = Digit::default();
            while let Some(first) = cursor.peek(0).filter(|&c| c != ';' && c != ',') {
                let range_end = (cursor.peek(1) == Some('-'))
                    .then(|| cursor.peek(2))
                    .flatten()
                    .filter(|&c| c != ';' && c != ',');
                if let Some(last) = range_end {
                    digit.add_symbols(first, last)?;
                    cursor.advance(3);
                } else {
                    digit.add_symbols(first, first)?;
                    cursor.advance(1);
                }
            }
            if digit.symbols.is_empty() {
                return Err(BadPattern);
            }
            if cursor.peek(0) == Some(',') {
                cursor.advance(1);
            }
            digits.push(digit);
        }
        if digits.is_empty() {
            return Err(BadPattern);
        }
        let mut weight = 1_usize;
        for digit in &mut digits {
            digit.weight = weight;
            weight = weight.checked_mul(digit.symbols.len()).ok_or(BadPattern)?;
        }
        let mut pattern = Self { digits, ranges: Vec::new(), index_count: weight };
        if cursor.peek(0) == Some(';') {
            cursor.advance(1);
            pattern.read_ranges(&mut cursor)?;
        }
        Ok(pattern)
    }

    /// Reads the ranges in use after the `;`.
    fn read_ranges(&mut self, cursor: &mut Cursor<'_>) -> Result<(), BadPattern> {
        let mut next_index = 0_usize;
        while cursor.peek(0).is_some_and(|c| c != ';') {
            if self.ranges.len() >= MAX_RANGES {
                return Err(BadPattern);
            }
            let first = self.read_bound(cursor, &['-', ','])?;
            if cursor.peek(0) != Some('-') {
                return Err(BadPattern);
            }
            cursor.advance(1);
            let last = self.read_bound(cursor, &[',', ';'])?;
            if last < first {
                return Err(BadPattern);
            }
            self.ranges.push(Range {
                first_value: first,
                last_value: last,
                first_index: next_index,
            });
            next_index = next_index.checked_add(last - first + 1).ok_or(BadPattern)?;
            if cursor.peek(0) == Some(',') {
                cursor.advance(1);
            }
        }
        if !self.ranges.is_empty() {
            self.index_count = next_index;
        }
        Ok(())
    }

    /// Reads the text of one range bound, up to a stop character, and
    /// returns its value.
    fn read_bound(&self, cursor: &mut Cursor<'_>, stops: &[char]) -> Result<usize, BadPattern> {
        let mut text = Vec::new();
        while let Some(c) = cursor.peek(0).filter(|c| !stops.contains(c)) {
            if text.len() >= MAX_BOUND_CHARS {
                break;
            }
            text.push(c);
            cursor.advance(1);
        }
        self.value(&text).ok_or(BadPattern)
    }

    /// The value of a text in the pattern's digits, before the ranges: the
    /// text is right aligned in the digits, a missing leading digit being
    /// blank. `None` if the text does not fit the digits.
    fn value(&self, text: &[char]) -> Option<usize> {
        let blanks = self.digits.len().checked_sub(text.len())?;
        let mut value = 0_usize;
        for (position, digit) in self.digits.iter().rev().enumerate() {
            let c = match position.checked_sub(blanks) {
                None => BLANK,
                Some(offset) => *text.get(offset)?,
            };
            let k = digit.symbols.iter().position(|&symbol| {
                symbol == c || (digit.zero_may_be_blank && c == BLANK && symbol == '0')
            })?;
            value = value.checked_add(k.checked_mul(digit.weight)?)?;
        }
        Some(value)
    }

    /// The index of a text: its value mapped through the ranges. `None` if
    /// the pattern does not spell the text.
    fn index(&self, text: &[char]) -> Option<usize> {
        let value = self.value(text)?;
        if self.ranges.is_empty() {
            return Some(value);
        }
        self.ranges
            .iter()
            .find(|range| (range.first_value..=range.last_value).contains(&value))
            .map(|range| range.first_index + value - range.first_value)
    }
}

/// Which part of a location comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IndexOrder {
    /// `STRIP_THEN_PATCH`, the default: the pass, then the step.
    PassThenStep,
    /// `PATCH_THEN_STRIP`.
    StepThenPass,
}

/// The two patterns of a chart and how they combine.
#[derive(Debug)]
pub(crate) struct LocationScheme {
    pub(super) pass: IndexPattern,
    pub(super) step: IndexPattern,
    pub(super) order: IndexOrder,
}

impl LocationScheme {
    /// The sort key of a location name: pass index times the step pattern's
    /// index count, plus the step index. `None` if the name does not parse.
    pub(super) fn sort_key(&self, location: &str) -> Option<u64> {
        let (pass_index, step_index) = self.indexes(location)?;
        u64::try_from(pass_index)
            .ok()?
            .checked_mul(u64::try_from(self.step.index_count).ok()?)?
            .checked_add(u64::try_from(step_index).ok()?)
    }

    /// The pass and step indexes (from 0) a location name spells. The
    /// right-hand part of the name is the longest tail the right-hand
    /// pattern's digits can spell. `None` if the name does not parse.
    pub(crate) fn indexes(&self, location: &str) -> Option<(usize, usize)> {
        let (left, right) = match self.order {
            IndexOrder::PassThenStep => (&self.pass, &self.step),
            IndexOrder::StepThenPass => (&self.step, &self.pass),
        };
        let chars: Vec<char> = location.chars().collect();
        let tail = chars
            .iter()
            .rev()
            .zip(&right.digits)
            .take_while(|(c, digit)| digit.symbols.contains(c))
            .count();
        if tail == 0 {
            return None;
        }
        let split = chars.len() - tail;
        let right_index = right.index(chars.get(split..)?)?;
        let left_index = left.index(chars.get(..split)?)?;
        Some(match self.order {
            IndexOrder::PassThenStep => (left_index, right_index),
            IndexOrder::StepThenPass => (right_index, left_index),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_scheme() -> LocationScheme {
        LocationScheme {
            pass: IndexPattern::parse("A-Z, A-Z").unwrap(),
            step: IndexPattern::parse("0-9,@-9,@-9;1-999").unwrap(),
            order: IndexOrder::PassThenStep,
        }
    }

    #[test]
    fn default_patterns_order_locations() {
        let scheme = default_scheme();
        let key = |l: &str| scheme.sort_key(l).unwrap();
        // Pass major, then step.
        assert!(key("A1") < key("A2"));
        assert!(key("A22") < key("B1"));
        assert!(key("Z1") < key("AA1"));
        assert!(key("A9") < key("A10"));
        assert_eq!(key("A1"), 0);
        assert_eq!(key("A2"), 1);
        assert_eq!(key("B1"), 999);
        assert_eq!(key("AA1"), 26 * 999);
    }

    #[test]
    fn step_first_order() {
        let scheme = LocationScheme { order: IndexOrder::StepThenPass, ..default_scheme() };
        // "1A": the step 1 on pass A.
        assert_eq!(scheme.sort_key("1A"), Some(0));
        assert_eq!(scheme.sort_key("2A"), Some(1));
    }

    #[test]
    fn unspellable_locations_have_no_key() {
        let scheme = default_scheme();
        for bad in ["", "A", "1", "a1", "A0", "A1000", "?!", "AAA1"] {
            assert_eq!(scheme.sort_key(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn bad_patterns() {
        for text in ["", ";1-9", "Z-A", "A-Z,,0-9", "0-9;5", "0-9;9-1", "0-9;x-y"] {
            assert!(IndexPattern::parse(text).is_err(), "{text:?}");
        }
        assert!(IndexPattern::parse("0-9,".repeat(11).as_str()).is_err());
        assert!(IndexPattern::parse("\u{1}-\u{ff}\u{100}-\u{200}").is_err());
        // Huge value ranges and digit products do not overflow.
        let wide = "\u{20}-\u{7e},".repeat(10);
        for text in
            [format!("{wide};0-~~~~~~~~~~"), format!("{wide};0-~~~~~~~~~~,0-~~~~~~~~~~"), wide]
        {
            let _ = IndexPattern::parse(&text);
        }
    }

    #[test]
    fn blank_and_zero_digits() {
        let step = IndexPattern::parse("0-9,@-9,@-9").unwrap();
        let chars = |s: &str| s.chars().collect::<Vec<_>>();
        assert_eq!(step.index(&chars("7")), Some(7));
        assert_eq!(step.index(&chars("007")), Some(7));
        assert_eq!(step.index(&chars("22")), Some(22));
        assert_eq!(step.index(&chars("1234")), None);
    }
}

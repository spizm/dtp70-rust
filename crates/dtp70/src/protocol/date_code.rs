//! The date code that ends the instrument's version strings.
//!
//! A version string such as `"X-Rite DTP70 Firmware Version: G718"` ends in a four
//! character date code `ymdd`:
//!
//! - `y`: the year counted from 1990: `0` to `9` are 1990 to 1999, `A` to `Z` are 2000
//!   to 2025;
//! - `m`: the month: `1` to `9` are January to September, `A` is October, `B` November
//!   and `C` December;
//! - `dd`: the day of the month, two decimal digits, 01 to 31.
//!
//! So `G718` is 18 July 2006. Pure: no I/O.

use std::fmt;

/// The characters of the year position, in order from 1990: the character at index `i`
/// is the year `FIRST_YEAR + i`.
const YEAR_CHARACTERS: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// The year of the first character of [`YEAR_CHARACTERS`].
const FIRST_YEAR: u16 = 1990;

/// The characters of the month position, in order from January: the character at index
/// `i` is month `i + 1`.
const MONTH_CHARACTERS: &str = "123456789ABC";

/// Most days any month has; a day above it is not a date.
const MAX_DAY: u8 = 31;

/// Length of a date code, characters.
const CODE_LENGTH: usize = 4;

/// A date as the instrument's version strings give it.
///
/// The day is checked to be 1 to 31 and no further: whether the month has that many days
/// is not checked. The fields are in the order year, month, day, so the derived ordering
/// is chronological.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DateCode {
    year: u16,
    month: u8,
    day: u8,
}

impl DateCode {
    /// The date of a four character code `ymdd`, in the encoding the module documentation
    /// gives. Only the characters the encoding uses are accepted: digits
    /// and capital letters, so `g718` is not a date code. `None` for a code that is not
    /// four characters, has a character outside its position's alphabet, or has a day of
    /// 00 or above 31.
    #[must_use]
    pub fn from_code(code: &str) -> Option<Self> {
        let [year, month, tens, units] = <[u8; CODE_LENGTH]>::try_from(code.as_bytes()).ok()?;
        let year = FIRST_YEAR.checked_add(index_of(YEAR_CHARACTERS, year)?)?;
        let month = index_of::<u8>(MONTH_CHARACTERS, month)?.checked_add(1)?;
        let day = digit(tens)?.checked_mul(10)?.checked_add(digit(units)?)?;
        (1..=MAX_DAY).contains(&day).then_some(Self { year, month, day })
    }

    /// The date code a version string ends in: its last whitespace-separated word, if
    /// that word is exactly four characters and [`Self::from_code`] accepts it. `None`
    /// otherwise, for a string without a date code included.
    #[must_use]
    pub fn of_version(version: &str) -> Option<Self> {
        Self::from_code(version.split_whitespace().next_back()?)
    }

    /// The year, 1990 to 2025.
    #[must_use]
    pub const fn year(self) -> u16 {
        self.year
    }

    /// The month, 1 to 12.
    #[must_use]
    pub const fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, 1 to 31.
    #[must_use]
    pub const fn day(self) -> u8 {
        self.day
    }
}

/// The ISO 8601 date, `2006-07-18`.
impl fmt::Display for DateCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// The position of the ASCII character `byte` in `alphabet`.
fn index_of<T: TryFrom<usize>>(alphabet: &str, byte: u8) -> Option<T> {
    let index = alphabet.find(char::from(byte))?;
    T::try_from(index).ok()
}

/// The value of an ASCII decimal digit.
fn digit(byte: u8) -> Option<u8> {
    u8::try_from(char::from(byte).to_digit(10)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: u16, month: u8, day: u8) -> DateCode {
        DateCode { year, month, day }
    }

    // D704, DB21 and E401 are worked examples of the encoding; G718 is the firmware
    // version on the unit.
    #[test]
    fn example_codes_decode() {
        assert_eq!(DateCode::from_code("D704"), Some(date(2003, 7, 4)));
        assert_eq!(DateCode::from_code("DB21"), Some(date(2003, 11, 21)));
        assert_eq!(DateCode::from_code("E401"), Some(date(2004, 4, 1)));
        assert_eq!(DateCode::from_code("G718"), Some(date(2006, 7, 18)));
    }

    #[test]
    fn the_year_runs_from_1990_to_2025() {
        assert_eq!(DateCode::from_code("0101").map(DateCode::year), Some(1990));
        assert_eq!(DateCode::from_code("9101").map(DateCode::year), Some(1999));
        assert_eq!(DateCode::from_code("A101").map(DateCode::year), Some(2000));
        assert_eq!(DateCode::from_code("Z101").map(DateCode::year), Some(2025));
    }

    #[test]
    fn the_months_a_to_c_are_october_to_december() {
        let month = |code| DateCode::from_code(code).map(DateCode::month);
        assert_eq!(month("D101"), Some(1));
        assert_eq!(month("D901"), Some(9));
        assert_eq!(month("DA01"), Some(10));
        assert_eq!(month("DB01"), Some(11));
        assert_eq!(month("DC31"), Some(12));
    }

    #[test]
    fn what_is_not_a_date_code_is_rejected() {
        for code in [
            "",
            "D70",
            "D7044",
            "d704",
            "D7a4",
            "DD04",
            "D004",
            "DD01",
            "D704 ",
            " D70",
            "D700",
            "D732",
            "D7A4",
            "D7-4",
            "\u{e9}704",
            "D7\u{663}4",
        ] {
            assert_eq!(DateCode::from_code(code), None, "{code:?}");
        }
        // A day is checked to be 1 to 31, not against the month.
        assert_eq!(DateCode::from_code("D231"), Some(date(2003, 2, 31)));
    }

    #[test]
    fn a_version_string_ends_in_its_date_code() {
        let version = "X-Rite DTP70 Firmware Version: G718";
        assert_eq!(DateCode::of_version(version), Some(date(2006, 7, 18)));
        assert_eq!(DateCode::of_version("Boot G718  "), Some(date(2006, 7, 18)));
        assert_eq!(DateCode::of_version("G718"), Some(date(2006, 7, 18)));
        assert_eq!(DateCode::of_version(""), None);
        assert_eq!(DateCode::of_version("Firmware Version:"), None);
        assert_eq!(DateCode::of_version("G718 Firmware"), None);
        assert_eq!(DateCode::of_version("Firmware G7180"), None);
    }

    #[test]
    fn it_displays_as_an_iso_date() {
        assert_eq!(date(2006, 7, 18).to_string(), "2006-07-18");
        assert_eq!(date(1990, 1, 1).to_string(), "1990-01-01");
    }

    #[test]
    fn dates_order_chronologically() {
        assert!(date(2003, 11, 21) < date(2004, 4, 1));
        assert!(date(2003, 7, 4) < date(2003, 11, 21));
    }
}

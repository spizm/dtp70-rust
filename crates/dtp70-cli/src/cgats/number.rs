//! Numbers in CGATS text: the 6-significant-digit format Argyll writes, and
//! lists of numbers inside keyword values such as `"-82.95 47.7"`.

use thiserror::Error;

/// Significant digits of a real number in an Argyll CGATS file.
const SIGNIFICANT_DIGITS: i32 = 6;

/// A real number could not be written because it is NaN or infinite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a value that is not finite cannot be written to a CGATS file")]
pub struct NotFinite;

/// A keyword value that should hold numbers holds something else.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{token:?} is not a number")]
pub struct NotANumber {
    /// The offending piece of text.
    pub(crate) token: String,
}

/// What kind of number a bare token spells.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum NumberToken {
    /// Only digits and a sign, and it fits an `i64`.
    Integer(i64),
    /// Has a decimal point or an exponent (or is too large for an integer).
    Real(f64),
}

/// Classifies a bare token as a number, as Argyll's reader does: it may hold
/// only digits, signs, a point and an exponent letter, at least one digit,
/// and all of it must parse. Returns `None` for anything else (text).
pub(crate) fn classify_number(token: &str) -> Option<NumberToken> {
    let mut has_digit = false;
    let mut has_point_or_exponent = false;
    for c in token.chars() {
        match c {
            '0'..='9' => has_digit = true,
            '.' | 'e' | 'E' => has_point_or_exponent = true,
            '-' | '+' => {}
            _ => return None,
        }
    }
    if !has_digit {
        return None;
    }
    if !has_point_or_exponent && let Ok(integer) = token.parse::<i64>() {
        return Some(NumberToken::Integer(integer));
    }
    token.parse::<f64>().ok().map(NumberToken::Real)
}

/// Parses numbers separated by white space or commas: `"-82.95 47.7"` (an
/// `XY_` keyword) or `"17,2"` (`PASSES_IN_STRIPS2`). Empty text gives no
/// numbers.
///
/// # Errors
///
/// [`NotANumber`] names the first piece of text that is not a number. A
/// number that overflows to infinity is refused too.
pub fn parse_numbers(text: &str) -> Result<Vec<f64>, NotANumber> {
    text.split(|c: char| c.is_ascii_whitespace() || c == ',' || c == '\x0b')
        .filter(|token| !token.is_empty())
        .map(|token| match classify_number(token) {
            Some(NumberToken::Integer(i)) => Ok(i as f64),
            Some(NumberToken::Real(r)) if r.is_finite() => Ok(r),
            _ => Err(NotANumber { token: token.to_owned() }),
        })
        .collect()
}

/// Formats a real number as Argyll's CGATS writer does: 6 significant digits
/// as fixed point, or `1.23457e+06` style when the value is below about
/// 1e-4 or at least 1e6, and `0.00000` for zero.
///
/// The digit count follows Argyll's rule, which truncates the decimal
/// exponent towards zero: `0.01` gets 8 decimals and `0.05` gets 7.
///
/// # Errors
///
/// [`NotFinite`] for NaN and infinities.
pub(crate) fn format_real(value: f64) -> Result<String, NotFinite> {
    if !value.is_finite() {
        return Err(NotFinite);
    }
    let absolute = value.abs();
    if absolute == 0.0 {
        return Ok(format!("{value:.5}"));
    }
    let exponent = truncated_exponent(absolute);
    let fixed_point = if absolute < 1.0 { exponent > -5 } else { exponent < SIGNIFICANT_DIGITS };
    if fixed_point {
        let decimals = usize::try_from(SIGNIFICANT_DIGITS - exponent).unwrap_or(0);
        Ok(format!("{value:.decimals$}"))
    } else {
        Ok(format_exponent(value))
    }
}

/// The decimal exponent of a positive finite number, truncated towards zero
/// (a C `(int)log10(x)`): 0 for 0.5 and 9.9, -1 for 0.05, 2 for 100.
#[expect(clippy::cast_possible_truncation, reason = "log10 of a finite f64 is within -324..=309")]
fn truncated_exponent(absolute: f64) -> i32 {
    absolute.log10() as i32
}

/// `%.5e` as C prints it: `1.23457e+06`, the exponent signed and at least
/// two digits.
fn format_exponent(value: f64) -> String {
    let rust = format!("{value:.5e}");
    let Some((mantissa, exponent)) = rust.split_once('e') else {
        return rust;
    };
    let (sign, digits) = match exponent.strip_prefix('-') {
        Some(digits) => ('-', digits),
        None => ('+', exponent),
    };
    format!("{mantissa}e{sign}{digits:0>2}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Argyll's number format, as the fixture `.ti3` files show it: 6
    /// significant digits, in fixed point from about 1e-4 to 1e6.
    #[test]
    fn formats_match_argyll() {
        let cases = [
            (0.0, "0.00000"),
            (100.0, "100.0000"),
            (77.887_823_45, "77.88782"),
            (4.300_686_1, "4.300686"),
            (0.5, "0.500000"),
            (0.05, "0.0500000"),
            (-12.345_678_9, "-12.34568"),
            (123_456.0, "123456.0"),
            (1_234_567.0, "1.23457e+06"),
            (0.000_001_234, "1.23400e-06"),
        ];
        for (value, text) in cases {
            assert_eq!(format_real(value).as_deref(), Ok(text), "{value}");
        }
    }

    #[test]
    fn quirks_of_the_exponent_rule_are_kept() {
        // log10(0.01) is exactly -2: 8 decimals, one digit more than 6 significant.
        assert_eq!(format_real(0.01).as_deref(), Ok("0.01000000"));
        assert_eq!(format_real(1.0).as_deref(), Ok("1.000000"));
        assert_eq!(format_real(-0.0).as_deref(), Ok("-0.00000"));
        assert_eq!(format_real(-1e-7).as_deref(), Ok("-1.00000e-07"));
        assert_eq!(format_real(1e100).as_deref(), Ok("1.00000e+100"));
    }

    #[test]
    fn non_finite_is_refused() {
        assert_eq!(format_real(f64::NAN), Err(NotFinite));
        assert_eq!(format_real(f64::INFINITY), Err(NotFinite));
    }

    #[test]
    fn number_lists() {
        assert_eq!(parse_numbers("17,2"), Ok(vec![17.0, 2.0]));
        assert_eq!(parse_numbers("-82.950000 47.700000"), Ok(vec![-82.95, 47.7]));
        assert_eq!(parse_numbers(""), Ok(vec![]));
        assert_eq!(parse_numbers("1 2 3 4 5 6").map(|v| v.len()), Ok(6));
        assert_eq!(parse_numbers("1 2 x"), Err(NotANumber { token: "x".into() }));
        assert!(parse_numbers("1e999").is_err());
        assert!(parse_numbers("--").is_err());
    }

    #[test]
    fn token_classes() {
        assert_eq!(classify_number("12"), Some(NumberToken::Integer(12)));
        assert_eq!(classify_number("1.5"), Some(NumberToken::Real(1.5)));
        assert_eq!(classify_number("1e3"), Some(NumberToken::Real(1000.0)));
        assert_eq!(classify_number("A1"), None);
        assert_eq!(classify_number("-"), None);
        assert_eq!(classify_number("e"), None);
        assert_eq!(classify_number("1-2"), None);
    }
}

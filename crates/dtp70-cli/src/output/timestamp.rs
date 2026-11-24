//! A calendar date and time for the `CREATED` keyword, with no dependency.

use std::fmt;

use thiserror::Error;

/// Days in each month of a non-leap year.
const DAYS_IN_MONTH: [u8; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// Three-letter day names, Sunday first.
const DAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// Three-letter month names.
const MONTH_NAMES: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Seconds in a day.
const SECONDS_PER_DAY: i64 = 86_400;

/// A date or time that does not exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error(
    "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} is not a valid date and time"
)]
pub struct InvalidTimestamp {
    year: i32,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
}

/// A date and time without a time zone: the wall clock of the machine that
/// writes the file, as `chartread` writes `CREATED`.
///
/// Displayed in the layout of C's `asctime`: `Fri Nov 20 18:56:29 2026`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timestamp {
    year: i32,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
}

/// Whether a year of the proleptic Gregorian calendar is a leap year.
const fn is_leap_year(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Days from 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let year = i64::from(year) - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted_month = (i64::from(month) + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

impl Timestamp {
    /// 1970-01-01 00:00:00, where a clock that cannot be read starts.
    const EPOCH: Self = Self { year: 1970, month: 1, day: 1, hour: 0, minute: 0, second: 0 };

    /// The wall clock of this machine now, in its time zone. If the zone
    /// cannot be found the UTC time is used (`jiff` falls back to UTC); a
    /// clock `jiff` cannot turn into a date gives the epoch.
    #[must_use]
    pub fn now() -> Self {
        let now = jiff::ZonedDateTime::now();
        let part = |value: i8| u8::try_from(value).ok();
        Self::new(
            i32::from(now.year()),
            part(now.month()).unwrap_or(0),
            part(now.day()).unwrap_or(0),
            part(now.hour()).unwrap_or(0),
            part(now.minute()).unwrap_or(0),
            part(now.second()).unwrap_or(0),
        )
        .unwrap_or(Self::EPOCH)
    }

    /// A date and time.
    ///
    /// # Errors
    ///
    /// [`InvalidTimestamp`] if the month, day, hour, minute or second is out
    /// of range for the date (a second of 60 is allowed for a leap second).
    pub fn new(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Result<Self, InvalidTimestamp> {
        let days_in_month = match month {
            2 if is_leap_year(year) => Some(29),
            1..=12 => DAYS_IN_MONTH.get(usize::from(month) - 1).copied(),
            _ => None,
        };
        let valid = days_in_month.is_some_and(|days| (1..=days).contains(&day))
            && hour < 24
            && minute < 60
            && second <= 60;
        if valid {
            Ok(Self { year, month, day, hour, minute, second })
        } else {
            Err(InvalidTimestamp { year, month, day, hour, minute, second })
        }
    }

    /// The UTC date and time of a Unix time. For a program that cannot find
    /// the local time zone; the file then says UTC time without saying so.
    ///
    /// Returns `None` for a time more than a few million years from 1970.
    #[must_use]
    pub fn from_unix_utc(seconds: i64) -> Option<Self> {
        let days = seconds.div_euclid(SECONDS_PER_DAY);
        let second_of_day = seconds.rem_euclid(SECONDS_PER_DAY);
        let shifted = days.checked_add(719_468)?;
        let era = shifted.div_euclid(146_097);
        let day_of_era = shifted.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted_month = (5 * day_of_year + 2) / 153;
        let day = u8::try_from(day_of_year - (153 * shifted_month + 2) / 5 + 1).ok()?;
        let month =
            u8::try_from(if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 })
                .ok()?;
        let year = i32::try_from(year_of_era + era * 400 + i64::from(month <= 2)).ok()?;
        let hour = u8::try_from(second_of_day / 3600).ok()?;
        let minute = u8::try_from(second_of_day % 3600 / 60).ok()?;
        let second = u8::try_from(second_of_day % 60).ok()?;
        Self::new(year, month, day, hour, minute, second).ok()
    }

    /// The date and time in ISO 8601 form without a zone: `2026-11-20T18:56:29`.
    #[must_use]
    pub fn to_iso8601(self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

impl fmt::Display for Timestamp {
    /// `Fri Nov 20 18:56:29 2026`: day name, month name, day of the month
    /// padded with a space to two characters, time, year.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let weekday = (days_from_civil(self.year, self.month, self.day) + 4).rem_euclid(7);
        let day_name =
            usize::try_from(weekday).ok().and_then(|i| DAY_NAMES.get(i)).unwrap_or(&"???");
        let month_name = MONTH_NAMES.get(usize::from(self.month) - 1).unwrap_or(&"???");
        write!(
            f,
            "{day_name} {month_name} {:2} {:02}:{:02}:{:02} {}",
            self.day, self.hour, self.minute, self.second, self.year
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displays_as_chartread_writes_created() {
        // From logs/chartread-03/test400.ti3 of the C project.
        let t = Timestamp::new(2026, 11, 20, 18, 56, 29).unwrap();
        assert_eq!(t.to_string(), "Fri Nov 20 18:56:29 2026");
        assert_eq!(t.to_iso8601(), "2026-11-20T18:56:29");
        // A one-digit day is padded with a space, as asctime does.
        let t = Timestamp::new(2026, 1, 5, 0, 0, 0).unwrap();
        assert_eq!(t.to_string(), "Mon Jan  5 00:00:00 2026");
    }

    #[test]
    fn unix_time() {
        assert_eq!(Timestamp::from_unix_utc(0).unwrap().to_string(), "Thu Jan  1 00:00:00 1970");
        assert_eq!(
            Timestamp::from_unix_utc(1_795_200_989).unwrap().to_iso8601(),
            "2026-11-20T18:56:29"
        );
        assert_eq!(Timestamp::from_unix_utc(-1).unwrap().to_iso8601(), "1969-12-31T23:59:59");
        assert_eq!(
            Timestamp::from_unix_utc(951_782_400).unwrap().to_iso8601(),
            "2000-02-29T00:00:00"
        );
        assert_eq!(Timestamp::from_unix_utc(i64::MAX), None);
    }

    #[test]
    fn invalid_dates_are_refused() {
        assert!(Timestamp::new(2026, 2, 29, 0, 0, 0).is_err());
        assert!(Timestamp::new(2024, 2, 29, 0, 0, 0).is_ok());
        assert!(Timestamp::new(2026, 13, 1, 0, 0, 0).is_err());
        assert!(Timestamp::new(2026, 0, 1, 0, 0, 0).is_err());
        assert!(Timestamp::new(2026, 4, 31, 0, 0, 0).is_err());
        assert!(Timestamp::new(2026, 4, 30, 24, 0, 0).is_err());
        assert!(Timestamp::new(1900, 2, 29, 0, 0, 0).is_err());
    }
}

//! The date and time a result is written, for `CREATED` and JSON's
//! `created`.

use std::fmt;

use jiff::civil::DateTime;
use jiff::fmt::strtime;
use jiff::tz::{Offset, TimeZone};
use thiserror::Error;

/// The layout of C's `asctime`, which `chartread` writes to `CREATED`:
/// `Fri Nov 20 18:56:29 2026`, the day of the month padded with a space.
const ASCTIME: &str = "%a %b %e %H:%M:%S %Y";

/// ISO 8601 with the UTC offset: `2026-11-20T18:56:29+01:00`.
const ISO_8601: &str = "%Y-%m-%dT%H:%M:%S%:z";

/// A date, time or UTC offset that does not exist.
#[derive(Debug, Clone, Error)]
#[error("not a valid date and time: {source}")]
pub struct InvalidTimestamp {
    #[source]
    source: jiff::Error,
}

/// A date and time on the wall clock of the machine that writes the file,
/// and its offset from UTC.
///
/// Displayed in the layout of C's `asctime`, without the offset, as
/// `chartread` writes `CREATED`: `Fri Nov 20 18:56:29 2026`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timestamp {
    local: DateTime,
    offset: Offset,
}

impl Timestamp {
    /// The wall clock of this machine now, in its time zone. If the zone
    /// cannot be found the UTC time is used (`jiff` falls back to UTC).
    #[must_use]
    pub(crate) fn now() -> Self {
        let now = jiff::ZonedDateTime::now();
        Self { local: now.datetime(), offset: now.offset() }
    }

    /// A date and time in UTC (offset zero).
    ///
    /// # Errors
    ///
    /// [`InvalidTimestamp`] if the year is outside -9999..=9999, or the
    /// month, day, hour, minute or second is out of range for the date.
    pub fn new(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Result<Self, InvalidTimestamp> {
        let out_of_range = |what: &str| InvalidTimestamp {
            source: jiff::Error::from_args(format_args!("{what} is out of range")),
        };
        let year = i16::try_from(year).map_err(|_| out_of_range("the year"))?;
        let small = |value: u8, what: &str| i8::try_from(value).map_err(|_| out_of_range(what));
        let local = DateTime::new(
            year,
            small(month, "the month")?,
            small(day, "the day")?,
            small(hour, "the hour")?,
            small(minute, "the minute")?,
            small(second, "the second")?,
            0,
        )
        .map_err(|source| InvalidTimestamp { source })?;
        Ok(Self { local, offset: Offset::UTC })
    }

    /// The date and time in ISO 8601 form with the UTC offset:
    /// `2026-11-20T18:56:29+01:00` (`+00:00` for UTC).
    #[must_use]
    pub(crate) fn to_iso8601(self) -> String {
        self.local
            .to_zoned_datetime(TimeZone::fixed(self.offset))
            .ok()
            .and_then(|zoned| strtime::format(ISO_8601, &zoned).ok())
            // A date jiff holds always formats; the bare date-time is the fallback.
            .unwrap_or_else(|| self.local.to_string())
    }
}

impl fmt::Display for Timestamp {
    /// `Fri Nov 20 18:56:29 2026`: day name, month name, day of the month
    /// padded with a space to two characters, time, year.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = strtime::format(ASCTIME, self.local).map_err(|_| fmt::Error)?;
        f.write_str(&text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displays_as_chartread_writes_created() {
        // The CREATED of the fixture test400.ti3, which chartread wrote.
        let t = Timestamp::new(2026, 11, 20, 18, 56, 29).unwrap();
        assert_eq!(t.to_string(), "Fri Nov 20 18:56:29 2026");
        assert_eq!(t.to_iso8601(), "2026-11-20T18:56:29+00:00");
        // A one-digit day is padded with a space, as asctime does.
        let t = Timestamp::new(2026, 1, 5, 0, 0, 0).unwrap();
        assert_eq!(t.to_string(), "Mon Jan  5 00:00:00 2026");
        assert_eq!(
            Timestamp::new(1970, 1, 1, 0, 0, 0).unwrap().to_string(),
            "Thu Jan  1 00:00:00 1970"
        );
        assert_eq!(
            Timestamp::new(2000, 2, 29, 0, 0, 0).unwrap().to_string(),
            "Tue Feb 29 00:00:00 2000"
        );
    }

    /// The same wall-clock time at another offset from UTC.
    fn at_offset(t: Timestamp, seconds: i32) -> Timestamp {
        Timestamp { offset: Offset::from_seconds(seconds).unwrap(), ..t }
    }

    #[test]
    fn the_offset_is_in_iso_8601_only() {
        let t = Timestamp::new(2026, 11, 20, 18, 56, 29).unwrap();
        let east = at_offset(t, 3600);
        assert_eq!(east.to_string(), "Fri Nov 20 18:56:29 2026");
        assert_eq!(east.to_iso8601(), "2026-11-20T18:56:29+01:00");
        let west = at_offset(t, -(5 * 3600 + 30 * 60));
        assert_eq!(west.to_iso8601(), "2026-11-20T18:56:29-05:30");
        let now = Timestamp::now().to_iso8601();
        assert!(now.len() == 25 && now.as_bytes()[19].is_ascii_punctuation(), "{now}");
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
        assert!(Timestamp::new(2026, 1, 1, 0, 0, 200).is_err());
        assert!(Timestamp::new(100_000, 1, 1, 0, 0, 0).is_err());
    }
}

//! Time: stored and printed as fixed-width UTC strings `YYYY-MM-DDTHH:MM:SS.sssZ`, so text order
//! is time order. Input accepts RFC 3339 with any offset and is normalized to that form.

use std::fmt;
use std::str::FromStr;

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use time::{Date, Duration, OffsetDateTime, PrimitiveDateTime, UtcOffset};

/// Length of the stored form, e.g. `2026-12-02T15:47:00.000Z`.
pub const STORED_LEN: usize = 24;

/// A UTC instant with millisecond precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(OffsetDateTime);

impl Timestamp {
    /// The current time, truncated to milliseconds.
    pub fn now() -> Self {
        Self::from_datetime(OffsetDateTime::now_utc()).expect("current time is in range")
    }

    /// Normalizes any `OffsetDateTime` to UTC with millisecond precision.
    /// Fails if the UTC year falls outside 0000..=9999 (the fixed width).
    pub fn from_datetime(dt: OffsetDateTime) -> Result<Self, String> {
        let utc = dt
            .checked_to_offset(UtcOffset::UTC)
            .ok_or_else(|| "time out of range in UTC".to_string())?;
        if !(0..=9999).contains(&utc.year()) {
            return Err(format!("year {} out of range", utc.year()));
        }
        let ms = utc.millisecond();
        let utc = utc
            .replace_nanosecond(u32::from(ms) * 1_000_000)
            .map_err(|e| e.to_string())?;
        Ok(Timestamp(utc))
    }

    /// Parses RFC 3339 input with any offset (`Z`, `+02:00`, ...) and normalizes it to UTC.
    pub fn parse_input(s: &str) -> Result<Self, String> {
        let dt = OffsetDateTime::parse(s.trim(), &Rfc3339)
            .map_err(|e| format!("not an RFC 3339 time: {e}"))?;
        Self::from_datetime(dt)
    }

    /// Parses the stored form strictly: exactly `YYYY-MM-DDTHH:MM:SS.sssZ`.
    pub fn parse_stored(s: &str) -> Result<Self, String> {
        if s.len() != STORED_LEN {
            return Err(format!("not a stored time (length {}): {s:?}", s.len()));
        }
        let fd = format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        );
        let dt = PrimitiveDateTime::parse(s, &fd)
            .map_err(|e| format!("not a stored time ({e}): {s:?}"))?;
        Ok(Timestamp(dt.assume_utc()))
    }

    pub fn datetime(&self) -> OffsetDateTime {
        self.0
    }

    pub fn date(&self) -> Date {
        self.0.date()
    }

    /// The UTC date as `YYYY-MM-DD`.
    pub fn date_string(&self) -> String {
        let fd = format_description!("[year]-[month]-[day]");
        self.0.format(&fd).expect("date formats")
    }

    pub fn plus(&self, d: Duration) -> Self {
        Self::from_datetime(self.0 + d).expect("time in range")
    }

    pub fn minus(&self, d: Duration) -> Self {
        Self::from_datetime(self.0 - d).expect("time in range")
    }
}

/// The user's time zone, for the dates the agent reads (the waiting brief: `check:` and its days
/// left), so "tomorrow" is the user's tomorrow.
///
/// `Local` reads the Mac's zone (`TZ`, else `/etc/localtime`) at each instant, so daylight saving
/// is followed. `time` (feature `local-offset`) gives it only in a single-threaded process: the
/// CLI (`mc snapshot`, `mc item list --brief`), never the hub. Where it cannot be read, dates are
/// UTC and the snapshot says so (`Unknown`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Local,
    Fixed(UtcOffset),
    Unknown,
}

impl Zone {
    /// The user's zone if this process can read it, else `Unknown` (UTC).
    pub fn detect() -> Self {
        if UtcOffset::local_offset_at(OffsetDateTime::now_utc()).is_ok() {
            Zone::Local
        } else {
            Zone::Unknown
        }
    }

    pub fn offset_at(&self, t: Timestamp) -> UtcOffset {
        match self {
            Zone::Local => UtcOffset::local_offset_at(t.0).unwrap_or(UtcOffset::UTC),
            Zone::Fixed(o) => *o,
            Zone::Unknown => UtcOffset::UTC,
        }
    }

    /// The calendar date at `t` in this zone.
    pub fn date(&self, t: Timestamp) -> Date {
        t.0.to_offset(self.offset_at(t)).date()
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fd = format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        );
        let s = self.0.format(&fd).map_err(|_| fmt::Error)?;
        f.write_str(&s)
    }
}

impl FromStr for Timestamp {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Self::parse_input(s)
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse_input(&s).map_err(serde::de::Error::custom)
    }
}

impl ToSql for Timestamp {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.to_string()))
    }
}

impl FromSql for Timestamp {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let s = value.as_str()?;
        Self::parse_stored(s).map_err(|e| FromSqlError::Other(e.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_normalize_to_utc() {
        let t = Timestamp::parse_input("2026-12-02T17:30:00+02:00").unwrap();
        assert_eq!(t.to_string(), "2026-12-02T15:30:00.000Z");
        let t = Timestamp::parse_input("2026-12-02T01:30:00-05:30").unwrap();
        assert_eq!(t.to_string(), "2026-12-02T07:00:00.000Z");
        let t = Timestamp::parse_input("2026-12-31T23:30:00-01:00").unwrap();
        assert_eq!(t.to_string(), "2027-01-01T00:30:00.000Z");
        assert_eq!(t.date_string(), "2027-01-01");
    }

    #[test]
    fn subseconds_truncate_to_millis() {
        let t = Timestamp::parse_input("2026-12-02T15:30:00.123456789Z").unwrap();
        assert_eq!(t.to_string(), "2026-12-02T15:30:00.123Z");
        let t = Timestamp::parse_input("2026-12-02T15:30:00.5Z").unwrap();
        assert_eq!(t.to_string(), "2026-12-02T15:30:00.500Z");
    }

    #[test]
    fn formatting_is_fixed_width() {
        for s in [
            "0001-01-01T00:00:00Z",
            "2026-01-02T03:04:05Z",
            "2026-12-02T15:30:00.999Z",
            "9999-12-31T23:59:59.999Z",
        ] {
            let out = Timestamp::parse_input(s).unwrap().to_string();
            assert_eq!(out.len(), STORED_LEN, "{out}");
            assert!(out.ends_with('Z'));
            assert_eq!(Timestamp::parse_stored(&out).unwrap().to_string(), out);
        }
        assert_eq!(Timestamp::now().to_string().len(), STORED_LEN);
    }

    #[test]
    fn text_order_is_time_order() {
        let a = Timestamp::parse_input("2026-12-02T09:00:00+00:00").unwrap();
        let b = Timestamp::parse_input("2026-12-02T10:00:00+02:00").unwrap(); // 08:00Z
        assert!(b < a);
        assert!(b.to_string() < a.to_string());
    }

    #[test]
    fn range_edges_in_utc_are_errors_not_panics() {
        assert!(Timestamp::parse_input("9999-12-31T23:59:59-01:00").is_err());
        assert!(Timestamp::parse_input("0000-01-01T00:00:00+01:00").is_err());
        assert!(Timestamp::parse_input("9999-12-31T22:59:59-01:00").is_ok());
    }

    #[test]
    fn rejects_bad_input() {
        for s in [
            "",
            "yesterday",
            "2026-12-02",
            "2026-12-02 15:30:00",
            "2026-13-02T15:30:00Z",
            "2026-12-02T15:30:00",
            "0000-01-01T00:30:00+01:00",
        ] {
            assert!(
                Timestamp::parse_input(s).is_err(),
                "{s:?} should be rejected"
            );
        }
    }

    #[test]
    fn stored_parse_is_strict() {
        assert!(Timestamp::parse_stored("2026-12-02T15:30:00.000Z").is_ok());
        for s in [
            "2026-12-02T15:30:00Z",
            "2026-12-02T15:30:00.000+00:00",
            "2026-12-02T15:30:00.00Z",
            "2026-12-02t15:30:00.000Z",
        ] {
            assert!(
                Timestamp::parse_stored(s).is_err(),
                "{s:?} should be rejected"
            );
        }
    }

    #[test]
    fn zone_dates_follow_the_offset() {
        let t = Timestamp::parse_input("2026-12-05T03:30:00Z").unwrap();
        let chicago = Zone::Fixed(UtcOffset::from_hms(-6, 0, 0).unwrap());
        assert_eq!(chicago.date(t).to_string(), "2026-12-04");
        assert_eq!(Zone::Unknown.date(t).to_string(), "2026-12-05");
        let tokyo = Zone::Fixed(UtcOffset::from_hms(9, 0, 0).unwrap());
        assert_eq!(tokyo.date(t).to_string(), "2026-12-05");
    }
}

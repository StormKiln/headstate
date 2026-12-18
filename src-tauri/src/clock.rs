//! Every wall-clock instant the app stores or sends goes through here.
//!
//! Several of these strings are compared **as text** by SQLite
//! (`seen_at >= ?1`, `ORDER BY started_at`), and rows written by earlier
//! versions end `+00:00` while `Z` sorts after every digit. So the byte format
//! is a storage contract: jiff's own `Display` trims trailing zeros and prints
//! `Z`, which would silently mis-order old and new rows. No call site formats
//! or parses an instant itself; each helper below reproduces the exact string
//! the previous time library wrote, and the tests pin literals.

use jiff::fmt::temporal::{DateTimeParser, DateTimePrinter};
use jiff::tz::{Offset, TimeZone};
use jiff::{civil, SignedDuration, Timestamp};

const NANOS: i128 = 1_000_000_000;

pub fn now() -> Timestamp {
    Timestamp::now()
}

pub fn from_secs(secs: i64) -> Option<Timestamp> {
    Timestamp::from_second(secs).ok()
}

pub fn from_millis(ms: i64) -> Option<Timestamp> {
    Timestamp::from_millisecond(ms).ok()
}

/// The fraction digits the old format used: none, or whole milliseconds,
/// microseconds, or nanoseconds -- whichever is the shortest that is exact.
fn auto_digits(t: Timestamp) -> u8 {
    let n = t.as_nanosecond().rem_euclid(NANOS);
    if n == 0 {
        0
    } else if n % 1_000_000 == 0 {
        3
    } else if n % 1_000 == 0 {
        6
    } else {
        9
    }
}

/// `t` cut down (toward the past) to a whole multiple of `unit_nanos`.
fn floor_to(t: Timestamp, unit_nanos: i128) -> Timestamp {
    let n = t.as_nanosecond();
    Timestamp::from_nanosecond(n - n.rem_euclid(unit_nanos)).unwrap_or(t)
}

fn print(t: Timestamp, digits: u8, utc_offset_form: bool) -> String {
    let printer = DateTimePrinter::new().precision(Some(digits));
    let mut out = String::with_capacity(35);
    let written = if utc_offset_form {
        printer.print_timestamp_with_offset(&t, Offset::UTC, &mut out)
    } else {
        printer.print_timestamp(&t, &mut out)
    };
    // Printing into a String cannot fail; a Timestamp is always in range.
    debug_assert!(written.is_ok());
    out
}

/// `2026-09-06T12:00:00+00:00` with 0, 3, 6 or 9 fraction digits. The form
/// SQLite columns hold.
pub fn rfc3339(t: Timestamp) -> String {
    print(t, auto_digits(t), true)
}

/// Whole seconds (the fraction is dropped, not rounded) and `Z`. The wire form
/// the phone and the scan windows use.
pub fn rfc3339_secs_z(t: Timestamp) -> String {
    print(floor_to(t, NANOS), 0, false)
}

/// Exactly three fraction digits and `Z`.
pub fn rfc3339_millis_z(t: Timestamp) -> String {
    print(floor_to(t, 1_000_000), 3, false)
}

/// The JSON form of the serialized instants: `rfc3339`'s digits with `Z`.
pub fn rfc3339_z(t: Timestamp) -> String {
    print(t, auto_digits(t), false)
}

/// Any RFC 3339 instant, in any offset, as the instant it names. The one place
/// parsing leniency lives: an unparseable string is `None`, never a default.
pub fn parse_instant(s: &str) -> Option<Timestamp> {
    static PARSER: DateTimeParser = DateTimeParser::new();
    PARSER.parse_timestamp(s).ok()
}

/// SQLite's `datetime('now')` form, `2026-09-06 12:00:00`, read as UTC.
pub fn parse_sqlite_utc(s: &str) -> Option<Timestamp> {
    parse_civil_in(s, "%Y-%m-%d %H:%M:%S", &TimeZone::UTC)
}

/// A `ctime`-style stamp (`Sun Sep  6 01:52:48 2026`, as `ps` and git print
/// it), read in `tz`, which the caller chooses as it did before.
pub fn parse_ctime_in(s: &str, tz: &TimeZone) -> Option<Timestamp> {
    parse_civil_in(s, "%a %b %e %H:%M:%S %Y", tz)
}

fn parse_civil_in(s: &str, fmt: &str, tz: &TimeZone) -> Option<Timestamp> {
    let dt = civil::DateTime::strptime(fmt, s).ok()?;
    // A local time that does not exist, or exists twice, is not a reading:
    // refuse it rather than pick a side.
    tz.to_ambiguous_timestamp(dt).unambiguous().ok()
}

/// `strftime` in UTC.
pub fn format_utc(t: Timestamp, fmt: &str) -> String {
    t.to_zoned_datetime(TimeZone::UTC).strftime(fmt).to_string()
}

/// The UTC calendar day of `t`.
pub fn utc_date(t: Timestamp) -> civil::Date {
    t.to_zoned_datetime(TimeZone::UTC).date()
}

pub fn minutes(n: i64) -> SignedDuration {
    SignedDuration::from_mins(n)
}

pub fn hours(n: i64) -> SignedDuration {
    SignedDuration::from_hours(n)
}

pub fn days(n: i64) -> SignedDuration {
    // A UTC day is exactly 24 hours.
    SignedDuration::from_hours(24 * n)
}

pub fn seconds(n: i64) -> SignedDuration {
    SignedDuration::from_secs(n)
}

/// serde for a required instant: the previous library's form (`Z`, trimmed to
/// 0/3/6/9 digits). Reads any RFC 3339 offset.
pub mod serde_utc {
    use super::{parse_instant, rfc3339_z};
    use jiff::Timestamp;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &Timestamp, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&rfc3339_z(*t))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Timestamp, D::Error> {
        let raw = String::deserialize(d)?;
        parse_instant(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("not an RFC 3339 instant: {raw}")))
    }
}

/// serde for an optional instant. Missing and `null` are both `None`.
pub mod serde_utc_opt {
    use super::{parse_instant, rfc3339_z};
    use jiff::Timestamp;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &Option<Timestamp>, s: S) -> Result<S::Ok, S::Error> {
        match t {
            Some(t) => s.serialize_str(&rfc3339_z(*t)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Timestamp>, D::Error> {
        match Option::<String>::deserialize(d)? {
            None => Ok(None),
            Some(raw) => parse_instant(&raw)
                .map(Some)
                .ok_or_else(|| serde::de::Error::custom(format!("not an RFC 3339 instant: {raw}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: i64, nanos: i32) -> Timestamp {
        Timestamp::new(secs, nanos).unwrap()
    }

    // 2026-09-06T12:00:00Z
    const T: i64 = 1_788_696_000;

    /// (instant, rfc3339, secs+Z, millis+Z, rfc3339_z). The literals are what
    /// the previous library printed for the same instants (cross-checked
    /// against it before it was removed).
    fn golden() -> Vec<(Timestamp, &'static str, &'static str, &'static str, &'static str)> {
        vec![
            (
                at(0, 0),
                "1970-01-01T00:00:00+00:00",
                "1970-01-01T00:00:00Z",
                "1970-01-01T00:00:00.000Z",
                "1970-01-01T00:00:00Z",
            ),
            (
                at(T, 120_000_000),
                "2026-09-06T12:00:00.120+00:00",
                "2026-09-06T12:00:00Z",
                "2026-09-06T12:00:00.120Z",
                "2026-09-06T12:00:00.120Z",
            ),
            (
                at(T, 123_456_000),
                "2026-09-06T12:00:00.123456+00:00",
                "2026-09-06T12:00:00Z",
                "2026-09-06T12:00:00.123Z",
                "2026-09-06T12:00:00.123456Z",
            ),
            (
                at(T, 1),
                "2026-09-06T12:00:00.000000001+00:00",
                "2026-09-06T12:00:00Z",
                "2026-09-06T12:00:00.000Z",
                "2026-09-06T12:00:00.000000001Z",
            ),
            (
                at(T, 999_999_999),
                "2026-09-06T12:00:00.999999999+00:00",
                "2026-09-06T12:00:00Z",
                "2026-09-06T12:00:00.999Z",
                "2026-09-06T12:00:00.999999999Z",
            ),
            (
                at(-1, 500_000_000),
                "1969-12-31T23:59:59.500+00:00",
                "1969-12-31T23:59:59Z",
                "1969-12-31T23:59:59.500Z",
                "1969-12-31T23:59:59.500Z",
            ),
            (
                at(253_402_207_200, 0),
                "9999-12-30T22:00:00+00:00",
                "9999-12-30T22:00:00Z",
                "9999-12-30T22:00:00.000Z",
                "9999-12-30T22:00:00Z",
            ),
            (
                at(1_709_208_000, 0),
                "2024-02-29T12:00:00+00:00",
                "2024-02-29T12:00:00Z",
                "2024-02-29T12:00:00.000Z",
                "2024-02-29T12:00:00Z",
            ),
        ]
    }

    #[test]
    fn every_writer_prints_the_bytes_the_previous_library_did() {
        for (t, full, secs, millis, z) in golden() {
            assert_eq!(rfc3339(t), full);
            assert_eq!(rfc3339_secs_z(t), secs);
            assert_eq!(rfc3339_millis_z(t), millis);
            assert_eq!(rfc3339_z(t), z);
        }
    }

    #[test]
    fn what_a_writer_prints_reads_back_as_the_same_instant() {
        for (t, full, _, _, z) in golden() {
            assert_eq!(parse_instant(full), Some(t));
            assert_eq!(parse_instant(z), Some(t));
        }
    }

    #[test]
    fn a_non_utc_offset_names_the_same_instant() {
        assert_eq!(
            parse_instant("2026-09-06T08:00:00-04:00"),
            Some(at(T, 0)),
        );
        assert_eq!(
            parse_instant("2026-09-06T17:30:00+05:30"),
            Some(at(T, 0)),
        );
    }

    #[test]
    fn the_leniency_the_previous_library_had_is_kept() {
        // Lowercase t/z, a space separator, and a :60 leap second (read as
        // :59 by both) all arrived in provider payloads and still must parse.
        let t = at(T, 0);
        assert_eq!(parse_instant("2026-09-06t12:00:00z"), Some(t));
        assert_eq!(parse_instant("2026-09-06 12:00:00Z"), Some(t));
        assert_eq!(parse_instant("2026-09-05T12:00:60Z"), Some(at(T - 86_400 + 59, 0)));
        // A leading space was never accepted.
        assert_eq!(parse_instant(" 2026-09-06T12:00:00Z"), None);
    }

    #[test]
    fn what_is_not_an_instant_is_none() {
        for bad in ["", "yesterday", "2026-09-06", "2026-09-06T12:00:00", "2026-13-01T00:00:00Z"] {
            assert_eq!(parse_instant(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn sqlite_text_order_agrees_with_instant_order_across_old_and_new_rows() {
        // A row an earlier version wrote, one this version wrote, in the
        // same second: the comparison SQLite does is on the text.
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE r (at TEXT)").unwrap();
        let old = "2026-09-06T12:00:00.120+00:00".to_string();
        let new = rfc3339(at(T, 120_000_000));
        let later = rfc3339(at(T, 130_000_000));
        let earlier = rfc3339(at(T - 1, 999_000_000));
        for v in [&old, &new, &later, &earlier] {
            conn.execute("INSERT INTO r VALUES (?1)", [v]).unwrap();
        }
        let ordered: Vec<String> = conn
            .prepare("SELECT at FROM r ORDER BY at")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(ordered, vec![earlier.clone(), old.clone(), new, later.clone()]);
        let since: i64 = conn
            .query_row("SELECT COUNT(*) FROM r WHERE at >= ?1", [&old], |r| r.get(0))
            .unwrap();
        assert_eq!(since, 3);
    }

    #[test]
    fn sqlite_datetime_now_reads_as_utc() {
        assert_eq!(parse_sqlite_utc("2026-09-06 12:00:00"), Some(at(T, 0)));
        assert_eq!(parse_sqlite_utc("2026-09-06T12:00:00"), None);
        assert_eq!(parse_sqlite_utc("2026-09-06 12:00:00 trailing"), None);
    }

    #[test]
    fn a_ctime_stamp_reads_with_one_and_two_digit_days() {
        let utc = TimeZone::UTC;
        // 2026-09-06 is a Sunday; 2026-09-15 a Tuesday.
        assert_eq!(parse_ctime_in("Sun Sep  6 12:00:00 2026", &utc), Some(at(T, 0)));
        assert_eq!(
            parse_ctime_in("Tue Sep 15 12:00:00 2026", &utc),
            Some(at(T + 9 * 86_400, 0))
        );
        assert_eq!(parse_ctime_in("  Sun Sep  6 12:00:00 2026  ".trim(), &utc), Some(at(T, 0)));
    }

    #[test]
    fn a_ctime_stamp_in_a_dst_gap_or_fold_is_not_guessed() {
        let ny = TimeZone::get("America/New_York").unwrap();
        // 2027-03-14 02:30 does not exist; 2027-11-07 01:30 happens twice.
        assert_eq!(parse_ctime_in("Sun Mar 14 02:30:00 2027", &ny), None);
        assert_eq!(parse_ctime_in("Sun Nov  7 01:30:00 2027", &ny), None);
        assert!(parse_ctime_in("Sun Mar 14 03:30:00 2027", &ny).is_some());
    }

    #[test]
    fn format_utc_matches_strftime_fields() {
        assert_eq!(format_utc(at(T, 0), "%Y-%m-%d"), "2026-09-06");
        assert_eq!(format_utc(at(T, 0), "%Y-%m-%d %H:%M:%S"), "2026-09-06 12:00:00");
        assert_eq!(format_utc(at(T, 120_000_000), "%Y-%m-%dT%H:%M:%S%.3fZ"), "2026-09-06T12:00:00.120Z");
        assert_eq!(format_utc(at(T, 0), "%a %b %e %H:%M:%S %Y"), "Sun Sep  6 12:00:00 2026");
    }

    #[test]
    fn serde_keeps_the_json_the_previous_library_wrote() {
        #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
        struct S {
            #[serde(with = "serde_utc")]
            at: Timestamp,
            #[serde(default, with = "serde_utc_opt")]
            maybe: Option<Timestamp>,
        }
        let s = S { at: at(T, 120_000_000), maybe: None };
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(json, r#"{"at":"2026-09-06T12:00:00.120Z","maybe":null}"#);
        assert_eq!(serde_json::from_str::<S>(&json).unwrap(), s);
        let with = S { at: at(T, 0), maybe: Some(at(T, 1)) };
        let json = serde_json::to_string(&with).unwrap();
        assert_eq!(
            json,
            r#"{"at":"2026-09-06T12:00:00Z","maybe":"2026-09-06T12:00:00.000000001Z"}"#
        );
        assert_eq!(serde_json::from_str::<S>(&json).unwrap(), with);
        assert_eq!(
            serde_json::from_str::<S>(r#"{"at":"2026-09-06T08:00:00-04:00"}"#).unwrap().at,
            at(T, 0)
        );
        assert!(serde_json::from_str::<S>(r#"{"at":"nope"}"#).is_err());
    }

    #[test]
    fn durations_are_exact() {
        assert_eq!(days(2), hours(48));
        assert_eq!(hours(1), minutes(60));
        assert_eq!(minutes(1), seconds(60));
        assert_eq!((at(T, 0) + days(1)).as_second(), T + 86_400);
        assert_eq!(utc_date(at(T, 0)).to_string(), "2026-09-06");
    }

    #[test]
    fn crosscheck_against_chrono() {
        use chrono::{DateTime, SecondsFormat, Utc};
        for (t, ..) in golden() {
            let c = DateTime::<Utc>::from_timestamp(t.as_nanosecond().div_euclid(1_000_000_000) as i64, t.as_nanosecond().rem_euclid(1_000_000_000) as u32).unwrap();
            assert_eq!(rfc3339(t), c.to_rfc3339());
            assert_eq!(rfc3339_secs_z(t), c.to_rfc3339_opts(SecondsFormat::Secs, true));
            assert_eq!(rfc3339_millis_z(t), c.to_rfc3339_opts(SecondsFormat::Millis, true));
            assert_eq!(rfc3339_z(t), serde_json::from_str::<String>(&serde_json::to_string(&c).unwrap()).unwrap());
        }
        for s in ["2026-09-06t12:00:00z", "2026-09-06 12:00:00Z", "2026-09-06T12:00:60Z", "2026-09-06T12:00:00,5Z", "2026-09-06T12:00:00.5+0000", "2026-09-06T12:00:00[UTC]", " 2026-09-06T12:00:00Z"] {
            eprintln!("LENIENT {s:?} chrono={:?} jiff={:?}", DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp()), parse_instant(s).map(|t| t.as_second()));
        }
    }
}

//! The companion's instants, written and read in one place.
//!
//! The strings the phone sends and stores are an interface with the desktop
//! and with snapshots already on devices, so each helper reproduces the exact
//! bytes the previous time library wrote, and the tests pin literals. (This is
//! a small copy of the desktop's `clock.rs` on purpose: this crate's
//! dependency graph is kept standalone.)

use jiff::fmt::temporal::{DateTimeParser, DateTimePrinter};
use jiff::tz::TimeZone;
use jiff::{civil, SignedDuration, Timestamp};

pub fn now() -> Timestamp {
    Timestamp::now()
}

/// Whole seconds (the fraction is dropped, not rounded) and `Z`.
pub fn rfc3339_secs_z(t: Timestamp) -> String {
    let n = t.as_nanosecond();
    let whole = Timestamp::from_nanosecond(n - n.rem_euclid(1_000_000_000)).unwrap_or(t);
    let mut out = String::with_capacity(20);
    // Printing into a String cannot fail.
    let written = DateTimePrinter::new()
        .precision(Some(0))
        .print_timestamp(&whole, &mut out);
    debug_assert!(written.is_ok());
    out
}

/// Any RFC 3339 instant, in any offset. `None` for anything else.
pub fn parse_instant(s: &str) -> Option<Timestamp> {
    static PARSER: DateTimeParser = DateTimeParser::new();
    // More than nine fraction digits are cut to nine, as the previous library
    // read them; jiff refuses them.
    let cut;
    let s = match s.find('.') {
        Some(dot) => {
            let digits = s[dot + 1..].bytes().take_while(u8::is_ascii_digit).count();
            if digits > 9 {
                cut = format!("{}{}", &s[..dot + 10], &s[dot + 1 + digits..]);
                cut.as_str()
            } else {
                s
            }
        }
        None => s,
    };
    PARSER.parse_timestamp(s).ok()
}

/// SQLite's `datetime('now')` form, read as UTC.
pub fn parse_sqlite_utc(s: &str) -> Option<Timestamp> {
    let dt = civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", s).ok()?;
    TimeZone::UTC.to_timestamp(dt).ok()
}

/// The UTC calendar day of `t`.
pub fn utc_date(t: Timestamp) -> civil::Date {
    t.to_zoned_datetime(TimeZone::UTC).date()
}

#[cfg(test)]
pub fn days(n: i64) -> SignedDuration {
    // A UTC day is exactly 24 hours.
    SignedDuration::from_hours(24 * n)
}

pub fn hours(n: i64) -> SignedDuration {
    SignedDuration::from_hours(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 1_788_696_000; // 2026-09-06T12:00:00Z

    #[test]
    fn the_wire_form_is_whole_seconds_and_z() {
        let at = |s, n| Timestamp::new(s, n).unwrap();
        assert_eq!(rfc3339_secs_z(at(T, 0)), "2026-09-06T12:00:00Z");
        assert_eq!(rfc3339_secs_z(at(T, 999_999_999)), "2026-09-06T12:00:00Z");
        assert_eq!(rfc3339_secs_z(at(0, 0)), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_secs_z(at(-1, 500_000_000)), "1969-12-31T23:59:59Z");
    }

    #[test]
    fn it_reads_back_what_it_wrote_and_any_offset() {
        let t = Timestamp::from_second(T).unwrap();
        assert_eq!(parse_instant(&rfc3339_secs_z(t)), Some(t));
        assert_eq!(parse_instant("2026-09-06T12:00:00+00:00"), Some(t));
        assert_eq!(parse_instant("2026-09-06T08:00:00-04:00"), Some(t));
        assert_eq!(parse_instant("2026-09-06t12:00:00z"), Some(t));
        assert_eq!(parse_instant("2026-09-06 12:00:00Z"), Some(t));
        assert_eq!(parse_instant("2026-09-06T12:00:00"), None);
        assert_eq!(
            parse_instant("2026-09-06T12:00:00.123456789123Z"),
            Some(Timestamp::new(T, 123_456_789).unwrap())
        );
        assert_eq!(parse_instant("yesterday"), None);
    }

    #[test]
    fn sqlite_datetime_now_reads_as_utc() {
        let t = Timestamp::from_second(T).unwrap();
        assert_eq!(parse_sqlite_utc("2026-09-06 12:00:00"), Some(t));
        assert_eq!(parse_sqlite_utc("2026-09-06T12:00:00"), None);
    }

    #[test]
    fn calendar_day_and_spans() {
        let t = Timestamp::from_second(T).unwrap();
        assert_eq!(utc_date(t).to_string(), "2026-09-06");
        assert_eq!((t + days(1)).as_second(), T + 86_400);
        assert_eq!((t - hours(48)).as_second(), T - 172_800);
    }
}

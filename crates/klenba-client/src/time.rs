//! Times as people read and write them: in this computer's time zone. Each function takes
//! the zone as a parameter in an `_in` form, so tests can use fixed zones; the plain forms
//! use the computer's own.

use std::fmt::Display;

use chrono::{DateTime, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};

use crate::error::{Error, Result};

const MINUTES: &str = "%Y-%m-%d %H:%M";
const SECONDS: &str = "%Y-%m-%d %H:%M:%S";

/// `YYYY-MM-DD HH:MM` in this computer's time zone.
pub fn format_time(unix: i64) -> String {
    format_in(&Local, unix, MINUTES)
}

/// `YYYY-MM-DD HH:MM:SS` in this computer's time zone, for log files.
pub fn format_time_seconds(unix: i64) -> String {
    format_in(&Local, unix, SECONDS)
}

pub fn format_in<Tz: TimeZone>(tz: &Tz, unix: i64, pattern: &str) -> String
where
    Tz::Offset: Display,
{
    match DateTime::from_timestamp(unix, 0) {
        Some(utc) => utc.with_timezone(tz).format(pattern).to_string(),
        None => unix.to_string(),
    }
}

/// A time as `--at` takes it, in this computer's time zone, as Unix seconds.
pub fn parse_time(text: &str) -> Result<i64> {
    parse_in(&Local, text)
}

/// Reads `YYYY-MM-DD HH:MM`, `YYYY-MM-DD HH:MM:SS` or `YYYY-MM-DD` (midnight) in `tz`. A
/// time that happens twice when the clocks go back means the earlier; one skipped when
/// they go forward is refused.
pub fn parse_in<Tz: TimeZone>(tz: &Tz, text: &str) -> Result<i64> {
    let text = text.trim();
    let naive = NaiveDateTime::parse_from_str(text, SECONDS)
        .or_else(|_| NaiveDateTime::parse_from_str(text, MINUTES))
        .or_else(|_| {
            NaiveDate::parse_from_str(text, "%Y-%m-%d").map(|d| d.and_time(NaiveTime::MIN))
        })
        .map_err(|_| {
            Error::usage(format!(
                "`{text}` is not a time klenba understands; write it as YYYY-MM-DD HH:MM, \
                 YYYY-MM-DD HH:MM:SS or YYYY-MM-DD"
            ))
        })?;
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(t) => Ok(t.timestamp()),
        LocalResult::Ambiguous(earlier, _) => Ok(earlier.timestamp()),
        LocalResult::None => Err(Error::usage(format!(
            "{text} does not exist in this computer's time zone: the clocks skipped it when \
             they went forward"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, Utc};
    use chrono_tz::Australia::Adelaide;

    use super::*;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0)
            .unwrap()
            .timestamp()
    }

    #[test]
    fn shown_in_the_local_zone() {
        // Nine and a half hours ahead of UTC: 03:34 UTC is 13:04 the same day.
        let acst = FixedOffset::east_opt(9 * 3600 + 1800).unwrap();
        let at = utc(2026, 9, 30, 3, 34);
        assert_eq!(format_in(&acst, at, MINUTES), "2026-09-30 13:04");
        assert_eq!(format_in(&acst, at + 7, SECONDS), "2026-09-30 13:04:07");
        // And across midnight.
        assert_eq!(
            format_in(&acst, utc(2026, 9, 30, 20, 0), MINUTES),
            "2026-10-01 05:30"
        );
        assert_eq!(format_in(&Utc, at, MINUTES), "2026-09-30 03:34");
    }

    #[test]
    fn read_in_the_local_zone() {
        assert_eq!(
            parse_in(&Adelaide, "2026-07-01 12:00").unwrap(),
            utc(2026, 7, 1, 2, 30)
        );
        assert_eq!(
            parse_in(&Adelaide, "2026-07-01 12:00:30").unwrap(),
            utc(2026, 7, 1, 2, 30) + 30
        );
        assert_eq!(
            parse_in(&Adelaide, " 2026-07-01 ").unwrap(),
            utc(2026, 6, 30, 14, 30)
        );
        for bad in ["yesterday", "2026-07-01T12:00", "01/07/2026", "2026-13-01"] {
            let err = parse_in(&Adelaide, bad).unwrap_err();
            assert!(err.to_string().contains("YYYY-MM-DD HH:MM"), "{bad}: {err}");
        }
    }

    #[test]
    fn daylight_saving_edges() {
        // 5 April 2026: at 03:00 the clocks go back to 02:00, so 02:30 happens twice. The
        // earlier one is still daylight time (+10:30).
        assert_eq!(
            parse_in(&Adelaide, "2026-04-05 02:30").unwrap(),
            utc(2026, 4, 4, 16, 0)
        );
        // 4 October 2026: at 02:00 the clocks go forward to 03:00, so 02:30 never happens.
        let err = parse_in(&Adelaide, "2026-10-04 02:30").unwrap_err();
        assert!(err.to_string().contains("does not exist"), "{err}");
        assert_eq!(
            parse_in(&Adelaide, "2026-10-04 03:00").unwrap(),
            utc(2026, 10, 3, 16, 30)
        );
    }
}

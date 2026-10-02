//! Backup names: the UTC time taken, as `20261001T030000Z`, which sorts by time and is
//! safe in any key or file name. Stored as `<name>` and an extension that says whose
//! backup it is, so the home server's and the Worker's can share a bucket.

/// What the home server's backups end with.
pub const SERVER_EXTENSION: &str = ".klenba-backup";

/// What the Worker's backups end with.
pub const WORKER_EXTENSION: &str = ".klenba-worker-backup";

/// The name of a backup taken at `unix` seconds.
pub fn for_time(unix: i64) -> String {
    let (days, secs) = (unix.div_euclid(86_400), unix.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

/// When the backup called `name` was taken, if it is a backup name.
pub fn time_of(name: &str) -> Option<i64> {
    let b = name.as_bytes();
    if b.len() != 16 || b[8] != b'T' || b[15] != b'Z' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let text = name.get(range)?;
        text.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| text.parse().ok())?
    };
    let (year, month, day) = (number(0..4)?, number(4..6)?, number(6..8)?);
    let (hour, minute, second) = (number(9..11)?, number(11..13)?, number(13..15)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let unix = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second;
    // Only names this module would write: no 31 February.
    (for_time(unix) == name).then_some(unix)
}

/// The backup name in a file name `<name><extension>`, if it is one.
pub fn from_file<'a>(file: &'a str, extension: &str) -> Option<&'a str> {
    let name = file.strip_suffix(extension)?;
    time_of(name).map(|_| name)
}

// Howard Hinnant's algorithms for the proleptic Gregorian calendar.

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_times() {
        assert_eq!(for_time(0), "19700101T000000Z");
        assert_eq!(for_time(1_790_823_600), "20261001T030000Z");
        assert_eq!(for_time(1_709_208_000), "20240229T120000Z");
        for t in [0, 951_782_400, 1_709_208_000, 1_790_830_859, 4_102_444_799] {
            assert_eq!(time_of(&for_time(t)), Some(t), "{t}");
        }
        for bad in [
            "",
            "20261001T030000",
            "20261301T030000Z",
            "20260231T030000Z",
            "2026100xT030000Z",
            "20261001T250000Z",
        ] {
            assert_eq!(time_of(bad), None, "{bad}");
        }
        assert_eq!(
            from_file("20261001T030000Z.klenba-backup", SERVER_EXTENSION),
            Some("20261001T030000Z")
        );
        assert_eq!(
            from_file("20261001T030000Z.klenba-worker-backup", WORKER_EXTENSION),
            Some("20261001T030000Z")
        );
        assert_eq!(
            from_file("20261001T030000Z.klenba-worker-backup", SERVER_EXTENSION),
            None,
            "each kind only its own"
        );
        assert_eq!(
            from_file("20261001T030000Z.klenba-backup", WORKER_EXTENSION),
            None
        );
        assert_eq!(from_file("20261001T030000Z.txt", SERVER_EXTENSION), None);
        assert_eq!(from_file("notes.klenba-backup", SERVER_EXTENSION), None);
        assert!(
            for_time(100) < for_time(1_000_000_000),
            "names sort by time"
        );
    }
}

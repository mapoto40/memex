//! Relative times ("2 min ago"). Returns a translation key and a count, so
//! the wording lives in the catalogues.

/// A relative time: the `ui-time-*` key and its `{ $n }` argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relative {
    pub key: &'static str,
    pub n: i64,
}

const MINUTE: i64 = 60;
const HOUR: i64 = 3600;
const DAY: i64 = 86400;

/// `now` and `at` are UNIX seconds; `tz_offset` is the local offset in
/// seconds, used to decide what "yesterday" means.
pub fn relative(now: i64, at: i64, tz_offset: i64) -> Relative {
    let delta = (now - at).max(0);
    let day = |t: i64| (t + tz_offset).div_euclid(DAY);
    let days = day(now) - day(at);
    if delta < 45 {
        Relative { key: "ui-time-now", n: 0 }
    } else if delta < HOUR {
        Relative { key: "ui-time-minutes", n: (delta + 30) / MINUTE }
    } else if days == 0 || delta < 6 * HOUR {
        Relative { key: "ui-time-hours", n: (delta / HOUR).max(1) }
    } else if days == 1 {
        Relative { key: "ui-time-yesterday", n: 1 }
    } else if days < 30 {
        Relative { key: "ui-time-days", n: days }
    } else if days < 365 {
        Relative { key: "ui-time-months", n: days / 30 }
    } else {
        Relative { key: "ui-time-years", n: days / 365 }
    }
}

/// True when `at` falls on the same local day as `now`.
pub fn same_day(now: i64, at: i64, tz_offset: i64) -> bool {
    (now + tz_offset).div_euclid(DAY) == (at + tz_offset).div_euclid(DAY)
}

/// `YYYY-MM-DD HH:MM` in the given offset (for tooltips and the audit log).
pub fn absolute(at: i64, tz_offset: i64) -> String {
    let t = at + tz_offset;
    let days = t.div_euclid(DAY);
    let secs = t.rem_euclid(DAY);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", secs / HOUR, (secs % HOUR) / MINUTE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_700_000_000; // 2023-11-14 22:13:20 UTC

    fn rel(ago: i64) -> (&'static str, i64) {
        let r = relative(NOW, NOW - ago, 0);
        (r.key, r.n)
    }

    #[test]
    fn buckets() {
        assert_eq!(rel(0), ("ui-time-now", 0));
        assert_eq!(rel(-10), ("ui-time-now", 0));
        assert_eq!(rel(44), ("ui-time-now", 0));
        assert_eq!(rel(120), ("ui-time-minutes", 2));
        assert_eq!(rel(59 * 60), ("ui-time-minutes", 59));
        assert_eq!(rel(3 * 3600), ("ui-time-hours", 3));
        // 22:13 now; 23 hours ago is yesterday.
        assert_eq!(rel(23 * 3600), ("ui-time-yesterday", 1));
        assert_eq!(rel(3 * 86400), ("ui-time-days", 3));
        assert_eq!(rel(65 * 86400), ("ui-time-months", 2));
        assert_eq!(rel(800 * 86400), ("ui-time-years", 2));
    }

    #[test]
    fn just_after_midnight_is_hours_not_yesterday() {
        // 00:30 local now, edited at 22:30 the day before: "2 hours ago".
        let now = 1_700_006_400 + 1800; // 2023-11-15 00:30 UTC
        let r = relative(now, now - 2 * 3600, 0);
        assert_eq!((r.key, r.n), ("ui-time-hours", 2));
        assert!(!same_day(now, now - 2 * 3600, 0));
        assert!(same_day(now, now - 600, 0));
        // The offset moves the day boundary.
        assert!(same_day(now, now - 2 * 3600, -3 * 3600));
    }

    #[test]
    fn absolute_dates() {
        assert_eq!(absolute(NOW, 0), "2023-11-14 22:13");
        assert_eq!(absolute(NOW, 3600), "2023-11-14 23:13");
        assert_eq!(absolute(0, 0), "1970-01-01 00:00");
        assert_eq!(absolute(951_782_400, 0), "2000-02-29 00:00");
    }
}

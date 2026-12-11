//! UTC dates and times without a date library.

use std::time::{SystemTime, UNIX_EPOCH};

const SECS_PER_DAY: i64 = 86_400;

/// Seconds since 1970-01-01T00:00Z (negative before it).
pub fn unix_secs(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// `(year, month, day)` for a count of days since 1970-01-01 (Howard Hinnant's `civil_from_days`).
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Days since 1970-01-01 for a UTC calendar date (Howard Hinnant's `days_from_civil`).
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `YYYY-MM-DD` (UTC).
pub fn utc_date(t: SystemTime) -> String {
    let (y, m, d) = civil_from_days(unix_secs(t).div_euclid(SECS_PER_DAY));
    format!("{y:04}-{m:02}-{d:02}")
}

/// `YYYY-MM-DDTHH:MMZ` (UTC).
pub fn utc_datetime(t: SystemTime) -> String {
    let secs = unix_secs(t);
    let (y, m, d) = civil_from_days(secs.div_euclid(SECS_PER_DAY));
    let of_day = secs.rem_euclid(SECS_PER_DAY);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}Z", of_day / 3600, (of_day % 3600) / 60)
}

/// How far the local clock is ahead of UTC, in seconds (Windows' time zone, daylight time
/// included), rounded to the quarter hour. 0 where Aureola can't tell.
pub fn local_offset_secs() -> i64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
        // SAFETY: both only fill in the structure they are given.
        let (mut local, mut utc) = (unsafe { std::mem::zeroed::<SYSTEMTIME>() }, unsafe { std::mem::zeroed() });
        unsafe {
            GetLocalTime(&mut local);
            GetSystemTime(&mut utc);
        }
        let secs = |t: &SYSTEMTIME| {
            days_from_civil(i64::from(t.wYear), u32::from(t.wMonth), u32::from(t.wDay)) * SECS_PER_DAY
                + i64::from(t.wHour) * 3600
                + i64::from(t.wMinute) * 60
        };
        // The two clocks are read a moment apart.
        ((secs(&local) - secs(&utc)) as f64 / 900.0).round() as i64 * 900
    }
    #[cfg(not(windows))]
    0
}

/// `("YYYY-MM-DD", "HH:MM:SS")` on a clock `offset_secs` ahead of UTC.
pub fn date_time_at(t: SystemTime, offset_secs: i64) -> (String, String) {
    let secs = unix_secs(t) + offset_secs;
    let (y, m, d) = civil_from_days(secs.div_euclid(SECS_PER_DAY));
    let of_day = secs.rem_euclid(SECS_PER_DAY);
    (format!("{y:04}-{m:02}-{d:02}"), format!("{:02}:{:02}:{:02}", of_day / 3600, (of_day % 3600) / 60, of_day % 60))
}
#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn known_dates() {
        assert_eq!(utc_date(at(0)), "1970-01-01");
        assert_eq!(utc_date(at(951_782_400)), "2000-02-29");
        assert_eq!(utc_date(at(1_798_761_600)), "2027-01-01");
        assert_eq!(utc_datetime(at(1_798_761_600 - 60)), "2026-12-31T23:59Z");
        // Brasília, three hours behind: still the last day of the year.
        assert_eq!(date_time_at(at(1_798_761_600 + 59), -3 * 3600), ("2026-12-31".into(), "21:00:59".into()));
    }

    #[test]
    fn days_round_trip() {
        for days in [-1_000, 0, 10_957, 20_818, 20_819, 40_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(days_from_civil(2027, 1, 1), 20_819);
    }
}

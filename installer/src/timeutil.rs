//! Small date/time helpers (UTC only, no external crate).
//!
//! Used for log timestamps, SNTP results and the HTTP `Date` fallback.

use std::time::{SystemTime, UNIX_EPOCH};

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Inverse of [`days_from_civil`]: returns (year, month, day).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Formats seconds since the Unix epoch as `YYYY-MM-DD HH:MM:SS UTC`.
pub fn format_unix_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Formats seconds since the Unix epoch as `HH:MM:SS` (UTC), for log lines.
pub fn format_hms(secs: i64) -> String {
    let rem = secs.rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", rem / 3600, (rem % 3600) / 60, rem % 60)
}

/// Current time as seconds since the Unix epoch (0 if the clock is before 1970).
pub fn unix_now() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(_) => 0,
    }
}

/// Parses an HTTP `Date` header in IMF-fixdate form:
/// `Wed, 30 Dec 2026 20:15:00 GMT`.
pub fn parse_http_date(s: &str) -> Option<i64> {
    let s = s.trim();
    let (_, rest) = s.split_once(',')?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    if fields.len() != 5 {
        return None;
    }
    let day: u32 = fields[0].parse().ok()?;
    let month = match fields[1].to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i64 = fields[2].parse().ok()?;
    let hms: Vec<&str> = fields[3].split(':').collect();
    if hms.len() != 3 {
        return None;
    }
    let hour: i64 = hms[0].parse().ok()?;
    let min: i64 = hms[1].parse().ok()?;
    let sec: i64 = hms[2].parse().ok()?;
    if !fields[4].eq_ignore_ascii_case("GMT") {
        return None;
    }
    if !(1..=31).contains(&day) || !(0..24).contains(&hour) || !(0..60).contains(&min) || !(0..61).contains(&sec) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + min * 60 + sec)
}

/// Sanity window for a clock that can validate current TLS certificates
/// (2024-01-01 .. 2100-01-01).
pub const MIN_PLAUSIBLE_UNIX: i64 = 1_704_067_200;
pub const MAX_PLAUSIBLE_UNIX: i64 = 4_102_444_800;

pub fn is_plausible_unix(secs: i64) -> bool {
    (MIN_PLAUSIBLE_UNIX..MAX_PLAUSIBLE_UNIX).contains(&secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_epoch_values() {
        assert_eq!(format_unix_utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_unix_utc(1_700_000_000), "2023-11-14 22:13:20 UTC");
        assert_eq!(format_hms(1_700_000_000), "22:13:20");
    }

    #[test]
    fn handles_leap_days() {
        let leap = days_from_civil(2024, 2, 29);
        assert_eq!(civil_from_days(leap), (2024, 2, 29));
        assert_eq!(civil_from_days(leap + 1), (2024, 3, 1));
        assert_eq!(days_from_civil(2024, 3, 1) - leap, 1);
    }

    #[test]
    fn round_trips_many_dates() {
        for &(y, m, d) in &[(1970, 1, 1), (1999, 12, 31), (2000, 2, 29), (2026, 12, 30), (2100, 1, 1)] {
            let days = days_from_civil(y, m, d);
            assert_eq!(civil_from_days(days), (y, m, d));
        }
    }

    #[test]
    fn parses_http_date() {
        assert_eq!(parse_http_date("Tue, 14 Nov 2023 22:13:20 GMT"), Some(1_700_000_000));
        assert_eq!(parse_http_date("Wed, 30 Dec 2026 19:40:02 GMT"), Some(1_798_659_602));
        assert_eq!(parse_http_date("Tue, 14 Nov 2023 22:13:20 UTC"), None);
        assert_eq!(parse_http_date("garbage"), None);
        assert_eq!(parse_http_date("Tue, 14 Foo 2023 22:13:20 GMT"), None);
    }

    #[test]
    fn plausibility_window() {
        assert!(!is_plausible_unix(0));
        assert!(!is_plausible_unix(1_600_000_000));
        assert!(!is_plausible_unix(1_700_000_000), "2023 is before the 2024-01-01 window");
        assert!(is_plausible_unix(MIN_PLAUSIBLE_UNIX));
        assert!(!is_plausible_unix(MIN_PLAUSIBLE_UNIX - 1));
        assert!(is_plausible_unix(1_750_000_000));
        assert!(!is_plausible_unix(MAX_PLAUSIBLE_UNIX));
        assert!(!is_plausible_unix(i64::MAX));
    }
}

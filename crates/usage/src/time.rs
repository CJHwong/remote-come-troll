//! The few date conversions the probes need, without a date library.
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn field(text: &str, range: std::ops::Range<usize>) -> Option<i64> {
    let part = text.get(range)?;
    if !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

/// Parses an RFC 3339 time such as `2026-12-21T00:00:00Z` into Unix seconds.
pub(crate) fn parse_rfc3339(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let separators = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    if !separators
        .iter()
        .all(|&(at, sep)| bytes.get(at) == Some(&sep))
    {
        return None;
    }
    let days = days_from_civil(field(text, 0..4)?, field(text, 5..7)?, field(text, 8..10)?);
    let clock = field(text, 11..13)? * 3600 + field(text, 14..16)? * 60 + field(text, 17..19)?;
    let rest = text[19..].trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    Some(days * 86_400 + clock - utc_offset(rest)?)
}

/// `Z` or `+HH:MM` or `-HH:MM`, in seconds east of UTC.
fn utc_offset(text: &str) -> Option<i64> {
    if text == "Z" {
        return Some(0);
    }
    let sign = match text.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    if text.len() != 6 || text.as_bytes()[3] != b':' {
        return None;
    }
    Some(sign * (field(text, 1..3)? * 3600 + field(text, 4..6)? * 60))
}

/// Unix seconds for a wall-clock time in this machine's time zone.
pub(crate) fn local_epoch(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> Option<i64> {
    // SAFETY: tm is plain data, and mktime only reads and normalizes it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year - 1900;
    tm.tm_mon = month as i32 - 1;
    tm.tm_mday = day as i32;
    tm.tm_hour = hour as i32;
    tm.tm_min = minute as i32;
    tm.tm_isdst = -1;
    // SAFETY: tm is a valid, initialized struct owned by this frame.
    let seconds = unsafe { libc::mktime(&mut tm) };
    (seconds != -1).then_some(seconds as i64)
}

/// The local (year, month, day) of a Unix time.
pub(crate) fn local_date(epoch: i64) -> Option<(i32, u32, u32)> {
    let seconds = epoch as libc::time_t;
    // SAFETY: localtime_r writes only into the tm this frame owns.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::localtime_r(&seconds, &mut tm) };
    (!result.is_null()).then(|| (tm.tm_year + 1900, tm.tm_mon as u32 + 1, tm.tm_mday as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_matches_known_instants() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        // The Ollama fixture's weekly reset.
        assert_eq!(parse_rfc3339("2026-12-21T00:00:00Z"), Some(1_797_811_200));
        assert_eq!(
            parse_rfc3339("2026-12-21T08:00:00+08:00"),
            Some(1_797_811_200)
        );
        assert_eq!(
            parse_rfc3339("2026-12-20T23:00:00.123-01:00"),
            Some(1_797_811_200)
        );
        assert_eq!(parse_rfc3339("2024-02-29T12:00:00Z"), Some(1_709_208_000));
    }

    #[test]
    fn rfc3339_rejects_malformed_text() {
        for text in [
            "",
            "2026-12-21",
            "2026-12-21 00:00:00Z",
            "2026-12-21T00:00:00",
            "2026-1x-21T00:00:00Z",
            "2026-12-21T00:00:00+0800",
        ] {
            assert_eq!(parse_rfc3339(text), None, "{text}");
        }
    }

    #[test]
    fn local_date_inverts_local_epoch() {
        let noon = local_epoch(2026, 12, 18, 12, 0).unwrap();
        assert_eq!(local_date(noon), Some((2026, 12, 18)));
        assert_eq!(local_epoch(2026, 12, 18, 13, 30).unwrap() - noon, 5_400);
    }
}

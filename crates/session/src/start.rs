//! When a process started, in the words of `ps -o lstart`.
//!
//! `ps` prints the local time. After a change of the time zone, it prints another time for
//! the same process, and a comparison of the words would take a running agent for a dead one.

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
/// All offsets from UTC are whole quarters of an hour.
const QUARTER: i64 = 900;
/// The clocks of the world are at most 26 hours apart.
const WIDEST: i64 = 26 * 3600;

/// Whether both texts name the same start, also when a change of the time zone is between them.
pub fn same_start(recorded: &str, current: &str) -> bool {
    if recorded.split_whitespace().eq(current.split_whitespace()) {
        return true;
    }
    let (Some(recorded), Some(current)) = (seconds(recorded), seconds(current)) else {
        return false;
    };
    let apart = (recorded - current).abs();
    apart <= WIDEST && apart % QUARTER == 0
}

/// The seconds of a text such as `Fri Jan  1 21:03:31 2027` on a clock without a zone.
fn seconds(text: &str) -> Option<i64> {
    let words: Vec<_> = text.split_whitespace().collect();
    let [_, month, day, clock, year] = words[..] else {
        return None;
    };
    let month = MONTHS.iter().position(|name| *name == month)? as i64 + 1;
    let (day, year): (i64, i64) = (day.parse().ok()?, year.parse().ok()?);
    let mut parts = clock.split(':').map(|part| part.parse::<i64>().ok());
    let (hours, minutes, seconds) = (parts.next()??, parts.next()??, parts.next()??);
    // The year starts in March here, so the leap day is the last day of a year.
    let (year, month) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days = 365 * year + year.div_euclid(4) - year.div_euclid(100)
        + year.div_euclid(400)
        + (153 * month + 2) / 5
        + day;
    Some(((days * 24 + hours) * 60 + minutes) * 60 + seconds)
}

#[cfg(test)]
mod tests {
    use super::same_start;

    #[test]
    fn a_change_of_the_time_zone_keeps_the_start() {
        let taipei = "Fri Jan  1 21:03:31 2027";
        for same in [
            "Fri Jan 1 21:03:31 2027",
            "Fri Jan  1 13:03:31 2027",
            "Fri Jan  1 18:48:31 2027",
            "Thu Dec 31 23:03:31 2026",
            "Sat Jan  2 03:03:31 2027",
        ] {
            assert!(same_start(taipei, same), "{same}");
            assert!(same_start(same, taipei), "{same}");
        }
        assert!(same_start(
            "Tue Feb 29 23:30:00 2028",
            "Wed Mar  1 07:30:00 2028"
        ));
        assert!(same_start(
            "Sun Feb 28 23:30:00 2027",
            "Mon Mar  1 07:30:00 2027"
        ));
    }

    #[test]
    fn another_process_has_another_start() {
        let first = "Fri Jan  1 21:03:31 2027";
        for other in [
            "Fri Jan  1 21:03:32 2027",
            "Fri Jan  1 21:04:31 2027",
            "Mon Jan  4 21:03:31 2027",
            "Sat Jan  1 21:03:31 2028",
            "first",
            "",
        ] {
            assert!(!same_start(first, other), "{other}");
        }
    }
}

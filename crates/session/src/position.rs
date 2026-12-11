//! Receipts refer to the byte boundary after a complete event in a daily log.
use serde::{Deserialize, Serialize};

/// Daily log names sort chronologically within a host. Offsets sort numerically within a log.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
pub struct Position {
    pub file: String,
    pub offset: u64,
}

impl Position {
    pub fn parts(&self) -> (&str, u64) {
        (&self.file, self.offset)
    }

    pub fn covers(&self, ask: (&str, u64)) -> bool {
        self.parts() >= ask
    }
}

/// Decode the existing tmux token. Consumers applying a token to a file validate the filename separately.
pub fn marker_parts(marker: &str) -> Option<(&str, u64)> {
    let (file, offset) = marker.rsplit_once(':')?;
    Some((file, offset.parse().ok()?))
}

/// A stored position disambiguates equal timestamps. Older memory files only recorded a time.
pub fn receipt_covers<T: PartialOrd>(
    covered_at: Option<T>,
    through: Option<&Position>,
    asked_at: T,
    ask: Option<(&str, u64)>,
) -> bool {
    let Some(covered_at) = covered_at else {
        return false;
    };
    match through {
        Some(end) => ask.is_none_or(|p| end.covers(p)),
        None => asked_at <= covered_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_orders_daily_logs_and_offsets_without_rounding() {
        let end = Position {
            file: "host:alias-2026-12-10.jsonl".into(),
            offset: 90,
        };
        assert_eq!(
            marker_parts("host:alias-2026-12-10.jsonl:90"),
            Some(end.parts())
        );
        assert!(end.covers(("host:alias-2026-12-09.jsonl", 999)));
        assert!(end.covers(end.parts()));
        assert!(!end.covers((&end.file, 100)));
        assert!(!end.covers(("host:alias-2026-12-11.jsonl", 1)));
        assert_eq!(marker_parts("no offset"), None);
        assert_eq!(marker_parts("file:0"), Some(("file", 0)));
    }

    #[test]
    fn stored_positions_take_precedence_over_legacy_times() {
        let through = Position {
            file: "day".into(),
            offset: 11,
        };
        assert!(receipt_covers(Some(100), None, 100, Some(("day", 12))));
        assert!(!receipt_covers(
            Some(100),
            Some(&through),
            100,
            Some(("day", 12))
        ));
        assert!(receipt_covers(Some(90), Some(&through), 100, None));
        assert!(!receipt_covers(None, Some(&through), 100, None));
    }
}

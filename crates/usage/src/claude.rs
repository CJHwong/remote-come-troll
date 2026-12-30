//! Claude: `claude -p /usage` in safe mode. The command costs no tokens.
//! `--safe-mode` turns off hooks and plugins, so the probe records no session
//! in the panel, and `--bare` is no use because it never reads the OAuth login.
//!
//! The reply is text, one limit per line:
//! `Current week (all models): 99% used · day 7 of 7 · resets Dec 19 at 11am (Asia/Taipei)`
use crate::process;
use crate::{Probe, Span, Tools, Window, time};
use serde_json::Value;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(60);
/// A reset the tool has not yet rolled over still counts as this one.
const RESET_GRACE: i64 = 3600;

pub(crate) fn probe(tools: &Tools) -> Probe {
    let Some(claude) = tools.find("claude") else {
        return Probe::Missing {
            reason: "claude is not installed".into(),
        };
    };
    let mut command = tools.command(claude);
    command.args([
        "--safe-mode",
        "-p",
        "/usage",
        "--output-format",
        "json",
        "--no-session-persistence",
    ]);
    // A neutral directory keeps project settings and trust out of the probe.
    command.current_dir(std::env::temp_dir());
    let read = process::output(command, TIMEOUT)
        .and_then(|stdout| report(&stdout))
        .and_then(|text| parse(&text, time::now()));
    match read {
        Ok(windows) => Probe::Working { windows },
        Err(reason) => Probe::Failing { reason },
    }
}

/// The `result` text of a print-mode reply, or its error as the reason.
fn report(stdout: &[u8]) -> Result<String, String> {
    let reply: Value =
        serde_json::from_slice(stdout).map_err(|e| format!("claude -p /usage: {e}"))?;
    let text = reply["result"].as_str().unwrap_or_default();
    if reply["is_error"].as_bool() != Some(false) {
        let first = text.lines().next().unwrap_or("no message");
        return Err(format!("claude -p /usage failed: {first}"));
    }
    Ok(text.to_owned())
}

pub(crate) fn parse(text: &str, now: i64) -> Result<Vec<Window>, String> {
    let windows: Vec<Window> = text.lines().filter_map(|l| limit(l.trim(), now)).collect();
    if windows.is_empty() {
        // Seen when claude cannot reach its subscription login: an API-key
        // login, a signed-out profile, or a process without USER set.
        return Err("claude /usage showed no plan limits; check `claude /login`".into());
    }
    Ok(windows)
}

fn limit(line: &str, now: i64) -> Option<Window> {
    let (heading, rest) = line.strip_prefix("Current ")?.split_once(':')?;
    let (span, model) = span(heading.trim())?;
    let used = rest
        .trim_start()
        .split_once("% used")?
        .0
        .trim()
        .parse::<f64>()
        .ok()?;
    let resets_at = rest
        .split(" · ")
        .find_map(|part| part.trim().strip_prefix("resets "))
        .and_then(|reset| reset_time(reset, now));
    Some(Window {
        span,
        model,
        used_percent: used.clamp(0.0, 100.0),
        resets_at,
    })
}

/// `session`, `week`, `week (all models)` or `week (<model>)`.
fn span(heading: &str) -> Option<(Span, Option<String>)> {
    if heading == "session" {
        return Some((Span::Session, None));
    }
    let qualifier = heading.strip_prefix("week")?.trim();
    match qualifier
        .strip_prefix('(')
        .and_then(|q| q.strip_suffix(')'))
    {
        _ if qualifier.is_empty() => Some((Span::Weekly, None)),
        Some("all models") => Some((Span::Weekly, None)),
        Some(model) => Some((Span::Weekly, Some(model.to_owned()))),
        None => None,
    }
}

/// `Dec 19 at 11am (Asia/Taipei)` or `3:30pm (Asia/Taipei)`. The zone is this
/// machine's own, because the probe runs where Claude runs.
fn reset_time(text: &str, now: i64) -> Option<i64> {
    let text = text.split(" (").next()?.trim();
    let (date, clock_text) = match text.split_once(" at ") {
        Some((date, clock_text)) => (Some(date), clock_text),
        None => (None, text),
    };
    let (hour, minute) = clock(clock_text)?;
    let (year, this_month, today) = time::local_date(now)?;
    let (month, day, explicit_year) = match date {
        Some(date) => month_day(date)?,
        None => (this_month, today, None),
    };
    let reset_year = explicit_year.unwrap_or(year);
    let reset = time::local_epoch(reset_year, month, day, hour, minute)?;
    if reset + RESET_GRACE >= now {
        return Some(reset);
    }
    // Past already: a dated reset is next year, a bare time is tomorrow.
    match date {
        Some(_) => time::local_epoch(reset_year + 1, month, day, hour, minute),
        None => time::local_epoch(year, month, day + 1, hour, minute),
    }
}

/// `11am`, `3:30pm`, `12am`.
fn clock(text: &str) -> Option<(u32, u32)> {
    let (digits, afternoon) = match text.strip_suffix("pm") {
        Some(digits) => (digits, true),
        None => (text.strip_suffix("am")?, false),
    };
    let (hour, minute) = digits.split_once(':').unwrap_or((digits, "0"));
    let (hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
    if !(1..=12).contains(&hour) || minute > 59 {
        return None;
    }
    Some((hour % 12 + if afternoon { 12 } else { 0 }, minute))
}

/// `Jan 2` or `Jan 2, 2027`.
fn month_day(text: &str) -> Option<(u32, u32, Option<i32>)> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (name, rest) = text.split_once(' ')?;
    let month = MONTHS.iter().position(|m| *m == name)? as u32 + 1;
    let (day, year) = match rest.split_once(',') {
        Some((day, year)) => (day.trim(), Some(year.trim().parse().ok()?)),
        None => (rest.trim(), None),
    };
    Some((month, day.parse().ok()?, year))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(month: u32, day: u32, hour: u32, minute: u32) -> i64 {
        time::local_epoch(2026, month, day, hour, minute).unwrap()
    }

    #[test]
    fn reads_the_captured_report_and_ignores_tip_percentages() {
        let reply = include_str!("../tests/fixtures/claude-usage.json");
        let text = report(reply.as_bytes()).unwrap();
        let windows = parse(&text, at(12, 18, 22, 26)).unwrap();
        let reset = Some(at(12, 19, 11, 0));
        assert_eq!(
            windows,
            vec![
                Window {
                    span: Span::Weekly,
                    model: None,
                    used_percent: 99.0,
                    resets_at: reset
                },
                Window {
                    span: Span::Weekly,
                    model: Some("Fable".into()),
                    used_percent: 0.0,
                    resets_at: reset
                },
            ]
        );
    }

    // Built by hand: the capture had no open session window, so this line's
    // exact wording is unconfirmed. The parser accepts it the same way.
    #[test]
    fn reads_a_session_line_with_a_bare_time() {
        let now = at(12, 18, 22, 26);
        let windows = parse(
            "Current session: 27% used · resets 1:30am (Asia/Taipei)",
            now,
        )
        .unwrap();
        assert_eq!(windows[0].span, Span::Session);
        assert_eq!(windows[0].used_percent, 27.0);
        assert_eq!(windows[0].resets_at, Some(at(12, 19, 1, 30)));
    }

    #[test]
    fn a_january_reset_seen_in_december_is_next_year() {
        let reset = reset_time("Jan 2 at 9am (Asia/Taipei)", at(12, 30, 8, 0));
        assert_eq!(reset, time::local_epoch(2027, 1, 2, 9, 0));
    }

    #[test]
    fn a_reset_with_an_explicit_year_keeps_that_year() {
        let now = at(12, 30, 8, 0);
        let text = "Current week (all models): 87% used · resets Jan 2, 2027 at 11am (Asia/Taipei)";
        let windows = parse(text, now).unwrap();
        assert_eq!(windows[0].resets_at, Some(at_year(2027, 1, 2, 11, 0)));
        assert_eq!(
            reset_time("Jan 2, 2027 at 11am (Asia/Taipei)", now),
            Some(at_year(2027, 1, 2, 11, 0))
        );
    }

    fn at_year(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> i64 {
        time::local_epoch(year, month, day, hour, minute).unwrap()
    }

    #[test]
    fn clock_handles_noon_and_midnight() {
        assert_eq!(clock("12am"), Some((0, 0)));
        assert_eq!(clock("12pm"), Some((12, 0)));
        assert_eq!(clock("3:05pm"), Some((15, 5)));
        assert_eq!(clock("13pm"), None);
        assert_eq!(clock("noon"), None);
    }

    #[test]
    fn an_error_reply_and_an_api_key_report_both_fail() {
        let error = br#"{"is_error":true,"result":"Not logged in \u00b7 Please run /login"}"#;
        assert!(report(error).unwrap_err().contains("Not logged in"));
        assert!(parse("You are using an API key\n\n  39%  Start fresh", 0).is_err());
    }
}

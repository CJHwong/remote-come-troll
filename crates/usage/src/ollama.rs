//! Ollama: the local server's `/api/balance`, which mirrors the signed-in
//! account's plan meters.
use crate::http::{self, Fetch};
use crate::{Probe, Span, Tools, Window, time};
use serde_json::Value;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

const ADDRESS: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 11434);
const TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn probe(tools: &Tools) -> Probe {
    match http::get(ADDRESS, "/api/balance", TIMEOUT) {
        Ok(Fetch::Refused) if tools.find("ollama").is_none() => Probe::Missing {
            reason: "Ollama is not installed".into(),
        },
        Ok(Fetch::Refused) => Probe::Failing {
            reason: format!("Ollama is installed but nothing answers on {ADDRESS}"),
        },
        Ok(Fetch::Response { status: 200, body }) => windows(&body),
        Ok(Fetch::Response { status, .. }) => Probe::Failing {
            reason: format!("/api/balance answered HTTP {status}; check `ollama signin`"),
        },
        Err(reason) => Probe::Failing { reason },
    }
}

fn windows(body: &[u8]) -> Probe {
    match serde_json::from_slice(body)
        .map_err(|e| e.to_string())
        .and_then(|v| parse(&v))
    {
        Ok(windows) => Probe::Working { windows },
        Err(reason) => Probe::Failing {
            reason: format!("unreadable /api/balance: {reason}"),
        },
    }
}

pub(crate) fn parse(balance: &Value) -> Result<Vec<Window>, String> {
    let included = &balance["included"];
    let windows: Vec<Window> = [(Span::Session, "session"), (Span::Weekly, "weekly")]
        .into_iter()
        .filter_map(|(span, key)| window(span, &included[key]))
        .collect();
    if windows.is_empty() {
        return Err("no included.session or included.weekly meter".into());
    }
    Ok(windows)
}

fn window(span: Span, meter: &Value) -> Option<Window> {
    let remaining = meter["remaining_percent"]
        .as_f64()
        .filter(|r| r.is_finite())?;
    Some(Window {
        span,
        model: None,
        used_percent: 100.0 - remaining.clamp(0.0, 100.0),
        resets_at: meter["resets_at"].as_str().and_then(time::parse_rfc3339),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_captured_balance() {
        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/ollama-balance.json")).unwrap();
        let windows = parse(&fixture).unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].span, Span::Session);
        assert!((windows[0].used_percent - 31.75).abs() < 1e-9);
        assert_eq!(
            windows[0].resets_at,
            time::parse_rfc3339("2026-12-18T15:00:00Z")
        );
        assert_eq!(windows[1].span, Span::Weekly);
        assert!((windows[1].used_percent - 87.82).abs() < 1e-9);
        assert_eq!(windows[1].resets_at, Some(1_797_811_200));
    }

    #[test]
    fn keeps_a_meter_without_a_reset_and_clamps_overdraw() {
        let windows = parse(&json!({"included": {"weekly": {"remaining_percent": -4}}})).unwrap();
        assert_eq!(
            windows,
            vec![Window {
                span: Span::Weekly,
                model: None,
                used_percent: 100.0,
                resets_at: None
            }]
        );
    }

    #[test]
    fn rejects_a_balance_without_meters() {
        assert!(parse(&json!({"purchased": {"balance_usd": 0}})).is_err());
        assert!(matches!(windows(b"<html>"), Probe::Failing { .. }));
    }
}

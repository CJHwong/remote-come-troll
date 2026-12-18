//! `rc-troll usage`: read plan usage on this machine and print it.
use clap::Args;
use rc_troll_usage::{Probe, Provider, Reading, Span, Window};

#[derive(Args)]
pub struct Options {
    /// Print the readings as JSON.
    #[arg(long)]
    json: bool,
    /// The providers to read. All three when omitted.
    #[arg(value_parser = ["ollama", "codex", "claude"])]
    providers: Vec<String>,
}

pub fn run(options: Options) -> Result<(), String> {
    let mut providers: Vec<Provider> = options
        .providers
        .iter()
        .filter_map(|p| Provider::parse(p))
        .collect();
    if providers.is_empty() {
        providers = Provider::ALL.to_vec();
    }
    let readings = read(&providers);
    if options.json {
        let text = serde_json::to_string_pretty(&readings).map_err(|e| e.to_string())?;
        println!("{text}");
        return Ok(());
    }
    for reading in &readings {
        for line in lines(reading) {
            println!("{line}");
        }
    }
    Ok(())
}

/// Probes run side by side: Claude takes about ten seconds, the others one.
fn read(providers: &[Provider]) -> Vec<Reading> {
    let search_path = rc_troll_server::local_path();
    let search_path = &search_path;
    std::thread::scope(|scope| {
        let probes: Vec<_> = providers
            .iter()
            .map(|&p| scope.spawn(move || rc_troll_usage::probe(p, search_path)))
            .collect();
        probes
            .into_iter()
            .zip(providers)
            .map(|(probe, &provider)| probe.join().unwrap_or_else(|_| panicked(provider)))
            .collect()
    })
}

fn panicked(provider: Provider) -> Reading {
    Reading {
        provider,
        read_at: 0,
        probe: Probe::Failing {
            reason: "the probe panicked".into(),
        },
    }
}

fn lines(reading: &Reading) -> Vec<String> {
    let name = reading.provider.name();
    match &reading.probe {
        Probe::Missing { reason } => vec![format!("{name:<7} missing  {reason}")],
        Probe::Failing { reason } => vec![format!("{name:<7} failing  {reason}")],
        Probe::Working { windows } => windows
            .iter()
            .map(|w| format!("{name:<7} {}", window(w, reading.read_at)))
            .collect(),
    }
}

fn window(window: &Window, now: i64) -> String {
    let span = match window.span {
        Span::Session => "5h",
        Span::Weekly => "7d",
    };
    let model = window
        .model
        .as_deref()
        .map(|m| format!(" ({m})"))
        .unwrap_or_default();
    let reset = window
        .resets_at
        .map(|at| format!("  resets in {}", until(at - now)))
        .unwrap_or_default();
    format!(
        "{:<15} {:>3.0}% used{reset}",
        format!("{span}{model}"),
        window.used_percent
    )
}

fn until(seconds: i64) -> String {
    let minutes = seconds.max(0) / 60;
    match (minutes / 1440, minutes / 60 % 24, minutes % 60) {
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prints_one_aligned_line_per_window() {
        let reading = Reading {
            provider: Provider::Claude,
            read_at: 0,
            probe: Probe::Working {
                windows: vec![
                    Window {
                        span: Span::Weekly,
                        model: None,
                        used_percent: 99.0,
                        resets_at: Some(45_000),
                    },
                    Window {
                        span: Span::Weekly,
                        model: Some("Fable".into()),
                        used_percent: 0.4,
                        resets_at: None,
                    },
                ],
            },
        };
        assert_eq!(
            lines(&reading),
            vec![
                "claude  7d               99% used  resets in 12h 30m",
                "claude  7d (Fable)        0% used",
            ]
        );
    }

    #[test]
    fn durations_drop_minutes_after_a_day() {
        assert_eq!(until(-5), "0m");
        assert_eq!(until(59 * 60), "59m");
        assert_eq!(until(2 * 86_400 + 9 * 3600 + 5 * 60), "2d 9h");
    }
}

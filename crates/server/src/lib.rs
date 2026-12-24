#![warn(clippy::undocumented_unsafe_blocks)]
//! Remote Come Troll, standalone server.
mod auth;
mod config;
mod connect;
mod desktop;
mod discovery;
pub use desktop::{Desktop, Listener, PhoneAction};
pub mod doctor;
mod error;
mod files;
pub mod images;
pub use files::remote_files;
mod question;
mod reload;
mod safe_file;
pub mod stream;
mod terminal;
mod transcripts;
mod transport;
mod usage;
pub use transport::{local_path, local_program};
pub use usage::Machine;
mod web;

use clap::Parser;
use config::Args;
use discovery::Discovery;
pub use discovery::{Session, checkpoint, hostname};
use std::sync::{Arc, atomic::AtomicU16};
use tokio::sync::{Mutex, Semaphore, mpsc, watch};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
pub async fn serve(arguments: Vec<String>) -> Result<(), String> {
    let args = Args::parse_from(std::iter::once("rc-troll serve".to_owned()).chain(arguments));
    let (notify, changes) = mpsc::channel(1);
    let _watcher = if args.discover {
        None
    } else {
        Some(rc_troll_config::ConfigWatcher::new(
            args.config.as_deref(),
            move || {
                let _ = notify.try_send(());
            },
        )?)
    };
    let config = reload::load(&args)?;
    let _logging = rc_troll_logging::init(&config.agents.state_dir.join("logs"), "server")?;
    let trust = Arc::new(auth::Trust::open(&config.agents.state_dir)?);
    tracing::info!(
        host = %config.server.host,
        port = config.server.port,
        "server starting"
    );
    let discovery = Discovery::open(config.clone(), !args.discover);
    if args.discover {
        let sessions = discovery.view(true).await;
        println!(
            "{}",
            serde_json::to_string_pretty(&sessions.iter().map(Session::public).collect::<Vec<_>>())
                .unwrap()
        );
        return Ok(());
    }
    let socket = reload::bind(&config).await?;
    let address = socket.local_addr().map_err(|e| e.to_string())?;
    let (stop, stopping) = watch::channel(false);
    let mut connect = connect::Connect::new(&config, !args.no_connect, trust.clone());
    connect.forward_to(&address.ip().to_string());
    connect.reconcile_configured()?;
    if config.connect.enabled && !args.no_connect {
        match connect.start().await {
            // The QR flag asks for a code explicitly, so issue one now.
            Ok(_) if args.qr => match connect.pair().await {
                Ok(v) => {
                    if let Some(uri) = v["pairUri"].as_str()
                        && let Ok(code) = qrcode::QrCode::new(uri)
                    {
                        println!(
                            "{}",
                            code.render::<char>()
                                .dark_color('█')
                                .light_color(' ')
                                .module_dimensions(2, 1)
                                .build()
                        )
                    }
                }
                Err(e) => tracing::warn!(error = %e.message, "pairing code was not issued"),
            },
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e.message, "remote access did not start"),
        }
    }
    let (tick, ticks) = watch::channel(0u64);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(500));
        loop {
            interval.tick().await;
            if tick.is_closed() {
                break;
            }
            tick.send_modify(|value| *value = value.wrapping_add(1));
        }
    });
    let app = Arc::new(web::App {
        runtime: watch::channel(Arc::new(web::Runtime {
            config: config.clone(),
            discovery,
        }))
        .0,
        config_error: watch::channel(String::new()).0,
        transcripts: Default::default(),
        sharing: Mutex::new(web::Sharing::new(connect)),
        stop: stopping,
        trust: trust.clone(),
        bound_port: AtomicU16::new(0),
        streams: Arc::new(Semaphore::new(web::STREAMS)),
        ticks,
        usage: Default::default(),
    });
    tokio::spawn(usage::run(usage::Reader {
        runtime: app.runtime.subscribe(),
        usage: app.usage.clone(),
        streams: app.streams.clone(),
        stop: app.stop.clone(),
    }));
    auth::set_bound_port(&app.bound_port, address);
    println!("Remote Come Troll (Rust) on http://{address}/");
    tracing::info!(%address, "server listening");
    if args.open {
        let bin = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let opened = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            tokio::process::Command::new(bin)
                .arg(format!(
                    "http://{address}/#token={}",
                    trust.mint_bootstrap()
                ))
                .status(),
        )
        .await;
        match opened {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => tracing::warn!(%error, "could not open the browser"),
            Err(_) => tracing::warn!("opening the browser timed out"),
        }
    }
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| e.to_string())?;
    let result = reload::run(socket, app, args, changes, stop, async move {
        tokio::select! { _=tokio::signal::ctrl_c()=>(), _=term.recv()=>() }
    })
    .await;
    match &result {
        Ok(()) => tracing::info!("server stopped"),
        Err(error) => tracing::error!(%error, "server stopped with an error"),
    }
    result
}

/// Read the same live rows as the menu, without polling any configured remotes
/// or taking ownership of the running server's checkpoint.
#[tokio::main(flavor = "current_thread")]
pub async fn local_hook_sessions() -> Result<Vec<Session>, String> {
    let mut config = rc_troll_config::Config::load(None)?;
    config.remote.clear();
    let scan = Discovery::open(config, false);
    let rows = scan.view(true).await;
    let errors = scan.diagnostics().await;
    if errors["discoveryError"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
    {
        return Err("Could not inspect local agent processes".into());
    }
    Ok(rows
        .into_iter()
        .filter(|row| row.agent_pid > 0 && row.host == "Local")
        .collect())
}

/// A transcript can be touched by a file-history snapshot, title update or sync.
/// Confirm a candidate hook gap using a timestamped turn or tool record.
pub fn last_hook_activity(path: &std::path::Path, runtime: &str) -> Option<i64> {
    use std::io::{Read, Seek, SeekFrom};
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    const LIMIT: u64 = 256 * 1024;
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(LIMIT);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    file.take(LIMIT).read_to_end(&mut buf).ok()?;
    for line in buf.rsplit(|&b| b == b'\n') {
        let Ok(record) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        let kind = record["type"].as_str().unwrap_or("");
        let event = record["payload"]["type"].as_str().unwrap_or("");
        let relevant = match runtime {
            "claude" => {
                record["isSidechain"] != true
                    && record["isMeta"] != true
                    && matches!(kind, "user" | "assistant")
            }
            "codex" => matches!(
                (kind, event),
                (
                    "event_msg",
                    "user_message" | "task_complete" | "turn_aborted"
                ) | (
                    "response_item",
                    "function_call"
                        | "function_call_output"
                        | "custom_tool_call"
                        | "custom_tool_call_output"
                )
            ),
            _ => false,
        };
        if relevant
            && let Some(t) = record["timestamp"].as_str()
            && let Ok(timestamp) = OffsetDateTime::parse(t, &Rfc3339)
        {
            return Some(timestamp.unix_timestamp());
        }
    }
    None
}

#[test]
fn background_transcript_writes_do_not_imply_missing_hooks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    std::fs::write(&path,concat!(
        "{\"type\":\"user\",\"timestamp\":\"2026-01-01T00:00:00Z\"}\n",
        "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\"},\"timestamp\":\"2026-01-01T00:00:01Z\"}\n",
        "{\"type\":\"assistant\",\"isSidechain\":true,\"timestamp\":\"2026-02-01T00:00:00Z\"}\n",
        "{\"type\":\"file-history-snapshot\",\"timestamp\":\"2026-02-01T00:00:01Z\"}\n",
        "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\"},\"timestamp\":\"2026-02-01T00:00:02Z\"}\n",
        "{\"partial\":"
    )).unwrap();
    assert_eq!(last_hook_activity(&path, "claude"), Some(1767225600));
    assert_eq!(last_hook_activity(&path, "codex"), Some(1767225601));
}

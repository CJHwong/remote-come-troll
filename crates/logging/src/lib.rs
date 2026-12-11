//! Process logging for the menu app and the server.
//!
//! Each process writes one file per service under the state directory. A daily
//! file keeps a long-running server from growing one unbounded file, and files
//! older than two weeks are removed at startup. A terminal launch also writes
//! to stderr, so `cargo run` still shows the log.
use std::{
    fs, io,
    io::IsTerminal,
    path::Path,
    time::{Duration, SystemTime},
};
use tracing_appender::{non_blocking::WorkerGuard, rolling};
use tracing_subscriber::{EnvFilter, layer::SubscriberExt, util::SubscriberInitExt};

const KEEP: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// Keeps the background writer alive. Dropping it flushes and stops the writer.
// The field exists so dropping the guard flushes and stops the writer.
pub struct Guard(#[allow(dead_code)] WorkerGuard);

/// Start logging for one process. The first call wins; later calls return None.
///
/// The caller must keep the returned guard for as long as it wants to log.
pub fn init(directory: &Path, service: &str) -> Result<Option<Guard>, String> {
    create_private_dir(directory)?;
    cleanup(directory, service, KEEP);
    let appender = rolling::daily(directory, format!("{service}.log"));
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let file = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(writer);
    let stderr = io::stderr()
        .is_terminal()
        .then(|| tracing_subscriber::fmt::layer().with_writer(io::stderr));
    let installed = tracing_subscriber::registry()
        .with(filter)
        .with(file)
        .with(stderr)
        .try_init()
        .is_ok();
    if installed {
        install_panic_hook();
        Ok(Some(Guard(guard)))
    } else {
        Ok(None)
    }
}

fn create_private_dir(directory: &Path) -> Result<(), String> {
    fs::create_dir_all(directory).map_err(|e| format!("creating the log directory: {e}"))?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("setting log directory permissions: {e}"))?;
    Ok(())
}

/// Remove this service's files once they are past the keep window.
fn cleanup(directory: &Path, service: &str, keep: Duration) {
    let prefix = format!("{service}.log.");
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(&prefix) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let old = meta
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > keep);
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|location| format!("{}:{}", location.file(), location.line()))
            .unwrap_or_else(|| "unknown location".into());
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|text| (*text).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic".into());
        tracing::error!(target: "panic", location, payload, "thread panicked");
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn old_service_files_are_removed_and_other_files_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("server.log.2020-01-01");
        let other = dir.path().join("menu.log.2020-01-01");
        fs::write(&old, "old").unwrap();
        fs::write(&other, "other").unwrap();
        let past = SystemTime::now() - Duration::from_secs(30 * 24 * 60 * 60);
        let file = fs::File::options().write(true).open(&old).unwrap();
        file.set_modified(past).unwrap();
        cleanup(dir.path(), "server", KEEP);
        assert!(!old.exists());
        assert!(other.exists());
    }

    #[test]
    fn the_log_directory_is_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        create_private_dir(&logs).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&logs).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufRead, BufReader, Seek, SeekFrom},
    path::{Path, PathBuf},
};

fn matches(line: &str, socket: &str, pane: &str) -> bool {
    let Ok(row) = serde_json::from_str::<Value>(line) else {
        return false;
    };
    row["tmux_socket"].as_str() == Some(socket)
        && row["tmux"].as_str() == Some(pane)
        && row["agent_id"].is_null()
        && matches!(
            row["event"].as_str(),
            Some("Stop" | "StopFailure" | "Notification" | "PermissionRequest")
        )
}

// Commit the offset only at a newline. A split write is completed on the next notification.
fn read_new(path: &Path, offset: &mut u64, socket: &str, pane: &str) -> io::Result<bool> {
    let file = File::open(path)?;
    if file.metadata()?.len() < *offset {
        *offset = 0;
    }
    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(*offset))?;
    let mut line = String::new();
    let mut attention = false;
    while reader.read_line(&mut line)? != 0 {
        if !line.ends_with('\n') {
            break;
        }
        *offset += line.len() as u64;
        attention |= matches(&line, socket, pane);
        line.clear();
    }
    Ok(attention)
}

pub fn watch(
    dir: &Path,
    socket: String,
    pane: String,
    on_attention: impl Fn() + Send + 'static,
) -> notify::Result<RecommendedWatcher> {
    let mut offsets = HashMap::<PathBuf, u64>::new();
    let mut watcher =
        notify::recommended_watcher(move |result: notify::Result<notify::Event>| match result {
            Ok(event) => {
                for path in event.paths {
                    if path.extension().is_none_or(|ext| ext != "jsonl") {
                        continue;
                    }
                    match read_new(
                        &path,
                        offsets.entry(path.clone()).or_default(),
                        &socket,
                        &pane,
                    ) {
                        Ok(true) => on_attention(),
                        Ok(false) => (),
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {
                            offsets.remove(&path);
                        }
                        Err(e) => eprintln!("Cannot read preview event: {e}"),
                    }
                }
            }
            Err(e) => eprintln!("Preview event watch failed: {e}"),
        })?;
    watcher.watch(dir, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attention_requires_both_socket_and_pane() {
        let row = r#"{"tmux_socket":"/tmp/test","tmux":"%1","event":"PermissionRequest"}"#;
        assert!(matches(row, "/tmp/test", "%1"));
        assert!(!matches(row, "/tmp/other", "%1"));
        assert!(!matches(row, "/tmp/test", "%2"));
    }
}

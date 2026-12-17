//! Machine-local diagnostics. Never send transcripts, terminal arguments or paths over SSH.
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn session_status(last: Option<i64>, modified: Option<i64>, now: i64) -> &'static str {
    // A recent write alone may be a long tool call or a model thinking.
    if modified.is_some_and(|t| (0..120).contains(&(now - t)) && last.is_none_or(|e| t > e + 90)) {
        "gap"
    } else if last.is_some_and(|t| (0..60).contains(&(now - t))) {
        "recent"
    } else if last.is_some() {
        "quiet"
    } else {
        "unknown"
    }
}

pub(super) fn sessions(data: &mut Value) {
    for agent in ["codex", "claude"] {
        data[agent]["sessions"] = json!([]);
        data[agent]["possibleMiss"] = json!(false);
    }
    let rows = match rc_troll_server::local_hook_sessions() {
        Ok(rows) => rows,
        Err(_) => {
            data["sessionCheckFailed"] = json!(true);
            return;
        }
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    for row in rows {
        let agent = row.runtime.as_str();
        if !matches!(agent, "codex" | "claude") {
            continue;
        }
        let last = row
            .history
            .as_ref()
            .filter(|h| row.matches_event(h))
            .map(|h| h.last)
            .filter(|&t| t > 0);
        let modified = fs::metadata(&row.transcript_path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|t| t.as_secs() as i64);
        let mut status = session_status(last, modified, now);
        if status == "gap" {
            let turn = rc_troll_server::last_hook_activity(Path::new(&row.transcript_path), agent);
            status = session_status(last, turn, now);
        }
        let profile = Path::new(&row.config_dir)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&row.profile);
        if status == "gap" {
            data[agent]["possibleMiss"] = json!(true);
        }
        data[agent]["sessions"].as_array_mut().unwrap().push(json!({
            "session":row.session_id,"profile":profile,"pane":row.pane_id,"pid":row.agent_pid,
            "lastEvent":last,"transcriptUpdated":modified,"health":status
        }));
    }
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}
pub(super) fn receipt(bytes: &[u8]) -> Value {
    json!({"version":env!("CARGO_PKG_VERSION"),"sha256":digest(bytes)})
}
pub(super) fn versions(data: &mut Value, state: &Path, exe: &[u8]) {
    let candidate = receipt(exe);
    let file = state.join("bin/rc-troll");
    let installed = fs::read(&file).ok();
    let hash = installed.as_deref().map(digest);
    let record: Value = fs::read(state.join("runtime.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let exact = hash.as_deref() == candidate["sha256"].as_str() && executable(&file);
    let version = if exact {
        candidate["version"].clone()
    } else if hash.is_some() && record["sha256"].as_str() == hash.as_deref() {
        record["version"].clone()
    } else {
        Value::Null
    };
    data["runtime"] = json!(exact);
    data["stream"] = json!(exact);
    data["installedBuild"] = json!({"version":version,"sha256":hash});
    data["availableBuild"] = candidate;
    data["updateAvailable"] = json!(
        !exact
            || data["marketplace"] != true
            || (data["tmux"]["installed"] == true && data["tmux"]["current"] != true)
    );
}
pub(super) fn executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[test]
fn busy_peer_does_not_hide_missing_hooks_and_quiet_sessions_do_not_warn() {
    assert_eq!(session_status(Some(999), Some(999), 1000), "recent");
    assert_eq!(session_status(Some(200), Some(999), 1000), "gap");
    assert_eq!(session_status(None, Some(999), 1000), "gap");
    assert_eq!(session_status(Some(200), Some(201), 1000), "quiet");
    assert_eq!(session_status(None, None, 1000), "unknown");
    assert_eq!(session_status(Some(910), Some(999), 1000), "quiet");
}

#[test]
fn receipt_cannot_hide_a_changed_binary_or_a_stale_sidebar() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let bin = base.join("bin/rc-troll");
    deploy(&bin, b"old", 0o700).unwrap();
    let old = receipt(b"old");
    fs::write(base.join("runtime.json"), old.to_string()).unwrap();
    let mut data = json!({"marketplace":true,"tmux":{"installed":false}});
    versions(&mut data, base, b"new");
    assert_eq!(data["installedBuild"], old);
    assert_eq!(data["updateAvailable"], true);
    deploy(&bin, b"changed", 0o700).unwrap();
    versions(&mut data, base, b"new");
    assert!(data["installedBuild"]["version"].is_null());
    deploy(&bin, b"new", 0o700).unwrap();
    versions(&mut data, base, b"new");
    assert_eq!(data["updateAvailable"], false);
    data["tmux"] = json!({"installed":true,"current":false});
    versions(&mut data, base, b"new");
    assert_eq!(data["updateAvailable"], true);
}

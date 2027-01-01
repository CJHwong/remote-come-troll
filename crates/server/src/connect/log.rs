use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader},
    process::ChildStdin,
    sync::{mpsc, watch},
};

use super::Devices;

struct Device {
    last: Instant,
    /// The wall-clock time of `last`, in milliseconds.
    at: u64,
    open: usize,
    via: String,
}
#[derive(Default)]
pub(super) struct Log {
    devices: HashMap<String, Device>,
}
impl Log {
    pub(super) fn devices(&self) -> Vec<Value> {
        let mut devices: Vec<_> = self
            .devices
            .iter()
            .map(|(key, d)| {
                let age = d.last.elapsed().as_secs_f64();
                let active = d.open > 0 || age < 30.0;
                // `seen` is an age and changes on every read. `lastSeen` is the wall-clock
                // time of the last report, so two reads compare equal until it changes.
                let last_seen = d.at;
                (
                    active,
                    age.round() as u64,
                    json!({"id":key,"active":active,"seen":age.round() as u64,"lastSeen":last_seen,"via":d.via}),
                )
            })
            .collect();
        devices.sort_by_key(|(active, seen, _)| (!*active, *seen));
        devices.into_iter().map(|(_, _, device)| device).collect()
    }
    /// The pipe reports one line per device transition: `active` while any of
    /// its connections is open, `idle` when the last one closes.
    pub(super) fn device(&mut self, id: &str, state: &str) {
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return;
        }
        let now = Instant::now();
        let device = self.devices.entry(id.into()).or_insert_with(|| Device {
            last: now,
            at: 0,
            open: 0,
            via: String::new(),
        });
        device.last = now;
        device.at = super::now_ms();
        device.open = usize::from(state == "active");
        device.via = "dumbpipe".into();
    }
}

/// Read one pipe output stream. Enrollment requests are answered on the pipe's
/// stdin through `replies`, and the server alone decides them.
pub(super) async fn read(
    stream: impl AsyncRead + Unpin,
    log: Arc<Mutex<Log>>,
    address: watch::Sender<String>,
    devices: Arc<Mutex<Devices>>,
    replies: mpsc::UnboundedSender<String>,
) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim_start().starts_with('{') {
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                match value["kind"].as_str() {
                    Some("device") => {
                        if let (Some(id), Some(state)) =
                            (value["id"].as_str(), value["state"].as_str())
                        {
                            log.lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .device(id, state);
                        }
                    }
                    Some("enroll") => {
                        if let Some((request, peer, code)) = enroll_fields(&value) {
                            let reply = enroll_reply(&devices, request, peer, code);
                            let _ = replies.send(reply);
                        }
                    }
                    _ => {}
                }
            }
        } else if line.starts_with("endpoint") {
            address.send_replace(line.trim().into());
        } else if !line.trim().is_empty() {
            // The reason of a crash is here only. The lines above stay out of the log: they
            // can hold a pairing code or the ticket.
            let shown: String = line.chars().take(300).collect();
            tracing::info!(line = %shown, "rc-troll-pipe");
        }
    }
}

/// The fields of one enrollment request line from the pipe. The code may be
/// empty for an allowed peer that lost its token.
fn enroll_fields(value: &Value) -> Option<(u64, &str, &str)> {
    let request = value["request"].as_u64()?;
    let peer = value["peer"].as_str()?;
    Some((request, peer, value["code"].as_str().unwrap_or_default()))
}

/// Decide one enrollment and format the answer for the pipe. The code is never
/// logged or echoed back.
fn enroll_reply(devices: &Mutex<Devices>, request: u64, peer: &str, code: &str) -> String {
    let mut devices = devices.lock().unwrap_or_else(|p| p.into_inner());
    match devices.enroll(peer, code) {
        Ok(token) => json!({"kind":"reply","request":request,"ok":true,"token":token}).to_string(),
        Err(message) => {
            devices
                .trust
                .audit("unknown", "device.enroll", "deny", &message);
            let shown = peer.get(..peer.len().min(12)).unwrap_or(peer);
            tracing::warn!(peer = %shown, reason = %message, "device enrollment refused");
            json!({"kind":"reply","request":request,"ok":false,"error":message}).to_string()
        }
    }
}

/// Write the server's answers and reload pushes to the pipe's stdin, one line
/// each. The pipe exits when this stdin closes, so the task holds it for as
/// long as the server sends anything.
pub(super) async fn write_replies(
    mut input: ChildStdin,
    mut lines: mpsc::UnboundedReceiver<String>,
) {
    while let Some(line) = lines.recv().await {
        let framed = format!("{line}\n");
        if input.write_all(framed.as_bytes()).await.is_err() || input.flush().await.is_err() {
            break;
        }
    }
}

#[test]
fn device_states_update_one_row() {
    let mut log = Log::default();
    let id = "abcd".repeat(16);
    log.device(&id, "active");
    assert!(log.devices()[0]["active"].as_bool().unwrap());
    log.device(&id, "idle");
    assert_eq!(log.devices().len(), 1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{auth::Trust, config::Config, connect::Connect};

    /// The pipe writes the request line, and the server reads it with `enroll_fields`.
    /// The pipe's tests parse the same reply strings, so a key rename breaks both sides.
    #[test]
    fn enrollment_lines_keep_the_pipe_contract() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = dir.path().into();
        let trust = Arc::new(Trust::open(dir.path()).unwrap());
        let connect = Connect::new(&config, true, trust);
        let peer = "b".repeat(64);
        let code = {
            let mut devices = connect.devices.lock().unwrap();
            devices.issue_pairing();
            devices.pairing.as_ref().unwrap().code.clone()
        };
        let request_line = json!({"kind":"enroll","request":7,"peer":peer,"code":code}).to_string();
        let request: Value = serde_json::from_str(&request_line).unwrap();
        let (number, read_peer, read_code) = enroll_fields(&request).unwrap();
        assert_eq!(
            (number, read_peer, read_code),
            (7, peer.as_str(), code.as_str())
        );

        let granted: Value = serde_json::from_str(&enroll_reply(
            &connect.devices,
            number,
            read_peer,
            read_code,
        ))
        .unwrap();
        assert_eq!(granted["kind"], "reply");
        assert_eq!(granted["request"], 7);
        assert_eq!(granted["ok"], true);
        assert!(
            granted["token"]
                .as_str()
                .is_some_and(|token| token.len() == 64)
        );
        assert!(granted.get("error").is_none());

        // The code is spent, so the same request now gets the refusal line.
        assert_eq!(
            enroll_reply(&connect.devices, 8, &peer, &code),
            r#"{"kind":"reply","request":8,"ok":false,"error":"The pairing code is wrong or has expired."}"#
        );
    }

    #[test]
    fn a_request_line_without_a_peer_is_ignored() {
        let no_peer: Value = serde_json::from_str(r#"{"kind":"enroll","request":1}"#).unwrap();
        assert!(enroll_fields(&no_peer).is_none());
        let no_request: Value = serde_json::from_str(r#"{"kind":"enroll","peer":"x"}"#).unwrap();
        assert!(enroll_fields(&no_request).is_none());
    }
}

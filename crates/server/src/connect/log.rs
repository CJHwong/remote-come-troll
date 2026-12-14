use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    sync::watch,
};

use super::Devices;

struct Device {
    last: Instant,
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
                (
                    active,
                    age.round() as u64,
                    json!({"id":key,"active":active,"seen":age.round() as u64,"via":d.via}),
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
            open: 0,
            via: String::new(),
        });
        device.last = now;
        device.open = usize::from(state == "active");
        device.via = "dumbpipe".into();
    }
}

pub(super) async fn read(
    stream: impl AsyncRead + Unpin,
    log: Arc<Mutex<Log>>,
    address: watch::Sender<String>,
    devices: Arc<Mutex<Devices>>,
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
                    Some("enrolled") => {
                        if let (Some(id), Some(token)) =
                            (value["id"].as_str(), value["token"].as_str())
                        {
                            let enrolled = devices
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .enrolled(id, token);
                            if let Err(error) = enrolled {
                                // The token is never part of the message.
                                tracing::warn!(peer = %&id[..id.len().min(12)], %error, "device enrollment failed");
                            }
                        }
                    }
                    _ => {}
                }
            }
        } else if line.starts_with("endpoint") {
            address.send_replace(line.trim().into());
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

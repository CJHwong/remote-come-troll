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

struct Device {
    last: Instant,
    open: usize,
    via: String,
    port: u16,
}
#[derive(Default)]
pub(super) struct Log {
    devices: HashMap<String, Device>,
}
impl Log {
    pub(super) fn devices(&self) -> Vec<Value> {
        let mut devices:Vec<_>=self.devices.iter().map(|(key,d)|{
            let age=d.last.elapsed().as_secs_f64();
            let active=d.open>0||age<30.0;
            (active,age.round() as u64,json!({"id":key.chars().take(12).collect::<String>(),"active":active,"seen":age.round() as u64,"via":d.via,"port":d.port}))
        }).collect();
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
            port: 0,
        });
        device.last = now;
        device.open = usize::from(state == "active");
        device.via = "dumbpipe".into();
    }
    fn record(&mut self, line: &str) {
        let opening = line.contains("[conn] open");
        let closing = line.contains("[conn] close");
        let peer = line.contains("[peer]");
        if !opening && !closing && !peer {
            return;
        }
        let key = line.split_whitespace().find_map(|w| {
            w.strip_prefix("peer=nodekey:")
                .or_else(|| w.strip_prefix("key=nodekey:"))
        });
        let Some(key) = key
            .filter(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            return;
        };
        let now = Instant::now();
        let device = self.devices.entry(key.into()).or_insert_with(|| Device {
            last: now,
            open: 0,
            via: String::new(),
            port: 0,
        });
        device.last = now;
        if opening {
            device.open += 1;
        } else if closing {
            device.open = device.open.saturating_sub(1);
        }
        if let Some(via) = line.split_whitespace().find_map(|v| v.strip_prefix("via=")) {
            device.via = via.split(':').next().unwrap_or_default().into();
        }
        if let Some(port) = line
            .split_whitespace()
            .find_map(|v| v.strip_prefix("port="))
            .and_then(|v| v.parse().ok())
        {
            device.port = port;
        }
    }
}

pub(super) async fn read(
    stream: impl AsyncRead + Unpin,
    log: Arc<Mutex<Log>>,
    address: watch::Sender<String>,
) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim_start().starts_with('{') {
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                if let Some(addr) = value["listenAddr"].as_str().filter(|s| !s.is_empty()) {
                    address.send_replace(addr.into());
                }
                if value["kind"] == "device"
                    && let (Some(id), Some(state)) = (value["id"].as_str(), value["state"].as_str())
                {
                    log.lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .device(id, state);
                }
            }
        } else if line.starts_with("endpoint") {
            address.send_replace(line.trim().into());
        } else {
            log.lock().unwrap_or_else(|p| p.into_inner()).record(&line);
        }
    }
}

#[test]
fn log_status_tracks_parallel_connections() {
    let mut log = Log::default();
    log.record("2026-12-11 [conn] open peer=nodekey:abcd port=8787 via=direct:localhost");
    log.record("[conn] open peer=nodekey:abcd");
    log.record("[conn] close peer=nodekey:abcd");
    assert_eq!(log.devices["abcd"].open, 1);
    assert_eq!(log.devices()[0]["via"], "direct");
}

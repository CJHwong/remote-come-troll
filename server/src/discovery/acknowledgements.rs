//! Read Agent Board's machine-local receipts. Event offsets disambiguate asks in the same second.
use super::events::Event;
use agent_stat_session::{Position, receipt_covers};
use serde::Deserialize;
use std::{collections::HashMap, env, fs, os::unix::fs::MetadataExt, path::PathBuf};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Memory {
    acknowledged: HashMap<String, f64>,
    acknowledged_positions: HashMap<String, Position>,
}
#[derive(Default)]
pub(super) struct Receipts {
    stamp: Option<(u64, u64, i64, i64)>,
    memory: Memory,
}
impl Receipts {
    pub fn refresh(&mut self) {
        let path = env::var_os("AGENT_STAT_MEMORY")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env::var_os("HOME").unwrap_or_default())
                    .join(".config/agent-stat/memory.json")
            });
        let stamp = fs::metadata(&path)
            .ok()
            .map(|m| (m.ino(), m.len(), m.mtime(), m.mtime_nsec()));
        if self.stamp == stamp {
            return;
        }
        self.stamp = stamp;
        self.memory = fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
    }
    pub fn covers(&self, host: &str, event: &Event) -> bool {
        let key = format!("{host}/{}", event.id);
        receipt_covers(
            self.memory.acknowledged.get(&key).copied(),
            self.memory.acknowledged_positions.get(&key),
            event.attention_ts(),
            event.attention_position(),
        )
    }
}

use super::{
    Session,
    events::{Events, Reader},
    remote_profiles::Homes,
    scan::{self, Origin},
};
use crate::{
    config::RemoteConfig,
    terminal::{list_panes, process_table},
    transport::{Host, quote, remote_path_expr},
};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::{Mutex as AsyncMutex, watch};

const BACKLOG_PER_POLL: u64 = 4 * 1024 * 1024;

#[derive(Default)]
struct State {
    // The stream writes to the verified hostname, which can differ from
    // the route label. Reading its cache must never wait for the SSH probe.
    hostname: Option<String>,
    reader: Reader,
    rows: Vec<Session>,
    error: String,
    next: Option<Instant>,
    failures: u32,
    running: bool,
    loaded: bool,
}
#[derive(Default)]
struct Probe {
    remote: EventTail,
    paths: HashMap<(String, i32), (String, String)>,
}
pub(super) struct Remote {
    pub config: RemoteConfig,
    host: Host,
    shared: PathBuf,
    board: super::Board,
    ttl: Duration,
    changes: watch::Sender<()>,
    state: Mutex<State>,
    probe: AsyncMutex<Probe>,
}
impl Remote {
    pub fn new(
        config: RemoteConfig,
        shared: PathBuf,
        ttl: Duration,
        board: super::Board,
        changes: watch::Sender<()>,
    ) -> Arc<Self> {
        Arc::new(Self {
            host: Host::remote(&config.name, &config.ssh),
            config,
            shared,
            board,
            changes,
            ttl,
            state: Mutex::default(),
            probe: AsyncMutex::default(),
        })
    }
    /// Test seam: a finished, connected probe with these rows.
    #[cfg(test)]
    pub(crate) fn seed(&self, rows: Vec<Session>) {
        let mut state = self.state.lock().unwrap();
        state.next = Some(Instant::now() + Duration::from_secs(3600));
        state.loaded = true;
        state.error.clear();
        state.rows = rows;
    }
    pub fn info(&self) -> (String, bool) {
        let s = self.state.lock().unwrap();
        (s.error.clone(), s.running && !s.loaded)
    }
    pub async fn rows(self: &Arc<Self>, force: bool) -> Vec<Session> {
        if force {
            self.refresh().await;
        } else {
            let mut state = self.state.lock().unwrap();
            if !state.running && state.next.is_none_or(|t| t <= Instant::now()) {
                state.running = true;
                let remote = self.clone();
                tokio::spawn(async move {
                    remote.refresh().await;
                });
            }
        }
        let mut state = self.state.lock().unwrap();
        let State {
            hostname,
            reader,
            rows,
            ..
        } = &mut *state;
        if let Some(hostname) = hostname {
            self.board.read(
                reader,
                &self.shared.join("remote").join(&*hostname),
                hostname,
                &self.config.name,
            );
        }
        rows.clone()
    }
    async fn refresh(&self) {
        let mut probe = self.probe.lock().await;
        self.state.lock().unwrap().running = true;
        let result = self.discover(&mut probe).await;
        let mut state = self.state.lock().unwrap();
        state.running = false;
        let delay = match result {
            Ok(rows) => {
                state.rows = rows;
                state.loaded = true;
                state.error.clear();
                state.failures = 0;
                self.ttl
            }
            Err(error) => {
                state.error = error;
                state.failures += 1;
                Duration::from_secs((15u64 << state.failures.saturating_sub(1).min(5)).min(300))
            }
        };
        state.next = Some(Instant::now() + delay);
        drop(state);
        self.changes.send_replace(());
    }
    pub async fn fresh_events(&self) -> Result<Events, String> {
        // Read from the source on a send. A synchronized cache can lag the selected process.
        let mut probe = self.probe.lock().await;
        probe
            .remote
            .fetch(&self.host, &self.config.state_dir)
            .await?;
        Ok(probe.remote.events.clone())
    }
    async fn discover(&self, probe: &mut Probe) -> Result<Vec<Session>, String> {
        let config = &self.config;
        let (homes, panes, procs) = tokio::try_join!(
            Homes::read(&self.host, config),
            list_panes(&self.host, &config.tmux_bin),
            process_table(&self.host)
        )?;
        let hostname = &homes.hostname;
        let cache = self.shared.join("remote").join(hostname).join("hosts");
        let synced = cache
            .join("alive.json")
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .is_some_and(|t| {
                SystemTime::now().duration_since(t).unwrap_or_default() < Duration::from_secs(20)
            });
        let cached = {
            let mut state = self.state.lock().unwrap();
            if state.hostname.as_ref() != Some(hostname) {
                state.hostname = Some(hostname.clone());
                state.reader = Reader::default();
            }
            self.board.read(
                &mut state.reader,
                cache.parent().unwrap(),
                hostname,
                &config.name,
            );
            synced.then(|| state.reader.events.clone())
        };
        let events = if let Some(cached) = &cached {
            cached
        } else {
            probe.remote.fetch(&self.host, &config.state_dir).await?;
            self.board.tail(&config.name, &probe.remote.events);
            &probe.remote.events
        };
        let mut rows = homes
            .claude(&self.host, config, events, &panes, &procs)
            .await?;
        let origin = Origin {
            host: &config.name,
            hostname,
            ssh: &config.ssh,
            profile: "codex",
            config: &config.codex_home,
        };
        let mut codex = scan::codex_rows(&origin, &panes, &procs, events);
        for row in &mut codex {
            let title = events.title(&row.session_id);
            if !title.is_empty() {
                row.title = title.into();
            }
        }
        let cache_titles = if synced {
            tokio::fs::read(cache.join("titles.json"))
                .await
                .ok()
                .and_then(|v| serde_json::from_slice::<Value>(&v).ok())
        } else {
            None
        };
        for row in &mut codex {
            if let Some(title) = cache_titles
                .as_ref()
                .and_then(|v| v[&row.session_id].as_str())
                .filter(|s| !s.is_empty())
            {
                row.title = title.into();
                row.named = true;
            }
        }
        scan::complete_codex_titles(&mut codex);
        homes
            .codex_paths(
                &self.host,
                config.infer_codex_home,
                events,
                &mut probe.paths,
                &mut codex,
            )
            .await?;
        rows.extend(codex);
        self.board.processes(&config.name, &procs);
        Ok(rows)
    }
}
pub(super) async fn script(host: &Host, body: &str, seconds: u64) -> Result<Vec<u8>, String> {
    let command = format!("/bin/sh -c {}", quote(body));
    let output = host.raw(&command, None, seconds).await?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        let err = String::from_utf8_lossy(&output.stderr);
        Err(if err.trim().is_empty() {
            "Could not read remote agent metadata.".into()
        } else {
            err.trim().into()
        })
    }
}
#[derive(Default)]
struct EventTail {
    offsets: HashMap<String, u64>,
    events: Events,
}
impl EventTail {
    async fn fetch(&mut self, host: &Host, base: &str) -> Result<(), String> {
        // The first pass preserves the Python reader's last 400 records per file.
        // Later requests transfer only bytes past complete records.
        let cases = self
            .offsets
            .iter()
            .map(|(name, offset)| format!("{}) off={offset};;", quote(name)))
            .collect::<Vec<_>>()
            .join("\n");
        let body = format!(
            r#"for f in {}/hosts/*.jsonl; do
 [ -f "$f" ] || continue
 name=${{f##*/}}
 size=$(wc -c < "$f") || exit 1
 off=-1
 case "$name" in
 {cases}
 *) :;;
 esac
 [ "$off" -eq "$size" ] && continue
 if [ "$off" -ge 0 ] && [ "$((size-off))" -gt {cap} ]; then size=$((off+{cap})); fi
 printf '%s\0%s\0' "$name" "$size"
 if [ "$off" -lt 0 ] || [ "$off" -gt "$size" ]; then head -c "$size" "$f" | tail -n 400 | tail -c {cap}; else tail -c "+$((off+1))" "$f" | head -c "$((size-off))"; fi || exit 1
 printf '\0'
done
:"#,
            remote_path_expr(base),
            // One poll reads at most this much per file, so a long backlog arrives over
            // several polls and never meets the subprocess output limit.
            cap = BACKLOG_PER_POLL,
        );
        let bytes = script(host, &body, 15).await?;
        let mut fields = bytes.split(|b| *b == 0);
        while let Some(name) = fields.next().filter(|v| !v.is_empty()) {
            let name = std::str::from_utf8(name).map_err(|e| e.to_string())?;
            let size = fields
                .next()
                .and_then(|v| std::str::from_utf8(v).ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .ok_or("invalid remote event offset")?;
            let content = fields.next().ok_or("incomplete remote event data")?;
            let complete = content
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(0, |i| i + 1);
            let mut end = size
                .checked_sub(content.len() as u64)
                .ok_or("remote event size changed")?;
            for row in content[..complete].split_inclusive(|b| *b == b'\n') {
                end += row.len() as u64;
                self.events.ingest_at(row, name, end);
            }
            self.offsets.insert(
                name.into(),
                size.saturating_sub((content.len() - complete) as u64),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::Discovery;
    use std::{fs, io::Write};

    #[tokio::test]
    async fn offline_console_keeps_the_last_verified_remote_pane() {
        let temp = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.agents.state_dir = temp.path().into();
        config.remote.push(RemoteConfig {
            name: "office".into(),
            ssh: "unused".into(),
            ..Default::default()
        });
        let discovery = Discovery::new(config);
        discovery.local.lock().await.scanned = Some(Instant::now());
        {
            let mut state = discovery.remotes[0].state.lock().unwrap();
            state.next = Some(Instant::now() + Duration::from_secs(60));
            state.error = "offline".into();
            state.rows.push(Session {
                session_id: "cached".into(),
                runtime: "claude".into(),
                host: "office".into(),
                agent_pid: 123,
                pane_id: "%42".into(),
                ..Default::default()
            });
        }
        let rows = discovery.console_view().await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].connection, "offline");
        assert_eq!(rows[0].pane_id, "%42");
        // The server lookup used by terminal and file routes keeps the same
        // offline marker; cached rows are readable but not live targets.
        let crate::discovery::Lookup::Found(found) = discovery.lookup("cached", None, false).await
        else {
            panic!("the cached row is not listed");
        };
        assert_eq!(found.connection, "offline");
        assert_eq!(found.pane_id, "%42");
    }

    #[tokio::test]
    async fn streamed_events_update_cached_rows_while_ssh_is_busy() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("remote/workstation/hosts");
        fs::create_dir_all(&dir).unwrap();
        let mut log = fs::File::create(dir.join("workstation-2099-01-01.jsonl")).unwrap();
        let mut config = crate::config::Config::default();
        config.agents.state_dir = root.path().into();
        config.remote.push(RemoteConfig {
            name: "office".into(),
            ssh: "unused".into(),
            ..Default::default()
        });
        let discovery = Discovery::new(config);
        discovery.local.lock().await.scanned = Some(Instant::now());
        let remote = &discovery.remotes[0];
        let next = Instant::now() + Duration::from_secs(3600);
        {
            let mut state = remote.state.lock().unwrap();
            state.hostname = Some("workstation".into());
            state.next = Some(next);
            state.loaded = true;
            state.rows = vec![Session {
                session_id: "abc".into(),
                runtime: "claude".into(),
                host: "office".into(),
                agent_pid: 123,
                status: "idle".into(),
                status_official: true,
                status_updated_at: Some(100_000),
                updated_at: Some(90_000),
                pane_id: "%42".into(),
                ..Default::default()
            }];
        }
        let _in_flight = remote.probe.lock().await;
        let view = || tokio::time::timeout(Duration::from_secs(1), discovery.view(false));
        let record = |ts, kind: &str| serde_json::json!({"session":"abc","agent":"claude","agent_pid":123,"ts":ts,"event":kind,"tmux":"%wrong"});
        writeln!(log, "{}", record(105, "UserPromptSubmit")).unwrap();
        let row = view().await.unwrap().remove(0);
        assert_eq!(row.public()["updatedAt"], 105000);
        assert_eq!(row.dot(), "working");
        assert_eq!(row.pane_id, "%42");
        write!(log, "{}", record(106, "PermissionRequest")).unwrap();
        assert_eq!(view().await.unwrap()[0].dot(), "working");
        writeln!(log).unwrap();
        let row = view().await.unwrap().remove(0);
        assert!(row.needs_input);
        assert_eq!(row.dot(), "attention");
        writeln!(log, "{}", record(106, "PostToolUse")).unwrap();
        let row = view().await.unwrap().remove(0);
        assert!(!row.needs_input);
        assert_eq!(row.dot(), "working");
        writeln!(log, "{}", record(106, "Stop")).unwrap();
        let row = view().await.unwrap().remove(0);
        assert_eq!(row.dot(), "attention");
        assert!(!row.needs_input);
        writeln!(log, "{}", record(107, "SessionEnd")).unwrap();
        assert!(view().await.unwrap().is_empty());
        assert!(matches!(
            discovery.lookup("abc", None, false).await,
            crate::discovery::Lookup::Missing
        ));
        let state = remote.state.lock().unwrap();
        assert_eq!(state.next, Some(next));
        assert!(!state.running);
    }
}

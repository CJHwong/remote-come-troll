//! One owner for the event reader and its file offsets. Navigation uses its own queue.
use super::{
    Navigation,
    model::{Model, Row, Snapshot},
    navigation, on_main,
};
use crate::i18n::{t, tf};
use notify::{RecursiveMode, Watcher};
use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

pub enum Request {
    Changed,
    ReloadConfig,
    Awake(bool),
    Remote(String, String),
    HostIdentity(String, String, Result<String, String>),
    Shutdown(Sender<()>),
    Open(bool),
    Dismiss(Box<Row>),
    Acknowledge(Box<Row>),
    Tabs(Vec<navigation::Tab>),
}

pub fn print_snapshot(desktop: rc_troll_server::Desktop) {
    let snapshot = Model::new(desktop).refresh(true);
    let groups:Vec<_> = snapshot.groups.iter().map(|g| serde_json::json!({
        "host":g.host,"rows":g.rows.iter().map(|r| serde_json::json!({
            "id":r.id,"agent":r.agent,"folder":r.folder,"detail":r.detail,"tab":r.tab,"tasks":r.tasks,"accent":format!("{:?}",r.accent)
        })).collect::<Vec<_>>()
    })).collect();
    println!(
        "{}",
        serde_json::json!({"attention":snapshot.attention,"groups":groups})
    );
}

pub fn navigation_queue(worker: Sender<Request>) -> Sender<(u64, Navigation)> {
    let (tx, rx) = mpsc::channel::<(u64, Navigation)>();
    thread::spawn(move || {
        while let Ok(request) = rx.recv() {
            let (n, action) = rx.try_iter().last().unwrap_or(request);
            match action {
                Navigation::Jump(row) => {
                    let outcome = navigation::jump(&row.target);
                    let worker = worker.clone();
                    on_main(move |c| {
                        if c.state().generation.get() != n {
                            return;
                        }
                        let _ = worker.send(Request::Acknowledge(row.clone()));
                        match outcome {
                            navigation::Outcome::Failed(message) => c.jump_failed(*row, message),
                            outcome => c.outcome(n, outcome),
                        }
                    });
                }
                Navigation::Pick(choice) => {
                    let outcome = navigation::choose(&choice);
                    on_main(move |c| {
                        if c.state().generation.get() != n {
                            return;
                        }
                        c.outcome(n, outcome);
                    });
                }
            }
        }
    });
    tx
}

fn watch(dir: &std::path::Path, tx: Sender<Request>) -> notify::Result<notify::RecommendedWatcher> {
    let mut watcher =
        notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
            Ok(event)
                if !event.kind.is_access()
                    && event
                        .paths
                        .iter()
                        .any(|path| path.extension().is_some_and(|ext| ext == "jsonl")) =>
            {
                let _ = tx.send(Request::Changed);
            }
            Err(e) => eprintln!("Events watcher: {e}"),
            _ => (),
        })?;
    watcher.watch(dir, RecursiveMode::Recursive)?;
    Ok(watcher)
}

pub fn start(
    writer: Option<std::fs::File>,
    options: crate::MenuOptions,
    desktop: rc_troll_server::Desktop,
) -> Result<Sender<Request>, String> {
    let (tx, rx) = mpsc::channel();
    let sender = tx.clone();
    let discovered = tx.clone();
    desktop.on_discovery(move || {
        let _ = discovered.send(Request::Changed);
    });
    let notifier = tx.clone();
    let watcher = rc_troll_config::ConfigWatcher::new(options.config.as_deref(), move || {
        let _ = notifier.send(Request::ReloadConfig);
    })?;
    thread::spawn(move || {
        let _watcher = watcher;
        run(rx, sender, writer, options, desktop);
    });
    Ok(tx)
}

pub fn shutdown(worker: &Sender<Request>) {
    let (tx, rx) = mpsc::channel();
    if worker.send(Request::Shutdown(tx)).is_ok() {
        let _ = rx.recv();
    }
}

type ActiveStreams = std::collections::BTreeMap<String, (Vec<String>, crate::remote::Streams)>;

fn sync_streams(
    active: &mut ActiveStreams,
    model: &Model,
    tx: &Sender<Request>,
    writer: bool,
    lookups: &crate::identities::Lookups,
) {
    if !writer {
        return;
    }
    let Some(settings) = crate::settings() else {
        return;
    };
    let routes = settings.peers.routes(Some(&lookups.verified));
    active.retain(|host, (command, _)| {
        routes
            .get(host)
            .is_some_and(|route| route.events == *command)
    });
    for (host, route) in routes {
        if host == model.local || route.events.is_empty() || active.contains_key(&host) {
            continue;
        }
        let tx = tx.clone();
        let command = route.events.clone();
        let one = [(host.clone(), route)].into_iter().collect();
        match crate::remote::Streams::start(
            &one,
            &model.local,
            &model.events.join("remote"),
            move |host, state| {
                let _ = tx.send(Request::Remote(host.into(), state.into()));
            },
        ) {
            Ok(handle) => {
                active.insert(host, (command, handle));
            }
            Err(e) => eprintln!("Could not start event stream for {host}: {e}"),
        }
    }
}

struct Sources {
    model: Model,
    writer: Option<std::fs::File>,
    watcher: Option<notify::RecommendedWatcher>,
    lookups: crate::identities::Lookups,
    streams: ActiveStreams,
}

impl Sources {
    fn new(
        writer: Option<std::fs::File>,
        tx: &Sender<Request>,
        desktop: rc_troll_server::Desktop,
    ) -> Self {
        let model = Model::new(desktop);
        let watcher = watch(&model.events, tx.clone())
            .inspect_err(|e| eprintln!("Event watcher unavailable, using the refresh timer: {e}"))
            .ok();
        let mut sources = Self {
            model,
            writer,
            watcher,
            lookups: crate::identities::Lookups::new(),
            streams: Default::default(),
        };
        sources.sync(tx);
        sources
    }
    fn sync(&mut self, tx: &Sender<Request>) {
        if let Some(settings) = crate::settings() {
            self.model.routes = settings.peers.routes(None);
            self.model
                .live_connections
                .retain(|name, _| self.model.routes.contains_key(name));
            sync_streams(
                &mut self.streams,
                &self.model,
                tx,
                self.writer.is_some(),
                &self.lookups,
            );
        }
    }
    fn reload(&mut self, options: &crate::MenuOptions, tx: &Sender<Request>) -> Result<(), String> {
        let config = rc_troll_config::Config::load_with(
            options.config.as_deref(),
            options.port_override,
            &[],
        )?;
        if keeps_running_settings(&config) {
            on_main(|c| c.config_error(Some(empty_settings_notice().into())));
            return Ok(());
        }
        let old = crate::settings().ok_or("Missing menu settings")?;
        let root_changed = self.model.events != config.agents.state_dir;
        // Open all new resources first. A bad path keeps the current streams and state.
        let next = if root_changed {
            let writer =
                crate::acquire_writer(&config.agents.state_dir).map_err(|e| e.to_string())?;
            let watcher = watch(&config.agents.state_dir, tx.clone()).map_err(|e| e.to_string())?;
            Some((writer, watcher))
        } else {
            None
        };
        crate::configure(&config);
        let settings = crate::settings().expect("published settings");
        if let Some((writer, watcher)) = next {
            self.streams.clear();
            self.writer = writer;
            self.watcher = Some(watcher);
            self.model = Model::new(self.model.desktop.clone());
            self.lookups = crate::identities::Lookups::new();
        } else {
            self.lookups.reconfigure(&old.peers, &settings.peers);
        }
        self.sync(tx);
        on_main(move |c| {
            c.config_error(None);
            c.server_action(crate::server::Action::Address(Box::new(config)));
            c.config_changed();
        });
        Ok(())
    }
}

/// The notice for an empty settings file. The server uses the same rule.
fn empty_settings_notice() -> &'static str {
    t("The settings file is empty. The app keeps its running settings.")
}

/// An empty file is most often a save in progress, so the running routes and
/// state folder stay. A missing default file is an intentional reset to defaults.
fn keeps_running_settings(config: &rc_troll_config::Config) -> bool {
    config.blank_source && !config.missing_source
}
fn run(
    rx: Receiver<Request>,
    tx: Sender<Request>,
    writer: Option<std::fs::File>,
    options: crate::MenuOptions,
    desktop: rc_troll_server::Desktop,
) {
    let mut sources = Sources::new(writer, &tx, desktop);
    let mut previous: Option<Snapshot> = None;
    let mut open = false;
    let mut awake = true;

    let mut shown_icon = (false, 0);
    let mut interval = Duration::ZERO;
    let mut deadline = Instant::now();
    let mut tab_read = false;
    let mut tab_time = None::<Instant>;
    let mut tabs = Vec::new();
    let mut first = Request::ReloadConfig;
    loop {
        let mut opening = false;
        for request in std::iter::once(first).chain(rx.try_iter()) {
            let result = match request {
                Request::Shutdown(done) => {
                    drop(sources);
                    let _ = done.send(());
                    return;
                }
                Request::ReloadConfig => {
                    if let Err(error) = sources.reload(&options, &tx) {
                        on_main(move |c| {
                            c.config_error(Some(tf("Configuration: {error}", &[("error", &error)])))
                        });
                    }
                    Ok(())
                }
                Request::HostIdentity(alias, ssh, result) => {
                    if let Some(settings) = crate::settings()
                        && settings.peers.destination(&alias) == Some(ssh.as_str())
                    {
                        sources.lookups.done(&alias, result);
                        sources.sync(&tx);
                    }
                    Ok(())
                }
                Request::Remote(host, state) => {
                    if sources.model.routes.contains_key(&host) {
                        if state == "offline" {
                            sources.lookups.disconnected(&host);
                        }
                        sources.model.live_connections.insert(host, state);
                    }
                    Ok(())
                }
                Request::Changed => Ok(()),
                Request::Awake(value) => {
                    awake = value;
                    Ok(())
                }
                Request::Open(value) => {
                    open = value;
                    opening = value;
                    if open {
                        tab_time = None;
                    }
                    Ok(())
                }
                Request::Tabs(result) => {
                    tabs = result;
                    tab_read = false;
                    Ok(())
                }
                Request::Dismiss(row) => sources.model.dismiss(&row),
                Request::Acknowledge(row) => sources.model.acknowledge(&row),
            };
            if let Err(e) = result {
                on_main(move |c| c.error(e.to_string()));
            }
        }
        sources.lookups.schedule(&tx);
        if open
            && awake
            && !tab_read
            && tab_time.is_none_or(|t| t.elapsed() >= Duration::from_secs(30))
        {
            tab_read = true;
            tab_time = Some(Instant::now());
            let tx = tx.clone();
            thread::spawn(move || {
                let _ = tx.send(Request::Tabs(navigation::tabs()));
            });
        }
        let busy;
        {
            let mut snapshot = sources.model.refresh(false);
            for row in snapshot.groups.iter_mut().flat_map(|g| &mut g.rows) {
                if row.tab.is_none() {
                    row.tab = navigation::tab_label(&row.target, &tabs);
                }
            }
            busy = snapshot.working();
            let icon = (busy, snapshot.attention);
            if shown_icon != icon {
                shown_icon = icon;
                on_main(move |c| c.update_icon(icon.0, icon.1));
            }
            if opening || previous.as_ref() != Some(&snapshot) {
                previous = Some(snapshot.clone());
                on_main(move |c| c.update(snapshot));
            }
        }
        let cadence = crate::status_icon::cadence(open, awake, busy);
        let now = Instant::now();
        // A record refreshes data immediately. Keep the clock phase so that a
        // record just before the next tick cannot postpone the ages.
        if cadence != interval || now >= deadline {
            interval = cadence;
            deadline = now + cadence;
        }
        first = match rx.recv_timeout(deadline.saturating_duration_since(now)) {
            Ok(request) => request,
            Err(RecvTimeoutError::Timeout) => Request::Changed,
            Err(RecvTimeoutError::Disconnected) => return,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_keeps_running_settings_and_a_written_file_applies() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, " \n").unwrap();
        let empty = rc_troll_config::Config::load_with(Some(&path), None, &[]).unwrap();
        assert!(keeps_running_settings(&empty));
        std::fs::write(&path, "[server]\nport = 9191\n").unwrap();
        let written = rc_troll_config::Config::load_with(Some(&path), None, &[]).unwrap();
        assert!(!keeps_running_settings(&written));
    }

    #[test]
    fn a_missing_default_file_applies_the_defaults() {
        let missing = rc_troll_config::Config {
            blank_source: true,
            missing_source: true,
            ..Default::default()
        };
        assert!(!keeps_running_settings(&missing));
    }
}

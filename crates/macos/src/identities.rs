//! A configured SSH destination and the name in its event files can differ.
//! The stream still verifies the helper's hello against the discovered name.
use crate::{Routes, navigation, worker::Request};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::{RwLock, mpsc::Sender},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, PartialEq)]
struct Peer {
    ssh: String,
    /// What to run there to learn the name in its event files.
    command: String,
}
pub(super) struct Identities {
    routes: Routes,
    peers: BTreeMap<String, Peer>,
    compact: BTreeSet<String>,
    directory: PathBuf,
    names: RwLock<BTreeMap<String, String>>,
}
impl Identities {
    pub fn new(config: &rc_troll_config::Config) -> Self {
        let peers: BTreeMap<_, _> = config
            .remote
            .iter()
            .filter(|r| r.needs_event_host_lookup())
            .map(|r| {
                let (ssh, command) = (r.ssh.clone(), r.host_name_command());
                (r.name.clone(), Peer { ssh, command })
            })
            .collect();
        let directory = config.agents.state_dir.join("peer-hostnames");
        let names = peers
            .iter()
            .filter_map(|(alias, peer)| {
                let contents = fs::read_to_string(binding_file(&directory, &peer.ssh)).ok()?;
                let host = hostname(&contents)?;
                Some((alias.clone(), host.into()))
            })
            .collect();
        Self {
            peers,
            directory,
            compact: config
                .remote
                .iter()
                .filter(|r| r.shorthand)
                .map(|r| r.event_host.as_deref().unwrap_or(&r.name).to_owned())
                .collect(),
            names: RwLock::new(names),
            routes: config.routes(),
        }
    }
    pub fn routes(&self, verified: Option<&BTreeSet<String>>) -> Routes {
        let names = self.names.read().expect("hostnames lock");
        let mut routes: Routes = self
            .routes
            .iter()
            .filter(|(key, _)| !self.peers.contains_key(*key))
            .map(|(k, r)| (k.clone(), r.clone()))
            .collect();
        for alias in self.peers.keys() {
            if verified.is_some_and(|v| !v.contains(alias)) {
                continue;
            }
            if let Some(route) = self.routes.get(alias) {
                let host = names.get(alias).unwrap_or(alias);
                routes.entry(host.clone()).or_insert_with(|| route.clone());
            }
        }
        routes
    }
    pub fn destination(&self, alias: &str) -> Option<&str> {
        self.peers.get(alias).map(|peer| peer.ssh.as_str())
    }
    pub fn is_compact(&self, host: &str) -> bool {
        // An explicit canonical route wins over an alias discovered for the same host.
        if self.routes.contains_key(host) && !self.peers.contains_key(host) {
            return self.compact.contains(host);
        }
        self.compact.contains(host)
            || self
                .names
                .read()
                .expect("hostnames lock")
                .values()
                .any(|name| name == host)
    }

    fn aliases_for(&self, host: &str) -> Vec<String> {
        self.names
            .read()
            .expect("hostnames lock")
            .iter()
            .filter(|(_, name)| name.as_str() == host)
            .map(|(alias, _)| alias.clone())
            .collect()
    }
    pub fn remember(&self, alias: &str, host: String, persist: bool) -> io::Result<()> {
        let Some(peer) = self.peers.get(alias) else {
            return Err(io::Error::other("unknown SSH alias"));
        };
        let key = binding_file(&self.directory, &peer.ssh);
        self.names
            .write()
            .expect("hostnames lock")
            .insert(alias.into(), host.clone());
        if !persist || fs::read_to_string(&key).is_ok_and(|s| s.trim() == host) {
            return Ok(());
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)?;
        if !fs::symlink_metadata(&self.directory)?.is_dir() {
            return Err(io::Error::other("hostname cache must be a directory"));
        }
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        writeln!(file, "{host}")?;
        file.persist(key)?;
        Ok(())
    }
    pub fn resolve_snapshot(&self) {
        // Snapshot normally reads the last verified association. On a first run
        // resolve missing names in parallel without writing the cache.
        let missing: Vec<_> = {
            let names = self.names.read().expect("hostnames lock");
            self.peers
                .iter()
                .filter(|(k, _)| !names.contains_key(*k))
                .collect()
        };
        thread::scope(|scope| {
            for (alias, peer) in missing {
                scope.spawn(move || match lookup(peer) {
                    Ok(host) => {
                        if let Err(e) = self.remember(alias, host, false) {
                            eprintln!("SSH host {alias}: {e}");
                        }
                    }
                    Err(e) => eprintln!("SSH host {alias}: {e}"),
                });
            }
        });
    }
}
fn binding_file(directory: &Path, ssh: &str) -> PathBuf {
    directory.join(
        Sha256::digest(ssh.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
    )
}
fn hostname(text: &str) -> Option<&str> {
    let name = text.trim().strip_suffix(".local").unwrap_or(text.trim());
    (name.len() <= 253
        && name
            .bytes()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-')))
    .then_some(name)
}
fn lookup(peer: &Peer) -> Result<String, String> {
    let text = navigation::hostname(&peer.ssh, &peer.command)?;
    hostname(&text)
        .map(str::to_owned)
        .ok_or_else(|| "SSH returned an invalid event hostname".into())
}

pub(super) struct Lookups {
    waits: BTreeMap<String, (Instant, Duration)>,
    pending: BTreeSet<String>,
    recheck: BTreeSet<String>,
    pub verified: BTreeSet<String>,
}
impl Lookups {
    pub fn new() -> Self {
        Self {
            waits: BTreeMap::new(),
            pending: BTreeSet::new(),
            recheck: BTreeSet::new(),
            verified: BTreeSet::new(),
        }
    }
    pub fn reconfigure(&mut self, old: &Identities, new: &Identities) {
        let same = |alias: &String| {
            new.peers.contains_key(alias) && old.peers.get(alias) == new.peers.get(alias)
        };
        self.pending.retain(same);
        self.verified.retain(same);
        self.recheck.retain(same);
        self.waits.retain(|alias, _| same(alias));
    }
    pub fn disconnected(&mut self, host: &str) {
        if let Some(settings) = crate::settings() {
            self.recheck.extend(settings.peers.aliases_for(host));
        }
    }
    pub fn schedule(&mut self, tx: &Sender<Request>) {
        let Some(settings) = crate::settings() else {
            return;
        };
        for (alias, peer) in &settings.peers.peers {
            if (self.verified.contains(alias) && !self.recheck.contains(alias))
                || self.pending.contains(alias)
                || self
                    .waits
                    .get(alias)
                    .is_some_and(|(due, _)| Instant::now() < *due)
            {
                continue;
            }
            self.pending.insert(alias.clone());
            let (alias, peer, tx) = (alias.clone(), peer.clone(), tx.clone());
            thread::spawn(move || {
                let result = lookup(&peer);
                let _ = tx.send(Request::HostIdentity(alias, peer.ssh, result));
            });
        }
    }
    pub fn done(&mut self, alias: &str, result: Result<String, String>) {
        self.pending.remove(alias);
        match result {
            Ok(host) => {
                if let Some(settings) = crate::settings()
                    && let Err(e) = settings.peers.remember(alias, host, true)
                {
                    eprintln!("Saving SSH hostname for {alias}: {e}")
                }
                self.verified.insert(alias.into());
                self.recheck.remove(alias);
                self.waits.remove(alias);
            }
            Err(e) => {
                let delay = self
                    .waits
                    .get(alias)
                    .map_or(Duration::from_secs(5), |(_, d)| {
                        (*d * 2).min(Duration::from_secs(300))
                    });
                self.waits
                    .insert(alias.into(), (Instant::now() + delay, delay));
                eprintln!("SSH hostname for {alias}: {e}");
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verified_alias_resumes_offline_with_its_commands_and_yields_to_an_explicit_host_route() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = rc_troll_config::Config::default();
        config.agents.state_dir = directory.path().into();
        config.remote.push(rc_troll_config::RemoteConfig {
            name: "office".into(),
            ssh: "user@office".into(),
            shorthand: true,
            ..Default::default()
        });
        let route = config.remote[0].menu_route();
        let ids = Identities::new(&config);
        assert!(ids.routes(Some(&BTreeSet::new())).is_empty());
        ids.remember("office", "office-mac".into(), true).unwrap();
        assert_eq!(ids.routes(None).get("office-mac"), Some(&route));
        assert!(!ids.routes(None).contains_key("office"));
        let restored = Identities::new(&config);
        assert_eq!(restored.routes(None).get("office-mac"), Some(&route));
        let pinned = rc_troll_config::Route {
            tab: "production".into(),
            tmux: vec!["custom-tmux".into()],
            ..Default::default()
        };
        config.routes.insert("office-mac".into(), pinned.clone());
        let ids = Identities::new(&config);
        assert_eq!(ids.routes(None).get("office-mac"), Some(&pinned));
        assert!(!ids.is_compact("office-mac"));
    }
    #[test]
    fn event_host_follows_hook_normalization_and_rejects_ambiguous_output() {
        assert_eq!(hostname("My-Mac.local\n"), Some("My-Mac"));
        assert_eq!(hostname("other.example.org\n"), Some("other.example.org"));
        for text in ["../outside", "first\nsecond", "", ".local"] {
            assert_eq!(hostname(text), None);
        }
    }
}

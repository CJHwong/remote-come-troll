//! Expand SSH aliases into runtime settings and serialize only the user's overrides.
use super::{AgentsConfig, Config, RemoteConfig, Route};
use std::collections::{HashMap, HashSet};
use toml::{Table, Value};

const SSH_STATUS: &[&str] = &[
    "-T",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=6",
    "-o",
    "ClearAllForwardings=yes",
    "-o",
    "ServerAliveInterval=5",
    "-o",
    "ServerAliveCountMax=3",
];
const SSH_TMUX: &[&str] = &[
    "-T",
    "-o",
    "ClearAllForwardings=yes",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=6",
    "-o",
    "ServerAliveInterval=5",
    "-o",
    "ServerAliveCountMax=3",
];

fn ssh_command(flags: &[&str], host: &str, command: String) -> Vec<String> {
    let mut argv = vec!["ssh".into()];
    argv.extend(flags.iter().map(|s| s.to_string()));
    argv.push(host.into());
    argv.push(command);
    argv
}
fn shell_word(word: &str) -> String {
    if !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+-./".contains(&b))
    {
        word.into()
    } else {
        format!("'{}'", word.replace('\'', "'\"'\"'"))
    }
}
impl RemoteConfig {
    pub fn needs_event_host_lookup(&self) -> bool {
        self.shorthand && self.event_host.is_none()
    }

    pub fn menu_route(&self) -> Route {
        self.route.clone().unwrap_or_else(|| self.generated_route())
    }
    /// The shell command that prints the name in the event files of this machine. A machine
    /// without the helper, or with an older one, still answers with its live name.
    pub fn host_name_command(&self) -> String {
        format!("{} 2>/dev/null || uname -n", self.helper("host-name"))
    }
    fn helper(&self, command: &str) -> String {
        // Relative to the SSH account's initial home directory.
        let directory = self.state_dir.strip_prefix("~/").unwrap_or(&self.state_dir);
        let directory = if directory == "~" { "." } else { directory };
        let helper = format!("{}/bin/rc-troll", directory.trim_end_matches('/'));
        let mut line = format!("{} {command}", shell_word(&helper));
        if directory != ".local/state/rc-troll" {
            line.push_str(" --directory ");
            line.push_str(&shell_word(directory));
        }
        line
    }
    fn generated_route(&self) -> Route {
        let events = self.helper("stream");
        let tmux = if self.tmux_bin == "tmux" {
            // Noninteractive SSH login on macOS may exclude Homebrew from PATH.
            r#"env PATH="$PATH:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin" tmux"#.into()
        } else {
            shell_word(&self.tmux_bin)
        };
        Route {
            events: ssh_command(SSH_STATUS, &self.ssh, events),
            tmux: ssh_command(SSH_TMUX, &self.ssh, tmux),
            attach: vec![],
            tab: self.name.clone(),
        }
    }
}
fn has(table: Option<&Value>, key: &str) -> bool {
    table.and_then(|t| t.get(key)).is_some()
}

fn route_overrides(default: &Route, data: &Table) -> Result<Route, String> {
    let mut route = Value::try_from(default)
        .map_err(|e| e.to_string())?
        .as_table()
        .unwrap()
        .clone();
    for (field, value) in data {
        let override_value = match (field.as_str(), value) {
            // A single string is the exact remote command on the generated SSH connection.
            ("events" | "tmux", Value::String(command)) => {
                let mut argv = if field == "events" {
                    default.events.clone()
                } else {
                    default.tmux.clone()
                };
                if let Some(last) = argv.last_mut() {
                    last.clone_from(command);
                }
                Value::try_from(argv).map_err(|e| e.to_string())?
            }
            _ => value.clone(),
        };
        route.insert(field.clone(), override_value);
    }
    Value::Table(route)
        .try_into()
        .map_err(|e: toml::de::Error| e.message().to_owned())
}

pub(super) fn decode(mut data: Table) -> Result<Config, String> {
    let aliases: Vec<String> = match data.remove("remotes") {
        Some(v) => v
            .try_into()
            .map_err(|_| "remotes must be an array of SSH aliases".to_owned())?,
        None => vec![],
    };
    let mut names = HashSet::new();
    for alias in &aliases {
        if !super::valid_host(alias) || alias.starts_with('-') || !names.insert(alias.clone()) {
            return Err("invalid or duplicate SSH alias in remotes".into());
        }
    }
    let mut manual_routes = HashMap::new();
    let mut infer_remote = HashMap::new();
    if let Some(entries) = data.get_mut("remote").and_then(Value::as_array_mut) {
        for entry in entries {
            let table = entry.as_table_mut().ok_or("invalid remote entry")?;
            let name = table
                .get("name")
                .and_then(Value::as_str)
                .ok_or("remote requires a name")?
                .to_owned();
            table
                .entry("ssh")
                .or_insert_with(|| Value::String(name.clone()));
            infer_remote.insert(
                name.clone(),
                (
                    !table.contains_key("claude_config_dir"),
                    !table.contains_key("codex_home"),
                ),
            );
            if names.contains(&name)
                && let Some(raw) = table.remove("route")
            {
                let fields = raw.as_table().ok_or("invalid remote.route")?;
                manual_routes.insert(name, fields.clone());
            }
        }
    }
    let infer_profiles = !has(data.get("agents"), "claude_config_dirs");
    let infer_codex = !has(data.get("agents"), "codex_home");
    let mut config: Config = Value::Table(data)
        .try_into()
        .map_err(|e: toml::de::Error| e.message().to_owned())?;
    config.agents.infer_claude_profiles = infer_profiles;
    config.agents.infer_codex_home = infer_codex;
    // Listed aliases control merge ordering. Additional legacy remotes retain their own order.
    let mut overrides = std::mem::take(&mut config.remote);
    for name in aliases {
        let mut remote = if let Some(i) = overrides.iter().position(|r| r.name == name) {
            overrides.remove(i)
        } else {
            RemoteConfig {
                name: name.clone(),
                ssh: name.clone(),
                ..Default::default()
            }
        };
        remote.shorthand = true;
        if let Some(fields) = manual_routes.remove(&name) {
            remote.route = Some(route_overrides(&remote.generated_route(), &fields)?);
        }
        config.remote.push(remote);
    }
    config.remote.extend(overrides);
    // Upgrade only our exact former SSH command. Custom commands stay verbatim.
    for route in config
        .routes
        .values_mut()
        .chain(config.remote.iter_mut().filter_map(|r| r.route.as_mut()))
    {
        if route.events.first().is_some_and(|p| {
            std::path::Path::new(p)
                .file_name()
                .is_some_and(|s| s == "ssh")
        }) && let Some(cmd) = route.events.last_mut()
            && cmd == "python3 .local/state/rc-troll/bin/stream-events.py"
        {
            *cmd = ".local/state/rc-troll/bin/rc-troll stream".into();
        }
    }
    for remote in &mut config.remote {
        (remote.infer_claude_profiles, remote.infer_codex_home) = infer_remote
            .get(&remote.name)
            .copied()
            .unwrap_or((true, true));
    }
    Ok(config)
}

fn difference(table: &Table, defaults: &Table) -> Table {
    table
        .iter()
        .filter_map(|(k, v)| {
            if defaults.get(k) == Some(v) {
                return None;
            }
            let value = match (v, defaults.get(k)) {
                (Value::Table(user), Some(Value::Table(defaults))) => {
                    Value::Table(difference(user, defaults))
                }
                _ => v.clone(),
            };
            Some((k.clone(), value))
        })
        .collect()
}
fn table<T: serde::Serialize>(v: &T) -> Result<Table, String> {
    Value::try_from(v)
        .map_err(|e| e.to_string())?
        .as_table()
        .cloned()
        .ok_or("invalid configuration table".into())
}
fn short_command(default: &[String], actual: &[String]) -> Option<Value> {
    let (last, head) = actual.split_last()?;
    let (_, base) = default.split_last()?;
    (head == base).then(|| Value::String(last.clone()))
}
fn compact_route(default: &Route, actual: &Route) -> Table {
    let mut fields = Table::new();
    for (field, base, cmd) in [
        ("events", &default.events, &actual.events),
        ("tmux", &default.tmux, &actual.tmux),
    ] {
        if base != cmd {
            fields.insert(
                field.into(),
                short_command(base, cmd).unwrap_or_else(|| {
                    Value::Array(cmd.iter().cloned().map(Value::String).collect())
                }),
            );
        }
    }
    if default.tab != actual.tab {
        fields.insert("tab".into(), Value::String(actual.tab.clone()));
    }
    if default.attach != actual.attach {
        fields.insert(
            "attach".into(),
            Value::Array(actual.attach.iter().cloned().map(Value::String).collect()),
        );
    }
    fields
}

pub(super) fn encode(config: &Config) -> Result<Table, String> {
    let mut full = table(config)?;
    full.remove("remote");
    let mut root = difference(&full, &table(&Config::default())?);
    root.insert("version".into(), Value::Integer(1));
    let mut agents = root
        .remove("agents")
        .and_then(|v| v.as_table().cloned())
        .unwrap_or_default();
    let defaults = AgentsConfig::default();
    let paths = &config.agents.claude_config_dirs;
    if !config.agents.infer_claude_profiles && *paths == defaults.claude_config_dirs {
        agents.insert(
            "claude_config_dirs".into(),
            Value::try_from(paths).map_err(|e| e.to_string())?,
        );
    }
    if !config.agents.infer_codex_home {
        agents.insert(
            "codex_home".into(),
            Value::try_from(&config.agents.codex_home).map_err(|e| e.to_string())?,
        );
    }
    if !agents.is_empty() {
        root.insert("agents".into(), Value::Table(agents));
    }
    let mut aliases = Vec::new();
    let mut entries = Vec::new();
    for remote in &config.remote {
        let mut fields = difference(&table(remote)?, &table(&RemoteConfig::default())?);
        fields.remove("route");
        fields.remove("name");
        if remote.ssh == remote.name {
            fields.remove("ssh");
        }
        if !remote.infer_claude_profiles {
            fields.insert(
                "claude_config_dir".into(),
                Value::String(remote.claude_config_dir.clone()),
            );
        }
        if !remote.infer_codex_home {
            fields.insert(
                "codex_home".into(),
                Value::String(remote.codex_home.clone()),
            );
        }
        // An empty tmux command in a legacy route falls back to local tmux.
        // In alias form it explicitly disables navigation.
        let shorthand =
            remote.shorthand || remote.route.as_ref().is_some_and(|r| !r.tmux.is_empty());
        if shorthand {
            if !remote.shorthand && remote.event_host.is_none() {
                fields.insert("event_host".into(), Value::String(remote.name.clone()));
            }
            aliases.push(Value::String(remote.name.clone()));
            let overrides = compact_route(&remote.generated_route(), &remote.menu_route());
            if !overrides.is_empty() {
                fields.insert("route".into(), Value::Table(overrides));
            }
        }
        if !shorthand && let Some(route) = &remote.route {
            fields.insert("route".into(), Value::Table(table(route)?));
        }
        if !shorthand || !fields.is_empty() {
            fields.insert("name".into(), Value::String(remote.name.clone()));
            entries.push(Value::Table(fields));
        }
    }
    if !aliases.is_empty() {
        root.insert("remotes".into(), Value::Array(aliases));
    }
    if !entries.is_empty() {
        root.insert("remote".into(), Value::Array(entries));
    }
    Ok(root)
}

/// Old migration output wrote all defaults, including personal profile locations.
/// Compact files can pin those same locations explicitly to disable discovery.
pub(super) fn normalize_for_merge(table: &mut Table) -> Result<(), String> {
    let verbose = !table.contains_key("remotes")
        && [
            ("server", "host"),
            ("server", "port"),
            ("agents", "claude_bin"),
            ("agents", "discovery_ttl"),
            ("agents", "transcript_idle_interval"),
            ("connect", "allow"),
            ("safety", "extra_roots"),
            ("safety", "max_file_bytes"),
            ("safety", "max_image_bytes"),
        ]
        .iter()
        .all(|(section, field)| has(table.get(*section), field));
    if verbose {
        if let Some(agents) = table.get_mut("agents").and_then(Value::as_table_mut) {
            if agents.get("codex_home").and_then(Value::as_str) == Some("~/.codex") {
                agents.remove("codex_home");
            }
            if agents
                .get("claude_config_dirs")
                .and_then(Value::as_array)
                .is_some_and(|p| {
                    p.iter()
                        .map(Value::as_str)
                        .eq([Some("~/.claude"), Some("~/.claude-ollama")])
                })
            {
                agents.remove("claude_config_dirs");
            }
        }
        if let Some(remotes) = table.get_mut("remote").and_then(Value::as_array_mut) {
            for r in remotes.iter_mut().filter_map(Value::as_table_mut) {
                for (key, default) in [
                    ("codex_home", "~/.codex"),
                    ("claude_config_dir", "~/.claude"),
                ] {
                    if r.get(key).and_then(Value::as_str) == Some(default) {
                        r.remove(key);
                    }
                }
            }
        }
    }
    if table
        .get("remote")
        .and_then(Value::as_array)
        .is_some_and(|rows| rows.iter().any(|r| r.get("route").is_some()))
    {
        let loaded = decode(table.clone())?;
        for r in table
            .get_mut("remote")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .filter_map(Value::as_table_mut)
        {
            if !r.contains_key("route") {
                continue;
            }
            let name = r.get("name").and_then(Value::as_str);
            if let Some(remote) = loaded
                .remote
                .iter()
                .find(|existing| Some(existing.name.as_str()) == name)
            {
                let route = remote.menu_route();
                r.insert(
                    "route".into(),
                    Value::Table(Table::from_iter([
                        (
                            "events".into(),
                            Value::try_from(&route.events).map_err(|e| e.to_string())?,
                        ),
                        (
                            "tmux".into(),
                            Value::try_from(&route.tmux).map_err(|e| e.to_string())?,
                        ),
                        (
                            "attach".into(),
                            Value::try_from(&route.attach).map_err(|e| e.to_string())?,
                        ),
                        ("tab".into(), Value::String(route.tab)),
                    ])),
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

    fn answer(home: &Path, state_dir: &str) -> String {
        let remote = RemoteConfig {
            state_dir: state_dir.into(),
            ..Default::default()
        };
        let output = Command::new("/bin/sh")
            .args(["-c", &remote.host_name_command()])
            .current_dir(home)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn the_name_of_a_remote_comes_from_its_helper_or_from_the_system() {
        let home = tempfile::tempdir().unwrap();
        let live = Command::new("uname").arg("-n").output().unwrap().stdout;
        let live = String::from_utf8(live).unwrap().trim().to_owned();
        let usual = "~/.local/state/rc-troll";
        assert_eq!(answer(home.path(), usual), live, "no helper");
        for (folder, state_dir) in [
            (".local/state/rc-troll", usual),
            ("a 'state' #1", "~/a 'state' #1"),
        ] {
            let bin = home.path().join(folder).join("bin");
            fs::create_dir_all(&bin).unwrap();
            let helper = bin.join("rc-troll");
            let install = |script: &str| {
                fs::write(&helper, script).unwrap();
                fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
            };
            install("#!/bin/sh\necho 'error: unrecognized subcommand' >&2\nexit 2\n");
            assert_eq!(answer(home.path(), state_dir), live, "an older helper");
            install("#!/bin/sh\necho \"$1|$3\"\n");
            let directory = if state_dir == usual { "" } else { folder };
            assert_eq!(
                answer(home.path(), state_dir),
                format!("host-name|{directory}")
            );
        }
    }
}

//! Configuration shared by the server, menu bar and migration command.
mod compact;
mod migration;
mod watcher;
pub use migration::{Migration, read_legacy_routes};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    env, fs, io,
    path::{Path, PathBuf},
};
pub use watcher::ConfigWatcher;

fn version() -> u32 {
    1
}

/// Refuse a configuration in which one remote name is defined twice. A name
/// selects one route, so a repeated name has no single meaning. The error
/// names the file and the name. The editor still opens such a file so the
/// owner can fix it, but it refuses to save the duplicate again.
pub(crate) fn check_unique_remote_names(config: &Config, path: &Path) -> Result<(), String> {
    let mut seen = HashSet::new();
    for remote in &config.remote {
        if !seen.insert(remote.name.as_str()) {
            return Err(format!(
                "{}: the remote name \"{}\" is defined more than once. Rename or remove one of the [[remote]] entries.",
                path.display(),
                remote.name
            ));
        }
    }
    Ok(())
}

/// A route is keyed by the machine name in the event filename. Commands are argv arrays.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Route {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tmux: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attach: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tab: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// True when the file was missing or empty, so the defaults stand in for it.
    /// A load like that must not count as a removal of any configured key.
    #[serde(skip)]
    pub blank_source: bool,
    /// True when the optional default file does not exist. Deleting it selects the
    /// defaults; an empty file is more likely a save in progress.
    #[serde(skip)]
    pub missing_source: bool,
    #[serde(default = "version")]
    pub version: u32,
    #[serde(default)]
    pub routes: BTreeMap<String, Route>,
    pub server: ServerConfig,
    pub agents: AgentsConfig,
    pub connect: ConnectConfig,
    pub safety: SafetyConfig,
    pub agent_messages: AgentMessagesConfig,
    pub usage: UsageConfig,
    pub remote: Vec<RemoteConfig>,
    /// Named start commands for the New Session dialog. Each preset names one
    /// known runtime and one executable or shell function.
    pub starter: Vec<StarterConfig>,
}
/// Whether an agent may send a message to another one. It is off until the owner asks,
/// because the receiver acts on the message.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentMessagesConfig {
    pub enabled: bool,
}
/// The plan meters this Mac reads, and the ssh machines whose own meters the
/// web console shows. Both are empty by default: a probe starts a tool, and two
/// machines often share one account, so nothing runs until the owner asks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UsageConfig {
    pub providers: Vec<rc_troll_usage::Provider>,
    /// `[[remote]]` names. A name with no matching machine is ignored.
    pub machines: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
}
impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 8787,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentsConfig {
    #[serde(skip)]
    pub infer_claude_profiles: bool,
    #[serde(skip)]
    pub infer_codex_home: bool,
    pub claude_bin: String,
    pub claude_config_dirs: Vec<PathBuf>,
    pub codex_home: PathBuf,
    pub state_dir: PathBuf,
    pub discovery_ttl: f64,
    pub transcript_idle_interval: f64,
}
impl Default for AgentsConfig {
    fn default() -> Self {
        Self {
            infer_claude_profiles: true,
            infer_codex_home: true,
            claude_bin: "claude".into(),
            claude_config_dirs: vec!["~/.claude".into()],
            codex_home: "~/.codex".into(),
            state_dir: "~/.local/state/rc-troll".into(),
            discovery_ttl: 10.,
            transcript_idle_interval: 3.,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConnectConfig {
    pub enabled: bool,
    pub port: Option<u16>,
    pub pipe_path: String,
    pub pipe_identity: PathBuf,
    pub allow: Vec<String>,
}
impl Default for ConnectConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: None,
            pipe_path: String::new(),
            pipe_identity: "~/.config/remote-come-troll/dumbpipe.identity".into(),
            allow: Vec::new(),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SafetyConfig {
    pub refuse_on_prompt: bool,
    pub prompt_markers: Vec<String>,
    pub max_message_bytes: usize,
    pub max_file_bytes: usize,
    pub max_image_bytes: usize,
    pub extra_roots: Vec<String>,
}
impl Default for SafetyConfig {
    fn default() -> Self {
        Self {
            refuse_on_prompt: true,
            prompt_markers: [
                "do you want to proceed?",
                "do you want to make this edit",
                "would you like to proceed",
                "esc to cancel",
                "press enter to continue",
            ]
            .map(str::to_string)
            .to_vec(),
            max_message_bytes: 32768,
            max_file_bytes: 524288,
            max_image_bytes: 5000000,
            // The session workspace and rc-troll's attachment store are always
            // allowed. Anything else must be named here.
            extra_roots: Vec::new(),
        }
    }
}
/// A named way to start an agent. `runtime` selects its rules, hooks and
/// transcripts. `command` runs an executable on PATH; `function` runs a shell
/// function from the login shell. Set exactly one of the two.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StarterConfig {
    pub name: String,
    /// The label in the New Session dialog. Empty uses `name`.
    pub label: String,
    pub runtime: String,
    pub command: String,
    pub function: String,
    pub shell: String,
    pub args: Vec<String>,
    /// Machine names where the dialog offers this starter. Empty means every
    /// machine. A name with no matching machine is ignored.
    pub hosts: Vec<String>,
}
impl Default for StarterConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            label: String::new(),
            runtime: String::new(),
            command: String::new(),
            function: String::new(),
            shell: "zsh".into(),
            args: Vec::new(),
            hosts: Vec::new(),
        }
    }
}
impl StarterConfig {
    pub fn available_on(&self, host: &str) -> bool {
        self.hosts.is_empty() || self.hosts.iter().any(|name| name == host)
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RemoteConfig {
    #[serde(skip)]
    pub infer_claude_profiles: bool,
    #[serde(skip)]
    pub infer_codex_home: bool,
    #[serde(skip)]
    pub shorthand: bool,
    pub event_host: Option<String>,
    pub route: Option<Route>,
    pub name: String,
    pub ssh: String,
    pub claude_bin: String,
    pub claude_config_dir: String,
    pub codex_home: String,
    pub codex_bin: String,
    pub tmux_bin: String,
    pub state_dir: String,
}
impl Default for RemoteConfig {
    fn default() -> Self {
        Self {
            infer_claude_profiles: true,
            infer_codex_home: true,
            shorthand: false,
            event_host: None,
            route: None,
            name: String::new(),
            ssh: String::new(),
            claude_bin: "claude".into(),
            claude_config_dir: "~/.claude".into(),
            codex_home: "~/.codex".into(),
            codex_bin: "codex".into(),
            tmux_bin: "tmux".into(),
            state_dir: "~/.local/state/rc-troll".into(),
        }
    }
}

fn expand(path: &Path) -> Result<PathBuf, String> {
    let text = path
        .to_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("empty or invalid path")?;
    Ok(shellexpand::full(text)
        .map_err(|e| e.to_string())?
        .as_ref()
        .into())
}
impl Default for Config {
    fn default() -> Self {
        Self {
            blank_source: false,
            missing_source: false,
            version: version(),
            routes: BTreeMap::new(),
            server: ServerConfig::default(),
            agents: AgentsConfig::default(),
            connect: ConnectConfig::default(),
            safety: SafetyConfig::default(),
            agent_messages: AgentMessagesConfig::default(),
            usage: UsageConfig::default(),
            remote: Vec::new(),
            starter: Vec::new(),
        }
    }
}
pub fn default_path() -> Result<PathBuf, String> {
    Ok(
        PathBuf::from(env::var_os("HOME").ok_or("missing home directory")?)
            .join(".config/remote-come-troll/config.toml"),
    )
}
/// Materialize the implicit defaults only when the user asks to edit them.
pub fn editable_default_path() -> Result<PathBuf, String> {
    let path = default_path()?;
    if !path.try_exists().map_err(|e| e.to_string())? {
        let parent = path.parent().ok_or("invalid configuration path")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        use std::io::Write;
        temp.write_all(b"version = 1\n# Uncomment to connect to an SSH host from ~/.ssh/config.\n# remotes = [\"office\"]\n")
            .map_err(|e| e.to_string())?;
        if let Err(error) = temp.persist_noclobber(&path)
            && error.error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error.to_string());
        }
    }
    Ok(path)
}

fn valid_starter_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !matches!(name, "claude" | "codex" | "pi")
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn valid_starter_function(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn valid_host(name: &str) -> bool {
    !name.trim().is_empty()
        && !matches!(name, "." | "..")
        && !name.contains(['/', '\0'])
        && !name.chars().any(char::is_control)
}
impl Config {
    pub fn routes(&self) -> BTreeMap<String, Route> {
        let mut routes = self.routes.clone();
        for remote in &self.remote {
            if remote.route.is_some() || remote.shorthand {
                routes.insert(
                    remote.event_host.as_deref().unwrap_or(&remote.name).into(),
                    remote.menu_route(),
                );
            }
        }
        routes
    }
    pub fn load(path: Option<&Path>) -> Result<Self, String> {
        Self::load_with(path, None, &[])
    }
    pub fn load_with(
        path: Option<&Path>,
        port: Option<u16>,
        profile_dirs: &[PathBuf],
    ) -> Result<Self, String> {
        let explicit = path.is_some();
        let path = match path {
            Some(p) => p.to_owned(),
            None => default_path()?,
        };
        let config: Self = match fs::read_to_string(&path) {
            Ok(text) => {
                let blank = text.trim().is_empty();
                let config = compact::decode(migration::parse_document(&text, &path)?)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                check_unique_remote_names(&config, &path)?;
                Self {
                    blank_source: blank,
                    ..config
                }
            }
            Err(e) if !explicit && e.kind() == io::ErrorKind::NotFound => Self {
                blank_source: true,
                missing_source: true,
                ..Self::default()
            },
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        config.resolve(port, profile_dirs)
    }
    fn resolve(mut self, port: Option<u16>, profile_dirs: &[PathBuf]) -> Result<Self, String> {
        let c = &mut self;
        if c.version != version() {
            return Err(format!("unsupported configuration version {}", c.version));
        }
        if !matches!(c.server.host.as_str(), "localhost" | "127.0.0.1" | "::1") {
            return Err("server.host must be loopback".into());
        }
        if c.server.port == 0
            || port == Some(0)
            || c.connect.port.is_some_and(|p| p != c.server.port)
        {
            return Err("invalid server or forwarding port".into());
        }
        c.server.port = port.unwrap_or(c.server.port);
        c.connect.port = Some(c.server.port);
        c.connect.pipe_identity = expand(&c.connect.pipe_identity)?;
        if !c.connect.pipe_path.is_empty() {
            c.connect.pipe_path = expand(Path::new(&c.connect.pipe_path))?
                .to_string_lossy()
                .into_owned();
        }
        c.agents.claude_config_dirs.extend_from_slice(profile_dirs);
        let mut seen = HashSet::new();
        c.agents.claude_config_dirs = c
            .agents
            .claude_config_dirs
            .iter()
            .map(|p| expand(p))
            .collect::<Result<Vec<_>, _>>()?;
        c.agents
            .claude_config_dirs
            .retain(|p| seen.insert(p.clone()));
        c.agents.codex_home = expand(&c.agents.codex_home)?;
        c.agents.state_dir = expand(&c.agents.state_dir)?;
        // A repeated remote name is refused by check_unique_remote_names, which the
        // editor does not run on open. Here the name check would block the fix.
        for r in &c.remote {
            if [
                &r.name,
                &r.ssh,
                &r.claude_bin,
                &r.claude_config_dir,
                &r.codex_home,
                &r.codex_bin,
                &r.tmux_bin,
                &r.state_dir,
            ]
            .iter()
            .any(|s| s.trim().is_empty())
                || r.ssh.starts_with('-')
            {
                return Err("invalid remote name, target or executable".into());
            }
        }
        if c.agents.claude_bin.trim().is_empty()
            || std::time::Duration::try_from_secs_f64(c.agents.discovery_ttl).is_err()
            || c.agents.discovery_ttl < 0.1
            || std::time::Duration::try_from_secs_f64(c.agents.transcript_idle_interval).is_err()
            || c.agents.transcript_idle_interval < 0.5
        {
            return Err("invalid agent discovery settings".into());
        }
        for starter in &mut c.starter {
            starter.name = starter.name.trim().to_owned();
            starter.label = starter.label.trim().to_owned();
            starter.runtime = starter.runtime.trim().to_owned();
            starter.command = starter.command.trim().to_owned();
            starter.function = starter.function.trim().to_owned();
            starter.shell = starter.shell.trim().to_owned();
            starter.hosts = starter
                .hosts
                .iter()
                .map(|host| host.trim().to_owned())
                .collect();
            let mut seen_hosts = HashSet::new();
            starter.hosts.retain(|host| seen_hosts.insert(host.clone()));
            if starter.shell.is_empty() && !starter.function.is_empty() {
                starter.shell = "zsh".into();
            }
        }
        let mut starter_names = HashSet::new();
        for starter in &c.starter {
            let has_command = !starter.command.is_empty();
            let has_function = !starter.function.is_empty();
            if !valid_starter_name(&starter.name)
                || !matches!(starter.runtime.as_str(), "claude" | "codex" | "pi")
                || !starter_names.insert(starter.name.clone())
                || has_command == has_function
                || (has_function && !valid_starter_function(&starter.function))
                || (has_function && starter.shell.is_empty())
                || starter
                    .args
                    .iter()
                    .any(|a| a.contains(['\0', '\n', '\r']) || a.len() > 4096)
                || [&starter.command, &starter.function, &starter.shell]
                    .iter()
                    .any(|text| text.contains(['\0', '\n', '\r']))
                || starter.hosts.iter().any(|host| !valid_host(host))
            {
                return Err("invalid starter preset".into());
            }
        }
        if !(1..=1_000_000).contains(&c.safety.max_message_bytes)
            || !(1..=5_000_000).contains(&c.safety.max_file_bytes)
            || !(1..=20_000_000).contains(&c.safety.max_image_bytes)
        {
            return Err("invalid safety limits".into());
        }
        if c.safety
            .prompt_markers
            .iter()
            .chain(&c.safety.extra_roots)
            .any(|s| s.trim().is_empty())
        {
            return Err("empty safety marker or root".into());
        }
        let mut tracked = HashSet::new();
        if !c.usage.providers.iter().all(|p| tracked.insert(*p)) {
            return Err("usage.providers names a provider twice".into());
        }
        let mut machines = HashSet::new();
        if !c.usage.machines.iter().all(|m| machines.insert(m.as_str())) {
            return Err("usage.machines names a machine twice".into());
        }
        for m in &mut c.safety.prompt_markers {
            *m = m.to_lowercase()
        }
        for p in &mut c.safety.extra_roots {
            *p = expand(Path::new(p))?.to_string_lossy().into_owned()
        }
        let mut route_hosts: HashSet<String> = c.routes.keys().cloned().collect();
        for remote in &c.remote {
            let event_host = remote.event_host.as_deref().unwrap_or(&remote.name);
            if !valid_host(event_host) {
                return Err(format!("invalid event hostname on {}", remote.name));
            }
            if (remote.route.is_some() || remote.shorthand)
                && !route_hosts.insert(event_host.into())
            {
                return Err(format!("duplicate navigation route: {event_host}"));
            }
        }
        for (host, route) in c.routes() {
            if !valid_host(&host) {
                return Err("invalid route hostname".into());
            }
            for argv in [&route.events, &route.tmux, &route.attach] {
                if argv
                    .first()
                    .is_some_and(|program| program.trim().is_empty())
                    || argv.iter().any(|arg| arg.contains('\0'))
                {
                    return Err(format!("invalid route command on {host}"));
                }
            }
        }
        Ok(self)
    }
}

mod editor;
pub use editor::{Edit, Editor, valid_alias};

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(name: &str, runtime: &str) -> StarterConfig {
        StarterConfig {
            name: name.into(),
            runtime: runtime.into(),
            function: name.into(),
            args: vec!["--yes".into()],
            ..StarterConfig::default()
        }
    }

    #[test]
    fn starter_presets_accept_one_command_or_function() {
        let config = Config {
            starter: vec![
                preset("codex-avery", "codex"),
                StarterConfig {
                    name: "claude-ollama".into(),
                    label: "Claude Code (Ollama)".into(),
                    runtime: "claude".into(),
                    command: "claude-ollama".into(),
                    ..StarterConfig::default()
                },
            ],
            ..Config::default()
        };
        let resolved = config.resolve(None, &[]).unwrap();
        assert_eq!(resolved.starter.len(), 2);
        assert_eq!(resolved.starter[0].shell, "zsh");
        assert_eq!(resolved.starter[1].label, "Claude Code (Ollama)");
    }

    #[test]
    fn starter_hosts_are_trimmed_and_unique() {
        let config = Config {
            starter: vec![StarterConfig {
                hosts: vec![" Local ".into(), "Local".into(), "office".into()],
                ..preset("codex-avery", "codex")
            }],
            ..Config::default()
        };
        let resolved = config.resolve(None, &[]).unwrap();
        let starter = &resolved.starter[0];
        assert_eq!(starter.hosts, ["Local", "office"]);
        assert!(starter.available_on("Local"));
        assert!(starter.available_on("office"));
        assert!(!starter.available_on("other"));
        assert!(preset("all", "codex").available_on("other"));
    }

    #[test]
    fn starter_presets_refuse_ambiguous_or_reserved_entries() {
        let invalid = [
            preset("claude", "claude"),
            preset("bad name", "codex"),
            preset("codex-avery", "other"),
            StarterConfig {
                name: "both".into(),
                runtime: "codex".into(),
                command: "codex".into(),
                function: "codex".into(),
                ..StarterConfig::default()
            },
            StarterConfig {
                name: "empty".into(),
                runtime: "codex".into(),
                ..StarterConfig::default()
            },
            StarterConfig {
                hosts: vec!["bad/host".into()],
                ..preset("bad-host", "codex")
            },
            StarterConfig {
                hosts: vec![" ".into()],
                ..preset("blank-host", "codex")
            },
        ];
        for starter in invalid {
            let config = Config {
                starter: vec![starter],
                ..Config::default()
            };
            assert!(config.resolve(None, &[]).is_err());
        }
        let duplicate = Config {
            starter: vec![preset("same", "codex"), preset("same", "claude")],
            ..Config::default()
        };
        assert!(duplicate.resolve(None, &[]).is_err());
    }
}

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
    #[serde(default = "version")]
    pub version: u32,
    #[serde(default)]
    pub routes: BTreeMap<String, Route>,
    pub server: ServerConfig,
    pub agents: AgentsConfig,
    pub connect: ConnectConfig,
    pub safety: SafetyConfig,
    pub remote: Vec<RemoteConfig>,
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
    pub agentstat_dir: PathBuf,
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
            agentstat_dir: "~/.local/state/agent-stat".into(),
            discovery_ttl: 10.,
            transcript_idle_interval: 3.,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConnectConfig {
    pub enabled: bool,
    pub transport: String,
    pub port: Option<u16>,
    pub tailcat_path: String,
    pub pipe_path: String,
    pub pipe_identity: PathBuf,
    pub key_path: PathBuf,
    pub allow: Vec<String>,
    pub fixed_region: bool,
}
impl Default for ConnectConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            transport: "tailcat".into(),
            port: None,
            tailcat_path: String::new(),
            pipe_path: String::new(),
            pipe_identity: "~/.config/remote-come-troll/dumbpipe.identity".into(),
            key_path: "~/.config/remote-come-troll/rust-preview/tailcat.private.json".into(),
            allow: Vec::new(),
            fixed_region: true,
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
            extra_roots: vec!["/tmp".into()],
        }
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
    pub agentstat_dir: String,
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
            agentstat_dir: "~/.local/state/agent-stat".into(),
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
            version: version(),
            routes: BTreeMap::new(),
            server: ServerConfig::default(),
            agents: AgentsConfig::default(),
            connect: ConnectConfig::default(),
            safety: SafetyConfig::default(),
            remote: Vec::new(),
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
        Self::load_with(path, None, None, &[])
    }
    pub fn load_with(
        path: Option<&Path>,
        port: Option<u16>,
        connect_key: Option<&Path>,
        profile_dirs: &[PathBuf],
    ) -> Result<Self, String> {
        let explicit = path.is_some();
        let path = match path {
            Some(p) => p.to_owned(),
            None => default_path()?,
        };
        let config: Self = match fs::read_to_string(&path) {
            Ok(text) => compact::decode(migration::parse_document(&text, &path)?)
                .map_err(|e| format!("{}: {e}", path.display()))?,
            Err(e) if !explicit && e.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        config.resolve(port, connect_key, profile_dirs)
    }
    fn resolve(
        mut self,
        port: Option<u16>,
        connect_key: Option<&Path>,
        profile_dirs: &[PathBuf],
    ) -> Result<Self, String> {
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
        if !matches!(c.connect.transport.as_str(), "tailcat" | "dumbpipe") {
            return Err("connect.transport must be tailcat or dumbpipe".into());
        }
        c.server.port = port.unwrap_or(c.server.port);
        c.connect.port = Some(c.server.port);
        c.connect.key_path = expand(connect_key.unwrap_or(&c.connect.key_path))?;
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
        c.agents.agentstat_dir = expand(&c.agents.agentstat_dir)?;
        let mut names = HashSet::new();
        for r in &c.remote {
            if [
                &r.name,
                &r.ssh,
                &r.claude_bin,
                &r.claude_config_dir,
                &r.codex_home,
                &r.codex_bin,
                &r.tmux_bin,
                &r.agentstat_dir,
            ]
            .iter()
            .any(|s| s.trim().is_empty())
                || r.ssh.starts_with('-')
                || !names.insert(&r.name)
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

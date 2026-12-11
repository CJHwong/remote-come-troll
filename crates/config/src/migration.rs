//! Preview and atomically apply a local migration. Key contents are never read.
use super::{Config, Route, compact, default_path, valid_host};
use serde_json::Value as Json;
use std::{
    collections::BTreeMap,
    env,
    fs::{self, DirBuilder, File},
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};
use toml::{Table, Value};

fn routes_json(bytes: &[u8]) -> Result<BTreeMap<String, Route>, String> {
    let entries: BTreeMap<String, Json> =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid routes JSON: {e}"))?;
    let mut parsed = BTreeMap::new();
    for (host, mut value) in entries {
        if host == "_" && value.is_array() {
            continue;
        }
        if !valid_host(&host) {
            return Err("invalid route hostname".into());
        }
        if let Some(fields) = value.as_object_mut() {
            fields.retain(|_, v| !v.is_null());
        }
        let route =
            serde_json::from_value(value).map_err(|e| format!("invalid route for {host}: {e}"))?;
        parsed.insert(host, route);
    }
    Ok(parsed)
}
pub fn read_legacy_routes(path: &Path) -> Result<BTreeMap<String, Route>, String> {
    routes_json(&fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?)
}

#[derive(Clone)]
struct Input {
    path: PathBuf,
    bytes: Option<Vec<u8>>,
}
impl Input {
    fn read(path: PathBuf, required: bool) -> Result<Self, String> {
        let bytes = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(e) if !required && e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Self { path, bytes })
    }
    fn recheck(&self) -> Result<(), String> {
        let current = Self::read(self.path.clone(), false)?;
        if current.bytes != self.bytes {
            return Err(format!(
                "{} changed after preview. Preview the migration again.",
                self.path.display()
            ));
        }
        Ok(())
    }
    fn table(&self) -> Result<Table, String> {
        let Some(bytes) = &self.bytes else {
            return Ok(Table::new());
        };
        let text = std::str::from_utf8(bytes)
            .map_err(|_| format!("{} is not UTF-8", self.path.display()))?;
        let mut t = parse_document(text, &self.path)?;
        compact::normalize_for_merge(&mut t)?;
        Ok(t)
    }
}

pub(super) fn parse_document(text: &str, path: &Path) -> Result<Table, String> {
    let mut table: Table =
        toml::from_str(text).map_err(|e| format!("{}: {}", path.display(), e.message()))?;
    if !table.contains_key("version") && !table.contains_key("remotes") {
        // The prior Rust server inserted rust-preview beside the configured key. Record its
        // effective path explicitly, including for a legacy server with no [connect] section.
        let connect = table
            .entry("connect")
            .or_insert(Value::Table(Table::new()))
            .as_table_mut()
            .ok_or("invalid [connect] table")?;
        let key = connect
            .get("key_path")
            .map(|v| v.as_str().ok_or("invalid connect.key_path"))
            .transpose()?
            .unwrap_or("~/.config/remote-come-troll/tailcat.private.json");
        let path = Path::new(key);
        let resolved = path
            .parent()
            .ok_or("invalid connect.key_path")?
            .join("rust-preview")
            .join(path.file_name().ok_or("invalid connect.key_path")?);
        connect.insert(
            "key_path".into(),
            Value::String(resolved.to_str().ok_or("invalid connect.key_path")?.into()),
        );
    }
    Ok(table)
}

pub struct Migration {
    destination: Input,
    inputs: Vec<Input>,
    changes: Vec<String>,
    conflicts: Vec<String>,
    output: Option<String>,
}
impl Migration {
    /// Destination and sources can be specified explicitly for service installations.
    /// The historical server searched its working directory before the user config.
    pub fn discover(
        destination: Option<&Path>,
        server: Option<&Path>,
        routes: Option<&Path>,
    ) -> Result<Self, String> {
        let destination = match destination {
            Some(p) => p.into(),
            None => default_path()?,
        };
        let cwd = env::current_dir().map_err(|e| e.to_string())?;
        let server_path = server
            .map(PathBuf::from)
            .unwrap_or_else(|| cwd.join("rc-troll.toml"));
        let routes_path = if let Some(path) = routes {
            path.to_owned()
        } else {
            match env::var("AGENT_STAT_ROUTES").ok().filter(|p| !p.is_empty()) {
                Some(path) => super::expand(Path::new(&path))?,
                None => PathBuf::from(env::var_os("HOME").ok_or("missing home directory")?)
                    .join(".config/agent-stat/routes.json"),
            }
        };
        let dest = Input::read(destination, false)?;
        let server = Input::read(server_path, server.is_some())?;
        let routes = Input::read(routes_path, routes.is_some())?;
        let mut combined = Value::Table(dest.table()?);
        let mut conflicts = Vec::new();
        let mut changes = Vec::new();
        if server.bytes.is_some() {
            merge(
                &mut combined,
                Value::Table(server.table()?),
                "",
                &mut conflicts,
            );
            changes.push(format!("Server settings from {}", server.path.display()));
        }
        let Value::Table(combined) = combined else {
            return Err("invalid configuration".into());
        };
        let mut config = compact::decode(combined)?;
        if let Some(bytes) = &routes.bytes {
            let legacy = routes_json(bytes)?;
            changes.push(format!(
                "{} navigation route(s) from {}",
                legacy.len(),
                routes.path.display()
            ));
            import_routes(&mut config, legacy, &mut conflicts);
        }
        let resolved = config.clone().resolve(None, None, &[])?;
        changes.push(format!(
            "Identity file: {}",
            resolved.connect.key_path.display()
        ));
        for remote in &config.remote {
            if remote.route.is_some() {
                changes.push(format!(
                    "Remote {} uses event host {}",
                    remote.name,
                    remote.event_host.as_deref().unwrap_or(&remote.name)
                ));
            }
        }
        for host in config.routes.keys() {
            changes.push(format!("Independent route: {host}"));
        }
        let output = if conflicts.is_empty() {
            // Preserve the original bytes and comments if the destination already represents the result.
            let existing = dest
                .bytes
                .as_ref()
                .and_then(|b| std::str::from_utf8(b).ok())
                .and_then(|s| toml::from_str::<Table>(s).ok());
            let compact = compact::encode(&config)?;
            let same = existing.as_ref() == Some(&compact);
            if same {
                None
            } else {
                Some(toml::to_string_pretty(&compact).map_err(|e| e.to_string())?)
            }
        } else {
            None
        };
        Ok(Self {
            destination: dest,
            inputs: vec![server, routes],
            changes,
            conflicts,
            output,
        })
    }

    pub fn summary(&self) -> String {
        let mut lines = vec![format!("Config: {}", self.destination.path.display())];
        lines.extend(self.changes.iter().cloned());
        if self.conflicts.is_empty() {
            lines.push(
                if self.output.is_some() {
                    "Ready to write the unified config."
                } else {
                    "Already up to date."
                }
                .into(),
            );
        } else {
            for conflict in &self.conflicts {
                lines.push(format!("Conflict: {conflict}"));
            }
            lines.push("Resolve the conflicting settings before applying.".into());
        }
        lines.join("\n")
    }
    pub fn conflicts(&self) -> &[String] {
        &self.conflicts
    }
    pub fn apply(&self) -> Result<(), String> {
        if !self.conflicts.is_empty() {
            return Err(format!(
                "configuration conflicts: {}",
                self.conflicts.join(", ")
            ));
        }
        self.destination.recheck()?;
        for input in &self.inputs {
            input.recheck()?;
        }
        let Some(text) = &self.output else {
            return Ok(());
        };
        let dest = &self.destination.path;
        if fs::symlink_metadata(dest).is_ok_and(|m| m.is_symlink()) {
            return Err(format!(
                "{} is a symlink. Specify its target as the destination.",
                dest.display()
            ));
        }
        let parent = dest
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(|e| e.to_string())?;
        let directory = File::open(parent).map_err(|e| e.to_string())?;
        directory.lock().map_err(|e| e.to_string())?;
        self.destination.recheck()?;
        for input in &self.inputs {
            input.recheck()?;
        }
        let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        temp.write_all(text.as_bytes())
            .and_then(|_| temp.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        if self.destination.bytes.is_none() {
            temp.persist_noclobber(dest)
        } else {
            temp.persist(dest)
        }
        .map_err(|e| e.to_string())?;
        directory.sync_all().map_err(|e| e.to_string())
    }
}

fn merge(current: &mut Value, incoming: Value, field: &str, conflicts: &mut Vec<String>) {
    if *current == incoming {
        return;
    }
    match (current, incoming) {
        (Value::Table(here), Value::Table(other)) => {
            for (name, value) in other {
                let label = if field.is_empty() {
                    name.clone()
                } else {
                    format!("{field}.{name}")
                };
                if let Some(before) = here.get_mut(&name) {
                    merge(before, value, &label, conflicts);
                } else {
                    here.insert(name, value);
                }
            }
        }
        (Value::Array(here), Value::Array(other)) if field == "remote" => {
            for entry in other {
                let name = entry
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if let Some(before) = here
                    .iter_mut()
                    .find(|item| item.get("name").and_then(Value::as_str) == Some(&name))
                {
                    merge(before, entry, &format!("remote.{name}"), conflicts);
                } else {
                    here.push(entry);
                }
            }
        }
        _ => conflicts.push(field.to_owned()),
    }
}

/// Return the literal SSH destination only for an unambiguous ssh argv.
/// Routes using a wrapper or unfamiliar syntax stay as independent routes.
fn ssh_target(argv: &[String]) -> Option<&str> {
    let (program, options) = argv.split_first()?;
    if Path::new(program).file_name()? != "ssh" {
        return None;
    }
    let mut iter = options.iter();
    while let Some(arg) = iter.next() {
        if arg == "--" {
            return iter.next().map(String::as_str);
        }
        if !arg.starts_with('-') {
            return Some(arg);
        }
        if arg.len() == 2 && "BbcDEeFIiJLlmOoPpQRSWw".contains(&arg[1..]) {
            iter.next()?;
        }
    }
    None
}

fn unique_ssh_target(route: &Route) -> Option<&str> {
    let mut targets = [&route.events, &route.tmux]
        .into_iter()
        .filter(|argv| !argv.is_empty())
        .map(|argv| ssh_target(argv));
    let target = targets.next()??;
    targets.all(|other| other == Some(target)).then_some(target)
}

fn import_routes(
    config: &mut Config,
    legacy: BTreeMap<String, Route>,
    conflicts: &mut Vec<String>,
) {
    let known = config.routes();
    let mut host_counts = BTreeMap::new();
    for route in legacy.values() {
        if let Some(target) = unique_ssh_target(route) {
            *host_counts.entry(target.to_owned()).or_insert(0) += 1;
        }
    }
    for (host, route) in legacy {
        if let Some(existing) = known.get(&host) {
            if existing != &route {
                conflicts.push(format!("route.{host}"));
            }
            continue;
        }
        let exact: Vec<_> = config
            .remote
            .iter()
            .enumerate()
            .filter(|(_, r)| r.event_host.as_deref().unwrap_or(&r.name) == host)
            .map(|(i, _)| i)
            .collect();
        let matches: Vec<_> = if !exact.is_empty() {
            exact
        } else if let Some(target) =
            unique_ssh_target(&route).filter(|t| host_counts.get(*t) == Some(&1))
        {
            config
                .remote
                .iter()
                .enumerate()
                .filter(|(_, r)| target == r.ssh && r.event_host.is_none() && r.route.is_none())
                .map(|(i, _)| i)
                .collect()
        } else {
            vec![]
        };
        if let [i] = matches.as_slice() {
            let remote = &mut config.remote[*i];
            if remote.name != host {
                remote.event_host = Some(host);
            }
            remote.route = Some(route);
        } else {
            config.routes.insert(host, route);
        }
    }
}

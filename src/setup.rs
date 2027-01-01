//! A single inventory and deployment path for the CLI and the Settings window.
//! No checkout, agent credentials, or trust records travel over SSH.
pub(crate) mod compatibility;
mod health;
mod pi;
use clap::{Args, ValueEnum};
use rc_troll_server::{local_path, local_program};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const ID: &str = "remote-come-troll@rc-troll";
/// The agents that report through the recorder.
const AGENTS: [&str; 3] = ["claude", "codex", "pi"];
const OLD: &str = "remote-come-troll@agents";
const PLUGIN: &str = "plugins/remote-come-troll/";
macro_rules! asset {
    ($path:literal) => {
        ($path, include_bytes!(concat!("../", $path)).as_slice())
    };
}
const ASSETS: &[(&str, &[u8])] = &[
    asset!("plugins/remote-come-troll/README.md"),
    asset!("plugins/remote-come-troll/.claude-plugin/icon.png"),
    asset!("plugins/remote-come-troll/.claude-plugin/plugin.json"),
    asset!("plugins/remote-come-troll/hooks/hooks.json"),
    asset!("plugins/remote-come-troll/package.json"),
    asset!("plugins/remote-come-troll/pi/recorder.ts"),
    asset!("plugins/remote-come-troll/skills/ask-another-agent/SKILL.md"),
    asset!(".claude-plugin/marketplace.json"),
];

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Component {
    Runtime,
    /// Update the recorder, marketplace and any installed sidebar together.
    Update,
    /// Restore verified compatibility files and repair installed components.
    Repair,
    Claude,
    Codex,
    Pi,
    Tmux,
}
#[derive(Args)]
pub struct Options {
    /// SSH host alias. The target must support this executable.
    #[arg(long)]
    remote: Option<String>,
    /// Runtime installs the recorder, marketplace and SSH stream helper only.
    #[arg(long, value_enum, default_value = "runtime")]
    component: Component,
    /// Permit installation or repair. Without this flag only inspect.
    #[arg(long)]
    apply: bool,
    /// Migrate an older marketplace registration after installing its replacement.
    #[arg(long, requires = "apply")]
    migrate: bool,
    #[arg(long)]
    json: bool,
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn deploy(to: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    let dir = to.parent().ok_or("Invalid installation path")?;
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir)
        .map_err(err)?;
    let mut f = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
    f.write_all(bytes).map_err(err)?;
    f.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))
        .map_err(err)?;
    f.persist(to).map_err(|e| err(e.error))?;
    Ok(())
}

// Capture output in a private file. A verbose CLI cannot fill a pipe and block
// before the deadline, and unfiltered profile data never reaches the UI.
fn output(c: &mut Command, seconds: u64) -> Result<String, String> {
    let mut out = tempfile::tempfile().map_err(err)?;
    let mut child = c
        .stdout(out.try_clone().map_err(err)?)
        .stderr(Stdio::null())
        .spawn()
        .map_err(err)?;
    let until = Instant::now() + Duration::from_secs(seconds);
    loop {
        if let Some(exit) = child.try_wait().map_err(err)? {
            if !exit.success() {
                return Err(format!(
                    "{} exited with {exit}",
                    c.get_program().to_string_lossy()
                ));
            }
            break;
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Timed out waiting for the machine or agent CLI".into());
        }
        thread::sleep(Duration::from_millis(40));
    }
    out.rewind().map_err(err)?;
    let mut s = String::new();
    out.take(8 * 1024 * 1024)
        .read_to_string(&mut s)
        .map_err(err)?;
    Ok(s)
}
fn remote(opts: &Options, host: &str) -> Result<Value, String> {
    if !rc_troll_config::valid_alias(host) {
        return Err("Invalid SSH alias".into());
    }
    let executable = env::current_exe().map_err(err)?;
    let digest = Sha256::digest(fs::read(&executable).map_err(err)?)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    // A routine status check should send only its command when the remote
    // already has our exact signed build. Older hosts still get a temporary copy.
    if !opts.apply {
        let probe = format!(
            r#"f="$HOME/.local/state/rc-troll/bin/rc-troll"
if [ -x "$f" ] && [ "$(shasum -a 256 "$f" | cut -d ' ' -f 1)" = "{digest}" ]; then
    "$f" setup --json || exit 0
else
    echo 'upload-required'
fi"#
        );
        let answer = ssh(host, &probe, Stdio::null())?;
        if answer.lines().last() != Some("upload-required") {
            return machine_report(&answer);
        }
    }
    let file = fs::File::open(executable).map_err(err)?;
    let component = opts.component.to_possible_value().unwrap();
    // Interpolated values are a digest and literal flags from the enum.
    let script = format!(
        r#"set -eu
umask 077
f=$(mktemp)
trap 'rm -f "$f"' EXIT
cat > "$f"
test "$(shasum -a 256 "$f" | cut -d ' ' -f 1)" = "{digest}"
chmod 700 "$f"
"$f" setup --json --component {} {} {} || exit 0"#,
        component.get_name(),
        if opts.apply { "--apply" } else { "" },
        if opts.migrate { "--migrate" } else { "" }
    );
    machine_report(&ssh(host, &script, file.into())?)
}

fn ssh(host: &str, script: &str, input: Stdio) -> Result<String, String> {
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "ConnectTimeout=6",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ServerAliveCountMax=2",
        host,
        script,
    ])
    .stdin(input);
    output(&mut cmd, 150)
        .map_err(|e| format!("{host} · Check SSH access and CPU compatibility. {e}"))
}
fn machine_report(s: &str) -> Result<Value, String> {
    let v: Value = serde_json::from_str(s.lines().last().unwrap_or_default())
        .map_err(|_| "Invalid machine response")?;
    if let Some(e) = v["error"].as_str() {
        return Err(e.into());
    }
    Ok(v)
}
fn paths(home: &Path, agent: &str) -> Vec<PathBuf> {
    let prefix = format!(".{agent}");
    let mut paths = vec![home.join(&prefix)];
    for dir in fs::read_dir(home).into_iter().flatten().flatten() {
        if dir
            .file_name()
            .to_string_lossy()
            .strip_prefix(&format!("{prefix}-"))
            .is_some_and(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                    && !s.contains("backup")
            })
            && dir
                .path()
                .join(if agent == "codex" {
                    "config.toml"
                } else {
                    "settings.json"
                })
                .is_file()
        {
            paths.push(dir.path())
        }
    }
    paths.sort();
    let mut seen = std::collections::HashSet::new();
    paths.retain(|p| seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone())));
    paths
}
fn cli(bin: &Path, profile: &Path, agent: &str, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new(bin);
    c.current_dir(profile.parent().unwrap())
        .env("PATH", local_path())
        .env(
            if agent == "claude" {
                "CLAUDE_CONFIG_DIR"
            } else {
                "CODEX_HOME"
            },
            profile,
        )
        .args(args)
        .stdin(Stdio::null());
    output(&mut c, 20).map_err(|e| {
        format!(
            "{} · {} · {e}",
            profile.file_name().unwrap().to_string_lossy(),
            args[..args.len().min(2)].join(" ")
        )
    })
}
fn registration(bin: &Path, profile: &Path, agent: &str) -> Result<Value, String> {
    let mut v = json!({"profile":profile.file_name().unwrap().to_string_lossy(),"enabled":false,"version":null,"legacy":null});
    let hooks = profile.join(if agent == "claude" {
        "settings.json"
    } else {
        "hooks.json"
    });
    let settings = fs::read(&hooks)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .unwrap_or_default();
    v["direct"] = json!(
        settings["hooks"]
            .as_object()
            .into_iter()
            .flat_map(|events| events.values())
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|group| group["hooks"].as_array())
            .flatten()
            .filter_map(|handler| handler["command"].as_str())
            .any(|cmd| cmd.contains("agent-stat-hook.sh")
                || cmd.contains("rc-troll-hook.sh")
                || cmd.contains("rc-troll-managed-hook"))
    );
    if !profile.is_dir() {
        return Ok(v);
    }
    if agent == "claude" {
        let list: Vec<Value> =
            serde_json::from_str(&cli(bin, profile, agent, &["plugin", "list", "--json"])?)
                .map_err(|_| "Cannot read Claude plugin list")?;
        for row in &list {
            let id = row["id"].as_str().unwrap_or_default();
            if matches!(id, OLD | "remote-come-troll@skills-dir") && row["enabled"] == true {
                v["legacy"] = json!(id)
            }
            if id == ID || (id.starts_with("remote-come-troll@") && v["version"].is_null()) {
                v["enabled"] = row["enabled"].clone();
                v["version"] = row.get("folderVersion").unwrap_or(&row["version"]).clone();
                let src = row["readFromFolder"]
                    .as_str()
                    .or(row["installPath"].as_str())
                    .unwrap_or_default();
                v["cacheMissing"] = json!(
                    id == ID
                        && row["enabled"] == true
                        && (src.is_empty() || !Path::new(src).join("hooks/hooks.json").is_file())
                );
                v["current"] =
                    json!(id == ID && !src.is_empty() && matching_plugin(Path::new(src)));
            }
        }
    } else {
        let file = profile.join("config.toml");
        let config: toml::Table = if file.exists() {
            fs::read_to_string(file)
                .map_err(err)?
                .parse()
                .map_err(|_| "Cannot parse Codex configuration")?
        } else {
            Default::default()
        };
        let plugins = config.get("plugins");
        for id in [OLD, ID] {
            let Some(plugin) = plugins.and_then(|p| p.get(id)) else {
                continue;
            };
            let enabled = plugin
                .get("enabled")
                .and_then(|x| x.as_bool())
                .unwrap_or(false);
            if id == OLD && enabled {
                v["legacy"] = json!(id)
            }
            if id == OLD && !enabled {
                continue;
            }
            let marketplace = id.split_once('@').unwrap().1;
            let list: Value = serde_json::from_str(&cli(
                bin,
                profile,
                agent,
                &["plugin", "list", "--marketplace", marketplace, "--json"],
            )?)
            .map_err(|_| "Cannot read Codex plugin list")?;
            let row = list["installed"]
                .as_array()
                .and_then(|l| l.iter().find(|item| item["pluginId"] == id));
            let version = row.and_then(|r| r["version"].as_str()).unwrap_or_default();
            let dir = profile
                .join("plugins/cache")
                .join(marketplace)
                .join("remote-come-troll")
                .join(version);
            v["version"] = json!(version);
            v["enabled"] = json!(enabled && row.is_some_and(|r| r["enabled"] == true));
            v["cacheMissing"] = json!(
                id == ID
                    && enabled
                    && (version.is_empty() || !dir.join("hooks/hooks.json").is_file())
            );
            v["current"] = json!(id == ID && matching_plugin(&dir));
            v["plugin"] = json!(id);
        }
    }
    Ok(v)
}
/// What an agent loads from the plugin. The README and the manifest of an older build may stay,
/// because they change nothing in a session.
fn matching_plugin(root: &Path) -> bool {
    matching_files(root, &["hooks/", "skills/"])
}
fn matching_files(root: &Path, loaded: &[&str]) -> bool {
    ASSETS
        .iter()
        .filter_map(|(path, bytes)| Some((path.strip_prefix(PLUGIN)?, bytes)))
        .filter(|(name, _)| loaded.iter().any(|start| name.starts_with(start)))
        .all(|(name, bytes)| fs::read(root.join(name)).is_ok_and(|found| found == **bytes))
}
fn retire_managed(profile: &Path, state: &Path) -> Result<(), String> {
    let file = profile.join("settings.json").canonicalize().map_err(err)?;
    let original = fs::read(&file).map_err(err)?;
    let mut doc: Value =
        serde_json::from_slice(&original).map_err(|_| "Invalid Claude settings")?;
    let hooks = doc
        .get_mut("hooks")
        .and_then(Value::as_object_mut)
        .ok_or("No managed Claude hooks")?;
    let mut removed = 0;
    hooks.retain(|_, groups| {
        let Some(groups) = groups.as_array_mut() else {
            return true;
        };
        let before = groups.len();
        groups.retain_mut(|group| {
            let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let initial = handlers.len();
            handlers.retain(|h| {
                !h["command"]
                    .as_str()
                    .is_some_and(|c| c.trim_end().ends_with("# rc-troll-managed-hook"))
            });
            removed += initial - handlers.len();
            initial == 0 || !handlers.is_empty()
        });
        before == 0 || !groups.is_empty()
    });
    if removed == 0 {
        return Err("Unrecognized direct hook. Remove it manually before migrating.".into());
    }
    replace_settings(
        state,
        &file,
        &original,
        &serde_json::to_vec_pretty(&doc).map_err(err)?,
        ("claude-settings-", ".json"),
    )
}

// Codex keeps the plugin configuration it loaded when the client started.
// `plugin remove` also deletes the working directory of those live hooks.
// Disable the old registration for future clients and leave its cache intact.
fn disable_old_codex(profile: &Path, state: &Path) -> Result<(), String> {
    let file = profile.join("config.toml").canonicalize().map_err(err)?;
    let original = fs::read_to_string(&file).map_err(err)?;
    let mut doc = original
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| "Cannot parse Codex configuration")?;
    let plugins = doc.get_mut("plugins").ok_or("No Codex plugins")?;
    let enabled = |item: &toml_edit::Item| item.get("enabled").and_then(|v| v.as_bool());
    if plugins.get(ID).and_then(enabled) != Some(true) {
        return Err("The replacement Codex plugin is no longer enabled.".into());
    }
    let old = plugins
        .get_mut(OLD)
        .ok_or("Previous Codex plugin is missing")?;
    if enabled(old) != Some(true) {
        return Ok(());
    }
    let flag = old["enabled"]
        .as_value_mut()
        .ok_or("Invalid Codex plugin flag")?;
    let decor = flag.decor().clone();
    *flag = false.into();
    *flag.decor_mut() = decor;
    replace_settings(
        state,
        &file,
        original.as_bytes(),
        doc.to_string().as_bytes(),
        ("codex-config-", ".toml"),
    )
}

fn replace_settings(
    state: &Path,
    file: &Path,
    original: &[u8],
    updated: &[u8],
    (prefix, suffix): (&str, &str),
) -> Result<(), String> {
    let backups = state.join("backups");
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&backups)
        .map_err(err)?;
    let mut backup = tempfile::Builder::new()
        .prefix(prefix)
        .suffix(suffix)
        .tempfile_in(backups)
        .map_err(err)?;
    backup.write_all(original).map_err(err)?;
    backup.keep().map_err(|e| err(e.error))?;
    if fs::read(file).map_err(err)? != original {
        return Err("Settings changed. Run migration again.".into());
    }
    deploy(file, updated, 0o600)
}
// Config and plugin directories are often shared by profile symlinks.
// Inventory still checks every profile. Run the mutating CLI once per store.
fn install_targets(profiles: &[PathBuf], agent: &str) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let setting = if agent == "codex" {
        "config.toml"
    } else {
        "settings.json"
    };
    let resolved = |p: PathBuf| p.canonicalize().unwrap_or(p);
    profiles
        .iter()
        .filter(|p| seen.insert((resolved(p.join(setting)), resolved(p.join("plugins")))))
        .cloned()
        .collect()
}

// The hook events Codex registers from the plugin's hooks.json. The file lists 12 keys, but
// Codex does not register Notification or StopFailure, so 10 is the expected count.
const CODEX_HOOK_EVENTS: usize = 10;

// The Codex client must see every expected event and trust its current
// command. An absent, partial, or stale review cannot retire a working source.
fn replacement_ready(reviews: Option<(usize, usize)>) -> bool {
    matches!(reviews, Some((trusted, total)) if total == CODEX_HOOK_EVENTS && trusted == total)
}

fn install_agent(
    agent: &str,
    bin: &Path,
    profiles: &[PathBuf],
    market: &Path,
    migrate: bool,
) -> Result<(), String> {
    let profiles = install_targets(profiles, agent);
    let rows = profiles
        .iter()
        .map(|p| registration(bin, p, agent))
        .collect::<Result<Vec<_>, _>>()?;
    for row in &rows {
        if row["direct"] == true && (agent != "claude" || !migrate) {
            return Err(
                "Direct hooks found. Use Claude migration or remove old direct Codex hooks first."
                    .into(),
            );
        }
        if row["legacy"].is_string() && !migrate {
            return Err(
                "Previous plugin found. Choose Migrate to replace its registration.".into(),
            );
        }
    }
    for (profile, row) in profiles.iter().zip(rows) {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(profile)
            .map_err(err)?;
        if row["direct"] == true
            && fs::read_to_string(profile.join("settings.json")).is_ok_and(|s| {
                (s.contains("agent-stat-hook.sh") || s.contains("rc-troll-hook.sh"))
                    && !s.contains("rc-troll-managed-hook")
            })
        {
            return Err("Unrecognized direct Claude hook. Remove it first.".into());
        }
        let run = |args: &[&str]| cli(bin, profile, agent, args);
        let pending = agent == "codex"
            && row["legacy"].is_string()
            && row["current"] == true
            && row["enabled"] == true;
        if !pending {
            run(&[
                "plugin",
                "marketplace",
                "add",
                market.to_str().ok_or("Invalid marketplace path")?,
            ])?;
            if agent == "claude" {
                run(&["plugin", "install", ID, "--scope", "user"])?;
                if registration(bin, profile, agent)?["enabled"] != true {
                    run(&["plugin", "enable", ID])?;
                }
            } else {
                run(&["plugin", "add", ID])?;
            }
        }
        let now = registration(bin, profile, agent)?;
        if now["enabled"] != true || now["current"] != true {
            return Err("Plugin verification failed. Check the rc-troll marketplace source and plugin settings.".into());
        }
        if now["direct"] == true && migrate && agent == "claude" {
            retire_managed(profile, market.parent().unwrap())?;
        }
        if let Some(old) = row["legacy"].as_str().filter(|_| now["legacy"].is_string()) {
            if agent == "claude" {
                run(&["plugin", "disable", old])?;
            } else if replacement_ready(codex_reviews(bin, profile, ID)) {
                disable_old_codex(profile, market.parent().unwrap())?;
                let verified = registration(bin, profile, agent)?;
                if verified["enabled"] != true
                    || verified["current"] != true
                    || verified["legacy"].is_string()
                {
                    return Err(
                        "Could not verify the Codex migration. Check both plugin registrations."
                            .into(),
                    );
                }
            }
        }
    }
    Ok(())
}

fn last_events(state: &Path) -> Value {
    let mut events = json!({});
    let prefix = format!("{}-", rc_troll_server::hostname(state));
    let mut entries = fs::read_dir(state.join("hosts"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|d| d.path())
        .filter(|p| {
            p.extension().is_some_and(|x| x == "jsonl")
                && p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(&prefix)
        })
        .collect::<Vec<_>>();
    entries.sort();
    for path in entries.iter().rev().take(7) {
        let Ok(mut file) = fs::File::open(path) else {
            continue;
        };
        let mut data = Vec::new();
        let _ = file.seek(SeekFrom::End(-512_000));
        if file.take(512_000).read_to_end(&mut data).is_err() {
            continue;
        }
        for line in data.rsplit(|b| *b == b'\n') {
            let Ok(r) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            if let Some(a) = r["agent"].as_str()
                && AGENTS.contains(&a)
                && events[a].is_null()
                && r["ts"].is_number()
            {
                events[a] = r["ts"].clone();
                if AGENTS.iter().all(|agent| events[agent].is_number()) {
                    return events;
                }
            }
        }
    }
    events
}
// Query the actual client. A count of cached hashes can look healthy even
// when the current plugin definition has changed and every review is stale.
fn codex_reviews(bin: &Path, profile: &Path, id: &str) -> Option<(usize, usize)> {
    use std::io::{BufRead, BufReader};
    let mut child = Command::new(bin)
        .arg("app-server")
        .current_dir(profile.parent()?)
        .env("PATH", local_path())
        .env("CODEX_HOME", profile)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let mut input = child.stdin.take()?;
    let mut reader = BufReader::new(child.stdout.take()?);
    let id = id.to_owned();
    thread::spawn(move || {
        let probe = || -> Option<(usize, usize)> {
            for request in [
                json!({"method":"initialize","id":1,"params":{"clientInfo":{"name":"rc-troll","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}}),
                json!({"method":"initialized"}),
                json!({"method":"hooks/list","id":2,"params":{}}),
            ] {
                writeln!(input, "{request}").ok()?;
                if request.get("id").is_none() {
                    continue;
                }
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).ok()? == 0 {
                        return None;
                    }
                    let reply: Value = serde_json::from_str(&line).ok()?;
                    if reply["id"] != request["id"] {
                        continue;
                    }
                    if reply["id"] == 2 {
                        let hooks = reply["result"]["data"][0]["hooks"]
                            .as_array()?
                            .iter()
                            .filter(|h| h["pluginId"] == id);
                        let total = hooks.clone().count();
                        let trusted = hooks
                            .filter(|h| h["enabled"] == true && h["trustStatus"] == "trusted")
                            .count();
                        return Some((trusted, total));
                    }
                    break;
                }
            }
            None
        };
        let mut probe = probe;
        let _ = tx.send(probe());
    });
    let result = rx.recv_timeout(Duration::from_secs(6)).ok().flatten();
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn inventory(home: &Path, state: &Path, exe: &[u8]) -> Value {
    let market = state.join("marketplace");

    let mut data = json!({

        "marketplace":ASSETS.iter().all(|(path,bytes)|fs::read(market.join(path)).is_ok_and(|b|b==*bytes)),
        "version":serde_json::from_slice::<Value>(include_bytes!("../plugins/remote-come-troll/.claude-plugin/plugin.json")).unwrap()["version"],
        "events":last_events(state)
    });
    for agent in ["claude", "codex"] {
        let bin = local_program(agent);
        let mut profiles = Vec::new();

        if let Some(bin) = &bin {
            for path in paths(home, agent) {
                let mut row=registration(bin,&path,agent).unwrap_or_else(|error|json!({"error":error,"profile":path.file_name().unwrap().to_string_lossy()}));
                if agent == "codex"
                    && let Some(id) = row["plugin"].as_str()
                    && let Some((reviewed, total)) = codex_reviews(bin, &path, id)
                {
                    row["reviewed"] = json!(reviewed);
                    row["hookCount"] = json!(total);
                }
                if agent == "codex" && row["current"] == true && row["legacy"].is_string() {
                    row["migration"] = if row["enabled"] == true
                        && row["reviewed"] == CODEX_HOOK_EVENTS
                        && row["hookCount"] == CODEX_HOOK_EVENTS
                    {
                        json!("ready")
                    } else {
                        json!("awaiting-review")
                    };
                }
                profiles.push(row);
            }
        }
        data[agent] = json!({"available":bin.is_some(),"profiles":profiles});
    }
    data["pi"] = pi::report(home, &market);
    let tmux = local_program("tmux");
    let windows = tmux
        .as_ref()
        .and_then(|bin| {
            output(
                Command::new(bin).args(["list-windows", "-a", "-F", "#{window_id}"]),
                4,
            )
            .ok()
        })
        .map(|s| s.lines().count());
    let renderers = fs::read_dir(home.join(".local/state/rc-troll-tmux"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry.file_name().to_string_lossy().starts_with("shared-")
                && entry.path().extension().is_some_and(|x| x == "pid")
        })
        .filter_map(|entry| {
            fs::read_to_string(entry.path())
                .ok()?
                .trim()
                .parse::<u32>()
                .ok()
        })
        .filter(|pid| {
            output(
                Command::new("ps").args(["-p", &pid.to_string(), "-o", "command="]),
                2,
            )
            .is_ok_and(|s| s.contains("rc-troll-tmux") && s.contains("shared-serve"))
        })
        .count();
    let sidebar = home.join(".agents/tmux/rc-troll-tmux");
    data["tmux"] = json!({"available":tmux.is_some(),"installed":sidebar.is_file(),"current":health::executable(&sidebar) && fs::read(&sidebar).is_ok_and(|b|b==exe),"windows":windows,"renderers":renderers});
    health::versions(&mut data, state, exe);
    health::sessions(&mut data);
    compatibility::diagnose(home, state, &mut data);
    data
}
fn local(opts: &Options) -> Result<Value, String> {
    let home = PathBuf::from(env::var_os("HOME").ok_or("Missing HOME")?);
    let state = home.join(".local/state/rc-troll");
    let market = state.join("marketplace");
    let exe = fs::read(env::current_exe().map_err(err)?).map_err(err)?;
    let update = matches!(opts.component, Component::Update | Component::Repair);
    let sidebar = home.join(".agents/tmux/rc-troll-tmux");
    let refresh_sidebar = opts.component == Component::Tmux
        || (update
            && sidebar.is_file()
            && (opts.component == Component::Repair
                || !health::executable(&sidebar)
                || !fs::read(&sidebar).is_ok_and(|b| b == exe)));
    if opts.apply {
        if refresh_sidebar {
            local_program("tmux").ok_or("Install tmux first")?;
        }
        if opts.component != Component::Tmux {
            let path = state.join("bin/rc-troll");
            if !health::executable(&path) || !fs::read(&path).is_ok_and(|b| b == exe) {
                deploy(&path, &exe, 0o700)?;
            }
            deploy(
                &state.join("runtime.json"),
                health::receipt(&exe).to_string().as_bytes(),
                0o600,
            )?;
            for (path, bytes) in ASSETS {
                deploy(&market.join(path), bytes, 0o600)?;
            }
            if matches!(opts.component, Component::Claude | Component::Codex) {
                let agent = if opts.component == Component::Claude {
                    "claude"
                } else {
                    "codex"
                };
                let bin = local_program(agent).ok_or_else(|| format!("Install {agent} first"))?;
                install_agent(agent, &bin, &paths(&home, agent), &market, opts.migrate)?;
            }
            if opts.component == Component::Pi {
                let bin = local_program("pi").ok_or("Install pi first")?;
                pi::install(&bin, &home, &market)?;
            }
            if opts.component == Component::Repair {
                compatibility::restore(&home, &state)?;
            }
        }
        if refresh_sidebar {
            output(
                Command::new(env::current_exe().map_err(err)?)
                    .env("PATH", local_path())
                    .args([
                        "tmux",
                        "install",
                        "--shared",
                        "--apply",
                        "--reload",
                        "--restart",
                    ]),
                60,
            )?;
        }
    }
    let data = inventory(&home, &state, &exe);
    if opts.apply && (update || (opts.component == Component::Codex && opts.migrate)) {
        if update && data["updateAvailable"] == true {
            return Err("Component verification failed. Run Diagnostics again.".into());
        }
        compatibility::schedule(&home, &state, &data)?;
    }
    Ok(data)
}
pub fn run(opts: Options) -> Result<(), String> {
    let result = match &opts.remote {
        Some(host) => remote(&opts, host),
        None => local(&opts),
    };
    let data = match result {
        Ok(data) => data,
        Err(error) if opts.json => {
            println!("{}", json!({"error":error}));
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    if opts.json {
        println!("{data}");
    } else {
        println!("{}", serde_json::to_string_pretty(&data).map_err(err)?);
        if let Some(rows) = data["codex"]["profiles"].as_array()
            && rows.iter().any(|row| row["migration"].is_string())
        {
            println!(
                "Previous plugin retained. Review the new rc-troll plugin in Codex /hooks, then repeat setup --component codex --apply --migrate on this machine."
            );
        }
        if !opts.apply {
            println!(
                "Inspection only. Use setup --component runtime|update|repair|claude|codex|pi|tmux --apply to install."
            )
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retirement_requires_the_complete_review_and_shared_stores_are_updated_once() {
        assert!(replacement_ready(Some((10, 10))));
        for status in [
            None,
            Some((0, 0)),
            Some((8, 8)),
            Some((9, 10)),
            Some((10, 11)),
        ] {
            assert!(!replacement_ready(status));
        }
        let h = tempfile::tempdir().unwrap();
        let base = h.path().join(".codex");
        let alias = h.path().join(".codex-work");
        fs::create_dir_all(base.join("plugins")).unwrap();
        fs::write(base.join("config.toml"), "").unwrap();
        fs::create_dir(&alias).unwrap();
        for item in ["config.toml", "plugins"] {
            std::os::unix::fs::symlink(base.join(item), alias.join(item)).unwrap();
        }
        let all = paths(h.path(), "codex");
        assert_eq!(all.len(), 2);
        assert_eq!(install_targets(&all, "codex"), vec![base]);
    }
    #[test]
    fn codex_migration_keeps_live_hook_paths_and_changes_only_the_old_flag() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        let hook = p.join("plugins/cache/agents/remote-come-troll/0.1.0/hooks/codex.json");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "live").unwrap();
        let original = format!(
            "[plugins.\"{OLD}\"]\nenabled = true # previous\n[plugins.\"{ID}\"]\nenabled = true\n[other]\nvalue = 42\n"
        );
        let config = p.join("shared.toml");
        fs::write(&config, &original).unwrap();
        std::os::unix::fs::symlink(&config, p.join("config.toml")).unwrap();
        disable_old_codex(p, p).unwrap();
        disable_old_codex(p, p).unwrap();
        assert!(p.join("config.toml").is_symlink());
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            original.replacen("true", "false", 1)
        );
        assert_eq!(fs::read_to_string(&hook).unwrap(), "live");
        let backups = fs::read_dir(p.join("backups"))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read_to_string(backups[0].path()).unwrap(), original);
        let inactive = original.replace("true\n", "false\n");
        fs::write(&config, &inactive).unwrap();
        assert!(disable_old_codex(p, p).is_err());
        assert_eq!(fs::read_to_string(config).unwrap(), inactive);
    }
    #[test]
    fn migration_backs_up_only_managed_handlers_and_preserves_links() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        let file = p.join("actual.json");
        let before = json!({"other":1,"hooks":{"Stop":[{"hooks":[{"command":"example # rc-troll-managed-hook"},{"command":"echo hello"}]}],"SessionEnd":[{"hooks":[{"command":"example # rc-troll-managed-hook"}]}]}});
        fs::write(&file, before.to_string()).unwrap();
        std::os::unix::fs::symlink(&file, p.join("settings.json")).unwrap();
        retire_managed(p, p).unwrap();
        assert!(p.join("settings.json").is_symlink());
        let after: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(
            after,
            json!({"other":1,"hooks":{"Stop":[{"hooks":[{"command":"echo hello"}]}]}})
        );
        let backup = fs::read_dir(p.join("backups"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(fs::read_to_string(&backup).unwrap(), before.to_string());
        assert_eq!(
            backup.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(retire_managed(p, p).is_err());
    }
    /// An older installation has the same hooks. Without the skill it must not look current.
    #[test]
    fn a_plugin_without_the_current_skill_is_outdated() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(PLUGIN);
        let skill = "skills/ask-another-agent/SKILL.md";
        for name in ["hooks/hooks.json", skill] {
            assert!(!matching_plugin(root), "{name}");
            fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            fs::copy(source.join(name), root.join(name)).unwrap();
        }
        assert!(matching_plugin(root));
        fs::write(root.join(skill), "an older text").unwrap();
        assert!(!matching_plugin(root));
    }
    /// The app bundle copies the whole folder, and setup writes this list. Both must agree.
    #[test]
    fn setup_carries_every_file_of_the_plugin() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut folders = vec![root.join(PLUGIN)];
        let mut found = Vec::new();
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap().flatten() {
                if entry.path().is_dir() {
                    folders.push(entry.path());
                } else if entry.file_name() != ".DS_Store" {
                    let path = entry.path();
                    found.push(path.strip_prefix(root).unwrap().display().to_string());
                }
            }
        }
        found.sort();
        let mut carried: Vec<_> = ASSETS
            .iter()
            .filter(|(path, _)| path.starts_with(PLUGIN))
            .map(|(path, _)| (*path).to_owned())
            .collect();
        carried.sort();
        assert_eq!(found, carried);
    }
    /// Pi reads package.json, and the other agents read plugin.json. Both name one plugin.
    #[test]
    fn both_manifests_of_the_plugin_have_the_same_version() {
        let version = |name: &str| {
            let path = format!("{PLUGIN}{name}");
            let (_, bytes) = ASSETS.iter().find(|(asset, _)| *asset == path).unwrap();
            serde_json::from_slice::<Value>(bytes).unwrap()["version"].clone()
        };
        assert!(version("package.json").is_string());
        assert_eq!(
            version("package.json"),
            version(".claude-plugin/plugin.json")
        );
    }
    #[test]
    fn exclude_archives_and_duplicate_profiles() {
        let t = tempfile::tempdir().unwrap();
        for dir in [
            ".claude",
            ".claude-team",
            ".claude-team.pre-symlink",
            ".claude-backup",
        ] {
            let p = t.path().join(dir);
            fs::create_dir(&p).unwrap();
            fs::write(p.join("settings.json"), "{}").unwrap();
        }
        std::os::unix::fs::symlink(t.path().join(".claude"), t.path().join(".claude-linked"))
            .unwrap();
        assert_eq!(paths(t.path(), "claude").len(), 2);
    }
}

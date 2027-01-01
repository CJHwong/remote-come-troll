use crate::{
    Options, actions,
    commands::{self, Capture},
    events::{Agent, Reader},
    model::{self, Entry, Process},
    runtime as rt,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    io::BufRead,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Pane {
    pub pane_id: String,
    pub cwd: String,
    pub sidebar: bool,
    pub title: String,
    pub label: String,
    pub agent: Agent,
    #[serde(flatten)]
    pub command: Capture,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Window {
    pub index: u32,
    pub name: String,
    pub layout: String,
    pub label: String,
    #[serde(default = "focus_enabled")]
    pub focus_zoom: bool,
    pub panes: Vec<Pane>,
}
fn focus_enabled() -> bool {
    true
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Snapshot {
    pub version: u32,
    pub session: String,
    pub saved_at: f64,
    pub windows: Vec<Window>,
}
#[derive(Serialize)]
pub struct Plan {
    pub snapshot: Snapshot,
    pub slot: usize,
    pub slots: usize,
    pub active: HashSet<String>,
    pub eligible: Vec<String>,
    pub commands: Vec<String>,
    pub running_commands: HashSet<String>,
    pub destination: String,
}

pub fn namespace(options: &Options) -> io::Result<String> {
    let hash = Sha256::digest(options.socket.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let safe = rt::canonical(options)?
        .chars()
        .map(|letter| {
            if letter.is_ascii_alphanumeric() || matches!(letter, '_' | '-') {
                letter
            } else {
                '_'
            }
        })
        .collect::<String>();
    Ok(format!("{}-{safe}", &hash[..12]))
}
pub fn path(options: &Options) -> io::Result<PathBuf> {
    Ok(rt::state_root()?
        .join("snapshots")
        .join(format!("{}.json", namespace(options)?)))
}
pub const SLOTS: usize = 5;
fn history(options: &Options) -> io::Result<PathBuf> {
    Ok(rt::state_root()?
        .join("snapshot-history")
        .join(namespace(options)?))
}
fn slot_path(newest: &Path, history: &Path, slot: usize) -> PathBuf {
    if slot == 0 {
        newest.to_path_buf()
    } else {
        history.join(format!("{slot}.json"))
    }
}
fn count_slots(newest: &Path, history: &Path) -> usize {
    (0..SLOTS)
        .take_while(|slot| slot_path(newest, history, *slot).is_file())
        .count()
}
// Only what a restore acts on. Titles, states and layouts change every few
// seconds and would push real history out of the five slots.
fn fingerprint(snapshot: &Snapshot) -> serde_json::Value {
    let windows = snapshot
        .windows
        .iter()
        .map(|window| {
            let panes = window
                .panes
                .iter()
                .filter(|pane| !pane.sidebar)
                .map(|pane| {
                    let replay = if can_replay(pane) {
                        pane.command.command_argv.clone()
                    } else {
                        Vec::new()
                    };
                    serde_json::json!([
                        pane.cwd,
                        pane.label,
                        pane.agent.agent,
                        pane.agent.session_id,
                        pane.agent.profile,
                        pane.agent.launch,
                        replay,
                    ])
                })
                .collect::<Vec<_>>();
            serde_json::json!([window.index, window.label, panes])
        })
        .collect::<Vec<_>>();
    serde_json::Value::Array(windows)
}
fn store(newest: &Path, history: &Path, snapshot: &Snapshot) -> io::Result<()> {
    let previous = match fs::read(newest) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    // An unreadable newest slot is replaced, as before history existed.
    let changed = previous.filter(|bytes| {
        serde_json::from_slice::<Snapshot>(bytes)
            .is_ok_and(|saved| fingerprint(&saved) != fingerprint(snapshot))
    });
    if let Some(bytes) = changed {
        for slot in (1..SLOTS - 1).rev() {
            match fs::rename(
                slot_path(newest, history, slot),
                slot_path(newest, history, slot + 1),
            ) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        rt::atomic_write(&slot_path(newest, history, 1), &bytes)?;
    }
    rt::atomic_write(newest, &serde_json::to_vec(snapshot)?)
}
/// A session id survives a rename, so the monitor and its lock use the id even
/// when the caller names the session.
pub fn session_id(options: &Options) -> io::Result<String> {
    if options.session.starts_with('$') {
        return Ok(options.session.clone());
    }
    model::tmux(
        &options.socket,
        &[
            "display-message",
            "-p",
            "-t",
            &format!("{}:", options.session),
            "#{session_id}",
        ],
    )
}
pub fn monitor_lock(options: &Options) -> io::Result<PathBuf> {
    let session = session_id(options)?;
    let hash = Sha256::digest(options.socket.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Ok(rt::state_root()?.join(format!(
        "{}-session{}.monitor.lock",
        &hash[..12],
        session.trim_start_matches('$')
    )))
}
fn registry(
    options: &Options,
    entries: &[Entry],
    processes: &HashMap<u32, Process>,
) -> io::Result<HashMap<String, Agent>> {
    let directory = rt::home()?.join(".claude/sessions");
    let files = match fs::read_dir(directory) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(error),
    };
    let session = rt::canonical(options)?;
    let mut result = HashMap::new();
    for file in files {
        let filename = file?.path();
        if filename
            .extension()
            .is_none_or(|extension| extension != "json")
        {
            continue;
        }
        let record = match fs::read(&filename).and_then(|bytes| {
            serde_json::from_slice::<serde_json::Value>(&bytes).map_err(io::Error::other)
        }) {
            Ok(record) => record,
            Err(_) => continue,
        };
        let locator = record["tmux"].as_str().unwrap_or_default();
        if !locator.starts_with(&format!("{session}:")) {
            continue;
        }
        let Some((_, suffix)) = locator.rsplit_once(".%") else {
            continue;
        };
        let pane = format!("%{suffix}");
        let pid = record["pid"].as_u64().unwrap_or(0) as u32;
        let Some(entry) = entries.iter().find(|entry| {
            entry.pane == pane
                && processes.contains_key(&pid)
                && model::belongs(pid, entry.root_pid, processes)
        }) else {
            continue;
        };
        result.insert(
            pane,
            Agent {
                agent: "claude".into(),
                session_id: record["sessionId"].as_str().unwrap_or_default().into(),
                pid,
                start: processes
                    .get(&pid)
                    .map(|process| process.started.clone())
                    .unwrap_or_default(),
                cwd: record["cwd"].as_str().unwrap_or(&entry.cwd).into(),
                updated: record["statusUpdatedAt"].as_f64().unwrap_or(0.) / 1000.,
                profile: commands::profile(pid, "claude")?,
                ..Agent::default()
            },
        );
    }
    Ok(result)
}
fn transcript_matches(path: &Path, identifier: &str) -> io::Result<bool> {
    let mut first = String::new();
    io::BufReader::new(fs::File::open(path)?).read_line(&mut first)?;
    let record = match serde_json::from_str::<serde_json::Value>(&first) {
        Ok(record) => record,
        Err(_) => return Ok(false),
    };
    Ok(record["type"] == "session_meta" && record["payload"]["id"] == identifier)
}
fn transcript_exists(profile: &Path, identifier: &str) -> io::Result<bool> {
    let suffix = format!("{identifier}.jsonl");
    let mut pending = vec![
        (profile.join("sessions"), 0),
        (profile.join("archived_sessions"), 0),
    ];
    while let Some((directory, depth)) = pending.pop() {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_file()
                && entry.file_name().to_string_lossy().ends_with(&suffix)
                && transcript_matches(&entry.path(), identifier)?
            {
                return Ok(true);
            }
            if depth < 4 && kind.is_dir() {
                pending.push((entry.path(), depth + 1));
            }
        }
    }
    Ok(false)
}
fn codex_title_identifier(profile: &Path, title: &str) -> io::Result<Option<String>> {
    let Some((name, _)) = title.rsplit_once(" | ") else {
        return Ok(None);
    };
    let name = name.trim_start_matches(|letter: char| {
        letter.is_whitespace() || ('\u{2800}'..='\u{28ff}').contains(&letter)
    });
    let file = match fs::File::open(profile.join("session_index.jsonl")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut names = HashMap::new();
    for line in io::BufReader::new(file).lines() {
        let record = match serde_json::from_str::<serde_json::Value>(&line?) {
            Ok(record) => record,
            Err(_) => continue,
        };
        if let (Some(identifier), Some(name)) =
            (record["id"].as_str(), record["thread_name"].as_str())
        {
            names.insert(identifier.to_owned(), name.to_owned());
        }
    }
    let mut matches = names.into_iter().filter(|(_, candidate)| candidate == name);
    let Some((identifier, _)) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() || commands::codex_identifier(&identifier).is_none() {
        return Ok(None);
    }
    Ok(transcript_exists(profile, &identifier)?.then_some(identifier))
}
fn foreground_codex(root: u32, processes: &HashMap<u32, Process>) -> Option<u32> {
    let mut candidates = processes.iter().filter_map(|(pid, process)| {
        if process.group != process.foreground || !model::belongs(*pid, root, processes) {
            return None;
        }
        let arguments = commands::arguments(*pid).ok()?;
        let program = arguments
            .first()
            .and_then(|program| Path::new(program).file_name());
        let subcommand = arguments.iter().any(|argument| {
            matches!(
                argument.as_str(),
                "exec" | "app-server" | "debug" | "review"
            )
        });
        (program == Some(std::ffi::OsStr::new("codex")) && !subcommand).then_some(*pid)
    });
    let pid = candidates.next()?;
    candidates.next().is_none().then_some(pid)
}
fn codex_from_title(
    options: &Options,
    entry: &Entry,
    processes: &HashMap<u32, Process>,
) -> io::Result<Option<Agent>> {
    let Some(pid) = foreground_codex(entry.root_pid, processes) else {
        return Ok(None);
    };
    let profile = commands::profile(pid, "codex")?;
    let title = model::tmux(
        &options.socket,
        &["display-message", "-p", "-t", &entry.pane, "#{pane_title}"],
    )?;
    let Some(identifier) = codex_title_identifier(Path::new(&profile), title.trim())? else {
        return Ok(None);
    };
    Ok(Some(Agent {
        agent: "codex".into(),
        session_id: identifier,
        profile,
        pid,
        start: processes
            .get(&pid)
            .map(|process| process.started.clone())
            .unwrap_or_default(),
        state: "idle".into(),
        cwd: entry.cwd.clone(),
        ..Agent::default()
    }))
}
fn recover_saved_identifier(pane: &mut Pane) -> io::Result<()> {
    if !pane.agent.session_id.is_empty() && pane.agent.updated > 0. {
        return Ok(());
    }
    if pane.agent.agent != "codex" && !commands::is_codex_command(&pane.command.command) {
        return Ok(());
    }
    let profile = if pane.agent.profile.is_empty() {
        rt::home()?.join(".codex")
    } else {
        PathBuf::from(&pane.agent.profile)
    };
    pane.agent.session_id.clear();
    let Some(identifier) = codex_title_identifier(&profile, &pane.title)? else {
        return Ok(());
    };
    pane.agent.agent = "codex".into();
    pane.agent.session_id = identifier;
    pane.agent.profile = profile.to_string_lossy().into_owned();
    pane.agent.cwd = pane.cwd.clone();
    Ok(())
}
fn destination(options: &Options, source: &str) -> io::Result<String> {
    let names = model::tmux(&options.socket, &["list-sessions", "-F", "#{session_name}"])?;
    let names: HashSet<_> = names.lines().collect();
    let base = format!("recovered-{source}");
    if !names.contains(base.as_str()) {
        return Ok(base);
    }
    for suffix in 2..10000 {
        let candidate = format!("{base}-{suffix}");
        if !names.contains(candidate.as_str()) {
            return Ok(candidate);
        }
    }
    Err(io::Error::other(
        "No unused recovery session name is available",
    ))
}
fn agents(
    options: &Options,
    reader: &mut Reader,
    entries: &[Entry],
    processes: &HashMap<u32, Process>,
) -> io::Result<HashMap<String, Agent>> {
    let mut result = registry(options, entries, processes)?;
    reader.refresh()?;
    for (pane, mut agent) in reader.agents(entries, processes) {
        agent.profile = commands::profile(agent.pid, &agent.agent)?;
        result.insert(pane, agent);
    }
    for entry in entries {
        if result.contains_key(&entry.pane) {
            continue;
        }
        if let Some(agent) = codex_from_title(options, entry, processes)? {
            result.insert(entry.pane.clone(), agent);
        }
    }
    for (pane, agent) in &mut result {
        let root = entries
            .iter()
            .find(|entry| entry.pane == *pane)
            .map(|entry| entry.root_pid)
            .unwrap_or(agent.pid);
        agent.launch = commands::launch(agent.pid, root, &agent.agent, processes);
    }
    Ok(result)
}
pub fn capture(options: &Options, reader: &mut Reader) -> io::Result<Snapshot> {
    let processes = model::processes()?;
    crate::install::cleanup_hook_guards(&rt::home()?, &processes)?;
    let entries = model::entries(&options.socket, &options.session, &processes)?;
    let agents = agents(options, reader, &entries, &processes)?;
    let rows = model::tmux(
        &options.socket,
        &[
            "list-windows",
            "-t",
            &options.session,
            "-F",
            "#{window_id}\t#{window_index}\t#{window_name}\t#{window_layout}\t#{@window_sidebar_window_label}\t#{@window_sidebar_focus_zoom}\t#{@window_sidebar_focus_layout}\t#{@window_sidebar_focus_panes}",
        ],
    )?;
    let mut windows = Vec::new();
    for row in rows.lines() {
        let fields: Vec<_> = row.split('\t').collect();
        if fields.len() != 8 {
            continue;
        }
        let mut window = Window {
            index: fields[1].parse().map_err(io::Error::other)?,
            name: fields[2].into(),
            layout: fields[3].into(),
            label: fields[4].into(),
            focus_zoom: fields[5] != "0",
            panes: Vec::new(),
        };
        let panes = model::tmux(
            &options.socket,
            &[
                "list-panes",
                "-t",
                fields[0],
                "-F",
                "#{pane_id}\t#{pane_current_path}\t#{@window_sidebar}\t#{pane_title}\t#{@window_sidebar_label}\t#{pane_pid}",
            ],
        )?;
        for pane in panes
            .lines()
            .filter_map(|line| saved_pane(line, &agents, &processes))
        {
            window.panes.push(pane);
        }
        let mut identifiers = window
            .panes
            .iter()
            .map(|pane| pane.pane_id.as_str())
            .collect::<Vec<_>>();
        identifiers.sort_unstable();
        if !fields[6].is_empty() && identifiers.join(",") == fields[7] {
            // Recover the base layout so the first focused pane does not become the new baseline.
            window.layout = fields[6].into();
        }
        if !window.panes.is_empty() {
            windows.push(window);
        }
    }
    Ok(Snapshot {
        version: 1,
        session: rt::canonical(options)?,
        saved_at: rt::stamp() as f64 / 1e9,
        windows,
    })
}
fn saved_pane(
    line: &str,
    agents: &HashMap<String, Agent>,
    processes: &HashMap<u32, Process>,
) -> Option<Pane> {
    let fields: Vec<_> = line.split('\t').collect();
    if fields.len() != 6 || matches!(fields[2], "2" | "3") {
        return None;
    }
    let mut agent = agents.get(fields[0]).cloned().unwrap_or_default();
    if agent.state == "closed" {
        agent = Agent::default();
    }
    Some(Pane {
        pane_id: fields[0].into(),
        cwd: fields[1].into(),
        sidebar: fields[2] == "1",
        title: fields[3].into(),
        label: fields[4].into(),
        agent,
        command: if fields[2].is_empty() {
            commands::capture(fields[5].parse().unwrap_or(0), processes)
        } else {
            Capture::default()
        },
    })
}
fn recoverable(snapshot: &Snapshot) -> bool {
    snapshot
        .windows
        .iter()
        .flat_map(|window| &window.panes)
        .any(|pane| !pane.agent.session_id.is_empty() || can_replay(pane))
}
fn session_identity(options: &Options) -> io::Result<String> {
    model::tmux(
        &options.socket,
        &[
            "display-message",
            "-p",
            "-t",
            &options.session,
            "#{pid}:#{session_id}:#{session_created}",
        ],
    )
}
fn save_for_session(
    options: &Options,
    reader: &mut Reader,
    force: bool,
    identity: &str,
) -> io::Result<Snapshot> {
    let snapshot = capture(options, reader)?;
    if session_identity(options)? != identity {
        return Err(io::Error::other(
            "Tmux session changed during snapshot capture",
        ));
    }
    if force || recoverable(&snapshot) {
        // Monitor, preview and command saves all rotate the same slot files.
        let _lock = rt::lock(
            &rt::state_root()?.join(format!("{}.snapshot.lock", namespace(options)?)),
            false,
        )?;
        store(&path(options)?, &history(options)?, &snapshot)?;
    }
    Ok(snapshot)
}
pub fn save(options: &Options, reader: &mut Reader, force: bool) -> io::Result<Snapshot> {
    let identity = session_identity(options)?;
    save_for_session(options, reader, force, &identity)
}
static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
pub fn running() -> bool {
    RUNNING.load(std::sync::atomic::Ordering::Relaxed)
}
extern "C" fn stop(_: i32) {
    RUNNING.store(false, std::sync::atomic::Ordering::Relaxed);
}

pub fn monitor(options: &Options) -> io::Result<()> {
    let Some(_lock) = rt::lock(&monitor_lock(options)?, true)? else {
        return Ok(());
    };
    // SAFETY: The handler only stores to an atomic flag, which is async-signal-safe.
    unsafe {
        libc::signal(libc::SIGTERM, stop as *const () as libc::sighandler_t);
    }
    let pidfile = monitor_lock(options)?.with_extension("pid");
    rt::atomic_write(&pidfile, std::process::id().to_string().as_bytes())?;
    let watch = options.clone();
    let observer = thread::spawn(move || {
        if let Err(error) = crate::prefix::watch(&watch) {
            rt::log(&format!("Shortcut observer: {error}"));
        }
    });
    let identity = session_identity(options)?;
    let mut reader = Reader::new(options.event_root.clone(), options.host.clone());
    let mut seen = false;
    let mut availability = None;
    while running() && session_identity(options).ok().as_deref() == Some(identity.as_str()) {
        if crate::shared::enabled(options)?
            && let Err(error) = crate::shared::start(options)
        {
            rt::log(&format!("Shared service: {error}"));
        }
        match save_for_session(options, &mut reader, seen, &identity) {
            Ok(snapshot) => seen |= recoverable(&snapshot),
            Err(error) => rt::log(&format!("Snapshot: {error}")),
        }
        if let Err(error) = publish_availability(options, &mut reader, &mut availability) {
            rt::log(&format!("Recovery availability: {error}"));
        }
        let next = Instant::now() + Duration::from_secs(10);
        // The control client detects session closure. Poll only after its observer exits.
        while Instant::now() < next
            && running()
            && (!observer.is_finished()
                || session_identity(options).ok().as_deref() == Some(identity.as_str()))
        {
            thread::sleep(Duration::from_millis(100));
        }
    }
    RUNNING.store(false, std::sync::atomic::Ordering::Relaxed);
    if observer.join().is_err() {
        rt::log("Shortcut observer panicked");
    }
    fs::remove_file(pidfile)?;
    Ok(())
}
pub fn resume(agent: &Agent) -> Option<String> {
    if !matches!(agent.agent.as_str(), "claude" | "codex")
        || agent.session_id.is_empty()
        || !agent
            .session_id
            .bytes()
            .all(|letter| letter.is_ascii_alphanumeric() || matches!(letter, b'_' | b'-'))
    {
        return None;
    }
    let variable = if agent.agent == "claude" {
        "CLAUDE_CONFIG_DIR"
    } else {
        "CODEX_HOME"
    };
    let mut arguments = vec!["env".into()];
    // A snapshot cannot tell an unset variable from the default folder. Setting
    // CLAUDE_CONFIG_DIR, even to the default, makes Claude read another keychain
    // entry, so the resumed conversation starts logged out.
    let default = rt::home()
        .ok()
        .map(|home| home.join(format!(".{}", agent.agent)));
    if !agent.profile.is_empty() && default.as_deref() != Some(Path::new(&agent.profile)) {
        arguments.push(format!("{variable}={}", agent.profile));
    }
    if agent.launch.launcher.is_empty() {
        arguments.push(agent.agent.clone());
    } else {
        arguments.extend(agent.launch.launcher.iter().cloned());
    }
    if agent.agent == "codex" && agent.launch.no_daemon {
        arguments.push("--no-daemon".into());
    }
    arguments.extend([
        if agent.agent == "claude" {
            "--resume".into()
        } else {
            "resume".into()
        },
        agent.session_id.clone(),
    ]);
    if !agent.launch.model.is_empty()
        && !agent
            .launch
            .launcher
            .iter()
            .any(|argument| argument == "--model" || argument.starts_with("--model="))
    {
        arguments.extend(["--model".into(), agent.launch.model.clone()]);
    }
    if !agent.launch.effort.is_empty()
        && !agent
            .launch
            .launcher
            .iter()
            .any(|argument| argument == "--effort" || argument.starts_with("--effort="))
    {
        arguments.extend(["--effort".into(), agent.launch.effort.clone()]);
    }
    Some(rt::shell(&arguments))
}
fn can_replay(pane: &Pane) -> bool {
    !pane.sidebar
        && pane.agent.session_id.is_empty()
        && pane.command.command_pid != 0
        && !pane.command.command_start.is_empty()
        && commands::replayable(&pane.command.command_argv)
}

pub fn plan(options: &Options) -> io::Result<Plan> {
    let mut reader = Reader::new(options.event_root.clone(), options.host.clone());
    plan_with_reader(options, &mut reader)
}
fn publish_availability(
    options: &Options,
    reader: &mut Reader,
    previous: &mut Option<bool>,
) -> io::Result<()> {
    let available = if path(options)?.is_file() {
        let plan = plan_with_reader(options, reader)?;
        !plan.eligible.is_empty() || !plan.commands.is_empty()
    } else {
        false
    };
    if *previous == Some(available) {
        return Ok(());
    }
    model::tmux(
        &options.socket,
        &[
            "set-option",
            "-t",
            &options.session,
            "@window_sidebar_recovery",
            if available { "1" } else { "0" },
        ],
    )?;
    *previous = Some(available);
    Ok(())
}
fn plan_with_reader(options: &Options, reader: &mut Reader) -> io::Result<Plan> {
    let (newest, history) = (path(options)?, history(options)?);
    let slot = options.snapshot;
    let mut snapshot: Snapshot = serde_json::from_slice(
        &fs::read(slot_path(&newest, &history, slot)).map_err(|error| {
            if error.kind() != io::ErrorKind::NotFound {
                error
            } else if slot == 0 {
                io::Error::other("No saved recovery snapshot exists for this session.")
            } else {
                io::Error::other(format!(
                    "Saved recovery snapshot {} does not exist.",
                    slot + 1
                ))
            }
        })?,
    )?;
    for pane in snapshot
        .windows
        .iter_mut()
        .flat_map(|window| &mut window.panes)
    {
        recover_saved_identifier(pane)?;
        if let Some(launcher) =
            commands::ollama_launcher(&pane.command.command_argv, &pane.agent.agent).or_else(|| {
                commands::ollama_launcher(&pane.agent.launch.launcher, &pane.agent.agent)
            })
        {
            pane.agent.launch.launcher = launcher;
        }
        if pane.agent.launch.launcher.is_empty() {
            pane.agent.launch.launcher =
                commands::launcher_prefix(&pane.command.command_argv, &pane.agent.agent)
                    .unwrap_or_default();
        }
    }
    if snapshot.version != 1 || snapshot.windows.is_empty() {
        return Err(io::Error::other("Unsupported or empty recovery snapshot"));
    }
    let processes = model::processes()?;
    let entries = if rt::exists(options) {
        model::entries(&options.socket, &options.session, &processes)?
    } else {
        Vec::new()
    };
    let active = agents(options, reader, &entries, &processes)?
        .into_values()
        .filter(|agent| agent.state != "closed")
        .map(|agent| agent.session_id)
        .filter(|identifier| !identifier.is_empty())
        .collect::<HashSet<_>>();
    let panes = model::tmux(
        &options.socket,
        &["list-panes", "-a", "-F", "#{pane_id}\t#{pane_pid}"],
    )?;
    let roots = panes
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(pane, pid)| (pane, pid.parse::<u32>().unwrap_or(0)))
        .collect::<HashMap<_, _>>();
    let mut eligible = Vec::new();
    let mut commands = Vec::new();
    let mut running_commands = HashSet::new();
    for pane in snapshot.windows.iter().flat_map(|window| &window.panes) {
        if !active.contains(&pane.agent.session_id) && resume(&pane.agent).is_some() {
            eligible.push(pane.pane_id.clone());
        }
        let running = processes
            .get(&pane.command.command_pid)
            .is_some_and(|process| {
                rc_troll_session::same_start(&pane.command.command_start, &process.started)
                    && model::belongs(
                        pane.command.command_pid,
                        *roots.get(pane.pane_id.as_str()).unwrap_or(&0),
                        &processes,
                    )
            });
        if running && can_replay(pane) {
            running_commands.insert(pane.pane_id.clone());
        }
        if can_replay(pane) && !running {
            commands.push(pane.pane_id.clone());
        }
    }
    let destination = destination(options, &snapshot.session)?;
    Ok(Plan {
        snapshot,
        slot,
        slots: count_slots(&newest, &history),
        active,
        eligible,
        commands,
        running_commands,
        destination,
    })
}
// The monitor may rotate the slots while the preview is open. Comparing the
// fingerprint, not saved_at, lets the in-place refresh of the newest slot pass.
fn unchanged(shown: Option<&Snapshot>, current: &Snapshot) -> io::Result<()> {
    match shown {
        Some(shown) if fingerprint(shown) != fingerprint(current) => Err(io::Error::other(
            "The saved snapshots changed since the preview loaded. Check the preview and restore again.",
        )),
        _ => Ok(()),
    }
}
pub fn restore(
    options: &Options,
    selected: &HashSet<String>,
    shown: Option<&Snapshot>,
) -> io::Result<Option<String>> {
    let plan = plan(options)?;
    unchanged(shown, &plan.snapshot)?;
    if !selected.iter().all(|pane| plan.commands.contains(pane)) {
        return Err(io::Error::other(
            "A selected command is unavailable or still running. Refresh the preview.",
        ));
    }
    if plan.eligible.is_empty() && selected.is_empty() {
        return Ok(None);
    }
    let recovered = plan.destination.clone();
    let mut target = options.clone();
    target.session = recovered.clone();
    let cwd = &plan.snapshot.windows[0]
        .panes
        .first()
        .ok_or_else(|| io::Error::other("Empty saved window"))?
        .cwd;
    let first = model::tmux(
        &options.socket,
        &[
            "new-session",
            "-d",
            "-s",
            &recovered,
            "-c",
            cwd,
            "-P",
            "-F",
            "#{window_id}",
        ],
    )?;
    model::tmux(
        &options.socket,
        &[
            "set-option",
            "-t",
            &recovered,
            "@window_sidebar_enabled",
            "0",
        ],
    )?;
    let mut active = plan.active;
    for (index, window) in plan.snapshot.windows.iter().enumerate() {
        let window_id = if index == 0 {
            first.clone()
        } else {
            model::tmux(
                &options.socket,
                &[
                    "new-window",
                    "-d",
                    "-t",
                    &format!("{recovered}:"),
                    "-P",
                    "-F",
                    "#{window_id}",
                    "-c",
                    &window.panes[0].cwd,
                ],
            )?
        };
        restore_window(&target, &window_id, window, &mut active, selected)?;
    }
    actions::run(&target, "enable", None)?;
    let mut focused = target.clone();
    focused.pane = Some(format!("{recovered}:"));
    crate::focus::run(&focused, false)?;
    if let Some(client) = &options.client {
        model::tmux(
            &options.socket,
            &["switch-client", "-c", client, "-t", &recovered],
        )?;
    }
    Ok(Some(recovered))
}
fn restore_window(
    options: &Options,
    window_id: &str,
    window: &Window,
    active: &mut HashSet<String>,
    selected: &HashSet<String>,
) -> io::Result<()> {
    let first = model::tmux(
        &options.socket,
        &["display-message", "-p", "-t", window_id, "#{pane_id}"],
    )?;
    let mut panes = Vec::new();
    for (index, pane) in window.panes.iter().enumerate() {
        let pane_id = if index == 0 {
            first.clone()
        } else {
            model::tmux(
                &options.socket,
                &[
                    "split-window",
                    "-d",
                    "-h",
                    "-t",
                    window_id,
                    "-c",
                    &pane.cwd,
                    "-P",
                    "-F",
                    "#{pane_id}",
                ],
            )?
        };
        let pane_id = restore_pane(options, window_id, &pane_id, pane, active, selected)?;
        panes.push(pane_id);
        model::tmux(
            &options.socket,
            &["select-layout", "-t", window_id, "tiled"],
        )?;
    }
    model::tmux(
        &options.socket,
        &["rename-window", "-t", window_id, &window.name],
    )?;
    model::tmux(
        &options.socket,
        &[
            "set-option",
            "-w",
            "-t",
            window_id,
            "@window_sidebar_focus_zoom",
            if window.focus_zoom { "1" } else { "0" },
        ],
    )?;
    if !window.label.is_empty() {
        model::tmux(
            &options.socket,
            &[
                "set-option",
                "-w",
                "-t",
                window_id,
                "@window_sidebar_window_label",
                &window.label,
            ],
        )?;
    }
    model::tmux(
        &options.socket,
        &["select-layout", "-t", window_id, &window.layout],
    )?;
    if let Some(index) = window.panes.iter().position(|pane| !pane.sidebar) {
        model::tmux(&options.socket, &["select-pane", "-t", &panes[index]])?;
    }
    Ok(())
}
fn restore_pane(
    options: &Options,
    window_id: &str,
    pane_id: &str,
    pane: &Pane,
    active: &mut HashSet<String>,
    selected: &HashSet<String>,
) -> io::Result<String> {
    if pane.sidebar && crate::shared::enabled(options)? {
        // A separate renderer bypasses the shared service and its wheel limit.
        return crate::shared::replace_pane(options, pane_id, window_id);
    }
    if pane.sidebar {
        model::tmux(
            &options.socket,
            &["set-option", "-p", "-t", pane_id, "@window_sidebar", "1"],
        )?;
        model::tmux(
            &options.socket,
            &[
                "respawn-pane",
                "-k",
                "-t",
                pane_id,
                &rt::command(options, "render", None)?,
            ],
        )?;
        return Ok(pane_id.to_owned());
    }
    if !pane.label.is_empty() {
        model::tmux(
            &options.socket,
            &[
                "set-option",
                "-p",
                "-t",
                pane_id,
                "@window_sidebar_label",
                &pane.label,
            ],
        )?;
    }
    let command = if let Some(command) =
        resume(&pane.agent).filter(|_| !active.contains(&pane.agent.session_id))
    {
        active.insert(pane.agent.session_id.clone());
        Some(command)
    } else if selected.contains(&pane.pane_id) && can_replay(pane) {
        Some(rt::shell(&pane.command.command_argv))
    } else {
        None
    };
    if let Some(command) = command {
        model::tmux(
            &options.socket,
            &[
                "respawn-pane",
                "-k",
                "-t",
                pane_id,
                "-c",
                &pane.cwd,
                &command,
            ],
        )?;
    }
    Ok(pane_id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_id_is_kept_without_asking_tmux() {
        let options = Options {
            socket: "/nonexistent/tmux.sock".into(),
            session: "$24".into(),
            ..Options::default()
        };
        assert_eq!(session_id(&options).unwrap(), "$24");
    }

    fn agent_snapshot(identifiers: &[&str]) -> Snapshot {
        Snapshot {
            version: 1,
            session: "work".into(),
            windows: vec![Window {
                panes: identifiers
                    .iter()
                    .map(|identifier| Pane {
                        cwd: "/project".into(),
                        agent: Agent {
                            agent: "claude".into(),
                            session_id: (*identifier).into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }
    #[test]
    fn fingerprint_ignores_volatile_fields_and_sees_structural_changes() {
        let base = agent_snapshot(&["one"]);
        let mut volatile = base.clone();
        volatile.saved_at = 99.0;
        volatile.windows[0].name = "renamed".into();
        volatile.windows[0].layout = "other-layout".into();
        volatile.windows[0].panes[0].title = "Thinking".into();
        volatile.windows[0].panes[0].agent.state = "working".into();
        volatile.windows[0].panes[0].agent.pid = 42;
        volatile.windows[0].panes[0].agent.updated = 7.0;
        volatile.windows[0].panes.push(Pane {
            sidebar: true,
            ..Default::default()
        });
        assert_eq!(fingerprint(&base), fingerprint(&volatile));
        assert_ne!(fingerprint(&base), fingerprint(&agent_snapshot(&["two"])));
        assert_ne!(
            fingerprint(&base),
            fingerprint(&agent_snapshot(&["one", "two"]))
        );
    }
    #[test]
    fn restore_refuses_a_snapshot_that_rotated_after_the_preview() {
        let shown = agent_snapshot(&["one"]);
        let mut refreshed = shown.clone();
        refreshed.saved_at = 42.0;
        assert!(unchanged(None, &agent_snapshot(&["two"])).is_ok());
        assert!(unchanged(Some(&shown), &refreshed).is_ok());
        assert!(
            unchanged(Some(&shown), &agent_snapshot(&["two"]))
                .unwrap_err()
                .to_string()
                .contains("restore again")
        );
    }
    #[test]
    fn store_keeps_five_distinct_snapshots_newest_first() {
        let root = std::env::temp_dir().join(format!("recovery-slots-{}", rt::stamp()));
        let newest = root.join("snapshots/work.json");
        let history = root.join("snapshot-history/work");
        for index in 0..7 {
            store(&newest, &history, &agent_snapshot(&[&format!("s{index}")])).unwrap();
        }
        let mut repeated = agent_snapshot(&["s6"]);
        repeated.saved_at = 5.0;
        store(&newest, &history, &repeated).unwrap();
        assert_eq!(count_slots(&newest, &history), SLOTS);
        let identifiers = (0..SLOTS)
            .map(|slot| {
                let snapshot: Snapshot =
                    serde_json::from_slice(&fs::read(slot_path(&newest, &history, slot)).unwrap())
                        .unwrap();
                snapshot.windows[0].panes[0].agent.session_id.clone()
            })
            .collect::<Vec<_>>();
        assert_eq!(identifiers, ["s6", "s5", "s4", "s3", "s2"]);
        let latest: Snapshot = serde_json::from_slice(&fs::read(&newest).unwrap()).unwrap();
        assert_eq!(latest.saved_at, 5.0);
        assert!(!history.join(format!("{SLOTS}.json")).exists());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn codex_switch_uses_the_current_title_instead_of_the_launch_identifier() {
        let profile = std::env::temp_dir().join(format!("recovery-switch-{}", rt::stamp()));
        fs::create_dir_all(profile.join("sessions")).unwrap();
        let launch = "00000000-0000-7000-8000-000000000001";
        let current = "00000000-0000-7000-8000-000000000002";
        for identifier in [launch, current] {
            fs::write(
                profile
                    .join("sessions")
                    .join(format!("rollout-{identifier}.jsonl")),
                serde_json::to_vec(
                    &serde_json::json!({"type":"session_meta","payload":{"id":identifier}}),
                )
                .unwrap(),
            )
            .unwrap();
        }
        fs::write(
            profile.join("session_index.jsonl"),
            format!(
                "{}\n{}\n",
                serde_json::json!({"id":launch,"thread_name":"Original conversation"}),
                serde_json::json!({"id":current,"thread_name":"Switched conversation"})
            ),
        )
        .unwrap();
        let mut pane = Pane {
            title: "⠸ Switched conversation | image-gen".into(),
            agent: Agent {
                profile: profile.to_string_lossy().into_owned(),
                ..Default::default()
            },
            command: Capture {
                command: format!("codex resume {launch}"),
                ..Default::default()
            },
            ..Default::default()
        };
        recover_saved_identifier(&mut pane).unwrap();
        assert_eq!(pane.agent.session_id, current);
        pane.agent.session_id = launch.into();
        recover_saved_identifier(&mut pane).unwrap();
        assert_eq!(pane.agent.session_id, current);
        fs::write(
            profile.join("session_index.jsonl"),
            format!(
                "{}\n{}\n",
                serde_json::json!({"id":launch,"thread_name":"Switched conversation"}),
                serde_json::json!({"id":current,"thread_name":"Switched conversation"})
            ),
        )
        .unwrap();
        pane.agent.session_id.clear();
        recover_saved_identifier(&mut pane).unwrap();
        assert!(
            pane.agent.session_id.is_empty(),
            "Duplicate names must not select a conversation"
        );
        fs::remove_dir_all(profile).unwrap();
    }
    #[test]
    fn saved_codex_identity_requires_matching_transcript_metadata() {
        let profile = std::env::temp_dir().join(format!("recovery-identity-{}", rt::stamp()));
        fs::create_dir_all(profile.join("sessions")).unwrap();
        let identifier = "00000000-0000-7000-8000-000000000001";
        fs::write(
            profile.join("session_index.jsonl"),
            serde_json::to_vec(
                &serde_json::json!({"id":identifier,"thread_name":"Saved conversation"}),
            )
            .unwrap(),
        )
        .unwrap();
        let transcript = profile
            .join("sessions")
            .join(format!("rollout-{identifier}.jsonl"));
        fs::write(
            &transcript,
            r#"{"type":"session_meta","payload":{"id":"another-session"}}"#,
        )
        .unwrap();
        let mut pane = Pane {
            title: "Saved conversation | work".into(),
            agent: Agent {
                profile: profile.to_string_lossy().into_owned(),
                ..Default::default()
            },
            command: Capture {
                command: format!("codex resume {identifier}"),
                ..Default::default()
            },
            ..Default::default()
        };
        recover_saved_identifier(&mut pane).unwrap();
        assert!(pane.agent.session_id.is_empty());
        fs::write(
            &transcript,
            serde_json::to_vec(
                &serde_json::json!({"type":"session_meta","payload":{"id":identifier}}),
            )
            .unwrap(),
        )
        .unwrap();
        recover_saved_identifier(&mut pane).unwrap();
        assert_eq!(pane.agent.session_id, identifier);
        fs::remove_dir_all(profile).unwrap();
    }
    #[test]
    fn resume_preserves_agent_launch_options() {
        let mut agent = Agent {
            agent: "codex".into(),
            session_id: "saved-session".into(),
            launch: commands::Launch {
                no_daemon: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            resume(&agent).unwrap(),
            "'env' 'codex' '--no-daemon' 'resume' 'saved-session'"
        );
        agent.agent = "claude".into();
        agent.launch = commands::Launch {
            model: "local-model:latest".into(),
            effort: "high".into(),
            ..Default::default()
        };
        assert_eq!(
            resume(&agent).unwrap(),
            "'env' 'claude' '--resume' 'saved-session' '--model' 'local-model:latest' '--effort' 'high'"
        );
        agent.launch.launcher = [
            "relay",
            "launch",
            "claude",
            "--model",
            "local-model:latest",
            "--",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            resume(&agent).unwrap(),
            "'env' 'relay' 'launch' 'claude' '--model' 'local-model:latest' '--' '--resume' 'saved-session' '--effort' 'high'"
        );
    }
    #[test]
    fn resume_omits_the_default_profile_variable() {
        let home = rt::home().unwrap();
        let mut agent = Agent {
            agent: "claude".into(),
            session_id: "saved-session".into(),
            profile: home.join(".claude").to_string_lossy().into_owned(),
            ..Default::default()
        };
        // Claude reads another keychain entry when CLAUDE_CONFIG_DIR is set,
        // even to the default folder, and the restored conversation is logged out.
        assert_eq!(
            resume(&agent).unwrap(),
            "'env' 'claude' '--resume' 'saved-session'"
        );
        agent.profile = format!("{}/", agent.profile);
        assert_eq!(
            resume(&agent).unwrap(),
            "'env' 'claude' '--resume' 'saved-session'"
        );
        agent.profile = "/work/claude-profile".into();
        assert_eq!(
            resume(&agent).unwrap(),
            "'env' 'CLAUDE_CONFIG_DIR=/work/claude-profile' 'claude' '--resume' 'saved-session'"
        );
        agent.agent = "codex".into();
        agent.profile = home.join(".codex").to_string_lossy().into_owned();
        assert_eq!(
            resume(&agent).unwrap(),
            "'env' 'codex' 'resume' 'saved-session'"
        );
    }
    #[test]
    fn old_snapshots_keep_their_original_resume_command() {
        let agent: Agent =
            serde_json::from_str(r#"{"agent":"codex","session_id":"saved-session"}"#).unwrap();
        assert_eq!(
            resume(&agent).unwrap(),
            "'env' 'codex' 'resume' 'saved-session'"
        );
    }
    #[test]
    fn commands_without_a_process_start_are_not_recovery_candidates() {
        let mut pane = Pane {
            command: Capture {
                command_pid: 42,
                command_argv: vec!["sleep".into(), "120".into()],
                ..Capture::default()
            },
            ..Pane::default()
        };
        assert!(!can_replay(&pane));
        pane.command.command_start = "Wed Nov 4 02:00:00 2026".into();
        assert!(can_replay(&pane));
    }
}

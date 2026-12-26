use crate::{Options, events, model, runtime as rt, shared_input, ui};
use crossterm::event::{Event, MouseEventKind};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    io::{self, Write},
    os::unix::{net::UnixDatagram, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

fn key(options: &Options) -> io::Result<String> {
    let socket = fs::canonicalize(&options.socket)?;
    let hash = Sha256::digest(socket.as_os_str().as_encoded_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Ok(hash[..16].to_owned())
}
pub(crate) fn endpoint(options: &Options) -> io::Result<PathBuf> {
    // macOS limits Unix socket paths to 104 bytes. Workspace paths can exceed that.
    // SAFETY: geteuid takes no arguments and has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let root = PathBuf::from(format!("/tmp/rc-troll-tmux-{uid}"));
    rt::private_dir(&root)?;
    Ok(root.join(format!("shared-{}.sock", key(options)?)))
}
/// The lock lives under the state root, never in /tmp. The system deletes old
/// regular files in /tmp, and flock binds to the inode: one deleted lock file
/// lets a second service take a lock on the new inode and run beside the first.
fn lock_file(options: &Options) -> io::Result<PathBuf> {
    Ok(rt::state_root()?.join(format!("shared-{}.lock", key(options)?)))
}
pub(crate) fn bindings_lock(options: &Options) -> io::Result<PathBuf> {
    Ok(rt::state_root()?.join(format!("shared-{}.bindings.lock", key(options)?)))
}
fn pid_file(options: &Options) -> io::Result<PathBuf> {
    Ok(rt::state_root()?.join(format!("shared-{}.pid", key(options)?)))
}
fn is_service(pid: u32, socket: &str) -> bool {
    crate::commands::arguments(pid)
        .map(|arguments| service_arguments(&arguments, socket))
        .unwrap_or(false)
}
fn service_arguments(arguments: &[String], socket: &str) -> bool {
    arguments.iter().any(|argument| argument == "shared-serve")
        && arguments
            .windows(2)
            .any(|pair| pair == ["--socket", socket])
}
/// A live service is the guard against a second renderer, because the tmux
/// option and the state file outlive a deleted lock file.
fn live_service(options: &Options) -> Option<u32> {
    let recorded = recorded_pid(options);
    let published = model::tmux(
        &options.socket,
        &["show-option", "-sqv", "@window_sidebar_service_pid"],
    )
    .ok()
    .and_then(|text| text.trim().parse::<u32>().ok());
    recorded
        .into_iter()
        .chain(published)
        .find(|pid| *pid != std::process::id() && is_service(*pid, &options.socket))
}

pub fn enabled(options: &Options) -> io::Result<bool> {
    Ok(model::tmux(
        &options.socket,
        &["show-option", "-gqv", "@window_sidebar_shared"],
    )? == "1")
}

pub fn start(options: &Options) -> io::Result<()> {
    let roles = model::tmux(
        &options.socket,
        &["list-panes", "-a", "-F", "#{@shared_sidebar}"],
    )?;
    if !roles.lines().any(|role| role == "1") {
        return Ok(());
    }
    if live_service(options).is_some() {
        return Ok(());
    }
    shared_input::install(options)?;
    let mut command = Command::new(env::current_exe()?);
    command
        .args([
            "--socket",
            &options.socket,
            "--session",
            &crate::recovery::session_id(options)?,
            "shared-serve",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: The closure runs between fork and exec and calls only setsid, which is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = command.spawn()?;
    // The caller outlives the service, so a dropped handle would leave a zombie
    // whenever a spawn loses the lock and exits at once.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn stop(options: &Options) -> io::Result<()> {
    let Some(pid) = live_service(options) else {
        return Ok(());
    };
    let before = recorded_pid(options);
    // SAFETY: The PID came from the live service lock; SIGTERM targets that service.
    if unsafe { libc::kill(pid as i32, libc::SIGTERM) } != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while rt::lock(&lock_file(options)?, true)?.is_none() && !succeeded(pid, before, options) {
        if Instant::now() >= deadline {
            return Err(io::Error::other(stop_failure(pid, options)));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// A tmux hook can run `ensure` during the stop, and its renderer takes the lock
/// the moment the old one exits. A renderer records its pid only after it holds
/// the lock, so a new pid in the file proves the signaled one let go. The file
/// must change during the stop: a stale pid from before proves nothing.
fn succeeded(signaled: u32, before: Option<u32>, options: &Options) -> bool {
    recorded_pid(options).is_some_and(|recorded| recorded != signaled && Some(recorded) != before)
}

fn recorded_pid(options: &Options) -> Option<u32> {
    pid_file(options)
        .ok()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| text.trim().parse::<u32>().ok())
}

/// Wait until a renderer has recorded its pid. `start` returns before the new
/// process writes it, so a report read right after a restart found none.
pub fn wait_running(options: &Options, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if live_service(options).is_some() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Name the process that kept the lock. A slow exit and a new service that took
/// the lock during the wait need different fixes, and the bare error hid which.
fn stop_failure(signaled: u32, options: &Options) -> String {
    // SAFETY: Signal 0 only checks that the process exists.
    let alive = unsafe { libc::kill(signaled as i32, 0) } == 0;
    let recorded = pid_file(options)
        .ok()
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|text| text.trim().to_owned())
        .unwrap_or_else(|| "none".to_owned());
    let state = if alive { "still running" } else { "exited" };
    format!(
        "Shared service did not stop (signaled {signaled}, {state}; pid file records {recorded})"
    )
}

#[derive(Clone)]
struct Pane {
    id: String,
    session: String,
    window: String,
    width: u16,
    height: u16,
}

/// One `list-panes -a` serves pane discovery and every session's entries.
struct Rows {
    text: String,
    panes: Vec<Pane>,
    roots: HashSet<u32>,
}

impl Rows {
    fn read(options: &Options) -> io::Result<Self> {
        let text = model::tmux(
            &options.socket,
            &["list-panes", "-a", "-F", &model::row_format()],
        )?;
        let mut panes = Vec::new();
        let mut roots = HashSet::new();
        for row in text.lines() {
            let fields = row.split('\t').collect::<Vec<_>>();
            if fields.len() != 21 {
                continue;
            }
            let root = fields[10]
                .parse::<u32>()
                .ok()
                .filter(|pid| *pid > 0 && fields[5].is_empty());
            if let Some(pid) = root {
                roots.insert(pid);
            }
            if fields[20] == "1" {
                panes.push(Pane {
                    id: fields[3].into(),
                    session: fields[17].into(),
                    window: fields[0].into(),
                    width: fields[18].parse().map_err(io::Error::other)?,
                    height: fields[19].parse().map_err(io::Error::other)?,
                });
            }
        }
        Ok(Self { text, panes, roots })
    }
}

pub(crate) fn publish(options: &Options, pane: &str, frame: &[u8]) -> io::Result<()> {
    let mut child = Command::new("tmux")
        .args(["-S", &options.socket, "display-message", "-I", "-t", pane])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let written = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("Missing frame input"))?
        .write_all(frame);
    let output = child.wait_with_output()?;
    written?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(())
}

struct Sidebar {
    pane: Pane,
    view: ui::SharedView,
    frame: Vec<u8>,
    entries: Arc<Vec<model::Entry>>,
}

impl Sidebar {
    fn input_dimensions(&self, options: &Options, input: &str) -> io::Result<(u16, u16)> {
        if !input.starts_with("mouse-left:") {
            return Ok((self.pane.width, self.pane.height));
        }
        // Layout hooks can resize a rail between its frame and the next pane discovery.
        let dimensions = model::tmux(
            &options.socket,
            &[
                "display-message",
                "-p",
                "-t",
                &self.pane.id,
                "#{pane_width}\t#{pane_height}",
            ],
        )?;
        let (width, height) = dimensions
            .split_once('\t')
            .ok_or_else(|| io::Error::other("Missing pane dimensions"))?;
        Ok((
            width.parse().map_err(io::Error::other)?,
            height.parse().map_err(io::Error::other)?,
        ))
    }

    fn refresh(&mut self, pane: Pane, entries: Arc<Vec<model::Entry>>) -> bool {
        let resized = self.pane.width != pane.width || self.pane.height != pane.height;
        let changed = self.frame.is_empty() || !Arc::ptr_eq(&self.entries, &entries);
        self.pane = pane;
        if changed {
            self.view.refresh(entries.as_ref().clone());
            self.entries = entries;
        }
        resized || changed
    }

    fn draw(&mut self, options: &Options) -> io::Result<()> {
        let frame = self.view.frame(self.pane.width, self.pane.height)?;
        if frame != self.frame {
            publish(options, &self.pane.id, &frame)?;
            self.frame = frame;
        }
        Ok(())
    }

    fn input(
        &mut self,
        options: &Options,
        request: shared_input::Request,
        event: Event,
    ) -> io::Result<bool> {
        let mut target = options.clone();
        target.session = self.pane.session.clone();
        target.owner_window = self.pane.window.clone();
        target.pane = Some(self.pane.id.clone());
        target.client = request.client;
        target.detached_actions = true;
        let dimensions = self.input_dimensions(&target, &request.input)?;
        self.pane.width = dimensions.0;
        self.pane.height = dimensions.1;
        let refresh = self.view.input(&target, event, dimensions)?;
        // A reorder or a selection changes what every rail must paint. The
        // service refreshes at once, so this frame does not show the old state.
        if !refresh {
            self.draw(options)?;
        }
        Ok(refresh)
    }

    fn cancel_drag(&mut self) {
        self.view.cancel_drag();
    }

    fn pressed_entry(&self) -> Option<model::Entry> {
        self.view.pressed_entry()
    }

    fn predict(&mut self, entry: &model::Entry) -> bool {
        self.view.predict(entry)
    }
}

#[derive(Default)]
struct WheelRepeat {
    sessions: HashMap<String, (MouseEventKind, Instant)>,
}

impl WheelRepeat {
    fn accepts(&mut self, session: &str, event: &Event, now: Instant) -> bool {
        let Event::Mouse(mouse) = event else {
            return true;
        };
        if !matches!(
            mouse.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            return true;
        }
        if self.sessions.get(session).is_some_and(|(kind, accepted)| {
            *kind == mouse.kind && now.duration_since(*accepted) < Duration::from_millis(100)
        }) {
            return false;
        }
        // Ignored events must not postpone the next step during continuous scrolling.
        self.sessions.insert(session.to_owned(), (mouse.kind, now));
        true
    }
}

struct Service {
    reader: events::Reader,
    processes: HashMap<u32, model::Process>,
    scanned: Instant,
    sidebars: HashMap<String, Sidebar>,
    entries: HashMap<String, Arc<Vec<model::Entry>>>,
    wheel: WheelRepeat,
    /// The sidebar that owns the drag in progress. A release can land on a
    /// content pane, so the release event names a different pane.
    drag_pane: Option<String>,
    refresh_now: bool,
}

fn reuse_rows(
    previous: Option<&Arc<Vec<model::Entry>>>,
    rows: Vec<model::Entry>,
) -> Arc<Vec<model::Entry>> {
    match previous.filter(|previous| previous.as_ref() == &rows) {
        Some(previous) => Arc::clone(previous),
        None => Arc::new(rows),
    }
}

impl Service {
    /// None means no shared sidebar remains, so the service exits. Some(true)
    /// means a row set or a drawn frame changed, which keeps the poll fast.
    fn refresh(&mut self, options: &Options) -> io::Result<Option<bool>> {
        let rows = Rows::read(options)?;
        if rows.panes.is_empty() {
            return Ok(None);
        }
        if self.scanned.elapsed() >= Duration::from_secs(1) {
            self.processes = model::processes_for_roots(&rows.roots)?;
            self.scanned = Instant::now();
        }
        let sessions = rows
            .panes
            .iter()
            .map(|pane| pane.session.clone())
            .collect::<HashSet<_>>();
        let mut entries = HashMap::new();
        let mut changed = false;
        for session in sessions {
            let target = Options {
                session: session.clone(),
                ..options.clone()
            };
            let fresh = model::entries_from(&rows.text, &session, &self.processes);
            let previous = self.entries.get(&session);
            match crate::snapshot_from(fresh, &target, &mut self.reader, &self.processes) {
                Ok(fresh) => {
                    changed |= previous.is_none_or(|previous| previous.as_ref() != &fresh);
                    entries.insert(session, reuse_rows(previous, fresh));
                }
                Err(error) => rt::log(&format!("Shared session: {error}")),
            }
        }
        let live = rows
            .panes
            .iter()
            .map(|pane| pane.id.clone())
            .collect::<HashSet<_>>();
        let before = self.sidebars.len();
        self.sidebars.retain(|pane, _| live.contains(pane));
        changed |= self.sidebars.len() != before;
        for pane in rows.panes {
            if let Some(rows) = entries.get(&pane.session) {
                changed |= self.refresh_pane(options, pane, Arc::clone(rows));
            }
        }
        self.wheel
            .sessions
            .retain(|session, _| entries.contains_key(session));
        self.entries = entries;
        Ok(Some(changed))
    }

    fn refresh_pane(
        &mut self,
        options: &Options,
        pane: Pane,
        entries: Arc<Vec<model::Entry>>,
    ) -> bool {
        let id = pane.id.clone();
        let sidebar = self.sidebars.entry(id).or_insert_with(|| Sidebar {
            pane: pane.clone(),
            view: ui::SharedView::new(),
            frame: Vec::new(),
            entries: Arc::clone(&entries),
        });
        if !sidebar.refresh(pane, entries) {
            return false;
        }
        // A pane can close between discovery and output. Other sidebars must continue.
        if let Err(error) = sidebar.draw(options) {
            rt::log(&format!("Shared frame: {error}"));
        }
        true
    }

    /// A press in one window selects its row on release. Paint that coming
    /// selection on the destination rail now: the destination window is not
    /// visible yet, so the switch lands on the right frame instead of flashing
    /// the previous window's highlighted row.
    fn predict(&mut self, options: &Options, entry: &model::Entry) -> io::Result<()> {
        for sidebar in self
            .sidebars
            .values_mut()
            .filter(|sidebar| sidebar.pane.window == entry.window)
        {
            if sidebar.predict(entry) {
                sidebar.draw(options)?;
            }
        }
        Ok(())
    }

    fn receive(&mut self, options: &Options, socket: &UnixDatagram) -> io::Result<bool> {
        let mut buffer = [0u8; 4096];
        match socket.recv(&mut buffer) {
            Ok(length) => {
                let request: shared_input::Request = serde_json::from_slice(&buffer[..length])?;
                // The second press arrives as SecondClick1Pane, so this event
                // would only repeat the click that already completed.
                if request.input == "mouse-double" {
                    return Ok(false);
                }
                if request.input == shared_input::REPAINT {
                    for sidebar in self.sidebars.values_mut() {
                        sidebar.frame.clear();
                    }
                    self.refresh_now = true;
                    return Ok(true);
                }
                if request.input == "Escape"
                    && let Some(pane) = self.drag_pane.take()
                    && let Some(sidebar) = self.sidebars.get_mut(&pane)
                {
                    sidebar.cancel_drag();
                    sidebar.draw(options)?;
                    if let Err(error) = model::tmux(
                        &options.socket,
                        &["set-option", "-s", "@sidebar_dragging", "0"],
                    ) {
                        rt::log(&format!("Sidebar drag flag: {error}"));
                    }
                    return Ok(true);
                }
                let event = shared_input::event(&request.input)?;
                if request.input.starts_with("mouse-drag:") {
                    if !self.sidebars.contains_key(&request.pane) {
                        return Ok(false);
                    }
                    self.drag_pane = Some(request.pane.clone());
                    let Some(sidebar) = self.sidebars.get_mut(&request.pane) else {
                        return Ok(false);
                    };
                    sidebar.input(options, request, event)?;
                    return Ok(true);
                }
                if request.input.starts_with("mouse-drag-end:") {
                    // A drag that never crossed a row sends no drag event, so it has
                    // no owner. A release over its own sidebar still completes the
                    // press as a click.
                    let pane = self.drag_pane.take().or_else(|| {
                        self.sidebars
                            .contains_key(&request.pane)
                            .then(|| request.pane.clone())
                    });
                    let Some(pane) = pane else {
                        return Ok(false);
                    };
                    let Some(sidebar) = self.sidebars.get_mut(&pane) else {
                        return Ok(false);
                    };
                    if request.pane == pane {
                        let refresh = sidebar.input(options, request, event)?;
                        self.refresh_now |= refresh;
                    } else {
                        sidebar.cancel_drag();
                        sidebar.draw(options)?;
                    }
                    return Ok(true);
                }
                let Some(sidebar) = self.sidebars.get_mut(&request.pane) else {
                    return Ok(false);
                };
                if !self
                    .wheel
                    .accepts(&sidebar.pane.session, &event, Instant::now())
                {
                    return Ok(false);
                }
                let press = request.input.starts_with("mouse-left:");
                let refresh = sidebar.input(options, request, event)?;
                let entry = if press { sidebar.pressed_entry() } else { None };
                self.refresh_now |= refresh;
                if let Some(entry) = entry {
                    self.predict(options, &entry)?;
                }
                Ok(true)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn take_refresh_now(&mut self) -> bool {
        std::mem::take(&mut self.refresh_now)
    }
}

const ENDPOINT_SWEEP_AGE: Duration = Duration::from_secs(60);

/// Only the kernel knows if a service still holds a socket. An owner record does
/// not, because a test sandbox deletes its state root together with the record.
fn has_no_service(path: &Path) -> bool {
    UnixDatagram::unbound()
        .and_then(|probe| probe.connect(path))
        .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused)
}

/// Remove endpoint sockets whose service is gone, whichever state root it used.
/// A killed service cannot remove its own socket.
fn sweep_endpoints(options: &Options) -> io::Result<()> {
    let keep = endpoint(options)?;
    let Some(root) = keep.parent() else {
        return Ok(());
    };
    sweep_dead_sockets(root, &keep, &rt::state_root()?, ENDPOINT_SWEEP_AGE)
}

fn sweep_dead_sockets(root: &Path, keep: &Path, state: &Path, age: Duration) -> io::Result<()> {
    let now = SystemTime::now();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let Some(stem) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".sock"))
            .filter(|stem| stem.starts_with("shared-"))
        else {
            continue;
        };
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| now.duration_since(modified).unwrap_or_default() >= age);
        if path != keep && old && has_no_service(&path) {
            let _ = fs::remove_file(&path);
            let _ = fs::remove_file(state.join(format!("{stem}.pid")));
        }
    }
    Ok(())
}

/// A changed frame keeps the poll fast. A quiet sidebar polls four times slower:
/// a changed window or a new agent status may take half a second to show.
const ACTIVE_INTERVAL: Duration = Duration::from_millis(150);
const IDLE_INTERVAL: Duration = Duration::from_millis(500);
const IDLE_AFTER: Duration = Duration::from_secs(2);

fn poll_interval(quiet: Duration) -> Duration {
    if quiet >= IDLE_AFTER {
        IDLE_INTERVAL
    } else {
        ACTIVE_INTERVAL
    }
}

pub fn run(options: &Options) -> io::Result<()> {
    let Some(_lock) = rt::lock(&lock_file(options)?, true)? else {
        return Ok(());
    };
    if let Some(pid) = live_service(options) {
        rt::log(&format!("Shared service already running: {pid}"));
        return Ok(());
    }
    // One detached renderer serves every session on this server. An installer
    // or monitor may run in a colorless automation shell even on a color terminal.
    let monochrome = model::tmux(&options.socket, &["show-environment", "-g", "NO_COLOR"])
        .is_ok_and(|line| {
            line.strip_prefix("NO_COLOR=")
                .is_some_and(|s| !s.is_empty())
        });
    crossterm::style::force_color_output(!monochrome);
    sweep_endpoints(options)?;
    let path = endpoint(options)?;
    // Record the pid before the socket exists, so a sweep in any other process
    // sees a live owner from the first instant the socket can be reached.
    let pid_path = pid_file(options)?;
    rt::atomic_write(&pid_path, std::process::id().to_string().as_bytes())?;
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let socket = UnixDatagram::bind(&path)?;
    let served = serve(options, &path, socket);
    // A dead tmux server ends the service with an error. Clean up in both cases.
    match fs::remove_file(&path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            rt::log(&format!("Remove shared socket: {error}"));
        }
        _ => {}
    }
    if fs::read_to_string(&pid_path).is_ok_and(|text| text.trim() == std::process::id().to_string())
    {
        let _ = fs::remove_file(&pid_path);
    }
    served
}

fn serve(options: &Options, path: &Path, mut socket: UnixDatagram) -> io::Result<()> {
    let mut verified = Instant::now();
    model::tmux(
        &options.socket,
        &[
            "set-option",
            "-s",
            "@window_sidebar_service_pid",
            &std::process::id().to_string(),
        ],
    )?;
    let mut service = Service {
        reader: events::Reader::new(options.event_root.clone(), options.host.clone()),
        processes: HashMap::new(),
        scanned: Instant::now() - Duration::from_secs(1),
        sidebars: HashMap::new(),
        entries: HashMap::new(),
        wheel: WheelRepeat::default(),
        drag_pane: None,
        refresh_now: false,
    };
    let mut refreshed = Instant::now() - Duration::from_secs(1);
    let mut quiet = Instant::now();
    loop {
        // A socket file can vanish under a live service. Without the path every
        // client click fails, and nothing restarts the service, so bind it again.
        if verified.elapsed() >= Duration::from_secs(1) {
            if fs::metadata(path).is_err() {
                match UnixDatagram::bind(path) {
                    Ok(rebound) => {
                        socket = rebound;
                        rt::log("Shared socket rebound");
                    }
                    Err(error) => rt::log(&format!("Shared rebind: {error}")),
                }
            }
            verified = Instant::now();
        }
        let interval = poll_interval(quiet.elapsed());
        if refreshed.elapsed() >= interval {
            let Some(changed) = service.refresh(options)? else {
                break;
            };
            if changed {
                quiet = Instant::now();
            }
            refreshed = Instant::now();
        }
        socket.set_read_timeout(Some(
            interval
                .saturating_sub(refreshed.elapsed())
                .max(Duration::from_millis(1)),
        ))?;
        match service.receive(options, &socket) {
            Ok(true) => quiet = Instant::now(),
            Ok(false) => {}
            Err(error) => rt::log(&format!("Shared input: {error}")),
        }
        if service.take_refresh_now() {
            match service.refresh(options)? {
                Some(changed) => {
                    if changed {
                        quiet = Instant::now();
                    }
                    refreshed = Instant::now();
                }
                None => break,
            }
        }
    }
    Ok(())
}

pub fn replace_pane(options: &Options, pane: &str, window: &str) -> io::Result<String> {
    let stage = format!("rc-troll-upgrade-{}", std::process::id());
    model::tmux(
        &options.socket,
        &["new-session", "-d", "-s", &stage, "sleep 60"],
    )?;
    let converted = (|| -> io::Result<String> {
        model::tmux(
            &options.socket,
            &["set-option", "-t", &stage, "@window_sidebar_enabled", "0"],
        )?;
        let empty = model::tmux(
            &options.socket,
            &[
                "split-window",
                "-d",
                "-h",
                "-t",
                &format!("{stage}:"),
                "-P",
                "-F",
                "#{pane_id}",
                "",
            ],
        )?;
        for (key, value) in [
            ("@window_sidebar", "1"),
            ("@shared_sidebar", "1"),
            ("pane-border-format", ""),
        ] {
            model::tmux(
                &options.socket,
                &["set-option", "-p", "-t", &empty, key, value],
            )?;
        }
        model::tmux(
            &options.socket,
            &["swap-pane", "-d", "-s", &empty, "-t", pane],
        )?;
        model::tmux(
            &options.socket,
            &[
                "set-option",
                "-w",
                "-t",
                window,
                "@window_sidebar_pane",
                &empty,
            ],
        )?;
        model::tmux(&options.socket, &["kill-pane", "-t", pane])?;
        Ok(empty)
    })();
    let cleanup = model::tmux(&options.socket, &["kill-session", "-t", &stage]);
    let pane = converted?;
    cleanup?;
    Ok(pane)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_without_a_renderer_stops_at_the_limit() {
        // The wait only reads: a tmux query and a pid file, neither of which exists.
        let socket =
            std::env::temp_dir().join(format!("rc-troll-no-server-{}", std::process::id()));
        let options = Options {
            socket: socket.to_string_lossy().into_owned(),
            ..Options::default()
        };
        let started = Instant::now();
        assert!(!wait_running(&options, Duration::from_millis(100)));
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(100), "{waited:?}");
        assert!(waited < Duration::from_secs(5), "{waited:?}");
    }

    #[test]
    fn wheel_repeats_without_a_pause_and_reverses_without_delay() {
        let mut wheel = WheelRepeat::default();
        let now = Instant::now();
        let down = shared_input::event("wheel-down:5:6").unwrap();
        let up = shared_input::event("wheel-up:5:6").unwrap();
        assert!(wheel.accepts("$0", &down, now));
        for elapsed in [10, 30, 50, 70, 90] {
            assert!(!wheel.accepts("$0", &down, now + Duration::from_millis(elapsed)));
        }
        assert!(wheel.accepts("$0", &down, now + Duration::from_millis(100)));
        assert!(!wheel.accepts("$0", &down, now + Duration::from_millis(110)));
        assert!(wheel.accepts("$1", &down, now + Duration::from_millis(110)));
        assert!(wheel.accepts("$0", &down, now + Duration::from_millis(200)));
        assert!(wheel.accepts("$0", &up, now + Duration::from_millis(201)));
        assert!(!wheel.accepts("$0", &up, now + Duration::from_millis(202)));
        assert!(wheel.accepts("$0", &shared_input::event("Enter").unwrap(), now));
        assert!(wheel.accepts("$0", &shared_input::event("mouse-left:5:6").unwrap(), now));
    }

    fn pane() -> Pane {
        Pane {
            id: "%1".into(),
            session: "$0".into(),
            window: "@0".into(),
            width: 28,
            height: 40,
        }
    }

    fn entries() -> Arc<Vec<model::Entry>> {
        Arc::new(vec![model::Entry {
            window: "@0".into(),
            pane: "%0".into(),
            title: "First".into(),
            active: true,
            ..model::Entry::default()
        }])
    }

    #[test]
    fn left_click_uses_current_dimensions_after_a_resize() {
        let socket = format!("/tmp/shared-input-size-{}", std::process::id());
        let output = Command::new("tmux")
            .args([
                "-S",
                &socket,
                "-f",
                "/dev/null",
                "new-session",
                "-d",
                "-x",
                "80",
                "-y",
                "40",
                "sleep 20",
            ])
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .output();
        let output = match output {
            Ok(output) => output,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                eprintln!("SKIP: resize input check requires tmux");
                return;
            }
            Err(error) => panic!("Start resize input server: {error}"),
        };
        assert!(output.status.success());
        let id = model::tmux(
            &socket,
            &[
                "split-window",
                "-h",
                "-l",
                "3",
                "-P",
                "-F",
                "#{pane_id}",
                "sleep 20",
            ],
        )
        .unwrap();
        let options = Options {
            socket: socket.clone(),
            ..Options::default()
        };
        let sidebar = Sidebar {
            pane: Pane {
                id,
                width: 8,
                ..pane()
            },
            view: ui::SharedView::new(),
            frame: Vec::new(),
            entries: entries(),
        };
        let clicked = sidebar.input_dimensions(&options, "mouse-left:1:19");
        let scrolled = sidebar.input_dimensions(&options, "wheel-down:1:19");
        model::tmux(&socket, &["kill-server"]).unwrap();
        assert_eq!(clicked.unwrap(), (3, 40));
        assert_eq!(scrolled.unwrap(), (8, 40));
    }

    #[test]
    fn unchanged_rows_skip_frames_but_resizes_and_titles_refresh() {
        let rows = entries();
        let mut sidebar = Sidebar {
            pane: pane(),
            view: ui::SharedView::new(),
            frame: Vec::new(),
            entries: Arc::clone(&rows),
        };
        assert!(sidebar.refresh(pane(), Arc::clone(&rows)));
        sidebar.frame = sidebar.view.frame(28, 40).unwrap();
        assert!(!sidebar.refresh(pane(), Arc::clone(&rows)));
        let narrow = Pane { width: 3, ..pane() };
        assert!(sidebar.refresh(narrow, Arc::clone(&rows)));
        assert!(
            String::from_utf8(sidebar.view.frame(3, 40).unwrap())
                .unwrap()
                .contains('▶')
        );
        let updated = Arc::new(vec![model::Entry {
            title: "Renamed".into(),
            ..rows[0].clone()
        }]);
        assert!(sidebar.refresh(pane(), updated));
        assert!(
            String::from_utf8(sidebar.view.frame(28, 40).unwrap())
                .unwrap()
                .contains("Renamed")
        );
    }

    #[test]
    fn service_arguments_require_the_action_and_matching_socket() {
        let arguments = [
            "rc-troll-tmux",
            "--socket",
            "/tmp/first",
            "--session",
            "$1",
            "shared-serve",
        ]
        .map(str::to_owned);
        assert!(service_arguments(&arguments, "/tmp/first"));
        assert!(!service_arguments(&arguments, "/tmp/second"));
        let monitor = ["rc-troll-tmux", "--socket", "/tmp/first", "monitor"].map(str::to_owned);
        assert!(!service_arguments(&monitor, "/tmp/first"));
    }

    #[test]
    fn a_quiet_sidebar_polls_slower_after_two_seconds() {
        assert_eq!(poll_interval(Duration::ZERO), ACTIVE_INTERVAL);
        assert_eq!(poll_interval(Duration::from_millis(1_999)), ACTIVE_INTERVAL);
        assert_eq!(poll_interval(Duration::from_secs(2)), IDLE_INTERVAL);
    }

    #[test]
    fn endpoint_sweep_removes_only_old_sockets_without_a_service() {
        let root = env::temp_dir().join(format!("rc-sweep-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = |name: &str| root.join(name);
        // A dropped socket leaves its file behind, as a killed service does.
        for name in ["shared-dead.sock", "shared-keep.sock", "other.sock"] {
            drop(UnixDatagram::bind(path(name)).unwrap());
        }
        let _live = UnixDatagram::bind(path("shared-live.sock")).unwrap();
        fs::write(path("shared-dead.pid"), "7").unwrap();
        let names = || {
            let mut names = fs::read_dir(&root)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect::<Vec<_>>();
            names.sort();
            names
        };
        let before = names();
        let keep = path("shared-keep.sock");
        sweep_dead_sockets(&root, &keep, &root, ENDPOINT_SWEEP_AGE).unwrap();
        assert_eq!(names(), before, "a young socket stays");
        // Another test can start a program at this moment. The new process holds a copy of each
        // open socket until the program runs, so a dropped socket can still answer.
        let until = Instant::now() + Duration::from_secs(5);
        while !has_no_service(&path("shared-dead.sock")) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        sweep_dead_sockets(&root, &keep, &root, Duration::ZERO).unwrap();
        assert_eq!(
            names(),
            ["other.sock", "shared-keep.sock", "shared-live.sock"]
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn repeated_snapshots_reuse_session_rows() {
        let rows = entries();
        assert!(Arc::ptr_eq(
            &rows,
            &reuse_rows(Some(&rows), rows.as_ref().clone())
        ));
        let renamed = vec![model::Entry {
            title: "Renamed".into(),
            ..rows[0].clone()
        }];
        assert!(!Arc::ptr_eq(&rows, &reuse_rows(Some(&rows), renamed)));
    }
}

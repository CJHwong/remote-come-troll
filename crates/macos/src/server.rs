//! Only an in-process listener started by this controller can be stopped by it.
use super::MenuOptions;
use crate::i18n::{t, tf};
use objc2::AnyThread;
use objc2_foundation::{NSString, NSUserDefaults};
use sha2::{Digest, Sha256};
use std::os::unix::ffi::OsStringExt;
use std::{
    collections::HashSet,
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum Status {
    Off,
    Owned,
    External,
    Occupied,
    /// The listener did not answer in time. This is not the same as Off.
    #[default]
    Unavailable,
}

/// The settings the embedded listener runs now. Settings shows them next to the
/// saved file when the two differ.
#[derive(Clone, Debug, PartialEq, Default)]
pub(super) struct Running {
    pub port: u16,
    pub discovery: f64,
    pub idle: f64,
    pub refuse: bool,
    pub agent_messages: bool,
    pub extra_roots: Vec<String>,
    pub max_file_bytes: usize,
    pub max_image_bytes: usize,
}

impl Running {
    fn from_config(config: &rc_troll_config::Config) -> Self {
        Self {
            port: config.server.port,
            discovery: config.agents.discovery_ttl,
            idle: config.agents.transcript_idle_interval,
            refuse: config.safety.refuse_on_prompt,
            agent_messages: config.agent_messages.enabled,
            extra_roots: config.safety.extra_roots.clone(),
            max_file_bytes: config.safety.max_file_bytes,
            max_image_bytes: config.safety.max_image_bytes,
        }
    }
}

/// One reading of the live listener shared by the menu and Settings.
#[derive(Clone, Debug, PartialEq, Default)]
pub(super) struct Snapshot {
    pub status: Status,
    pub address: String,
    /// The last reload error of the embedded listener. Empty when the reload worked.
    pub config_error: String,
    /// The settings the embedded listener runs. `None` when this app runs no listener.
    pub running: Option<Running>,
    /// Why Open Console cannot work for an independent server. `None` when it can.
    pub console: Option<String>,
}

impl Snapshot {
    pub(super) fn new(status: Status, address: &str) -> Self {
        Self {
            status,
            address: address.into(),
            ..Self::default()
        }
    }
}

/// The text shown when the console of an independent server cannot be opened from here.
pub(super) fn external_guidance() -> &'static str {
    t(
        "This web server was started outside the app. Run `rc-troll serve --open` in its terminal to open its console.",
    )
}

/// One process that listens on the server port, as the kernel reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ListenerProcess {
    pub pid: i32,
    pub uid: u32,
    pub executable: Option<std::path::PathBuf>,
}

/// The owner token goes only to a listener that this user runs from an rc-troll
/// binary. This stops a mistake, such as another app on the port, not an attacker:
/// a process of this user can read `owner.token` directly, and the port can change
/// hands between this check and the request. Unprivileged `lsof` may also omit
/// another user's listener, so an empty list is refused rather than trusted.
pub(super) fn verify_listener(processes: &[ListenerProcess], uid: u32) -> Result<(), String> {
    if processes.is_empty() {
        return Err(t("No process could be found listening on the server port.").into());
    }
    for process in processes {
        if process.uid != uid {
            return Err(tf(
                "The process listening on the server port (pid {pid}) belongs to another user.",
                &[("pid", &process.pid.to_string())],
            ));
        }
        let named_rc_troll = process
            .executable
            .as_deref()
            .and_then(std::path::Path::file_name)
            .is_some_and(|name| name == "rc-troll");
        if !named_rc_troll {
            return Err(tf(
                "The process listening on the server port (pid {pid}) is not an rc-troll binary.",
                &[("pid", &process.pid.to_string())],
            ));
        }
    }
    Ok(())
}

fn fragment_value(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn console_url(authority: &str, code: &str, target: Option<(String, String)>) -> String {
    let mut fragment = format!("token={}", fragment_value(code));
    if let Some((session, host)) = target {
        fragment.push_str(&format!(
            "&session={}&host={}",
            fragment_value(&session),
            fragment_value(&host)
        ));
    }
    format!("http://{authority}/#{fragment}")
}

/// Read the answer of `POST /api/auth/launch`. Only a 200 with a code opens the console.
pub(super) fn launch_outcome(status: u16, body: &[u8]) -> Result<String, String> {
    match status {
        200 => serde_json::from_slice::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v["code"].as_str().map(str::to_owned))
            .filter(|code| !code.is_empty())
            .ok_or_else(|| {
                tf(
                    "The server sent no launch code. {guidance}",
                    &[("guidance", external_guidance())],
                )
            }),
        401 | 403 => Err(tf(
            "The server does not accept this app's owner token. It may use another state folder. {guidance}",
            &[("guidance", external_guidance())],
        )),
        404 => Err(tf(
            "The server is an older version without app launch. {guidance}",
            &[("guidance", external_guidance())],
        )),
        other => Err(tf(
            "The server answered HTTP {other}. {guidance}",
            &[
                ("other", &other.to_string()),
                ("guidance", external_guidance()),
            ],
        )),
    }
}

/// The kernel's list of processes that listen on a TCP port. `lsof` reads the socket
/// table, so the answer does not depend on what the listener says about itself.
fn listening_processes(port: u16) -> Result<Vec<ListenerProcess>, String> {
    let output = Command::new("/usr/sbin/lsof")
        .args(["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-Fpu"])
        .output()
        .map_err(|e| tf("Could not run lsof: {error}", &[("error", &e.to_string())]))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut processes = Vec::new();
    for line in text.lines() {
        if let Some(pid) = line.strip_prefix('p').and_then(|v| v.parse().ok()) {
            processes.push(ListenerProcess {
                pid,
                uid: u32::MAX,
                executable: executable_of(pid),
            });
        } else if let Some(uid) = line.strip_prefix('u').and_then(|v| v.parse().ok())
            && let Some(last) = processes.last_mut()
        {
            last.uid = uid;
        }
    }
    Ok(processes)
}

fn executable_of(pid: i32) -> Option<std::path::PathBuf> {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: The buffer is writable and its length is passed with it.
    let length =
        unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if length <= 0 {
        return None;
    }
    buffer.truncate(length as usize);
    Some(std::path::PathBuf::from(std::ffi::OsString::from_vec(
        buffer,
    )))
}

/// Read the owner token from the private state folder. The file must be a regular
/// file of this user with no access for others, and never a symbolic link.
fn read_owner_token(state_dir: &std::path::Path) -> Result<String, String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let path = state_dir.join("owner.token");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| {
            tf(
                "Cannot read this app's owner token: {error}. {guidance}",
                &[("error", &e.to_string()), ("guidance", external_guidance())],
            )
        })?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    // SAFETY: getuid takes no arguments and cannot fail.
    let uid = unsafe { libc::getuid() };
    if !meta.is_file() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(tf(
            "This app's owner token file is not private. {guidance}",
            &[("guidance", external_guidance())],
        ));
    }
    let mut token = String::new();
    file.take(256)
        .read_to_string(&mut token)
        .map_err(|e| e.to_string())?;
    let token = token.trim().to_owned();
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(tf(
            "This app's owner token is invalid. {guidance}",
            &[("guidance", external_guidance())],
        ));
    }
    Ok(token)
}

pub(super) struct Server {
    listener: Option<rc_troll_server::Listener>,
    desktop: rc_troll_server::Desktop,
    pending_address: Option<rc_troll_config::ServerConfig>,
    preference_key: String,
    options: MenuOptions,
    /// Independent listeners whose launch already failed. Open Console stays hidden for them.
    refused_launch: HashSet<i32>,
}

impl Server {
    pub(super) fn new(options: MenuOptions) -> Result<Self, String> {
        Self::with_writer(options, false)
    }
    fn with_writer(options: MenuOptions, writable: bool) -> Result<Self, String> {
        let settings = rc_troll_config::Config::load_with(
            options.config.as_deref(),
            options.port_override,
            &[],
        )?;
        let desktop = rc_troll_server::Desktop::new(settings, writable)?;
        let config = match &options.config {
            Some(path) => path.clone(),
            None => rc_troll_config::default_path()?,
        };
        let path = match config.canonicalize() {
            Ok(path) => path,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                std::path::absolute(config).map_err(|e| e.to_string())?
            }
            Err(e) => return Err(format!("{}: {e}", config.display())),
        };
        let digest = Sha256::digest(path.as_os_str().as_encoded_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        Ok(Self {
            preference_key: format!("serverOn-{digest}"),
            listener: None,
            desktop,
            pending_address: None,
            options,
            refused_launch: HashSet::new(),
        })
    }

    fn preferences(
        &self,
    ) -> Result<
        (
            objc2::rc::Retained<NSUserDefaults>,
            objc2::rc::Retained<NSString>,
        ),
        String,
    > {
        let suite = NSString::from_str("io.github.cjhwong.remotecometroll.menu");
        let prefs = NSUserDefaults::initWithSuiteName(NSUserDefaults::alloc(), Some(&suite))
            .ok_or("Could not open menu preferences.")?;
        Ok((prefs, NSString::from_str(&self.preference_key)))
    }

    pub(super) fn restore(&mut self) -> Result<(), String> {
        let (prefs, key) = self.preferences()?;
        if !crate::preferences::flag("forgetServer") && prefs.boolForKey(&key) {
            self.start()?;
        }
        Ok(())
    }

    pub(super) fn start_and_remember(&mut self) -> Result<(), String> {
        let (prefs, key) = self.preferences()?;
        self.start()?;
        if self.listener.is_some() {
            prefs.setBool_forKey(true, &key);
        }
        Ok(())
    }

    pub(super) fn stop_and_remember(&mut self) -> Result<(), String> {
        let (prefs, key) = self.preferences()?;
        self.stop()?;
        prefs.removeObjectForKey(&key);
        Ok(())
    }

    fn authority(&self) -> String {
        let host = &self.options.host;
        if host.contains(':') {
            format!("[{host}]:{}", self.options.port)
        } else {
            format!("{host}:{}", self.options.port)
        }
    }

    fn connect(&self, timeout: Duration) -> io::Result<TcpStream> {
        let mut error = io::Error::other("Server address must be loopback");
        for address in (self.options.host.as_str(), self.options.port)
            .to_socket_addrs()?
            .filter(|s| s.ip().is_loopback())
        {
            match TcpStream::connect_timeout(&address, timeout) {
                Ok(stream) => return Ok(stream),
                Err(e) => error = e,
            }
        }
        Err(error)
    }

    fn get(&self, path: &str) -> io::Result<Vec<u8>> {
        let (status, body) = self.request(&format!(
            "GET {path} HTTP/1.0\r\nHost: {}\r\nConnection: close\r\n\r\n",
            self.authority()
        ))?;
        if status != 200 {
            return Err(io::Error::other("Unexpected HTTP status"));
        }
        Ok(body)
    }

    /// Send one raw request and read the status code and body, within half a second.
    fn request(&self, head: &str) -> io::Result<(u16, Vec<u8>)> {
        let timeout = Duration::from_millis(500);
        let mut stream = self.connect(timeout)?;
        stream.set_write_timeout(Some(timeout))?;
        stream.write_all(head.as_bytes())?;
        let mut data = Vec::new();
        let deadline = Instant::now() + timeout;
        let mut buf = [0; 4096];
        while data.len() < 32 * 1024 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            stream.set_read_timeout(Some(remaining))?;
            let count = stream.read(&mut buf)?;
            if count == 0 {
                break;
            }
            data.extend_from_slice(&buf[..count]);
        }
        let status = std::str::from_utf8(data.get(..12).unwrap_or_default())
            .ok()
            .filter(|line| line.starts_with("HTTP/1."))
            .and_then(|line| line.get(9..12))
            .and_then(|code| code.parse().ok())
            .ok_or_else(|| io::Error::other("Invalid HTTP status line"))?;
        let end = data
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| io::Error::other("Invalid HTTP headers"))?;
        Ok((status, data.split_off(end + 4)))
    }

    fn probe(&self) -> Status {
        let body = match self.get("/api/health") {
            Ok(body) => body,
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => return Status::Off,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                return Status::Unavailable;
            }
            Err(_) => return Status::Occupied,
        };
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&body) else {
            return Status::Occupied;
        };
        // An older server has no authenticated API. Do not adopt it and do not
        // open its page: the user must update so both ends share one policy.
        if json["ok"] == true && json["service"] == "rc-troll" && json["protocol"] == 1 {
            Status::External
        } else {
            Status::Occupied
        }
    }

    fn set_address(&mut self, address: rc_troll_config::ServerConfig) {
        self.options.host = address.host;
        self.options.port = address.port;
    }
    fn refresh_address(&mut self) {
        let Some(address) = self.pending_address.take() else {
            return;
        };
        let previous = rc_troll_config::ServerConfig {
            host: self.options.host.clone(),
            port: self.options.port,
        };
        self.set_address(address.clone());
        if self.listener.is_some() {
            let pid = std::process::id();
            if !self
                .get("/api/health")
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .is_some_and(|v| v["service"] == "rc-troll" && v["pid"] == pid)
            {
                self.set_address(previous);
                self.pending_address = Some(address);
            }
        }
    }
    fn requested_address(&mut self, address: rc_troll_config::ServerConfig) {
        if self.options.host == address.host && self.options.port == address.port {
            self.pending_address = None;
        } else {
            self.pending_address = Some(address);
            self.refresh_address();
        }
    }

    pub(super) fn status(&mut self) -> Result<Status, String> {
        if self.listener.as_ref().is_some_and(|l| l.finished()) {
            self.stop()?;
        }
        self.refresh_address();
        if self.listener.is_some() {
            return Ok(Status::Owned);
        }
        Ok(self.probe())
    }

    pub(super) fn start(&mut self) -> Result<(), String> {
        match self.status()? {
            Status::External | Status::Owned => return Ok(()),
            Status::Occupied => {
                return Err(format!("Another service is using {}.", self.authority()));
            }
            Status::Unavailable => {
                return Err("The web server did not answer. Try again.".into());
            }
            Status::Off => (),
        }
        self.listener = Some(
            self.desktop
                .start(self.options.config.clone(), self.options.port_override)?,
        );
        Ok(())
    }

    /// The console URL for the app window, with a fresh one-time launch code.
    pub(super) fn open_url(&mut self, target: Option<(String, String)>) -> Result<String, String> {
        let status = self.status()?;
        if status == Status::Off {
            return Err(
                t("The web server is stopped. Right-click the menu bar icon to start it.").into(),
            );
        }
        if !matches!(status, Status::Owned | Status::External) || self.probe() != Status::External {
            return Err("The web server is unavailable.".into());
        }
        let code = if status == Status::Owned {
            self.desktop.bootstrap_fragment()
        } else {
            self.external_launch_code()?
        };
        Ok(console_url(&self.authority(), &code, target))
    }

    /// Check who listens before any secret leaves this process.
    fn verified_listener(&self) -> Result<Vec<i32>, String> {
        let processes = listening_processes(self.options.port)?;
        // SAFETY: getuid takes no arguments and cannot fail.
        verify_listener(&processes, unsafe { libc::getuid() })
            .map_err(|reason| format!("{reason} {}", external_guidance()))?;
        Ok(processes.iter().map(|p| p.pid).collect())
    }

    /// Why Open Console cannot work for the independent server on the port, or `None`.
    /// No secret is sent here.
    fn console_guidance(&self) -> Option<String> {
        let pids = match self.verified_listener() {
            Ok(pids) => pids,
            Err(reason) => return Some(reason),
        };
        if pids.iter().any(|pid| self.refused_launch.contains(pid)) {
            return Some(tf(
                "Opening this server's console failed before. {guidance}",
                &[("guidance", external_guidance())],
            ));
        }
        read_owner_token(&self.state_dir()).err()
    }

    fn state_dir(&self) -> std::path::PathBuf {
        self.desktop.running_config(None).0.agents.state_dir
    }

    /// Ask a verified, same-user rc-troll server for a one-time console code.
    fn external_launch_code(&mut self) -> Result<String, String> {
        let pids = self.verified_listener()?;
        let token = read_owner_token(&self.state_dir())?;
        let authority = self.authority();
        let head = format!(
            "POST /api/auth/launch HTTP/1.0\r\nHost: {authority}\r\nOrigin: http://{authority}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        );
        let result = self
            .request(&head)
            .map_err(|e| {
                tf(
                    "The server did not answer: {error}. {guidance}",
                    &[("error", &e.to_string()), ("guidance", external_guidance())],
                )
            })
            .and_then(|(status, body)| launch_outcome(status, &body));
        if result.is_err() {
            self.refused_launch.extend(pids);
        }
        result
    }

    /// The reading that the menu and Settings draw from.
    fn snapshot(&self, status: Status) -> Snapshot {
        let (config, error) = self.desktop.running_config(self.listener.as_ref());
        Snapshot {
            status,
            address: self.authority(),
            config_error: error,
            running: self
                .listener
                .as_ref()
                .map(|_| Running::from_config(&config)),
            console: (status == Status::External)
                .then(|| self.console_guidance())
                .flatten(),
        }
    }

    pub(super) fn stop(&mut self) -> Result<(), String> {
        let listener = self
            .listener
            .take()
            .ok_or("This app did not start the web server.")?;
        self.desktop.stop(listener)
    }

    pub(super) fn shutdown(&mut self) {
        if self.listener.is_some()
            && let Err(e) = self.stop()
        {
            eprintln!("Could not stop the web server: {e}");
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Exercise the host and port used by Open, with an embedded listener that watches the same file.
pub(super) fn check_address_reload() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let path = dir.path().join("config.toml");
    let listen = || std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string());
    let port =
        |l: &std::net::TcpListener| l.local_addr().map(|v| v.port()).map_err(|e| e.to_string());
    let first = listen()?;
    let next = listen()?;
    let occupied = listen()?;
    let initial = port(&first)?;
    let new_port = port(&next)?;
    let busy_port = port(&occupied)?;
    let state = dir.path().join("state");
    let write = |port| {
        std::fs::write(
            &path,
            format!(
                "[server]\nport = {port}\n[agents]\nstate_dir = \"{}\"\n",
                state.display()
            ),
        )
        .map_err(|e| e.to_string())
    };
    let address = |port| rc_troll_config::ServerConfig {
        host: "127.0.0.1".into(),
        port,
    };
    let options = MenuOptions {
        host: "127.0.0.1".into(),
        port: initial,
        config: Some(path.clone()),
        check: false,
        port_override: None,
    };
    write(initial)?;
    let mut owner = Server::new(options)?;
    drop(first);
    drop(next);
    owner.start()?;
    let pid = std::process::id();
    let accepted = |owner: &mut Server, port, should_fail| {
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            owner.refresh_address();
            let health = owner
                .get("/api/health")
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
            if owner.options.port == port
                && health.is_some_and(|v| {
                    v["pid"] == pid
                        && v["port"] == port
                        && (v["configError"].as_str().is_some_and(|s| !s.is_empty()) == should_fail)
                })
            {
                return Ok(());
            }
            if Instant::now() > until {
                return Err(format!(
                    "Server did not report expected outcome for port {port}"
                ));
            }
            thread::sleep(Duration::from_millis(60));
        }
    };
    write(busy_port)?;
    owner.requested_address(address(busy_port));
    accepted(&mut owner, initial, true)?;
    write(new_port)?;
    owner.requested_address(address(new_port));
    accepted(&mut owner, new_port, false)?;
    owner.stop()?;
    println!(
        "Verified owned server address survives a failed rebind and follows a successful rebind."
    );
    Ok(())
}
#[derive(Clone)]
pub(super) enum Action {
    Restore,
    Address(Box<rc_troll_config::Config>),
    Status,
    Inspect,
    Phone(rc_troll_server::PhoneAction),
    /// Revoke one device by its full key, or every device when the key is `None`.
    Revoke(Option<String>),
    Start,
    Stop,
    Open,
    OpenSession {
        session: String,
        host: String,
        /// Why the jump to a terminal failed, or empty. An error of the server joins it.
        reason: String,
    },
}

pub(super) struct Control {
    pub desktop: rc_troll_server::Desktop,
    tx: std::sync::mpsc::Sender<Action>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Control {
    pub(super) fn new(options: MenuOptions) -> Result<Self, String> {
        let mut server = Server::with_writer(options, true)?;
        let desktop = server.desktop.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = thread::Builder::new()
            .name("rc-troll-menu-server".into())
            .spawn(move || {
                for action in rx {
                    let user_action = matches!(
                        action,
                        Action::Phone(_)
                            | Action::Revoke(_)
                            | Action::Start
                            | Action::Stop
                            | Action::Open
                            | Action::OpenSession { .. }
                    );
                    let refresh = matches!(
                        action,
                        Action::Inspect
                            | Action::Restore
                            | Action::Phone(_)
                            | Action::Revoke(_)
                            | Action::Start
                            | Action::Stop
                            | Action::Address(_)
                    );
                    let result = match action {
                        Action::Inspect => Ok(()),
                        Action::Phone(action) => server
                            .listener
                            .as_ref()
                            .ok_or_else(|| "Start this app’s web server first.".to_owned())
                            .and_then(|l| server.desktop.phone(l, action).map(|_| ())),
                        Action::Revoke(peer) => server
                            .listener
                            .as_ref()
                            .ok_or_else(|| "Start this app’s web server first.".to_owned())
                            .and_then(|l| {
                                server
                                    .desktop
                                    .revoke_devices(l, peer.as_deref())
                                    .map(|_| ())
                            }),
                        Action::Status => server.status().map(|status| {
                            let snapshot = server.snapshot(status);
                            super::on_main(move |c| {
                                c.server_updated(snapshot, None);
                                c.show_menu(status);
                            })
                        }),
                        Action::Address(config) => {
                            if server.listener.is_none() {
                                server.desktop.reconfigure(*config.clone());
                            }
                            server.requested_address(config.server);
                            Ok(())
                        }
                        Action::Restore => server.restore(),
                        Action::Start => server.start_and_remember(),
                        Action::Stop => server.stop_and_remember(),
                        Action::Open => server
                            .open_url(None)
                            .map(|url| super::on_main(move |c| c.open_console_window(url))),
                        Action::OpenSession {
                            session,
                            host,
                            reason,
                        } => server
                            .open_url(Some((session, host)))
                            // The reason of the jump stays above the reason of the server.
                            .map_err(|error| format!("{reason}\n{error}").trim_start().to_owned())
                            .map(|url| super::on_main(move |c| c.open_console_window(url))),
                    };
                    if refresh && let Ok(state) = server.status() {
                        let snapshot = server.snapshot(state);
                        let phone = server
                            .listener
                            .as_ref()
                            .and_then(|l| {
                                server
                                    .desktop
                                    .phone(l, rc_troll_server::PhoneAction::Status)
                                    .ok()
                            })
                            .unwrap_or_default();
                        super::on_main(move |c| c.server_updated(snapshot, Some(phone)));
                    }
                    // Only an action that shows progress ends it. A poll must not clear it.
                    if user_action {
                        let failed = result.is_err();
                        super::on_main(move |c| c.server_action_done(failed));
                    }
                    if let Err(error) = result {
                        super::on_main(move |c| {
                            if c.settings_error(&error) {
                                return;
                            }
                            c.open();
                            c.error(error);
                        });
                    }
                }
                server.shutdown();
            })
            .map_err(|e| e.to_string())?;
        tx.send(Action::Restore)
            .map_err(|_| "Server controller stopped")?;
        Ok(Self {
            tx,
            desktop,
            thread: Some(thread),
        })
    }
    pub(super) fn send(&self, action: Action) -> Result<(), String> {
        self.tx
            .send(action)
            .map_err(|_| "Server controller stopped".into())
    }
    pub(super) fn shutdown(mut self) {
        drop(self.tx);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: i32, uid: u32, path: &str) -> ListenerProcess {
        ListenerProcess {
            pid,
            uid,
            executable: Some(path.into()),
        }
    }

    #[test]
    fn only_a_same_user_rc_troll_listener_may_receive_the_owner_token() {
        let ours = process(10, 501, "/opt/homebrew/bin/rc-troll");
        assert!(verify_listener(std::slice::from_ref(&ours), 501).is_ok());
        assert!(
            verify_listener(std::slice::from_ref(&ours), 502)
                .unwrap_err()
                .contains("another user")
        );
        let stranger = process(11, 501, "/usr/local/bin/python3");
        assert!(
            verify_listener(&[ours.clone(), stranger], 501)
                .unwrap_err()
                .contains("not an rc-troll binary")
        );
        let lookalike = process(12, 501, "/tmp/rc-troll-evil");
        assert!(verify_listener(&[lookalike], 501).is_err());
        let unknown = ListenerProcess {
            pid: 13,
            uid: 501,
            executable: None,
        };
        assert!(verify_listener(&[unknown], 501).is_err());
        assert!(verify_listener(&[], 501).is_err());
    }

    #[test]
    fn a_console_url_keeps_the_session_selection_in_the_fragment() {
        assert_eq!(
            console_url("127.0.0.1:8787", "abc", None),
            "http://127.0.0.1:8787/#token=abc"
        );
        assert_eq!(
            console_url(
                "127.0.0.1:8787",
                "abc",
                Some(("id/one two".into(), "Local".into()))
            ),
            "http://127.0.0.1:8787/#token=abc&session=id%2Fone%20two&host=Local"
        );
    }

    #[test]
    fn only_a_launch_code_opens_the_console_and_failures_give_guidance() {
        assert_eq!(launch_outcome(200, br#"{"code":"abc"}"#).unwrap(), "abc");
        for (status, body) in [
            (200, &b"{}"[..]),
            (401, &b""[..]),
            (403, &b""[..]),
            (404, &b""[..]),
            (500, &b""[..]),
        ] {
            let error = launch_outcome(status, body).unwrap_err();
            assert!(error.contains("rc-troll serve --open"), "{status}: {error}");
        }
    }

    /// A stranger answers health as rc-troll. The app refuses before it sends
    /// the owner token: the listener never receives an Authorization header.
    #[test]
    fn a_lookalike_listener_never_receives_the_owner_token() {
        use std::net::TcpListener;
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir(&state).unwrap();
        let token = "ab".repeat(32);
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(state.join("owner.token"))
                .unwrap();
            file.write_all(token.as_bytes()).unwrap();
        }
        assert_eq!(read_owner_token(&state).unwrap(), token);
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let config = dir.path().join("config.toml");
        std::fs::write(
            &config,
            format!(
                "[server]\nport = {port}\n[agents]\nstate_dir = \"{}\"\n",
                state.display()
            ),
        )
        .unwrap();
        let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = received.clone();
        thread::spawn(move || {
            for stream in socket.incoming().flatten() {
                let mut stream = stream;
                stream
                    .set_read_timeout(Some(Duration::from_millis(300)))
                    .unwrap();
                let mut buf = [0; 4096];
                let count = stream.read(&mut buf).unwrap_or(0);
                log.lock().unwrap().extend_from_slice(&buf[..count]);
                let body = r#"{"ok":true,"service":"rc-troll","protocol":1}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let mut server = Server::new(MenuOptions {
            host: "127.0.0.1".into(),
            port,
            config: Some(config),
            check: false,
            port_override: None,
        })
        .unwrap();
        assert_eq!(server.probe(), Status::External);
        let guidance = server.snapshot(Status::External).console.unwrap();
        assert!(guidance.contains("not an rc-troll binary"), "{guidance}");
        let refused = server.external_launch_code().unwrap_err();
        assert!(refused.contains("rc-troll serve --open"), "{refused}");
        let bytes = received.lock().unwrap().clone();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(&token), "the token left the app");
        assert!(!text.to_ascii_lowercase().contains("authorization"));
    }

    #[test]
    fn a_shared_or_linked_token_file_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("owner.token");
        std::fs::write(&path, "ab".repeat(32)).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            read_owner_token(dir.path())
                .unwrap_err()
                .contains("not private")
        );
        let linked = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(&path, linked.path().join("owner.token")).unwrap();
        assert!(read_owner_token(linked.path()).is_err());
    }

    /// A real run against `rc-troll serve`. Set RC_TROLL_SERVE_BINARY to the built
    /// executable and run with `--ignored`. It uses temporary state and a free port.
    #[test]
    #[ignore]
    fn a_real_cli_server_opens_its_console_only_with_the_shared_owner_token() {
        let binary = std::env::var("RC_TROLL_SERVE_BINARY").expect("RC_TROLL_SERVE_BINARY");
        let dir = tempfile::tempdir().unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let write_config = |name: &str, state: &std::path::Path| {
            let path = dir.path().join(name);
            std::fs::write(
                &path,
                format!(
                    "[server]\nport = {port}\n[agents]\nstate_dir = \"{}\"\nclaude_config_dirs = []\ncodex_home = \"{}\"\n",
                    state.display(),
                    dir.path().join("codex").display()
                ),
            )
            .unwrap();
            path
        };
        let shared = dir.path().join("state");
        let other = dir.path().join("other-state");
        let config = write_config("serve.toml", &shared);
        let mut child = Command::new(&binary)
            .args(["serve", "--no-connect", "--config"])
            .arg(&config)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let options = |config: std::path::PathBuf| MenuOptions {
            host: "127.0.0.1".into(),
            port,
            config: Some(config),
            check: false,
            port_override: None,
        };
        let mut app = Server::new(options(config.clone())).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while app.probe() != Status::External {
            assert!(Instant::now() < until, "rc-troll serve did not start");
            thread::sleep(Duration::from_millis(100));
        }
        let outcome = (|| {
            assert_eq!(app.snapshot(Status::External).console, None);
            let code = app.external_launch_code()?;
            let body = format!("{{\"token\":\"{code}\"}}");
            let authority = app.authority();
            let (status, _) = app
                .request(&format!(
                    "POST /api/auth HTTP/1.0\r\nHost: {authority}\r\nOrigin: http://{authority}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                ))
                .map_err(|e| e.to_string())?;
            assert_eq!(status, 200, "the launch code opens a session");
            let mut stranger = Server::new(options(write_config("other.toml", &other))).unwrap();
            std::fs::create_dir_all(&other).unwrap();
            rc_troll_server::Desktop::new(
                rc_troll_config::Config::load(Some(&dir.path().join("other.toml"))).unwrap(),
                true,
            )
            .unwrap();
            let refused = stranger.external_launch_code().unwrap_err();
            assert!(refused.contains("another state folder"), "{refused}");
            let guidance = stranger.snapshot(Status::External).console.unwrap();
            assert!(guidance.contains("failed before"), "{guidance}");
            Ok::<_, String>(())
        })();
        let _ = child.kill();
        let _ = child.wait();
        outcome.unwrap();
    }
}

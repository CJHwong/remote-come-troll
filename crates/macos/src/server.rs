//! Only an in-process listener started by this controller can be stopped by it.
use super::MenuOptions;
use objc2::AnyThread;
use objc2_foundation::{NSString, NSUserDefaults};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Off,
    Owned,
    External,
    Occupied,
    /// The listener did not answer in time. This is not the same as Off.
    Unavailable,
}

/// One reading of the live listener shared by the menu and Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub status: Status,
    pub address: String,
}

pub(super) struct Server {
    listener: Option<rc_troll_server::Listener>,
    desktop: rc_troll_server::Desktop,
    pending_address: Option<rc_troll_config::ServerConfig>,
    preference_key: String,
    options: MenuOptions,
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
        let digest = Sha256::digest(path.as_os_str().as_encoded_bytes());
        Ok(Self {
            preference_key: format!("serverOn-{digest:x}"),
            listener: None,
            desktop,
            pending_address: None,
            options,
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
        let timeout = Duration::from_millis(500);
        let mut stream = self.connect(timeout)?;
        stream.set_write_timeout(Some(timeout))?;
        write!(
            stream,
            "GET {path} HTTP/1.0\r\nHost: {}\r\nConnection: close\r\n\r\n",
            self.authority()
        )?;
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
        if !data.starts_with(b"HTTP/1.1 200 ") && !data.starts_with(b"HTTP/1.0 200 ") {
            return Err(io::Error::other("Unexpected HTTP status"));
        }
        let end = data
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| io::Error::other("Invalid HTTP headers"))?;
        Ok(data.split_off(end + 4))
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

    pub(super) fn open(&mut self) -> Result<(), String> {
        if !matches!(self.status()?, Status::Owned | Status::External)
            || self.probe() != Status::External
        {
            return Err("The web server is unavailable.".into());
        }
        let fragment = self.desktop.bootstrap_fragment();
        let status = Command::new("/usr/bin/open")
            .arg(format!("http://{}/#token={fragment}", self.authority()))
            .status()
            .map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("Could not open the web console ({status})."))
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
                            let snapshot = Snapshot {
                                status,
                                address: server.authority(),
                            };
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
                        Action::Open => server.open(),
                    };
                    if refresh && let Ok(state) = server.status() {
                        let address = server.authority();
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
                        super::on_main(move |c| {
                            c.server_updated(
                                Snapshot {
                                    status: state,
                                    address,
                                },
                                Some(phone),
                            )
                        });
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

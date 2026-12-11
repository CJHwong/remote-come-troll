//! Only a child launched by this menu can be stopped by it.
use super::MenuOptions;
use objc2::AnyThread;
use objc2_foundation::{NSString, NSUserDefaults};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// A Finder or login launch does not inherit the shell's PATH.
fn launch_path() -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".local/share/mise/shims"));
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    let mut unique = Vec::new();
    for dir in dirs {
        if !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    std::env::join_paths(unique).unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Off,
    Owned,
    External,
    Occupied,
}

pub(super) struct Server {
    child: Option<Child>,
    pending_address: Option<rc_troll_config::ServerConfig>,
    binary: PathBuf,
    preference_key: String,
    options: MenuOptions,
    quitting: std::sync::Arc<std::sync::atomic::AtomicBool>,
    last_output: std::sync::Arc<std::sync::Mutex<String>>,
}

impl Server {
    pub(super) fn new(options: MenuOptions) -> Result<Self, String> {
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
            child: None,
            pending_address: None,
            binary: std::env::current_exe().map_err(|e| e.to_string())?,
            options,
            quitting: Default::default(),
            last_output: Default::default(),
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
        if prefs.boolForKey(&key) {
            self.start()?;
        }
        Ok(())
    }

    pub(super) fn start_and_remember(&mut self) -> Result<(), String> {
        let (prefs, key) = self.preferences()?;
        self.start()?;
        if self.child.is_some() {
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
            Err(_) => return Status::Occupied,
        };
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&body) else {
            return Status::Occupied;
        };
        if json["ok"] != true {
            return Status::Occupied;
        }
        if json["service"] == "rc-troll" {
            return Status::External;
        }
        // Older releases expose only {"ok":true}. Verify the product page before opening it.
        let recognized = json.get("service").is_none()
            && self.get("/").is_ok_and(|html| {
                html.windows(b"<title>Remote Come Troll</title>".len())
                    .any(|s| s == b"<title>Remote Come Troll</title>")
            });
        if recognized {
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
        if let Some(child) = &self.child {
            let pid = child.id();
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
        if let Some(child) = &mut self.child {
            if child.try_wait().map_err(|e| e.to_string())?.is_none() {
                self.refresh_address();
                return Ok(Status::Owned);
            }
            let status = child
                .try_wait()
                .map_err(|e| e.to_string())?
                .map(|status| status.to_string())
                .unwrap_or_else(|| "unknown status".into());
            let last = self
                .last_output
                .lock()
                .map(|line| line.clone())
                .unwrap_or_default();
            tracing::error!(status = %status, last, "server exited");
            self.child = None;
        }
        self.refresh_address();
        Ok(self.probe())
    }

    pub(super) fn start(&mut self) -> Result<(), String> {
        match self.status()? {
            Status::External | Status::Owned => return Ok(()),
            Status::Occupied => {
                return Err(format!("Another service is using {}.", self.authority()));
            }
            Status::Off => (),
        }
        let mut command = Command::new(&self.binary);
        command.env("PATH", launch_path());
        if std::env::var_os("LANG").is_none() {
            command.env("LANG", "en_US.UTF-8");
        }
        command.arg("serve");
        if let Some(path) = &self.options.config {
            command.arg("--config").arg(path);
        }
        if let Some(port) = self.options.port_override {
            command.arg("--port").arg(port.to_string());
        }
        command.stdin(Stdio::null()).stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|e| format!("Could not start the web server: {e}"))?;
        if let Some(stderr) = child.stderr.take() {
            let last = self.last_output.clone();
            thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(stderr)
                    .lines()
                    .map_while(Result::ok)
                {
                    if line.trim().is_empty() {
                        continue;
                    }
                    tracing::warn!(target: "server", "{line}");
                    if let Ok(mut slot) = last.lock() {
                        *slot = line;
                    }
                }
            });
        }
        self.child = Some(child);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = self
                .child
                .as_mut()
                .expect("owned child")
                .try_wait()
                .map_err(|e| e.to_string())?
            {
                self.child = None;
                return Err(format!("The web server exited during startup ({status})."));
            }
            if self.quitting.load(std::sync::atomic::Ordering::Relaxed) {
                return self.stop();
            }
            if self.probe() == Status::External {
                return Ok(());
            }
            if Instant::now() >= deadline {
                self.stop()?;
                return Err("The web server did not become ready.".into());
            }
            thread::sleep(Duration::from_millis(80));
        }
    }

    pub(super) fn open(&mut self) -> Result<(), String> {
        if !matches!(self.status()?, Status::Owned | Status::External)
            || self.probe() != Status::External
        {
            return Err("The web server is unavailable.".into());
        }
        let status = Command::new("/usr/bin/open")
            .arg(format!("http://{}/", self.authority()))
            .status()
            .map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("Could not open the web console ({status})."))
        }
    }

    pub(super) fn stop(&mut self) -> Result<(), String> {
        let Some(child) = self.child.as_mut() else {
            return Err("This app did not start the web server.".into());
        };
        if child.try_wait().map_err(|e| e.to_string())?.is_none() {
            // An unreaped child still owns its PID. No signal ever targets an external listener.
            let result = unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
            if result != 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::ESRCH) {
                    return Err(err.to_string());
                }
            }
            let deadline = Instant::now() + Duration::from_secs(4);
            while child.try_wait().map_err(|e| e.to_string())?.is_none() {
                if Instant::now() >= deadline {
                    child.kill().map_err(|e| e.to_string())?;
                    child.wait().map_err(|e| e.to_string())?;
                    break;
                }
                thread::sleep(Duration::from_millis(40));
            }
        }
        self.child = None;
        Ok(())
    }

    pub(super) fn shutdown(&mut self) {
        if self.child.is_some()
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

/// Exercise the host and port used by Open, with a real owned child that watches the same file.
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
    let write = |port| {
        std::fs::write(&path, format!("[server]\nport = {port}\n")).map_err(|e| e.to_string())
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
    let mut owner = Server::new(options)?;
    drop(first);
    drop(next);
    write(initial)?;
    owner.start()?;
    let pid = owner.child.as_ref().unwrap().id();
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
    Address(rc_troll_config::ServerConfig),
    Status,
    Start,
    Stop,
    Open,
}

pub(super) struct Control {
    tx: std::sync::mpsc::Sender<Action>,
    quitting: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Control {
    pub(super) fn new(options: MenuOptions) -> Result<Self, String> {
        let mut server = Server::new(options)?;
        let quitting = server.quitting.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = thread::Builder::new()
            .name("rc-troll-menu-server".into())
            .spawn(move || {
                for action in rx {
                    let result = match action {
                        Action::Status => server
                            .status()
                            .map(|state| super::on_main(move |c| c.show_menu(state))),
                        Action::Address(address) => {
                            server.requested_address(address);
                            Ok(())
                        }
                        Action::Restore => server.restore(),
                        Action::Start => server.start_and_remember(),
                        Action::Stop => server.stop_and_remember(),
                        Action::Open => server.open(),
                    };
                    if let Err(error) = result {
                        super::on_main(move |c| {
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
            quitting,
            thread: Some(thread),
        })
    }
    pub(super) fn send(&self, action: Action) -> Result<(), String> {
        self.tx
            .send(action)
            .map_err(|_| "Server controller stopped".into())
    }
    pub(super) fn shutdown(mut self) {
        self.quitting
            .store(true, std::sync::atomic::Ordering::Relaxed);
        drop(self.tx);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

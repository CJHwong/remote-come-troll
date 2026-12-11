mod log;

use crate::{
    config::Config,
    error::{ApiError, Result},
};
use log::Log;
use serde_json::{Value, json};
use std::{
    ffi::CString,
    fs::{self, DirBuilder},
    io,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt},
    },
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    process::{Child, Command},
    sync::watch,
    time::timeout,
};

const READY_TIMEOUT: Duration = Duration::from_secs(12);
pub struct Connect {
    enabled: bool,
    pipe_path: String,
    pipe_identity: PathBuf,
    allow: Vec<String>,
    port: u16,
    child: Option<Child>,
    address: String,
    error: String,
    log: Arc<Mutex<Log>>,
}
fn error(message: impl Into<String>) -> ApiError {
    ApiError::new(502, "connect", message)
}

fn device_key(key: &str) -> std::result::Result<String, String> {
    let key = key.strip_prefix("nodekey:").unwrap_or(key);
    if key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(key.into())
    } else {
        Err("connect.allow must contain device public keys".into())
    }
}

pub(crate) fn pipe_program(pipe_path: &str) -> Option<PathBuf> {
    if !pipe_path.is_empty() {
        return crate::transport::local_program(pipe_path);
    }
    let executable = std::env::current_exe().ok()?;
    let directory = executable.parent()?;
    let bundled = directory.join("..").join("Resources").join("rc-troll-pipe");
    for candidate in [directory.join("rc-troll-pipe"), bundled] {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let local = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".local/bin/rc-troll-pipe"));
    crate::transport::local_program("rc-troll-pipe")
        .or_else(|| local.and_then(|path| crate::transport::local_program(&path.to_string_lossy())))
}

impl Connect {
    pub fn new(config: &Config, allowed: bool) -> Self {
        let c = &config.connect;
        Self {
            enabled: allowed,
            pipe_path: c.pipe_path.clone(),
            pipe_identity: c.pipe_identity.clone(),
            allow: c.allow.clone(),
            port: c.port.unwrap_or(config.server.port),
            child: None,
            address: String::new(),
            error: String::new(),
            log: Arc::default(),
        }
    }
    /// The pipe ships inside the app bundle and is also built next to the server,
    /// so resolve it without assuming a shell path.
    fn program(&self) -> Option<PathBuf> {
        pipe_program(&self.pipe_path)
    }
    fn command(&self) -> Command {
        let binary = self
            .program()
            .unwrap_or_else(|| PathBuf::from("rc-troll-pipe"));
        let mut cmd = Command::new(binary);
        cmd.env("PATH", crate::transport::local_path());
        if std::env::var_os("LANG").is_none() {
            cmd.env("LANG", "en_US.UTF-8");
        }
        cmd
    }
    pub async fn preflight(&self) -> Result<()> {
        if self.program().is_none() {
            let at = if self.pipe_path.is_empty() {
                "the app bundle or PATH".into()
            } else {
                self.pipe_path.clone()
            };
            return Err(error(format!("rc-troll-pipe is not installed at {at}")));
        }
        let parent = self
            .pipe_identity
            .parent()
            .ok_or_else(|| error("missing identity directory"))?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(|e| error(e.to_string()))?;
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        match fs::symlink_metadata(&self.pipe_identity) {
            Ok(meta) if !meta.is_file() || meta.uid() != uid || meta.mode() & 0o077 != 0 => {
                Err(error(format!(
                    "{} must be owner-only; run chmod 600 on it",
                    self.pipe_identity.display()
                )))
            }
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let path = CString::new(parent.as_os_str().as_bytes())
                    .map_err(|_| error("invalid identity directory"))?;
                // SAFETY: path is a valid null-terminated C string.
                if unsafe { libc::access(path.as_ptr(), libc::W_OK) } != 0 {
                    return Err(error(format!("{} is not writable", parent.display())));
                }
                Ok(())
            }
            Err(e) => Err(error(e.to_string())),
        }
    }

    pub(super) fn running(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        match child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) => {
                self.child.take();
                false
            }
            Err(e) => {
                self.error = format!("could not inspect the remote listener: {e}");
                false
            }
        }
    }

    pub async fn status(&mut self) -> Value {
        let running = self.running();
        let address = if running { &*self.address } else { "" };
        let devices = self.log.lock().unwrap_or_else(|p| p.into_inner()).devices();
        json!({"enabled":self.enabled,"running":running,"address":address,"port":self.port,"error":self.error,"devices":devices,
            "pairUri":if running{format!("remote-come-troll://pair?v=3&ticket={address}&port={}",self.port)}else{String::new()}})
    }

    fn allow_start(&self) -> Result<()> {
        if !self.enabled {
            return Err(ApiError::new(
                403,
                "connect",
                "Remote access is disabled by --no-connect.",
            ));
        }
        Ok(())
    }

    fn device_keys(&self) -> Result<Vec<String>> {
        self.allow
            .iter()
            .map(|key| device_key(key).map_err(|e| ApiError::new(409, "connect", e)))
            .collect()
    }

    fn generate_identity(&self) -> Result<()> {
        if self.pipe_identity.exists() {
            return Ok(());
        }
        use std::io::{Read, Write};
        use std::os::unix::fs::OpenOptionsExt;
        let mut bytes = [0u8; 32];
        fs::File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(&mut bytes))
            .map_err(|e| error(format!("could not generate the pipe identity: {e}")))?;
        let text: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&self.pipe_identity)
        {
            Ok(mut file) => file
                .write_all(text.as_bytes())
                .and_then(|()| file.write_all(b"\n"))
                .map_err(|e| error(format!("could not write the pipe identity: {e}"))),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(error(format!("could not write the pipe identity: {e}"))),
        }
    }

    async fn launch(&mut self, keys: &[String]) -> Result<()> {
        self.allow_start()?;
        self.preflight().await?;
        self.generate_identity()?;
        let secret = fs::read_to_string(&self.pipe_identity)
            .map_err(|e| error(format!("could not read the pipe identity: {e}")))?;
        let secret = secret.trim();
        if secret.len() != 64 || !secret.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(error(
                "The pipe identity is invalid. Rotate the address to replace it.",
            ));
        }
        let mut cmd = self.command();
        cmd.env("IROH_SECRET", secret)
            .args(["listen", "--port", &self.port.to_string(), "--identity"])
            .arg(&self.pipe_identity);
        if !keys.is_empty() {
            cmd.args(["--allow", &keys.join(",")]);
        }
        // The pipe stops when stdin closes, so keep the write end in the child
        // handle and tie the listener lifetime to this server.
        let mut child = cmd
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| error(format!("could not start rc-troll-pipe: {e}")))?;
        self.log = Arc::default();
        let (tx, mut rx) = watch::channel(String::new());
        let out = child
            .stdout
            .take()
            .ok_or_else(|| error("missing pipe output"))?;
        let err = child
            .stderr
            .take()
            .ok_or_else(|| error("missing pipe log"))?;
        tokio::spawn(log::read(out, self.log.clone(), tx.clone()));
        tokio::spawn(log::read(err, self.log.clone(), tx));
        let ready = timeout(READY_TIMEOUT, rx.wait_for(|address| !address.is_empty()))
            .await
            .ok()
            .and_then(std::result::Result::ok)
            .map(|address| address.clone());
        let Some(address) = ready else {
            let _ = child.kill().await;
            return Err(error("rc-troll-pipe printed no ticket"));
        };
        if child
            .try_wait()
            .map_err(|e| error(e.to_string()))?
            .is_some()
        {
            return Err(error("rc-troll-pipe stopped during startup"));
        }
        self.address = address;
        self.child = Some(child);
        self.error.clear();
        Ok(())
    }

    pub(super) async fn preflight_start(&self) -> Result<()> {
        self.allow_start()?;
        self.device_keys()?;
        self.preflight().await
    }
    pub async fn start(&mut self) -> Result<Value> {
        if self.running() {
            return Ok(self.status().await);
        }
        let keys = self.device_keys()?;
        if let Err(mut err) = self.launch(&keys).await {
            self.error = err.message.clone();
            if err.status == 502 {
                err.status = 409;
            }
            return Err(err);
        }
        Ok(self.status().await)
    }

    pub async fn stop(&mut self) -> Result<Value> {
        if let Some(mut child) = self.child.take()
            && child
                .try_wait()
                .map_err(|e| error(e.to_string()))?
                .is_none()
        {
            if let Some(pid) = child.id() {
                // SAFETY: the pid came from a live child and SIGTERM has no memory preconditions.
                unsafe { libc::kill(pid as i32, libc::SIGTERM) };
            }
            match timeout(Duration::from_secs(4), child.wait()).await {
                Ok(status) => {
                    status.map_err(|e| error(e.to_string()))?;
                }
                Err(_) => {
                    child.kill().await.map_err(|e| error(e.to_string()))?;
                }
            }
        }
        self.address.clear();
        Ok(self.status().await)
    }

    pub async fn rotate(&mut self) -> Result<Value> {
        self.allow_start()?;
        self.device_keys()?;
        self.preflight().await?;
        self.stop().await?;
        match fs::remove_file(&self.pipe_identity) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(error(format!("could not remove the old identity: {e}"))),
        }
        self.start().await
    }
}

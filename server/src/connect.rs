mod clients;
mod log;

use crate::{
    config::Config,
    error::{ApiError, Result},
};
use clients::Clients;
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
    transport: String,
    binary: String,
    pipe_path: String,
    pipe_identity: PathBuf,
    key: PathBuf,
    allow: Vec<String>,
    port: u16,
    fixed_region: bool,
    clients: Clients,
    child: Option<Child>,
    address: String,
    error: String,
    log: Arc<Mutex<Log>>,
}
fn error(message: impl Into<String>) -> ApiError {
    ApiError::new(502, "connect", message)
}

impl Connect {
    pub fn new(config: &Config, allowed: bool) -> Self {
        let c = &config.connect;
        Self {
            enabled: allowed,
            transport: c.transport.clone(),
            binary: if c.tailcat_path.is_empty() {
                "tailcat".into()
            } else {
                c.tailcat_path.clone()
            },
            pipe_path: c.pipe_path.clone(),
            pipe_identity: c.pipe_identity.clone(),
            key: c.key_path.clone(),
            allow: c.allow.clone(),
            port: c.port.unwrap_or(config.server.port),
            fixed_region: c.fixed_region,
            clients: Clients::new(&c.key_path, &c.allow),
            child: None,
            address: String::new(),
            error: String::new(),
            log: Arc::default(),
        }
    }
    fn dumbpipe(&self) -> bool {
        self.transport == "dumbpipe"
    }
    /// The pipe ships inside the app bundle and is also built next to the server,
    /// so resolve it without assuming a shell path.
    fn pipe_program(&self) -> Option<PathBuf> {
        if !self.pipe_path.is_empty() {
            return crate::transport::local_program(&self.pipe_path);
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
        crate::transport::local_program("rc-troll-pipe").or_else(|| {
            local.and_then(|path| crate::transport::local_program(&path.to_string_lossy()))
        })
    }
    fn program(&self) -> Option<PathBuf> {
        if self.dumbpipe() {
            self.pipe_program()
        } else {
            crate::transport::local_program(&self.binary)
        }
    }
    fn identity(&self) -> &PathBuf {
        if self.dumbpipe() {
            &self.pipe_identity
        } else {
            &self.key
        }
    }
    fn keys(&self) -> std::result::Result<Vec<String>, String> {
        if self.dumbpipe() {
            Ok(self.allow.clone())
        } else {
            self.clients.keys()
        }
    }
    fn command(&self) -> Command {
        let binary = self.program().unwrap_or_else(|| {
            PathBuf::from(if self.dumbpipe() {
                "rc-troll-pipe"
            } else {
                &self.binary
            })
        });
        let mut cmd = Command::new(binary);
        cmd.env("PATH", crate::transport::local_path());
        if std::env::var_os("LANG").is_none() {
            cmd.env("LANG", "en_US.UTF-8");
        }
        cmd
    }
    pub async fn preflight(&self) -> Result<()> {
        if self.program().is_none() {
            let name = if self.dumbpipe() {
                "rc-troll-pipe"
            } else {
                "tailcat"
            };
            let at = if self.dumbpipe() && self.pipe_path.is_empty() {
                "the app bundle or PATH".into()
            } else if self.dumbpipe() {
                self.pipe_path.clone()
            } else {
                self.binary.clone()
            };
            return Err(error(format!("{name} is not installed at {at}")));
        }
        let identity = self.identity();
        let parent = identity
            .parent()
            .ok_or_else(|| error("missing identity directory"))?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(|e| error(e.to_string()))?;
        match fs::symlink_metadata(identity) {
            Ok(meta)
                if !meta.is_file()
                    || meta.uid() != unsafe { libc::getuid() }
                    || meta.mode() & 0o077 != 0 =>
            {
                Err(error(format!(
                    "{} must be owner-only; run chmod 600 on it",
                    identity.display()
                )))
            }
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let path = CString::new(parent.as_os_str().as_bytes())
                    .map_err(|_| error("invalid identity directory"))?;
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
        let keys = self.keys();
        let has_keys = keys.as_ref().is_ok_and(|keys| !keys.is_empty());
        let error = keys.as_ref().err().unwrap_or(&self.error);
        let devices = self.log.lock().unwrap_or_else(|p| p.into_inner()).devices();
        let pair = if self.dumbpipe() {
            format!(
                "remote-come-troll://pair?v=3&ticket={address}&port={}",
                self.port
            )
        } else {
            format!(
                "remote-come-troll://pair?v=1&addr={address}&port={}",
                self.port
            )
        };
        let command = if running && !self.dumbpipe() {
            format!(
                "tailcat forward --key client-default {address} {}",
                self.port
            )
        } else {
            String::new()
        };
        json!({"enabled":self.enabled,"running":running,"transport":self.transport,"address":address,"port":self.port,"error":error,"devices":devices,
            "clientCommand":command,
            "pairUri":if running{pair}else{String::new()},
            "hasAllowedDevices":has_keys,
            "canStart":self.dumbpipe()||has_keys})
    }

    fn allow_start(&self, keys: &[String]) -> Result<()> {
        if !self.enabled {
            return Err(ApiError::new(
                403,
                "connect",
                "Remote access is disabled by --no-connect.",
            ));
        }
        // The ticket is the credential in dumbpipe mode. An allow list narrows
        // it to enrolled device keys, and an empty list accepts any ticket holder.
        if !self.dumbpipe() && keys.is_empty() {
            return Err(ApiError::new(
                409,
                "connect",
                "Pair a phone or set connect.allow to a client node key.",
            ));
        }
        Ok(())
    }

    fn generate_pipe_identity(&self) -> Result<()> {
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

    async fn generate(&self) -> Result<()> {
        if self.dumbpipe() {
            return self.generate_pipe_identity();
        }
        if self.key.exists() {
            return Ok(());
        }
        let mut cmd = self.command();
        cmd.kill_on_drop(true)
            .args(["genkey", "--key"])
            .arg(&self.key);
        if self.fixed_region {
            cmd.arg("--fixed-region");
        }
        let result = timeout(
            READY_TIMEOUT,
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
        )
        .await
        .map_err(|_| error("tailcat genkey timed out"))?
        .map_err(|e| error(format!("tailcat genkey failed: {e}")))?;
        if !result.success() {
            return Err(error("tailcat genkey failed"));
        }
        if !self.key.is_file() {
            return Err(error("tailcat genkey wrote no key"));
        }
        self.preflight().await
    }

    async fn launch(&mut self, keys: &[String]) -> Result<()> {
        self.allow_start(keys)?;
        self.preflight().await?;
        self.generate().await?;
        let mut cmd = self.command();
        if self.dumbpipe() {
            let secret = fs::read_to_string(&self.pipe_identity)
                .map_err(|e| error(format!("could not read the pipe identity: {e}")))?;
            let secret = secret.trim();
            if secret.len() != 64 || !secret.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(error(
                    "The pipe identity is invalid. Rotate the address to replace it.",
                ));
            }
            let device_keys: Vec<&str> = keys
                .iter()
                .map(|key| key.strip_prefix("nodekey:").unwrap_or(key))
                .collect();
            cmd.env("IROH_SECRET", secret)
                .args(["listen", "--port", &self.port.to_string(), "--identity"])
                .arg(&self.pipe_identity);
            if !device_keys.is_empty() {
                cmd.args(["--allow", &device_keys.join(",")]);
            }
            // The pipe stops when stdin closes, so keep the write end in the
            // child handle and tie the listener lifetime to this server.
            cmd.stdin(Stdio::piped());
        } else {
            cmd.args(["serve", "--key"])
                .arg(&self.key)
                .args([
                    "--json",
                    "--log",
                    "--allow",
                    &keys.join(","),
                    &self.port.to_string(),
                ])
                .stdin(Stdio::null());
        }
        let mut child = cmd
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                error(format!(
                    "could not start {}: {e}",
                    if self.dumbpipe() {
                        "rc-troll-pipe"
                    } else {
                        "tailcat"
                    }
                ))
            })?;
        self.log = Arc::default();
        let (tx, mut rx) = watch::channel(String::new());
        let out = child
            .stdout
            .take()
            .ok_or_else(|| error("missing tailcat output"))?;
        let err = child
            .stderr
            .take()
            .ok_or_else(|| error("missing tailcat log"))?;
        tokio::spawn(log::read(out, self.log.clone(), tx.clone()));
        tokio::spawn(log::read(err, self.log.clone(), tx));
        let ready = timeout(READY_TIMEOUT, rx.wait_for(|address| !address.is_empty()))
            .await
            .ok()
            .and_then(std::result::Result::ok)
            .map(|address| address.clone());
        let Some(address) = ready else {
            let _ = child.kill().await;
            return Err(error("tailcat printed no address"));
        };
        if child
            .try_wait()
            .map_err(|e| error(e.to_string()))?
            .is_some()
        {
            return Err(error("tailcat stopped during startup"));
        }
        self.address = address;
        self.child = Some(child);
        self.error.clear();
        Ok(())
    }

    pub(super) async fn preflight_start(&self) -> Result<()> {
        let keys = self.keys().map_err(error)?;
        self.allow_start(&keys)?;
        self.preflight().await
    }
    pub async fn start(&mut self) -> Result<Value> {
        if self.running() {
            return Ok(self.status().await);
        }
        let keys = self.keys().map_err(|e| ApiError::new(409, "connect", e))?;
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
        let keys = self.keys().map_err(|e| ApiError::new(409, "connect", e))?;
        self.allow_start(&keys)?;
        self.preflight().await?;
        self.stop().await?;
        match fs::remove_file(self.identity()) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(error(format!("could not remove the old key: {e}"))),
        }
        self.start().await
    }

    pub async fn enroll(&mut self, key: &str) -> Result<String> {
        if self.dumbpipe() {
            return Err(error(
                "Dumbpipe pairs with its ticket. Turn on remote access and scan the QR code.",
            ));
        }
        if !clients::valid(key) {
            return Err(error("Invalid client node public key."));
        }
        if !self.enabled || self.running() {
            return Err(error(
                "Pair a phone while remote access is off and permitted.",
            ));
        }
        let mut keys = self.clients.keys().map_err(error)?;
        let new = !keys.iter().any(|s| s == key);
        if new {
            keys.push(key.into());
        }
        if let Err(err) = self.launch(&keys).await {
            self.error = err.message.clone();
            return Err(err);
        }
        if new && self.clients.save(key).is_err() {
            self.stop().await?;
            return Err(error("Could not save the approved device."));
        }
        Ok(format!(
            "remote-come-troll://pair?v=1&addr={}&port={}",
            self.address, self.port
        ))
    }
}

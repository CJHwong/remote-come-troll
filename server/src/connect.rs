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
    binary: String,
    key: PathBuf,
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
            binary: if c.tailcat_path.is_empty() {
                "tailcat".into()
            } else {
                c.tailcat_path.clone()
            },
            key: c.key_path.clone(),
            port: c.port.unwrap_or(config.server.port),
            fixed_region: c.fixed_region,
            clients: Clients::new(&c.key_path, &c.allow),
            child: None,
            address: String::new(),
            error: String::new(),
            log: Arc::default(),
        }
    }
    fn command(&self) -> Command {
        let binary = crate::transport::local_program(&self.binary)
            .unwrap_or_else(|| PathBuf::from(&self.binary));
        let mut cmd = Command::new(binary);
        cmd.env("PATH", crate::transport::local_path());
        if std::env::var_os("LANG").is_none() {
            cmd.env("LANG", "en_US.UTF-8");
        }
        cmd
    }
    pub async fn preflight(&self) -> Result<()> {
        if crate::transport::local_program(&self.binary).is_none() {
            return Err(error(format!(
                "tailcat is not installed at {}",
                self.binary
            )));
        }
        let parent = self
            .key
            .parent()
            .ok_or_else(|| error("missing identity directory"))?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(|e| error(e.to_string()))?;
        match fs::symlink_metadata(&self.key) {
            Ok(meta)
                if !meta.is_file()
                    || meta.uid() != unsafe { libc::getuid() }
                    || meta.mode() & 0o077 != 0 =>
            {
                Err(error(format!(
                    "{} must be owner-only; run chmod 600 on it",
                    self.key.display()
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
                self.error = format!("could not inspect tailcat listener: {e}");
                false
            }
        }
    }

    pub async fn status(&mut self) -> Value {
        let running = self.running();
        let address = if running { &*self.address } else { "" };
        let keys = self.clients.keys();
        let error = keys.as_ref().err().unwrap_or(&self.error);
        let devices = self.log.lock().unwrap_or_else(|p| p.into_inner()).devices();
        json!({"enabled":self.enabled,"running":running,"transport":"tailcat","address":address,"port":self.port,"error":error,"devices":devices,
            "clientCommand":if running{format!("tailcat forward --key client-default {address} {}",self.port)}else{String::new()},
            "pairUri":if running{format!("remote-come-troll://pair?v=1&addr={address}&port={}",self.port)}else{String::new()},
            "hasAllowedDevices":keys.is_ok_and(|k|!k.is_empty())})
    }

    fn allow_start(&self, keys: &[String]) -> Result<()> {
        if !self.enabled {
            return Err(ApiError::new(
                403,
                "connect",
                "Remote access is disabled by --no-connect.",
            ));
        }
        if keys.is_empty() {
            return Err(ApiError::new(
                409,
                "connect",
                "Pair a phone or set connect.allow to a client node key.",
            ));
        }
        Ok(())
    }

    async fn generate(&self) -> Result<()> {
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
        let mut child = self
            .command()
            .args(["serve", "--key"])
            .arg(&self.key)
            .args([
                "--json",
                "--log",
                "--allow",
                &keys.join(","),
                &self.port.to_string(),
            ])
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| error(format!("could not start tailcat: {e}")))?;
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
        let keys = self.clients.keys().map_err(error)?;
        self.allow_start(&keys)?;
        self.preflight().await
    }
    pub async fn start(&mut self) -> Result<Value> {
        if self.running() {
            return Ok(self.status().await);
        }
        let keys = self
            .clients
            .keys()
            .map_err(|e| ApiError::new(409, "connect", e))?;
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
        let keys = self
            .clients
            .keys()
            .map_err(|e| ApiError::new(409, "connect", e))?;
        self.allow_start(&keys)?;
        self.preflight().await?;
        self.stop().await?;
        match fs::remove_file(&self.key) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(error(format!("could not remove the old key: {e}"))),
        }
        self.start().await
    }

    pub async fn enroll(&mut self, key: &str) -> Result<String> {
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

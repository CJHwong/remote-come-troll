mod log;

use crate::{
    auth::Trust,
    config::Config,
    error::{ApiError, Result},
};
use log::Log;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    ffi::CString,
    fs::{self, DirBuilder},
    io,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt},
    },
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    process::{Child, Command},
    sync::watch,
    time::timeout,
};

const READY_TIMEOUT: Duration = Duration::from_secs(12);
const PAIRING_TTL: Duration = Duration::from_secs(10 * 60);

pub struct Connect {
    enabled: bool,
    pipe_path: String,
    pipe_identity: PathBuf,
    configured: Vec<String>,
    devices: Arc<Mutex<Devices>>,
    pub(crate) trust: Arc<Trust>,
    port: u16,
    pub(crate) forward_host: String,
    child: Option<Child>,
    address: String,
    error: String,
    log: Arc<Mutex<Log>>,
    pair_code: String,
    pair_expires: u64,
}

/// The effective allowlist is derived, never guessed: configured keys minus
/// revocations, plus enrolled peers. The pipe treats the file as authoritative,
/// so revocation also closes connections that are already open.
struct Devices {
    allow_path: PathBuf,
    pair_path: PathBuf,
    configured: Vec<String>,
    trust: Arc<Trust>,
}
impl Devices {
    fn allowed(&self) -> HashSet<String> {
        let revoked = self.trust.revoked_peers();
        self.configured
            .iter()
            .filter(|key| !revoked.contains(*key))
            .cloned()
            .chain(self.trust.enrolled_peers())
            .filter(|key| !revoked.contains(key))
            .collect()
    }
    fn write_allow(&self) -> std::result::Result<(), String> {
        let mut keys: Vec<String> = self.allowed().into_iter().collect();
        keys.sort();
        let mut data = keys.join("\n");
        if !data.is_empty() {
            data.push('\n');
        }
        atomic_state_write(&self.allow_path, data.as_bytes())
    }
    fn enrolled(&self, peer: &str, token: &str) -> std::result::Result<(), String> {
        self.trust.enroll_device(peer, token)?;
        self.write_allow()
    }
    fn revoke(&self, peer: Option<&str>) -> std::result::Result<usize, String> {
        let count = match peer {
            Some(peer) => usize::from(self.trust.revoke_peer(peer)?),
            None => {
                let mut peers: HashSet<String> = self.configured.iter().cloned().collect();
                peers.extend(self.trust.enrolled_peers());
                for peer in &peers {
                    self.trust.revoke_peer(peer)?;
                }
                peers.len()
            }
        };
        self.write_allow()?;
        Ok(count)
    }
}

fn atomic_state_write(path: &Path, data: &[u8]) -> std::result::Result<(), String> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| "invalid state path".to_owned())?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    use std::os::unix::fs::PermissionsExt;
    temp.as_file_mut()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    temp.write_all(data).map_err(|e| e.to_string())?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    temp.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn random_code() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Connect {
    pub fn new(config: &Config, allowed: bool, trust: Arc<Trust>) -> Self {
        let c = &config.connect;
        let state_dir = &config.agents.state_dir;
        let configured = c.allow.clone();
        let devices = Arc::new(Mutex::new(Devices {
            allow_path: state_dir.join("connect-allow.txt"),
            pair_path: state_dir.join("pairing.json"),
            configured: configured.clone(),
            trust: trust.clone(),
        }));
        Self {
            enabled: allowed,
            pipe_path: c.pipe_path.clone(),
            pipe_identity: c.pipe_identity.clone(),
            configured,
            devices,
            trust,
            port: c.port.unwrap_or(config.server.port),
            forward_host: "127.0.0.1".into(),
            child: None,
            address: String::new(),
            error: String::new(),
            log: Arc::default(),
            pair_code: String::new(),
            pair_expires: 0,
        }
    }

    /// Forward to the address the server actually bound. A server on `::1`
    /// cannot be reached through 127.0.0.1.
    pub fn forward_to(&mut self, host: &str) {
        self.forward_host = host.to_owned();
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

    fn pair_uri(&self, running: bool) -> String {
        if !running {
            return String::new();
        }
        format!(
            "remote-come-troll://pair?v=3&ticket={}&port={}&code={}&expires={}",
            self.address, self.port, self.pair_code, self.pair_expires
        )
    }

    /// Write a fresh code. Used before the listener starts, where `running`
    /// is still false.
    fn issue_pairing(&mut self) {
        let path = self
            .devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pair_path
            .clone();
        let code = random_code();
        let expires = now_ms() + PAIRING_TTL.as_millis() as u64;
        let data = json!({"code":code,"expires":expires}).to_string();
        if atomic_state_write(&path, data.as_bytes()).is_ok() {
            self.pair_code = code;
            self.pair_expires = expires;
        }
    }

    /// Issue a new single-use code when the previous one was used, expired, or
    /// the listener has just started. The pipe renames the file on use, so a
    /// code cannot enroll a second device.
    fn refresh_pairing(&mut self) {
        if !self.running() {
            self.pair_code.clear();
            self.pair_expires = 0;
            return;
        }
        let path = self
            .devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pair_path
            .clone();
        let expired = self.pair_expires == 0 || now_ms() + 1_000 >= self.pair_expires;
        if !expired && path.exists() {
            return;
        }
        self.issue_pairing();
    }

    pub async fn status(&mut self) -> Value {
        self.refresh_pairing();
        let running = self.running();
        let address = if running { &*self.address } else { "" };
        let mut devices = self.log.lock().unwrap_or_else(|p| p.into_inner()).devices();
        let pair_uri = self.pair_uri(running);
        let enrolled = self.trust.enrolled_peers();
        for peer in &enrolled {
            if !devices
                .iter()
                .any(|device| device["id"].as_str() == Some(peer.as_str()))
            {
                devices.push(
                    json!({"id":peer,"active":false,"seen":0,"via":"enrolled","enrolled":true}),
                );
            }
        }
        for device in &mut devices {
            if let Some(id) = device["id"].as_str() {
                device["enrolled"] = json!(enrolled.iter().any(|peer| peer == id));
            }
        }
        json!({"enabled":self.enabled,"running":running,"address":address,"port":self.port,"error":self.error,
            "devices":devices,"pairUri":pair_uri,
            "pairExpires":if running{self.pair_expires}else{0}})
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
        self.configured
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

    async fn launch(&mut self) -> Result<()> {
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
        let devices = self.devices.clone();
        let (allow_path, pair_path) = {
            let devices = devices.lock().unwrap_or_else(|p| p.into_inner());
            // The file is authoritative, including an empty list.
            devices.write_allow().map_err(error)?;
            (devices.allow_path.clone(), devices.pair_path.clone())
        };
        self.pair_code.clear();
        self.pair_expires = 0;
        self.issue_pairing();
        let mut cmd = self.command();
        cmd.env("IROH_SECRET", secret).args([
            "listen",
            "--port",
            &self.port.to_string(),
            "--host",
            &self.forward_host,
            "--identity",
        ]);
        cmd.arg(&self.pipe_identity)
            .arg("--allow-file")
            .arg(&allow_path)
            .arg("--pair-file")
            .arg(&pair_path);
        // Configured keys are already in the allow file. Passing them again
        // would let a stale file survive a revocation.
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
        tokio::spawn(log::read(
            out,
            self.log.clone(),
            tx.clone(),
            devices.clone(),
        ));
        tokio::spawn(log::read(err, self.log.clone(), tx, devices));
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
        self.refresh_pairing();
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
        self.device_keys()?;
        if let Err(mut err) = self.launch().await {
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
        self.pair_code.clear();
        self.pair_expires = 0;
        let pair = self
            .devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pair_path
            .clone();
        let _ = fs::remove_file(pair);
        Ok(self.status().await)
    }

    /// Revoke one enrolled device, or all of them when `peer` is `None`. The
    /// pipe closes the affected connection on its next allowlist poll.
    pub async fn revoke(&mut self, peer: Option<&str>) -> Result<Value> {
        self.allow_start()?;
        let devices = self.devices.clone();
        let count = devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .revoke(peer)
            .map_err(error)?;
        let mut value = self.status().await;
        value["revoked"] = json!(count);
        Ok(value)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn connect(root: &Path) -> Connect {
        let mut config = Config::default();
        config.agents.state_dir = root.into();
        let trust = Arc::new(Trust::open(root).unwrap());
        Connect::new(&config, true, trust)
    }

    #[test]
    fn an_empty_allowlist_authorizes_nobody() {
        let dir = tempfile::tempdir().unwrap();
        let connect = connect(dir.path());
        let devices = connect.devices.lock().unwrap();
        assert!(devices.allowed().is_empty());
        devices.write_allow().unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("connect-allow.txt")).unwrap(),
            ""
        );
    }

    #[test]
    fn configured_keys_and_enrolled_devices_build_the_allowlist_and_revocation_removes_them() {
        let dir = tempfile::tempdir().unwrap();
        let configured = "a".repeat(64);
        let mut config = Config::default();
        config.agents.state_dir = dir.path().into();
        config.connect.allow = vec![configured.clone()];
        let trust = Arc::new(Trust::open(dir.path()).unwrap());
        let connect = Connect::new(&config, true, trust);
        let enrolled = "c".repeat(64);
        {
            let devices = connect.devices.lock().unwrap();
            devices.enrolled(&enrolled, &"b".repeat(64)).unwrap();
            assert!(devices.allowed().contains(&configured));
            assert!(devices.allowed().contains(&enrolled));
        }
        let devices = connect.devices.lock().unwrap();
        assert_eq!(devices.revoke(Some(&enrolled)).unwrap(), 1);
        assert!(!devices.allowed().contains(&enrolled));
        assert!(devices.allowed().contains(&configured));
        assert_eq!(devices.revoke(None).unwrap(), 1);
        assert!(!devices.allowed().contains(&configured));
        assert!(devices.trust.revoked_peers().contains(&configured));
    }
}

mod log;
mod upkeep;

use crate::{
    auth::{Ledger, Trust, comparable_key, same, valid_key},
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
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    process::{Child, Command},
    sync::{mpsc, watch},
    time::timeout,
};
use upkeep::Upkeep;
pub(crate) use upkeep::keep_running;

const READY_TIMEOUT: Duration = Duration::from_secs(12);
const PAIRING_TTL: Duration = Duration::from_secs(10 * 60);
/// The pipe's answer to `device-allowlist-version`. The server refuses any
/// other pipe, because the control protocol between them changed.
const PIPE_VERSION: &str = "3";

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
    /// Writes to the pipe's stdin: enrollment answers and reload pushes.
    replies: Option<mpsc::UnboundedSender<String>>,
    /// False when the config came from a missing or empty file. Such a load
    /// never revokes a key, so the saved list of configured keys stays put.
    reconcile: bool,
    /// True after a key change whose allowlist or trust save failed. The files may then
    /// lag memory, so the next reload writes them again, even with the same settings.
    unsynced: bool,
    upkeep: Upkeep,
}

/// The effective allowlist is derived, never guessed: configured keys minus
/// revocations, plus enrolled peers. The pipe treats the file as authoritative,
/// so revocation also closes connections that are already open.
struct Devices {
    allow_path: PathBuf,
    state_dir: PathBuf,
    configured: Vec<String>,
    trust: Arc<Trust>,
    /// The one code a phone may enroll with. It lives only in memory.
    pairing: Option<Pairing>,
}

#[derive(Clone)]
struct Pairing {
    code: String,
    expires: u64,
}
impl Devices {
    fn allowed(&self) -> HashSet<String> {
        self.allowed_under(&self.trust.snapshot())
    }
    /// True when the running settings name exactly these keys, compared in comparable form.
    fn runs_keys(&self, keys: &[String]) -> bool {
        let running: HashSet<String> = self
            .configured
            .iter()
            .filter_map(|key| comparable_key(key))
            .collect();
        let wanted: HashSet<String> = keys.iter().filter_map(|key| comparable_key(key)).collect();
        running == wanted
    }
    /// The keys that `ledger` allows: configured keys and enrolled devices, minus revoked ones.
    fn allowed_under(&self, ledger: &Ledger) -> HashSet<String> {
        let revoked = ledger.revoked();
        // The pipe matches lower-case hex only. A configured key in another spelling
        // is written in that form, so the pipe and this view agree on it.
        self.configured
            .iter()
            .filter_map(|key| comparable_key(key))
            .filter(|key| !revoked.contains(key))
            .chain(ledger.enrolled())
            .filter(|key| !revoked.contains(key))
            .collect()
    }
    fn write_allow(&self) -> std::result::Result<(), String> {
        self.write_allow_under(&self.trust.snapshot())
    }
    fn write_allow_under(&self, ledger: &Ledger) -> std::result::Result<(), String> {
        let mut keys: Vec<String> = self.allowed_under(ledger).into_iter().collect();
        keys.sort();
        let mut data = keys.join("\n");
        if !data.is_empty() {
            data.push('\n');
        }
        atomic_state_write(&self.allow_path, data.as_bytes())
    }
    /// Write a new code. It replaces any earlier one.
    fn issue_pairing(&mut self) {
        self.pairing = Some(Pairing {
            code: random_code(),
            expires: now_ms() + PAIRING_TTL.as_millis() as u64,
        });
    }

    /// The code a phone may enroll with now. An expired code counts as absent.
    fn live_pairing(&self) -> Option<&Pairing> {
        self.pairing
            .as_ref()
            .filter(|pairing| pairing.expires > now_ms())
    }

    /// Earlier releases kept the code in `pairing.json`. Remove it, so an old
    /// code file can never be read as a live code.
    fn remove_legacy_pairing(&self) {
        for name in ["pairing.json", "pairing.used"] {
            let _ = fs::remove_file(self.state_dir.join(name));
        }
    }

    /// Enroll `peer` with `code`, or with no code when the peer is already
    /// allowed and has lost its token. Trust decides in one place: a code is
    /// consumed only after the grant and the allowlist both persist.
    fn enroll(&mut self, peer: &str, code: &str) -> std::result::Result<String, String> {
        if !valid_key(peer) {
            return Err("the device key is malformed".into());
        }
        if code.is_empty() {
            if !self.allowed().contains(peer) {
                return Err("This device is not enrolled. Scan a new pairing code.".into());
            }
        } else if !self
            .live_pairing()
            .is_some_and(|pairing| same(&pairing.code, code))
        {
            return Err("The pairing code is wrong or has expired.".into());
        }
        let before = self.trust.snapshot();
        let mut next = before.clone();
        let token = next.grant(peer);
        // The allowlist goes first. If it fails, nothing is committed and the code stays usable.
        self.write_allow_under(&next)?;
        if let Err(error) = self.trust.commit(next) {
            // The grant did not save, so the allowlist must drop the peer again.
            return Err(match self.write_allow_under(&before) {
                Ok(()) => error,
                Err(undo) => format!("{error}; the allowlist could not be restored: {undo}"),
            });
        }
        if !code.is_empty() {
            self.pairing = None;
        }
        self.trust.audit("owner", "device.enroll", "allow", peer);
        Ok(token)
    }

    /// Revoke one device, or every device when `peer` is `None`. A revocation
    /// of everything also clears the pending code. Each denial takes effect
    /// before its save, so a failed save still denies for this run.
    fn revoke(&mut self, peer: Option<&str>) -> std::result::Result<usize, String> {
        let outcome = match peer {
            Some(peer) => self.trust.deny(peer).map(usize::from),
            None => {
                self.pairing = None;
                let mut peers: HashSet<String> = self
                    .configured
                    .iter()
                    .filter_map(|key| comparable_key(key))
                    .collect();
                peers.extend(self.trust.enrolled_peers());
                let mut first_error = None;
                for peer in &peers {
                    if let Err(error) = self.trust.deny(peer) {
                        first_error.get_or_insert(error);
                    }
                }
                first_error.map_or(Ok(peers.len()), Err)
            }
        };
        let written = self.write_allow();
        let count = outcome?;
        written?;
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

/// The pairing state the console shows. The expiry decides it, not the time
/// of the last poll.
fn pairing_state(pairing: Option<&Pairing>, now: u64) -> &'static str {
    match pairing {
        None => "none",
        Some(pairing) if pairing.expires > now => "live",
        Some(_) => "expired",
    }
}

/// The label for one device. Only an open admitted stream counts as connected.
/// A revoked device stays revoked even if its stream is still open.
fn device_state(active: bool, enrolled: bool, revoked: bool) -> &'static str {
    match (revoked, active, enrolled) {
        (true, _, _) => "revoked",
        (false, true, _) => "connected",
        (false, false, true) => "paired",
        (false, false, false) => "seen",
    }
}

fn error(message: impl Into<String>) -> ApiError {
    ApiError::new(502, "connect", message)
}

fn check_pipe_version(found: &str) -> std::result::Result<(), String> {
    let found = found.trim();
    if found == PIPE_VERSION {
        return Ok(());
    }
    let shown = if found.is_empty() {
        "no version"
    } else {
        found
    };
    Err(format!(
        "rc-troll-pipe reports {shown:?}, but this server needs version {PIPE_VERSION}. Reinstall the app so both match."
    ))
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
    use rand::Rng;
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Connect {
    pub fn new(config: &Config, allowed: bool, trust: Arc<Trust>) -> Self {
        let c = &config.connect;
        let state_dir = &config.agents.state_dir;
        let configured = c.allow.clone();
        let devices = Arc::new(Mutex::new(Devices {
            allow_path: state_dir.join("connect-allow.txt"),
            state_dir: state_dir.clone(),
            configured: configured.clone(),
            trust: trust.clone(),
            pairing: None,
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
            replies: None,
            reconcile: !config.blank_source,
            unsynced: false,
            upkeep: Upkeep::default(),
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
        self.preflight_files()?;
        self.check_version().await
    }

    /// The pipe must speak this server's control protocol. An older pipe would
    /// not answer enrollment requests or accept reload pushes.
    async fn check_version(&self) -> Result<()> {
        let output = timeout(
            Duration::from_secs(3),
            self.command().arg("device-allowlist-version").output(),
        )
        .await
        .map_err(|_| error("rc-troll-pipe did not report its version"))?
        .map_err(|e| error(format!("rc-troll-pipe could not run: {e}")))?;
        check_pipe_version(&String::from_utf8_lossy(&output.stdout)).map_err(error)
    }

    fn preflight_files(&self) -> Result<()> {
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
            Ok(Some(status)) => {
                self.child.take();
                self.pipe_died(status);
                false
            }
            Err(e) => {
                self.error = format!("could not inspect the remote listener: {e}");
                false
            }
        }
    }

    /// The enrollment link. It is empty unless a code is live, so no stale QR can be shown.
    fn pair_uri(&self, running: bool) -> String {
        let (code, expires) = self.pairing_fields();
        if !running || code.is_empty() {
            return String::new();
        }
        format!(
            "remote-come-troll://pair?v=3&ticket={}&port={}&code={}&expires={}",
            self.address, self.port, code, expires
        )
    }

    /// The live code and its expiry, or an empty code when none is live.
    fn pairing_fields(&self) -> (String, u64) {
        let devices = self.devices.lock().unwrap_or_else(|p| p.into_inner());
        devices
            .live_pairing()
            .map_or((String::new(), 0), |pairing| {
                (pairing.code.clone(), pairing.expires)
            })
    }

    /// A code lives only while remote access runs. Stopping clears it. Reading
    /// the status never issues one. The owner issues each code with `pair`.
    fn clear_pairing_when_stopped(&mut self) {
        if !self.running() {
            self.devices
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .pairing = None;
        }
    }

    /// Issue a new pairing code. This is the only way a code comes into being.
    /// It replaces any live code, so the earlier code stops working at once.
    pub async fn pair(&mut self) -> Result<Value> {
        if !self.running() {
            return Err(error("Turn on remote access before you pair a device."));
        }
        self.devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .issue_pairing();
        self.trust.audit("owner", "pairing.issue", "allow", "");
        Ok(self.status().await)
    }

    pub async fn status(&mut self) -> Value {
        self.clear_pairing_when_stopped();
        let running = self.running();
        let address = if running { &*self.address } else { "" };
        let mut devices = self.log.lock().unwrap_or_else(|p| p.into_inner()).devices();
        let pair_uri = self.pair_uri(running);
        let (allowed, revoked, pair_state) = {
            let guard = self.devices.lock().unwrap_or_else(|p| p.into_inner());
            (
                guard.allowed(),
                guard.trust.revoked_peers(),
                pairing_state(guard.pairing.as_ref(), now_ms()),
            )
        };
        for peer in &allowed {
            if !devices
                .iter()
                .any(|device| device["id"].as_str() == Some(peer.as_str()))
            {
                // This server has not seen the device since it started: unknown, not "now".
                devices.push(
                    json!({"id":peer,"active":false,"seen":null,"lastSeen":null,"via":"allowed"}),
                );
            }
        }
        for peer in &revoked {
            if !devices
                .iter()
                .any(|device| device["id"].as_str() == Some(peer.as_str()))
            {
                devices.push(
                    json!({"id":peer,"active":false,"seen":null,"lastSeen":null,"via":"revoked"}),
                );
            }
        }
        for device in &mut devices {
            let Some(id) = device["id"].as_str().map(str::to_owned) else {
                continue;
            };
            let active = device["active"].as_bool().unwrap_or(false);
            let enrolled = allowed.contains(&id);
            let revoked_now = revoked.contains(&id);
            device["enrolled"] = json!(enrolled);
            device["revoked"] = json!(revoked_now);
            device["state"] = json!(device_state(active, enrolled, revoked_now));
        }
        json!({"enabled":self.enabled,"running":running,"restarting":!running&&self.upkeep.wanted(),"address":address,"port":self.port,"error":self.error,
            "devices":devices,"pairUri":pair_uri,
            "pairState":pair_state,"pairTtlSeconds":PAIRING_TTL.as_secs(),
            "pairExpires":if running{self.pairing_fields().1}else{0}})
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
        let allow_path = {
            let devices = devices.lock().unwrap_or_else(|p| p.into_inner());
            // The file is authoritative, including an empty list.
            devices.write_allow().map_err(error)?;
            devices.remove_legacy_pairing();
            devices.allow_path.clone()
        };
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
            .arg(&allow_path);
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
        // The pipe reads its stdin for the life of the listener. Closing it
        // tells the pipe to stop, so the writer task keeps it open.
        let (replies, writes) = mpsc::unbounded_channel();
        let input = child
            .stdin
            .take()
            .ok_or_else(|| error("missing pipe input"))?;
        tokio::spawn(log::write_replies(input, writes));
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
            replies.clone(),
        ));
        tokio::spawn(log::read(
            err,
            self.log.clone(),
            tx,
            devices,
            replies.clone(),
        ));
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
        self.replies = Some(replies);
        self.error.clear();
        self.upkeep.started(Instant::now());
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
        // First, so that no later failure leaves a pipe that comes back.
        self.upkeep.forget();
        self.error.clear();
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
            match timeout(Duration::from_secs(1), child.wait()).await {
                Ok(status) => {
                    status.map_err(|e| error(e.to_string()))?;
                }
                Err(_) => {
                    child.kill().await.map_err(|e| error(e.to_string()))?;
                }
            }
        }
        self.address.clear();
        self.replies = None;
        self.devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pairing = None;
        Ok(self.status().await)
    }

    /// Ask the pipe to reread the allowlist now. The pipe then closes every
    /// connection the file no longer allows.
    fn reload_pipe(&self) {
        if let Some(replies) = &self.replies {
            let _ = replies.send(json!({"kind": "reload"}).to_string());
        }
    }

    /// True when the running settings name exactly these keys.
    pub(crate) fn runs_keys(&self, keys: &[String]) -> bool {
        self.devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .runs_keys(keys)
    }
    /// Deny each enrolled device that this config dropped, then rewrite the
    /// allowlist the pipe reads. It runs before any restart, so a dropped key
    /// loses access even when the pipe fails to start. Returns the denied count.
    pub(crate) fn reconcile_configured(&self) -> std::result::Result<usize, String> {
        if !self.reconcile {
            return Ok(0);
        }
        // Hold the device lock across the decision and the file. An enrollment takes the
        // same lock around its snapshot and commit, so neither overwrites the other.
        let devices = self.devices.lock().unwrap_or_else(|p| p.into_inner());
        let outcome = self.trust.reconcile_configured(&self.configured);
        // Only a denial changes the allowlist. A start with no denial leaves the
        // file alone. A failed save still rewrites it, because the denial holds in memory.
        let rewrite = match &outcome {
            Ok(dropped) => !dropped.is_empty(),
            Err(_) => true,
        };
        let written = if rewrite {
            devices.write_allow()
        } else {
            Ok(())
        };
        drop(devices);
        let dropped = outcome?;
        written?;
        if !dropped.is_empty() {
            tracing::info!(
                count = dropped.len(),
                "enrolled devices dropped from the config were revoked"
            );
        }
        Ok(dropped.len())
    }

    /// Revoke one enrolled device, or all of them when `peer` is `None`. The
    /// denial is immediate, and the pipe closes the connection on reload.
    pub async fn revoke(&mut self, peer: Option<&str>) -> Result<Value> {
        self.allow_start()?;
        let devices = self.devices.clone();
        let outcome = devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .revoke(peer);
        // Reload even when the file write failed. The pipe then rereads whatever
        // the file holds, and the server's own denial already applies.
        self.reload_pipe();
        let count = outcome.map_err(error)?;
        let mut value = self.status().await;
        value["revoked"] = json!(count);
        Ok(value)
    }

    /// Apply a reloaded config in place and keep the running pipe when it can absorb
    /// the change:
    /// - The startup preference and every setting outside `[connect]` change nothing here.
    /// - A new configured key list is written to the allowlist the pipe rereads live.
    /// - Only a new pipe program, identity file or forwarding address restarts the pipe.
    ///
    /// A failed restart puts the previous settings back and restarts the old pipe.
    pub(crate) async fn reconfigure(
        &mut self,
        next: &Config,
        forward: std::net::SocketAddr,
    ) -> std::result::Result<(), String> {
        // A missing or blank file never removes a key (rule 10 keeps the list authoritative).
        let previous_keys = self.configured.clone();
        if !next.blank_source && (self.unsynced || !self.runs_keys(&next.connect.allow)) {
            self.apply_keys(next.connect.allow.clone(), &previous_keys)?;
        }
        let current = (
            self.pipe_path.clone(),
            self.pipe_identity.clone(),
            self.port,
            self.forward_host.clone(),
        );
        // A missing or blank file keeps the running program and identity, so a phone keeps
        // its pairing. The forwarding address still follows the listener.
        let (path, identity) = if next.blank_source {
            (current.0.clone(), current.1.clone())
        } else {
            (
                next.connect.pipe_path.clone(),
                next.connect.pipe_identity.clone(),
            )
        };
        let wanted = (path, identity, forward.port(), forward.ip().to_string());
        if wanted == current {
            return Ok(());
        }
        let running = self.running();
        self.set_pipe(wanted);
        if !running {
            return Ok(());
        }
        // The endpoint keeps its identity when the identity file is unchanged, so a code
        // the owner is showing stays valid across the restart.
        let pairing = (self.pipe_identity == current.1).then(|| {
            self.devices
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .pairing
                .clone()
        });
        let mut restarted = self.preflight_start().await;
        if restarted.is_ok() {
            restarted = self.stop().await.map(|_| ());
        }
        if restarted.is_ok() {
            restarted = self.start().await.map(|_| ());
        }
        let Err(error) = restarted else {
            self.restore_pairing(pairing);
            return Ok(());
        };
        // The reload failed, so the server keeps running the previous config. A key this
        // config added must not stay admitted, or the allowlist would name a key no running
        // config lists. A dropped key stays denied; that is the safe direction.
        let mut message = error.message;
        if !self.runs_keys(&previous_keys)
            && let Err(undo) = self.restore_keys(previous_keys)
        {
            message = format!("{message}; {undo}");
        }
        self.set_pipe(current);
        if !self.running()
            && let Err(restore) = self.start().await
        {
            // The owner never turned it off, so keep trying with the previous settings.
            self.upkeep.keep_trying(Instant::now());
            return Err(format!(
                "{message}; previous remote access could not restart: {}",
                restore.message
            ));
        }
        // The old pipe runs again with the same identity, so the code on screen still works.
        self.restore_pairing(pairing);
        Err(message)
    }

    /// Run with `keys`: write the allowlist, then deny each enrolled device the list
    /// dropped. The denial holds in memory even when a save fails. On a failure the
    /// previous keys come back, so a key that only these settings add is never admitted.
    /// The next reload saves again, even with the same settings.
    fn apply_keys(
        &mut self,
        keys: Vec<String>,
        previous: &[String],
    ) -> std::result::Result<(), String> {
        self.reconcile = true;
        let written = self.set_configured(keys);
        // A dropped key is denied before any restart can fail (rule 10), so this runs
        // even when the write failed.
        let reconciled = self.reconcile_configured().map(|_| ());
        let Err(error) = written.and(reconciled) else {
            self.unsynced = false;
            return Ok(());
        };
        self.unsynced = true;
        match self.restore_keys(previous.to_vec()) {
            Ok(()) => Err(error),
            Err(undo) => Err(format!("{error}; {undo}")),
        }
    }

    /// Put the previous keys back after a failed reload. A failed write marks the
    /// files unsynced, so the next reload retries it.
    fn restore_keys(&mut self, keys: Vec<String>) -> std::result::Result<(), String> {
        self.set_configured(keys).map_err(|undo| {
            self.unsynced = true;
            format!("the previous allowlist could not be restored: {undo}")
        })
    }

    /// True while a failed save leaves the allowlist or trust file behind memory.
    pub(crate) fn unsynced(&self) -> bool {
        self.unsynced
    }

    /// Run with these configured keys and rewrite the allowlist the pipe rereads live.
    fn set_configured(&mut self, keys: Vec<String>) -> std::result::Result<(), String> {
        self.configured = keys;
        let written = {
            let mut devices = self.devices.lock().unwrap_or_else(|p| p.into_inner());
            devices.configured = self.configured.clone();
            devices.write_allow()
        };
        self.reload_pipe();
        written
    }

    fn restore_pairing(&self, pairing: Option<Option<Pairing>>) {
        if let Some(pairing) = pairing {
            self.devices
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .pairing = pairing;
        }
    }

    #[cfg(test)]
    pub(crate) fn pipe_pid(&self) -> Option<u32> {
        self.child.as_ref().and_then(Child::id)
    }
    #[cfg(test)]
    pub(crate) fn pairing_code(&self) -> Option<String> {
        let devices = self.devices.lock().unwrap_or_else(|p| p.into_inner());
        devices.live_pairing().map(|pairing| pairing.code.clone())
    }
    #[cfg(test)]
    pub(crate) fn forward_port(&self) -> u16 {
        self.port
    }

    fn set_pipe(&mut self, (path, identity, port, host): (String, PathBuf, u16, String)) {
        self.pipe_path = path;
        self.pipe_identity = identity;
        self.port = port;
        self.forward_host = host;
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

    /// A key the config drops leaves the allowlist the pipe reads. The rewrite
    /// does not wait for a pipe start.
    #[test]
    fn a_dropped_configured_key_leaves_the_allowlist_file() {
        let dir = tempfile::tempdir().unwrap();
        let peer = "c".repeat(64);
        let mut config = Config::default();
        config.agents.state_dir = dir.path().into();
        config.connect.allow = vec![peer.clone()];
        let trust = Arc::new(Trust::open(dir.path()).unwrap());
        Connect::new(&config, true, trust.clone())
            .reconcile_configured()
            .unwrap();
        let mut next = trust.snapshot();
        next.grant(&peer);
        trust.commit(next).unwrap();

        config.connect.allow.clear();
        let dropped = Connect::new(&config, true, trust.clone())
            .reconcile_configured()
            .unwrap();

        assert_eq!(dropped, 1);
        assert!(trust.revoked_peers().contains(&peer));
        let allowed = fs::read_to_string(dir.path().join("connect-allow.txt")).unwrap();
        assert!(!allowed.contains(&peer), "{allowed}");
    }

    /// A start that drops no key leaves the allowlist file untouched. The pipe
    /// reads that file while it runs, so an unneeded rewrite is a live change.
    #[test]
    fn a_start_without_a_dropped_key_leaves_the_allowlist_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = dir.path().into();
        let file = dir.path().join("connect-allow.txt");
        fs::write(&file, "sentinel\n").unwrap();
        let trust = Arc::new(Trust::open(dir.path()).unwrap());
        assert_eq!(
            Connect::new(&config, true, trust)
                .reconcile_configured()
                .unwrap(),
            0
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "sentinel\n");
    }

    /// A blank config never revokes a key and never moves the saved list. After
    /// a blank load, a real removal still revokes the enrolled key.
    #[test]
    fn a_blank_config_never_revokes_and_keeps_the_saved_list() {
        let dir = tempfile::tempdir().unwrap();
        let peer = "c".repeat(64);
        let mut config = Config::default();
        config.agents.state_dir = dir.path().into();
        config.connect.allow = vec![peer.clone()];
        let trust = Arc::new(Trust::open(dir.path()).unwrap());
        Connect::new(&config, true, trust.clone())
            .reconcile_configured()
            .unwrap();
        let mut next = trust.snapshot();
        next.grant(&peer);
        trust.commit(next).unwrap();

        let mut blank = Config::default();
        blank.agents.state_dir = dir.path().into();
        blank.blank_source = true;
        assert_eq!(
            Connect::new(&blank, true, trust.clone())
                .reconcile_configured()
                .unwrap(),
            0
        );
        assert!(!trust.revoked_peers().contains(&peer));

        assert_eq!(trust.reconcile_configured(&[]).unwrap(), vec![peer.clone()]);
    }

    /// The pipe matches lower-case hex only. A configured key in another spelling
    /// is written in lower case, so the pipe admits the key the owner configured.
    #[test]
    fn a_configured_key_in_another_spelling_is_written_in_lower_case() {
        let dir = tempfile::tempdir().unwrap();
        let peer = "f".repeat(64);
        let mut config = Config::default();
        config.agents.state_dir = dir.path().into();
        config.connect.allow = vec![format!("nodekey:{}", peer.to_uppercase())];
        let trust = Arc::new(Trust::open(dir.path()).unwrap());
        let connect = Connect::new(&config, true, trust.clone());
        let allowed = connect
            .devices
            .lock()
            .unwrap()
            .allowed_under(&trust.snapshot());
        assert_eq!(allowed, HashSet::from([peer.clone()]));
    }

    /// A key revoked under one spelling stays out of the allowlist under
    /// another spelling. The stored text keeps the owner's spelling.
    #[test]
    fn a_revoked_key_stays_out_under_another_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let peer = "d".repeat(64);
        let mut config = Config::default();
        config.agents.state_dir = dir.path().into();
        config.connect.allow = vec![format!("nodekey:{}", peer.to_uppercase())];
        let trust = Arc::new(Trust::open(dir.path()).unwrap());
        trust.deny(&peer).unwrap();
        let connect = Connect::new(&config, true, trust.clone());
        let ledger = trust.snapshot();
        let allowed = connect.devices.lock().unwrap().allowed_under(&ledger);
        assert!(
            allowed
                .iter()
                .all(|key| comparable_key(key).as_deref() != Some(peer.as_str())),
            "{allowed:?}"
        );
    }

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
            let mut devices = connect.devices.lock().unwrap();
            let code = issue_code(&mut devices);
            devices.enroll(&enrolled, &code).unwrap();
            assert!(devices.allowed().contains(&configured));
            assert!(devices.allowed().contains(&enrolled));
        }
        let mut devices = connect.devices.lock().unwrap();
        assert_eq!(devices.revoke(Some(&enrolled)).unwrap(), 1);
        assert!(!devices.allowed().contains(&enrolled));
        assert!(devices.allowed().contains(&configured));
        assert_eq!(devices.revoke(None).unwrap(), 1);
        assert!(!devices.allowed().contains(&configured));
        assert!(devices.trust.revoked_peers().contains(&configured));
    }

    fn issue_code(devices: &mut Devices) -> String {
        devices.issue_pairing();
        devices.pairing.as_ref().unwrap().code.clone()
    }

    /// Regression test for the revocation bypass. The pipe still holds a
    /// revoked peer until its next reload. If that peer greets with an empty
    /// token, the server must refuse, because only a pairing code may clear a
    /// revocation.
    #[test]
    fn a_revoked_device_is_not_readmitted_without_a_pairing_code() {
        let dir = tempfile::tempdir().unwrap();
        let connect = connect(dir.path());
        let peer = "c".repeat(64);
        let mut devices = connect.devices.lock().unwrap();
        let code = issue_code(&mut devices);
        devices.enroll(&peer, &code).unwrap();
        devices.revoke(Some(&peer)).unwrap();
        assert!(devices.enroll(&peer, "").is_err());
        assert!(!devices.allowed().contains(&peer));
        assert!(devices.trust.revoked_peers().contains(&peer));
        // A fresh code is the explicit way back.
        let code = issue_code(&mut devices);
        devices.enroll(&peer, &code).unwrap();
        assert!(devices.allowed().contains(&peer));
    }

    /// An allowed device that lost its token asks again with no code. The
    /// server mints a new token, and the earlier token stops being current.
    #[test]
    fn an_allowed_device_without_a_token_gets_a_new_one_without_a_code() {
        use crate::auth::Credential;
        let dir = tempfile::tempdir().unwrap();
        let connect = connect(dir.path());
        let peer = "d".repeat(64);
        let mut devices = connect.devices.lock().unwrap();
        let code = issue_code(&mut devices);
        let first = devices.enroll(&peer, &code).unwrap();
        let second = devices.enroll(&peer, "").unwrap();
        assert_ne!(first, second);
        assert!(devices.allowed().contains(&peer));
        assert!(!devices.trust.still_current(&Credential::Token(first)));
        assert!(devices.trust.still_current(&Credential::Token(second)));
    }

    #[test]
    fn a_pairing_code_enrolls_one_device_once() {
        let dir = tempfile::tempdir().unwrap();
        let connect = connect(dir.path());
        let mut devices = connect.devices.lock().unwrap();
        let code = issue_code(&mut devices);
        assert!(devices.enroll(&"a".repeat(64), &code).is_ok());
        assert!(devices.enroll(&"b".repeat(64), &code).is_err());
        assert!(devices.live_pairing().is_none());
    }

    #[test]
    fn a_wrong_or_expired_code_enrolls_nobody() {
        let dir = tempfile::tempdir().unwrap();
        let connect = connect(dir.path());
        let peer = "a".repeat(64);
        let mut devices = connect.devices.lock().unwrap();
        let code = issue_code(&mut devices);
        assert!(devices.enroll(&peer, &"0".repeat(32)).is_err());
        devices.pairing.as_mut().unwrap().expires = 1;
        assert!(devices.enroll(&peer, &code).is_err());
        assert!(devices.trust.enrolled_peers().is_empty());
    }

    #[test]
    fn revoking_every_device_clears_the_pending_code() {
        let dir = tempfile::tempdir().unwrap();
        let connect = connect(dir.path());
        let mut devices = connect.devices.lock().unwrap();
        let code = issue_code(&mut devices);
        devices.revoke(None).unwrap();
        assert!(devices.enroll(&"a".repeat(64), &code).is_err());
    }

    /// A grant that cannot reach the allowlist is undone, and the code stays
    /// usable for a retry.
    #[test]
    fn a_failed_allowlist_write_rolls_back_the_grant_and_keeps_the_code() {
        let dir = tempfile::tempdir().unwrap();
        let connect = connect(dir.path());
        let mut devices = connect.devices.lock().unwrap();
        let code = issue_code(&mut devices);
        fs::create_dir(dir.path().join("connect-allow.txt")).unwrap();
        assert!(devices.enroll(&"a".repeat(64), &code).is_err());
        assert!(devices.trust.enrolled_peers().is_empty());
        assert!(devices.live_pairing().is_some());
    }

    /// A failed save must not enroll, and the code must survive for a retry.
    #[test]
    fn a_failed_save_keeps_the_code_usable_for_a_retry() {
        let dir = tempfile::tempdir().unwrap();
        let connect = connect(dir.path());
        let peer = "a".repeat(64);
        let mut devices = connect.devices.lock().unwrap();
        let code = issue_code(&mut devices);
        fs::create_dir(dir.path().join("trust.json")).unwrap();
        assert!(devices.enroll(&peer, &code).is_err());
        assert!(devices.live_pairing().is_some());
        fs::remove_dir(dir.path().join("trust.json")).unwrap();
        assert!(devices.enroll(&peer, &code).is_ok());
    }

    /// The allowlist is written before the trust save. When that save fails, the
    /// allowlist must drop the peer again, because the pipe reads that file.
    #[test]
    fn a_failed_trust_save_leaves_the_allowlist_without_the_peer() {
        let dir = tempfile::tempdir().unwrap();
        let connect = connect(dir.path());
        let peer = "a".repeat(64);
        let mut devices = connect.devices.lock().unwrap();
        let code = issue_code(&mut devices);
        fs::create_dir(dir.path().join("trust.json")).unwrap();
        assert!(devices.enroll(&peer, &code).is_err());
        let allowed = fs::read_to_string(dir.path().join("connect-allow.txt")).unwrap();
        assert!(!allowed.contains(&peer));
        assert!(!devices.allowed().contains(&peer));
        assert!(devices.trust.enrolled_peers().is_empty());
    }

    /// A revoke-all whose save fails denies in memory and empties the allowlist,
    /// while trust.json still lists the device. A restart reads that file again,
    /// so the device is admitted again. This pins the current order: deny first,
    /// then save. Changing it is a decision about how durable a revocation must be.
    #[test]
    fn a_failed_revoke_save_denies_now_and_the_device_returns_on_restart() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let peer = "d".repeat(64);
        {
            let connect = connect(dir.path());
            let mut devices = connect.devices.lock().unwrap();
            let code = issue_code(&mut devices);
            devices.enroll(&peer, &code).unwrap();
        }
        let running = connect(dir.path());
        let saved = fs::read(dir.path().join("trust.json")).unwrap();
        fs::remove_file(dir.path().join("trust.json")).unwrap();
        fs::create_dir(dir.path().join("trust.json")).unwrap();
        assert!(running.devices.lock().unwrap().revoke(None).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join("connect-allow.txt")).unwrap(),
            ""
        );
        assert!(!running.devices.lock().unwrap().allowed().contains(&peer));
        fs::remove_dir(dir.path().join("trust.json")).unwrap();
        fs::write(dir.path().join("trust.json"), &saved).unwrap();
        fs::set_permissions(
            dir.path().join("trust.json"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let restarted = connect(dir.path());
        assert!(restarted.devices.lock().unwrap().allowed().contains(&peer));
    }

    /// Eight racing enrollments with one code: exactly one may win.
    #[test]
    fn concurrent_enrollments_consume_one_code_once() {
        let dir = tempfile::tempdir().unwrap();
        let connect = connect(dir.path());
        let devices = connect.devices.clone();
        let code = issue_code(&mut devices.lock().unwrap());
        let wins: usize = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8u8)
                .map(|n| {
                    let devices = devices.clone();
                    let code = code.clone();
                    scope.spawn(move || {
                        let peer = format!("{n:0>64}");
                        devices.lock().unwrap().enroll(&peer, &code).is_ok()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| usize::from(handle.join().unwrap()))
                .sum()
        });
        assert_eq!(wins, 1);
    }

    /// The pipe binary from a prior `cargo build -p rc-troll-pipe`, if present.
    fn built_pipe() -> Option<PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/rc-troll-pipe");
        path.is_file().then_some(path)
    }

    /// Launch the real pipe, pass its version check, read the pairing code,
    /// and push a reload. Skipped with a message when the pipe is not built.
    #[tokio::test]
    async fn the_server_launches_the_real_pipe_and_reloads_it() {
        let Some(pipe) = built_pipe() else {
            eprintln!("skipped: run `cargo build -p rc-troll-pipe` to exercise the real pipe");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = dir.path().into();
        config.connect.pipe_path = pipe.to_string_lossy().into_owned();
        config.connect.pipe_identity = dir.path().join("identity");
        let trust = Arc::new(Trust::open(dir.path()).unwrap());
        let mut connect = Connect::new(&config, true, trust);
        let status = connect.start().await.unwrap();
        assert_eq!(status["running"], true);
        // Starting and polling issue no code. Only the explicit pair does.
        assert_eq!(status["pairState"], "none");
        assert!(status["pairUri"].as_str().unwrap().is_empty());
        assert!(
            connect.status().await["pairUri"]
                .as_str()
                .unwrap()
                .is_empty()
        );
        let paired = connect.pair().await.unwrap();
        assert_eq!(paired["pairState"], "live");
        let first = paired["pairUri"].as_str().unwrap().to_owned();
        assert_eq!(connect.status().await["pairUri"], first.as_str());
        connect.revoke(None).await.unwrap();
        assert!(connect.running());
        connect.stop().await.unwrap();
        assert_eq!(connect.status().await["pairState"], "none");
    }

    #[test]
    fn the_pairing_state_follows_the_expiry_not_the_poll() {
        let live = Pairing {
            code: "c".repeat(32),
            expires: 2_000,
        };
        assert_eq!(pairing_state(None, 1_000), "none");
        assert_eq!(pairing_state(Some(&live), 1_999), "live");
        assert_eq!(pairing_state(Some(&live), 2_000), "expired");
        assert_eq!(pairing_state(Some(&live), 5_000), "expired");
    }

    /// Only an open admitted stream reads as connected. A revoked device never does.
    #[test]
    fn a_device_is_connected_only_with_an_open_admitted_stream() {
        assert_eq!(device_state(true, true, false), "connected");
        assert_eq!(device_state(false, true, false), "paired");
        assert_eq!(device_state(false, false, false), "seen");
        assert_eq!(device_state(true, true, true), "revoked");
        assert_eq!(device_state(false, false, true), "revoked");
    }

    #[tokio::test]
    async fn a_revoked_device_is_listed_as_revoked() {
        let dir = tempfile::tempdir().unwrap();
        let mut connect = connect(dir.path());
        let peer = "e".repeat(64);
        {
            let mut devices = connect.devices.lock().unwrap();
            let code = issue_code(&mut devices);
            devices.enroll(&peer, &code).unwrap();
        }
        let status = connect.status().await;
        let row = status["devices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == peer.as_str())
            .unwrap();
        assert_eq!(row["state"], "paired");
        connect.revoke(Some(&peer)).await.unwrap();
        let status = connect.status().await;
        let row = status["devices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == peer.as_str())
            .unwrap();
        assert_eq!(row["state"], "revoked");
        assert_eq!(row["enrolled"], false);
    }

    #[test]
    fn a_pipe_must_report_the_version_this_server_needs() {
        assert!(check_pipe_version("3\n").is_ok());
        assert!(
            check_pipe_version("2\n")
                .unwrap_err()
                .contains("needs version 3")
        );
        assert!(check_pipe_version("").unwrap_err().contains("no version"));
    }
}

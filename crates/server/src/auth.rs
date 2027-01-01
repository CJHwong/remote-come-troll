//! One trust model for the desktop owner, enrolled phones and the local browser.
//!
//! Loopback is not a trust boundary: an Iroh-forwarded request, another local
//! application and the owner's browser all arrive from 127.0.0.1. Every request
//! therefore carries a credential, and every credential names a role.
//!
//! * The owner token lives in a 0600 file under the private state directory.
//! * A phone receives a random device token when it enrolls through the pipe.
//! * A browser exchanges either token once for an HttpOnly session cookie, so
//!   EventSource and ordinary fetches carry the same authenticated session.
//!
//! A token never travels in a URL that reaches the server: the app opens the
//! page with the token in the fragment, which browsers do not send in requests
//! or referrers, and the page removes it after the exchange.

use axum::{
    body::Body,
    extract::{Extension, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Mutex, atomic::AtomicU16},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

use crate::{a2a::sign_in, web::App};

pub(crate) const COOKIE: &str = "rc_troll_session";
const SESSION_TTL: Duration = Duration::from_secs(12 * 60 * 60);
/// Browser sessions one device may hold at once. A phone needs one; a WebView that
/// signs in again after each restart leaves old ones behind until they expire.
const SESSIONS_PER_DEVICE: usize = 8;
/// Browser sessions in total. The oldest goes first when a new one needs room.
const SESSIONS_TOTAL: usize = 256;
const BOOTSTRAP_WINDOW: Duration = Duration::from_secs(60);
const BOOTSTRAP_ATTEMPTS: u32 = 20;
/// The longest time for one request that is not made to wait.
pub(crate) const REQUEST_LIMIT: Duration = Duration::from_secs(120);
const AUDIT_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Device,
}

/// The credential a request was admitted with. A long-lived response keeps it,
/// so the response can end when the credential stops being current.
#[derive(Clone, Debug)]
pub(crate) enum Credential {
    Session(String),
    Token(String),
}

/// Why a bootstrap token was refused. A throttled refusal is a 429, not a 401.
#[derive(Debug)]
pub(crate) enum BootstrapRefusal {
    Invalid,
    Throttled,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Context {
    pub role: Role,
    pub request_id: u64,
    /// The first characters of the device key, for the audit log. A key is public.
    pub device: Option<[u8; 12]>,
}

/// The audit name of a device key: its first 12 characters.
fn fingerprint(peer: Option<&str>) -> Option<[u8; 12]> {
    peer.and_then(|peer| peer.as_bytes().get(..12)?.try_into().ok())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct DeviceRecord {
    peer: String,
    token_hash: String,
}

const LEDGER_FILE: &str = "trust.json";
const LEDGER_VERSION: u32 = 1;

/// The file form of `trust.json`: one document, written atomically.
#[derive(Deserialize, Serialize)]
struct LedgerFile {
    version: u32,
    devices: Vec<DeviceRecord>,
    revoked: Vec<String>,
    /// The configured keys at the last reconcile. An older file has none, so
    /// the first reconcile records the config and revokes nothing.
    #[serde(default)]
    configured: Vec<String>,
}

/// Every trust decision. It lives in one file so one atomic write covers
/// enrollment and revocation together.
#[derive(Clone, Default)]
pub(crate) struct Ledger {
    /// Enrolled peer key to token hash. One phone gets one token.
    devices: HashMap<String, String>,
    /// Peers that stay denied until a pairing code clears them.
    revoked: HashSet<String>,
    /// The configured keys at the last reconcile, in comparable form.
    configured: Vec<String>,
}

impl Ledger {
    /// Load `trust.json`. A missing file starts empty, or migrates the two files
    /// that earlier releases wrote. Corrupt data is an error, never an empty list.
    fn load(state_dir: &Path) -> Result<Self, String> {
        let path = state_dir.join(LEDGER_FILE);
        match private_file(&path) {
            Ok(text) => {
                let file: LedgerFile =
                    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
                Self::from_file(file).map_err(|e| format!("{}: {e}", path.display()))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Self::migrate(state_dir),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    fn migrate(state_dir: &Path) -> Result<Self, String> {
        let devices_path = state_dir.join("devices.json");
        let revoked_path = state_dir.join("revoked.json");
        let devices = read_legacy(&devices_path)?;
        let revoked = read_legacy(&revoked_path)?;
        if devices.is_none() && revoked.is_none() {
            return Ok(Self::default());
        }
        let devices: Vec<DeviceRecord> = match devices {
            Some(text) => serde_json::from_str(&text)
                .map_err(|e| format!("{}: {e}", devices_path.display()))?,
            None => Vec::new(),
        };
        let revoked: Vec<String> = match revoked {
            Some(text) => serde_json::from_str(&text)
                .map_err(|e| format!("{}: {e}", revoked_path.display()))?,
            None => Vec::new(),
        };
        let ledger = Self::from_file(LedgerFile {
            version: LEDGER_VERSION,
            devices,
            revoked,
            configured: Vec::new(),
        })?;
        ledger.save(state_dir)?;
        // The new file is durable, so the old pair can no longer disagree with it.
        let _ = fs::remove_file(devices_path);
        let _ = fs::remove_file(revoked_path);
        Ok(ledger)
    }

    fn from_file(file: LedgerFile) -> Result<Self, String> {
        if file.version != LEDGER_VERSION {
            return Err(format!("unsupported trust data version {}", file.version));
        }
        let mut ledger = Self::default();
        for peer in file.revoked {
            if !valid_key(&peer) {
                return Err("a revoked device key is malformed".into());
            }
            ledger.revoked.insert(peer);
        }
        for key in file.configured {
            let key = comparable_key(&key)
                .ok_or_else(|| "a configured device key is malformed".to_owned())?;
            ledger.configured.push(key);
        }
        for record in file.devices {
            if !valid_key(&record.peer) || !valid_key(&record.token_hash) {
                return Err("a device record is malformed".into());
            }
            // A denial is authoritative: a revoked device stays out even when
            // an older devices list still names it.
            if !ledger.revoked.contains(&record.peer) {
                ledger.devices.insert(record.peer, record.token_hash);
            }
        }
        Ok(ledger)
    }

    fn save(&self, state_dir: &Path) -> Result<(), String> {
        let mut devices: Vec<DeviceRecord> = self
            .devices
            .iter()
            .map(|(peer, token_hash)| DeviceRecord {
                peer: peer.clone(),
                token_hash: token_hash.clone(),
            })
            .collect();
        devices.sort_by(|left, right| left.peer.cmp(&right.peer));
        let mut revoked: Vec<String> = self.revoked.iter().cloned().collect();
        revoked.sort();
        let file = LedgerFile {
            version: LEDGER_VERSION,
            devices,
            revoked,
            configured: self.configured.clone(),
        };
        let data = serde_json::to_vec(&file).map_err(|e| e.to_string())?;
        atomic_write(&state_dir.join(LEDGER_FILE), &data).map_err(|e| e.to_string())
    }

    /// Give `peer` a fresh token and clear its revocation. The caller has
    /// already decided that the peer may enroll. Returns the token.
    pub(crate) fn grant(&mut self, peer: &str) -> String {
        let token = random_hex(32);
        self.devices.insert(peer.into(), hash(&token));
        self.revoked.remove(peer);
        token
    }

    /// The devices that hold a token and are not revoked.
    pub(crate) fn enrolled(&self) -> Vec<String> {
        self.devices.keys().cloned().collect()
    }

    pub(crate) fn revoked(&self) -> HashSet<String> {
        self.revoked.clone()
    }

    /// Record the configured keys. A key the config dropped since the last
    /// record is revoked when a pairing enrolled it. A key that was never
    /// enrolled is not revoked, so adding it back to the config still works.
    fn reconcile_configured(&mut self, configured: &[String]) -> Vec<String> {
        let mut current: Vec<String> = configured
            .iter()
            .filter_map(|key| comparable_key(key))
            .collect();
        current.sort();
        current.dedup();
        let dropped: Vec<String> = self
            .configured
            .iter()
            .filter(|key| !current.contains(key) && self.devices.contains_key(*key))
            .cloned()
            .collect();
        for key in &dropped {
            self.devices.remove(key);
            self.revoked.insert(key.clone());
        }
        self.configured = current;
        dropped
    }
}

fn read_legacy(path: &Path) -> Result<Option<String>, String> {
    match private_file(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

#[derive(Clone)]
struct Session {
    role: Role,
    peer: Option<String>,
    /// The hash of the device token this session came from. The session counts only
    /// while the ledger still holds that exact token for the peer.
    digest: Option<String>,
    expires: Instant,
}

/// A failed bootstrap is throttled as a whole; a valid token is not delayed.
struct Attempts {
    window: Instant,
    count: u32,
}

pub struct Trust {
    owner: String,
    /// Opens only the paths for agents. It names no role, so nothing else accepts it.
    agent: String,
    /// One-time owner codes the native app puts in the panel fragment. They
    /// expire and are removed on use, so a command line briefly visible in
    /// `ps` is not the long-lived owner token.
    bootstrap: Mutex<HashMap<String, Instant>>,
    sessions: Mutex<HashMap<String, Session>>,
    /// Counts each change to device trust, so a live stream rechecks its credential
    /// at once instead of at its next timer.
    changes: tokio::sync::watch::Sender<u64>,
    /// Enrolled devices and revocations. A grant is saved before it counts.
    /// A denial counts at once, so a failed save still denies.
    ledger: Mutex<Ledger>,
    /// True after a denial whose save failed. Disk then lags memory, so the next
    /// reconcile saves even when it changes nothing. Changed only under `ledger`.
    unsaved: std::sync::atomic::AtomicBool,
    state_dir: PathBuf,
    audit: Mutex<Audit>,
    attempts: Mutex<Attempts>,
    next_request: Mutex<u64>,
}

struct Audit {
    file: File,
    path: PathBuf,
    bytes: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn random_hex(bytes: usize) -> String {
    use rand::Rng;
    let mut data = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut data);
    data.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash(token: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(token.as_bytes());
    digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

pub(crate) fn same(left: &str, right: &str) -> bool {
    left.len() == right.len() && left.as_bytes().ct_eq(right.as_bytes()).into()
}

pub(crate) fn valid_key(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The form that configured keys are compared in: lower-case hex, without the
/// `nodekey:` prefix. A value that does not parse can never match a device.
pub(crate) fn comparable_key(value: &str) -> Option<String> {
    let key = value
        .strip_prefix("nodekey:")
        .unwrap_or(value)
        .to_ascii_lowercase();
    valid_key(&key).then_some(key)
}

fn private_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(path)?;
    let metadata = path.symlink_metadata()?;
    // SAFETY: geteuid takes no arguments and returns the effective user ID.
    let uid = unsafe { libc::geteuid() };
    if !metadata.is_dir() || metadata.uid() != uid {
        return Err(io::Error::other(
            "the state directory must be a directory this user owns",
        ));
    }
    // Existing installations may predate the private directory. This removes
    // group and other access instead of refusing to start.
    if metadata.mode() & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Read an owner-only regular file without following a symlink.
pub fn private_file(path: &Path) -> io::Result<String> {
    let metadata = path.symlink_metadata()?;
    // SAFETY: geteuid takes no arguments and returns the effective user ID.
    let uid = unsafe { libc::geteuid() };
    if !metadata.is_file() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} must be an owner-only regular file",
            path.display()
        )));
    }
    fs::read_to_string(path)
}

/// Remove the sessions that expire first among those `matches` selects, until fewer
/// than `limit` remain, so the next insert stays within the limit.
fn evict_oldest(
    sessions: &mut HashMap<String, Session>,
    limit: usize,
    matches: impl Fn(&Session) -> bool,
) {
    let mut chosen: Vec<_> = sessions
        .iter()
        .filter(|(_, session)| matches(session))
        .map(|(id, session)| (session.expires, id.clone()))
        .collect();
    if chosen.len() < limit {
        return;
    }
    chosen.sort();
    let excess = chosen.len() + 1 - limit;
    for (_, id) in chosen.into_iter().take(excess) {
        sessions.remove(&id);
    }
}

pub(crate) fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid state path"))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.as_file_mut()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Load a token from the state directory, or create it. Only this user can read the file.
fn private_token(state_dir: &Path, name: &str) -> Result<String, String> {
    let path = state_dir.join(name);
    let named = |e: io::Error| format!("{}: {e}", path.display());
    match private_file(&path).map(|token| token.trim().to_owned()) {
        Ok(token) if valid_key(&token) => return Ok(token),
        Ok(_) => return Err(format!("{name} is invalid; remove it to issue a new one")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(named(e)),
    }
    let token = random_hex(32);
    let created = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .and_then(|mut file| {
            file.write_all(token.as_bytes())?;
            file.write_all(b"\n")?;
            file.sync_all()
        });
    match created {
        Ok(()) => Ok(token),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            Ok(private_file(&path).map_err(named)?.trim().to_owned())
        }
        Err(e) => Err(named(e)),
    }
}

impl Trust {
    /// Create or load the owner and agent tokens, enrolled devices and revocation list.
    pub fn open(state_dir: &Path) -> Result<Self, String> {
        private_dir(state_dir).map_err(|e| format!("{}: {e}", state_dir.display()))?;
        let owner = private_token(state_dir, "owner.token")?;
        let agent = private_token(state_dir, "agent.token")?;
        let ledger = Ledger::load(state_dir)?;
        let audit_path = state_dir.join("logs").join("audit.log");
        if let Some(parent) = audit_path.parent() {
            private_dir(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&audit_path)
            .map_err(|e| format!("{}: {e}", audit_path.display()))?;
        let bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            owner,
            agent,
            bootstrap: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            changes: tokio::sync::watch::channel(0).0,
            ledger: Mutex::new(ledger),
            unsaved: Default::default(),
            state_dir: state_dir.to_owned(),
            audit: Mutex::new(Audit {
                file,
                path: audit_path,
                bytes,
            }),
            attempts: Mutex::new(Attempts {
                window: Instant::now(),
                count: 0,
            }),
            next_request: Mutex::new(1),
        })
    }

    /// The long-lived owner token, for tests that prove the private file is
    /// stable. Production code uses `mint_bootstrap` instead.
    #[cfg(test)]
    pub fn owner_fragment(&self) -> &str {
        &self.owner
    }

    /// The agent token, for tests that sign in with it.
    #[cfg(test)]
    pub fn agent_token(&self) -> &str {
        &self.agent
    }

    /// Whether this is the token for the paths of agents.
    pub(crate) fn holds_agent(&self, token: &str) -> bool {
        same(token, &self.agent)
    }

    /// A single-use owner code for one panel launch. It expires after a minute
    /// and cannot open a second browser session.
    pub fn mint_bootstrap(&self) -> String {
        let code = random_hex(32);
        let mut bootstrap = self.bootstrap.lock().unwrap_or_else(|p| p.into_inner());
        bootstrap.retain(|_, expires| *expires > Instant::now());
        bootstrap.insert(code.clone(), Instant::now() + BOOTSTRAP_WINDOW);
        code
    }

    /// Admit a bootstrap token and open a browser session for it. A valid token is
    /// never throttled, so a flood of wrong guesses cannot lock out the owner or an
    /// enrolled phone. Returns the role, the device key and the session id.
    pub(crate) fn admit_bootstrap(
        &self,
        token: Option<&str>,
    ) -> std::result::Result<(Role, Option<String>, String), BootstrapRefusal> {
        if let Some(admitted) = token.and_then(|token| self.open_session(token)) {
            return Ok(admitted);
        }
        if self.record_failed_bootstrap() {
            Err(BootstrapRefusal::Throttled)
        } else {
            Err(BootstrapRefusal::Invalid)
        }
    }

    /// Count one failed bootstrap. True when this window already has too many.
    fn record_failed_bootstrap(&self) -> bool {
        let mut attempts = self.attempts.lock().unwrap_or_else(|p| p.into_inner());
        if attempts.window.elapsed() >= BOOTSTRAP_WINDOW {
            attempts.window = Instant::now();
            attempts.count = 0;
        }
        attempts.count += 1;
        attempts.count > BOOTSTRAP_ATTEMPTS
    }

    /// True while the credential still grants access. A session ends at its
    /// expiry or when its device is revoked. A device token ends at revocation.
    pub(crate) fn still_current(&self, credential: &Credential) -> bool {
        match credential {
            Credential::Session(id) => self.role_for(id).is_some(),
            Credential::Token(token) => self.holds(token),
        }
    }

    /// Owner or enrolled-device check only. Unlike `authenticate`, it never
    /// consumes a one-time bootstrap code.
    fn holds(&self, token: &str) -> bool {
        if same(token, &self.owner) {
            return true;
        }
        let digest = hash(token);
        self.ledger
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .devices
            .values()
            .any(|known| same(known, &digest))
    }

    /// The role and device key a bootstrap token admits. Tests use it to check the
    /// ledger; it opens a session as a side effect, as a real bootstrap does.
    #[cfg(test)]
    fn authenticate(&self, token: &str) -> Option<(Role, Option<String>)> {
        self.open_session(token).map(|(role, peer, _)| (role, peer))
    }

    /// Open a session for the owner token, a launch code or a device token.
    /// A device session is created while the ledger lock is held, the same lock a
    /// revocation takes before it drops sessions. So a revocation either comes first
    /// and refuses the token, or comes after and removes the new session.
    fn open_session(&self, token: &str) -> Option<(Role, Option<String>, String)> {
        if same(token, &self.owner) || self.take_launch_code(token) {
            return Some((Role::Owner, None, self.session(Role::Owner, None, None)));
        }
        let digest = hash(token);
        let ledger = self.ledger.lock().unwrap_or_else(|p| p.into_inner());
        let peer = ledger
            .devices
            .iter()
            .find_map(|(peer, known)| same(known, &digest).then(|| peer.clone()))?;
        let id = self.session(Role::Device, Some(peer.clone()), Some(digest));
        drop(ledger);
        Some((Role::Device, Some(peer), id))
    }

    /// Owner or enrolled-device token only. A launch code is refused here.
    fn bearer_identity(&self, token: &str) -> Option<(Role, Option<String>)> {
        if same(token, &self.owner) {
            return Some((Role::Owner, None));
        }
        self.device_for(token)
    }

    /// Consume the launch code when it matches. True only for an unexpired code.
    fn take_launch_code(&self, token: &str) -> bool {
        let mut bootstrap = self.bootstrap.lock().unwrap_or_else(|p| p.into_inner());
        let Some(code) = bootstrap.keys().find(|code| same(code, token)).cloned() else {
            return false;
        };
        let expired = bootstrap
            .get(&code)
            .is_none_or(|expires| *expires <= Instant::now());
        bootstrap.remove(&code);
        !expired
    }

    fn device_for(&self, token: &str) -> Option<(Role, Option<String>)> {
        let digest = hash(token);
        self.ledger
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .devices
            .iter()
            .find_map(|(peer, known)| {
                same(known, &digest).then(|| (Role::Device, Some(peer.clone())))
            })
    }

    fn session(&self, role: Role, peer: Option<String>, digest: Option<String>) -> String {
        let id = random_hex(32);
        let mut sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
        sessions.retain(|_, session| session.expires > Instant::now());
        // Owner sessions have no device key. Each console tab and launch opens one, so
        // only the total limit applies to them.
        if peer.is_some() {
            let same_peer = |session: &Session| session.peer == peer;
            evict_oldest(&mut sessions, SESSIONS_PER_DEVICE, same_peer);
        }
        evict_oldest(&mut sessions, SESSIONS_TOTAL, |_| true);
        sessions.insert(
            id.clone(),
            Session {
                role,
                peer,
                digest,
                expires: Instant::now() + SESSION_TTL,
            },
        );
        id
    }

    /// The role and device key of a session that still counts. A device session counts
    /// only while the ledger holds the same token for its peer, so a revocation or a
    /// replaced token ends it at the next request.
    fn role_for(&self, id: &str) -> Option<(Role, Option<String>)> {
        let mut sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
        let session = sessions.get(id)?.clone();
        if session.expires <= Instant::now() {
            sessions.remove(id);
            return None;
        }
        // A revocation holds the ledger and then takes the sessions lock. Never hold
        // both in the other order.
        drop(sessions);
        if session.role == Role::Device && !self.device_holds(&session) {
            self.sessions
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(id);
            return None;
        }
        Some((session.role, session.peer))
    }

    fn device_holds(&self, session: &Session) -> bool {
        let (Some(peer), Some(digest)) = (&session.peer, &session.digest) else {
            return false;
        };
        let ledger = self.ledger.lock().unwrap_or_else(|p| p.into_inner());
        !ledger.revoked.contains(peer)
            && ledger
                .devices
                .get(peer)
                .is_some_and(|known| same(known, digest))
    }

    /// A receiver that changes whenever device trust changes.
    pub(crate) fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn changed(&self) {
        self.changes.send_modify(|count| *count += 1);
    }

    /// The decisions as they stand, for an undo after a later step fails.
    pub(crate) fn snapshot(&self) -> Ledger {
        self.ledger
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Replace the decisions. The new state is saved before it counts, so a
    /// failed save leaves the old state in force.
    pub(crate) fn commit(&self, next: Ledger) -> std::result::Result<(), String> {
        let mut ledger = self.ledger.lock().unwrap_or_else(|p| p.into_inner());
        next.save(&self.state_dir)?;
        *ledger = next;
        // The saved state includes every earlier denial, so disk is current again.
        self.mark_saved(true);
        drop(ledger);
        self.changed();
        Ok(())
    }

    pub fn enrolled_peers(&self) -> Vec<String> {
        self.ledger
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .enrolled()
    }

    pub fn revoked_peers(&self) -> HashSet<String> {
        self.ledger
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .revoked()
    }

    fn drop_sessions(&self, peer: &str) {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|_, session| session.peer.as_deref() != Some(peer));
    }

    /// Deny `peer` at once. The denial counts before the save, so a failed save
    /// still denies for this run. The error tells the owner to retry the save.
    /// Returns whether the peer held a device token.
    pub(crate) fn deny(&self, peer: &str) -> std::result::Result<bool, String> {
        if !valid_key(peer) {
            return Err("invalid device key".into());
        }
        let mut ledger = self.ledger.lock().unwrap_or_else(|p| p.into_inner());
        let held = ledger.devices.remove(peer).is_some();
        ledger.revoked.insert(peer.into());
        self.drop_sessions(peer);
        let saved = ledger.save(&self.state_dir);
        self.mark_saved(saved.is_ok());
        drop(ledger);
        self.changed();
        self.audit("owner", "device.revoke", "allow", peer);
        saved.map(|()| held)
    }

    /// Call with the ledger lock held, after a save attempt.
    fn mark_saved(&self, saved: bool) {
        self.unsaved
            .store(!saved, std::sync::atomic::Ordering::SeqCst);
    }

    /// Record the configured keys and deny each enrolled key the config dropped.
    /// Returns the denied keys. The denial counts before the save, as in `deny`.
    pub(crate) fn reconcile_configured(
        &self,
        configured: &[String],
    ) -> std::result::Result<Vec<String>, String> {
        let mut ledger = self.ledger.lock().unwrap_or_else(|p| p.into_inner());
        let before = ledger.configured.clone();
        let dropped = ledger.reconcile_configured(configured);
        for peer in &dropped {
            self.drop_sessions(peer);
        }
        let changed = !dropped.is_empty() || before != ledger.configured;
        // An earlier failed save is retried here, so the same settings saved again
        // put a denial on disk instead of reporting success over a stale file.
        let saved = if changed || self.unsaved.load(std::sync::atomic::Ordering::SeqCst) {
            let saved = ledger.save(&self.state_dir);
            self.mark_saved(saved.is_ok());
            saved
        } else {
            Ok(())
        };
        drop(ledger);
        if changed {
            self.changed();
        }
        for peer in &dropped {
            self.audit("owner", "device.revoke", "allow", peer);
        }
        saved.map(|()| dropped)
    }

    pub(crate) fn audit(&self, role: &str, operation: &str, decision: &str, detail: &str) {
        let mut audit = self.audit.lock().unwrap_or_else(|p| p.into_inner());
        if audit.bytes > AUDIT_LIMIT {
            let rotated = audit.path.with_extension("log.1");
            let _ = fs::rename(&audit.path, rotated);
            if let Ok(file) = OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(&audit.path)
            {
                audit.file = file;
                audit.bytes = 0;
            }
        }
        let detail = detail.chars().take(200).collect::<String>();
        let line = json!({
            "ts": now_ms(),
            "role": role,
            "op": operation,
            "decision": decision,
            "detail": detail,
        })
        .to_string();
        let _ = writeln!(audit.file, "{line}");
        audit.bytes = audit.bytes.saturating_add(line.len() as u64 + 1);
    }

    fn request_id(&self) -> u64 {
        let mut next = self.next_request.lock().unwrap_or_else(|p| p.into_inner());
        let id = *next;
        *next = next.wrapping_add(1);
        id
    }

    /// Record an authenticated operation without payloads.
    pub fn record(&self, context: Context, operation: &str, decision: &str, detail: &str) {
        let role = match context.role {
            Role::Owner => "owner",
            Role::Device => "device",
        };
        let role = match context.device.as_ref().map(|d| String::from_utf8_lossy(d)) {
            Some(device) => format!("{role}:{device}"),
            None => role.to_owned(),
        };
        self.audit(
            &role,
            &format!("{operation}#{}", context.request_id),
            decision,
            detail,
        );
    }
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            value.split(';').find_map(|part| {
                let (name, value) = part.trim().split_once('=')?;
                (name == COOKIE).then_some(value)
            })
        })
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
}

fn host_is_loopback(headers: &HeaderMap) -> bool {
    let Some(value) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Ok(authority) = value.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    matches!(authority.host(), "127.0.0.1" | "localhost" | "[::1]")
}

/// Reject a request that came through a proxy, or that names another server.
pub(crate) fn direct_request(headers: &HeaderMap) -> std::result::Result<(), &'static str> {
    for name in [
        "forwarded",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-real-ip",
    ] {
        if headers.contains_key(name) {
            return Err("forwarded headers are not accepted");
        }
    }
    for name in [
        header::HOST.as_str(),
        header::ORIGIN.as_str(),
        header::AUTHORIZATION.as_str(),
        header::COOKIE.as_str(),
    ] {
        if headers.get_all(name).iter().count() > 1 {
            return Err("duplicate security header");
        }
    }
    if !host_is_loopback(headers) {
        return Err("unexpected host");
    }
    Ok(())
}

/// Reject requests a browser would not make to this service. Authentication
/// still decides access; this policy only removes cross-origin and rebinding
/// paths before a credential is considered.
fn request_policy(
    headers: &HeaderMap,
    method: &Method,
    secure: bool,
) -> std::result::Result<(), &'static str> {
    direct_request(headers)?;
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if let Some(origin) = headers.get(header::ORIGIN) {
        if origin.to_str().unwrap_or_default() != format!("http://{host}") {
            return Err("cross-origin request");
        }
    } else if !matches!(method, &Method::GET | &Method::HEAD) {
        return Err("state changes require a same-origin request");
    }
    if let Some(site) = headers.get("sec-fetch-site")
        && !matches!(site.to_str().unwrap_or_default(), "same-origin" | "none")
    {
        return Err("cross-site request");
    }
    if secure {
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .map(str::trim);
        // A multipart body is accepted only by the attachment route, which
        // separately requires its own header. Other routes parse JSON and
        // reject the body.
        let allowed = matches!(
            content_type,
            Some("application/json" | "multipart/form-data")
        );
        if !allowed {
            return Err("state changes require application/json");
        }
    }
    Ok(())
}

fn unauthorized(message: &str) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::CONTENT_TYPE, "application/json")],
        Body::from(json!({"error":message}).to_string()),
    )
        .into_response()
}

fn forbidden(message: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        [(header::CONTENT_TYPE, "application/json")],
        Body::from(json!({"error":message}).to_string()),
    )
        .into_response()
}

fn public(path: &str) -> bool {
    path == "/" || path.starts_with("/static/") || path == "/api/health" || path == "/api/auth"
}

pub(crate) async fn bootstrap(
    State(a): State<std::sync::Arc<App>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if request_policy(&headers, &Method::POST, true).is_err() {
        return forbidden("The request is not allowed.");
    }
    let token = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| value["token"].as_str().map(str::to_owned));
    let (role, peer, id) = match a.trust.admit_bootstrap(token.as_deref()) {
        Ok(admitted) => admitted,
        Err(BootstrapRefusal::Throttled) => {
            a.trust
                .audit("unknown", "auth.bootstrap", "deny", "throttled");
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::CONTENT_TYPE, "application/json")],
                Body::from(json!({"error":"Too many attempts. Wait a minute."}).to_string()),
            )
                .into_response();
        }
        Err(BootstrapRefusal::Invalid) => {
            a.trust
                .audit("unknown", "auth.bootstrap", "deny", "invalid token");
            return unauthorized("This page is not authorized.");
        }
    };
    let mut response = axum::Json(json!({"role": role})).into_response();
    if let Ok(value) = HeaderValue::from_str(&format!(
        "{COOKIE}={id}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        SESSION_TTL.as_secs()
    )) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    a.trust.record(
        Context {
            role,
            request_id: a.trust.request_id(),
            device: fingerprint(peer.as_deref()),
        },
        "auth.bootstrap",
        "allow",
        "session issued",
    );
    response
}

/// A single-use launch code from this server, for the desktop app that found the
/// server already running. The caller proves it is the owner with the owner token,
/// so the code never leaves this machine's owner. The app opens the console with it.
pub(crate) async fn launch(
    State(a): State<std::sync::Arc<App>>,
    Extension(context): Extension<Context>,
) -> Response {
    if context.role != Role::Owner {
        a.trust.record(context, "auth.launch", "deny", "owner only");
        return forbidden("Only the desktop owner can open the console.");
    }
    a.trust.record(context, "auth.launch", "allow", "");
    axum::Json(json!({"code": a.trust.mint_bootstrap()})).into_response()
}

pub(crate) async fn guard(
    State(a): State<std::sync::Arc<App>>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_owned();
    if !path.starts_with("/api/") || public(&path) {
        return next.run(request).await;
    }
    if sign_in::covers(&path) {
        return sign_in::guard(&a, request, next).await;
    }
    let method = request.method().clone();
    let headers = request.headers().clone();
    let secure = matches!(
        method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );
    if let Err(reason) = request_policy(&headers, &method, secure) {
        a.trust.audit("unknown", "request.policy", "deny", reason);
        return forbidden("The request is not allowed.");
    }
    let admitted = cookie(&headers)
        .and_then(|id| {
            a.trust
                .role_for(id)
                .map(|(role, peer)| (role, peer, Credential::Session(id.to_owned())))
        })
        .or_else(|| {
            bearer(&headers).and_then(|token| {
                a.trust
                    .bearer_identity(token)
                    .map(|(role, peer)| (role, peer, Credential::Token(token.to_owned())))
            })
        });
    let Some((role, peer, credential)) = admitted else {
        a.trust.audit("unknown", "request.auth", "deny", &path);
        return unauthorized("Sign in from the app that started this server.");
    };
    let request_id = a.trust.request_id();
    let device = fingerprint(peer.as_deref());
    if path.starts_with("/api/connect/") && role != Role::Owner {
        a.trust.record(
            Context {
                role,
                request_id,
                device,
            },
            &path,
            "deny",
            "owner only",
        );
        return forbidden("Only the desktop owner can manage remote access.");
    }
    // An open panel reads the status every few seconds, and that read changes nothing.
    let is_audited = path.starts_with("/api/connect/") && path != "/api/connect/status";
    if secure || is_audited {
        a.trust.record(
            Context {
                role,
                request_id,
                device,
            },
            &path,
            "allow",
            method.as_str(),
        );
    }
    request.extensions_mut().insert(Context {
        role,
        request_id,
        device,
    });
    request.extensions_mut().insert(credential);
    // SSE is long-lived by design. Every other authenticated route gets a
    // deadline so a slow or half-open request cannot pin a handler forever.
    if path == "/api/events" {
        next.run(request).await
    } else {
        match tokio::time::timeout(REQUEST_LIMIT, next.run(request)).await {
            Ok(response) => response,
            Err(_) => {
                crate::error::ApiError::new(504, "timeout", "The request took too long. Try again.")
                    .into_response()
            }
        }
    }
}

/// The port a listener actually bound, so the Host check follows a rebind.
pub(crate) fn set_bound_port(port: &AtomicU16, address: std::net::SocketAddr) {
    port.store(address.port(), std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trust() -> (tempfile::TempDir, Trust) {
        let dir = tempfile::tempdir().unwrap();
        let trust = Trust::open(dir.path()).unwrap();
        (dir, trust)
    }

    #[test]
    fn the_owner_token_is_private_and_stable() {
        let (dir, first) = trust();
        let path = dir.path().join("owner.token");
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(dir.path()).unwrap().mode() & 0o777, 0o700);
        assert_eq!(first.owner_fragment().len(), 64);
        let second = Trust::open(dir.path()).unwrap();
        assert_eq!(first.owner_fragment(), second.owner_fragment());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Trust::open(dir.path()).is_err());
    }

    #[test]
    fn the_agent_token_is_private_stable_and_not_the_owner_token() {
        let (dir, first) = trust();
        let path = dir.path().join("agent.token");
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(first.agent_token().len(), 64);
        assert_ne!(first.agent_token(), first.owner_fragment());
        let second = Trust::open(dir.path()).unwrap();
        assert_eq!(first.agent_token(), second.agent_token());
        assert!(second.holds_agent(first.agent_token()));
        for wrong in ["", second.owner_fragment(), &first.agent_token()[1..]] {
            assert!(!second.holds_agent(wrong));
        }
        // No role comes with it.
        assert!(!second.holds(first.agent_token()));
        assert!(second.bearer_identity(first.agent_token()).is_none());
        assert!(second.authenticate(first.agent_token()).is_none());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Trust::open(dir.path()).is_err());
    }

    /// Grant a token the way the server does: save first, then count it.
    fn grant(trust: &Trust, peer: &str) -> String {
        let mut next = trust.snapshot();
        let token = next.grant(peer);
        trust.commit(next).unwrap();
        token
    }

    fn write_private(path: &Path, data: &str) {
        fs::write(path, data).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn an_enrolled_device_token_survives_a_restart_and_revocation_removes_it() {
        let (dir, trust) = trust();
        let peer = "a".repeat(64);
        let token = grant(&trust, &peer);
        assert_eq!(
            trust.authenticate(&token),
            Some((Role::Device, Some(peer.clone())))
        );
        assert_eq!(trust.enrolled_peers(), vec![peer.clone()]);
        drop(trust);
        let trust = Trust::open(dir.path()).unwrap();
        assert_eq!(
            trust.authenticate(&token),
            Some((Role::Device, Some(peer.clone())))
        );
        assert!(trust.deny(&peer).unwrap());
        assert_eq!(trust.authenticate(&token), None);
        assert!(trust.revoked_peers().contains(&peer));
        drop(trust);
        let trust = Trust::open(dir.path()).unwrap();
        assert_eq!(trust.authenticate(&token), None);
        assert!(trust.enrolled_peers().is_empty());
    }

    /// The deny record is authoritative. A device that is also revoked stays
    /// denied after a restart, even when the file still lists its token.
    #[test]
    fn a_peer_on_the_revocation_list_stays_denied_after_restart() {
        let (dir, trust) = trust();
        let peer = "a".repeat(64);
        let token = "b".repeat(64);
        drop(trust);
        let file = json!({
            "version": 1,
            "devices": [{"peer": peer, "token_hash": hash(&token)}],
            "revoked": [peer],
        });
        write_private(&dir.path().join("trust.json"), &file.to_string());
        let trust = Trust::open(dir.path()).unwrap();
        assert_eq!(trust.authenticate(&token), None);
    }

    /// A key the config drops is denied when a pairing enrolled it. The denial
    /// survives a restart, so an edit made while the server was down still counts.
    #[test]
    fn a_key_the_config_drops_is_revoked_after_a_restart() {
        let (dir, trust) = trust();
        let peer = "a".repeat(64);
        assert!(
            trust
                .reconcile_configured(std::slice::from_ref(&peer))
                .unwrap()
                .is_empty()
        );
        let token = grant(&trust, &peer);
        drop(trust);
        let trust = Trust::open(dir.path()).unwrap();
        assert_eq!(trust.reconcile_configured(&[]).unwrap(), vec![peer.clone()]);
        assert!(trust.revoked_peers().contains(&peer));
        assert!(!trust.enrolled_peers().contains(&peer));
        assert_eq!(trust.authenticate(&token), None);
        drop(trust);
        assert!(
            Trust::open(dir.path())
                .unwrap()
                .revoked_peers()
                .contains(&peer)
        );
    }

    /// A configured key that changes spelling is still the same key. The
    /// `nodekey:` prefix and upper-case hex must not revoke an enrolled device.
    #[test]
    fn a_respelled_configured_key_is_not_a_removal() {
        let (_dir, trust) = trust();
        let peer = "a".repeat(64);
        trust
            .reconcile_configured(&[format!("nodekey:{}", peer.to_uppercase())])
            .unwrap();
        grant(&trust, &peer);
        assert!(
            trust
                .reconcile_configured(std::slice::from_ref(&peer))
                .unwrap()
                .is_empty()
        );
        assert!(trust.enrolled_peers().contains(&peer));
    }

    /// A key that was never enrolled is not revoked when the config drops it,
    /// so putting it back into the config still works.
    #[test]
    fn a_configured_key_that_was_never_enrolled_is_not_revoked() {
        let (_dir, trust) = trust();
        let peer = "a".repeat(64);
        trust
            .reconcile_configured(std::slice::from_ref(&peer))
            .unwrap();
        assert!(trust.reconcile_configured(&[]).unwrap().is_empty());
        assert!(!trust.revoked_peers().contains(&peer));
    }

    /// Before the first record, nothing says which keys were removed. A device
    /// enrolled by pairing is not touched by a config edit.
    #[test]
    fn a_paired_device_survives_an_empty_config_before_any_record() {
        let (_dir, trust) = trust();
        let peer = "a".repeat(64);
        grant(&trust, &peer);
        assert!(trust.reconcile_configured(&[]).unwrap().is_empty());
        assert!(trust.enrolled_peers().contains(&peer));
    }

    /// A malformed configured record is corrupt trust data, so startup stops.
    #[test]
    fn a_malformed_configured_record_stops_startup() {
        let (dir, trust) = trust();
        drop(trust);
        let file = json!({
            "version": 1,
            "devices": [],
            "revoked": [],
            "configured": ["not-a-key"],
        });
        write_private(&dir.path().join("trust.json"), &file.to_string());
        assert!(Trust::open(dir.path()).is_err());
    }

    /// Corrupt trust data stops startup. It must not become an empty list,
    /// which would readmit revoked configured keys.
    #[test]
    fn corrupt_trust_data_stops_startup() {
        let (dir, trust) = trust();
        drop(trust);
        write_private(&dir.path().join("trust.json"), "not json");
        assert!(Trust::open(dir.path()).is_err());
        fs::remove_file(dir.path().join("trust.json")).unwrap();
        write_private(&dir.path().join("revoked.json"), "not json");
        assert!(Trust::open(dir.path()).is_err());
    }

    /// Legacy files migrate once into trust.json. Their denials survive.
    #[test]
    fn legacy_trust_files_migrate_once_and_keep_their_denials() {
        let (dir, trust) = trust();
        drop(trust);
        let kept = "a".repeat(64);
        let revoked = "c".repeat(64);
        let token = "b".repeat(64);
        let devices = json!([{"peer": kept, "token_hash": hash(&token)}]);
        write_private(&dir.path().join("devices.json"), &devices.to_string());
        write_private(
            &dir.path().join("revoked.json"),
            &json!([revoked]).to_string(),
        );
        let trust = Trust::open(dir.path()).unwrap();
        assert_eq!(
            trust.authenticate(&token),
            Some((Role::Device, Some(kept.clone())))
        );
        assert!(trust.revoked_peers().contains(&revoked));
        assert!(!dir.path().join("devices.json").exists());
        assert!(!dir.path().join("revoked.json").exists());
        drop(trust);
        let trust = Trust::open(dir.path()).unwrap();
        assert_eq!(trust.enrolled_peers(), vec![kept]);
    }

    #[test]
    fn revoking_one_device_keeps_the_other() {
        let (_dir, trust) = trust();
        let first = "a".repeat(64);
        let second = "c".repeat(64);
        grant(&trust, &first);
        grant(&trust, &second);
        trust.deny(&first).unwrap();
        assert_eq!(trust.enrolled_peers(), vec![second.clone()]);
        trust.deny(&second).unwrap();
        assert!(trust.enrolled_peers().is_empty());
    }

    #[test]
    fn a_fresh_grant_clears_an_earlier_revocation() {
        let (_dir, trust) = trust();
        let peer = "a".repeat(64);
        grant(&trust, &peer);
        trust.deny(&peer).unwrap();
        let token = grant(&trust, &peer);
        assert!(!trust.revoked_peers().contains(&peer));
        assert!(trust.authenticate(&token).is_some());
    }

    /// A failed save must not enroll. The old decisions stay in force.
    #[test]
    fn a_failed_grant_save_leaves_the_device_unenrolled() {
        let (dir, trust) = trust();
        let peer = "a".repeat(64);
        fs::create_dir(dir.path().join("trust.json")).unwrap();
        let mut next = trust.snapshot();
        let token = next.grant(&peer);
        assert!(trust.commit(next).is_err());
        assert_eq!(trust.authenticate(&token), None);
        assert!(trust.enrolled_peers().is_empty());
    }

    /// A failed save must still deny for this run, and the error must reach
    /// the owner so the revocation can be retried.
    #[test]
    fn a_failed_revocation_save_still_denies_and_reports_the_error() {
        let (dir, trust) = trust();
        let peer = "a".repeat(64);
        let token = grant(&trust, &peer);
        fs::remove_file(dir.path().join("trust.json")).unwrap();
        fs::create_dir(dir.path().join("trust.json")).unwrap();
        assert!(trust.deny(&peer).is_err());
        assert_eq!(trust.authenticate(&token), None);
    }

    #[test]
    fn a_valid_bootstrap_token_is_never_throttled() {
        let (_dir, trust) = trust();
        for _ in 0..(BOOTSTRAP_ATTEMPTS + 5) {
            let _ = trust.admit_bootstrap(Some("wrong"));
        }
        assert!(matches!(
            trust.admit_bootstrap(Some("wrong")),
            Err(BootstrapRefusal::Throttled)
        ));
        let owner = trust.owner_fragment().to_owned();
        assert!(matches!(
            trust.admit_bootstrap(Some(&owner)),
            Ok((Role::Owner, None, _))
        ));
    }

    #[test]
    fn a_revoked_device_token_stops_being_current() {
        let (_dir, trust) = trust();
        let peer = "a".repeat(64);
        let token = grant(&trust, &peer);
        assert!(trust.still_current(&Credential::Token(token.clone())));
        trust.deny(&peer).unwrap();
        assert!(!trust.still_current(&Credential::Token(token)));
    }

    /// An open event stream ends with its device's session, so a revoked phone
    /// stops receiving data even while its HTTP connection is still open.
    #[test]
    fn a_revoked_device_session_stops_being_current() {
        let (_dir, trust) = trust();
        let peer = "a".repeat(64);
        let token = grant(&trust, &peer);
        let (_, _, id) = trust.admit_bootstrap(Some(&token)).unwrap();
        assert!(trust.still_current(&Credential::Session(id.clone())));
        trust.deny(&peer).unwrap();
        assert!(!trust.still_current(&Credential::Session(id)));
    }

    /// T03. The old bootstrap checked the token, released the ledger and inserted the
    /// session later. This replays that order: the session is inserted after the
    /// revocation already ran. It must not count.
    #[test]
    fn a_session_inserted_after_its_revocation_never_counts() {
        let (_dir, trust) = trust();
        let peer = "a".repeat(64);
        let token = grant(&trust, &peer);
        trust.deny(&peer).unwrap();
        let id = trust.session(Role::Device, Some(peer.clone()), Some(hash(&token)));
        assert_eq!(trust.role_for(&id), None);
        assert!(!trust.still_current(&Credential::Session(id)));
        assert!(trust.admit_bootstrap(Some(&token)).is_err());
    }

    /// T03 under real threads. Every interleaving must end with no live session for the
    /// revoked peer, whichever side won each race.
    #[test]
    fn concurrent_logins_and_a_revocation_leave_no_live_session() {
        for round in 0..50 {
            let (_dir, trust) = trust();
            let trust = std::sync::Arc::new(trust);
            let peer = format!("{round:02}").repeat(32);
            let token = grant(&trust, &peer);
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(5));
            let logins: Vec<_> = (0..4)
                .map(|_| {
                    let (trust, token, barrier) = (trust.clone(), token.clone(), barrier.clone());
                    std::thread::spawn(move || {
                        barrier.wait();
                        (0..20)
                            .filter_map(|_| trust.admit_bootstrap(Some(&token)).ok())
                            .map(|(_, _, id)| id)
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            barrier.wait();
            trust.deny(&peer).unwrap();
            for login in logins {
                for id in login.join().unwrap() {
                    assert!(!trust.still_current(&Credential::Session(id)));
                }
            }
        }
    }

    /// A replaced device token ends the sessions opened with the old one.
    #[test]
    fn a_replaced_device_token_ends_older_sessions() {
        let (_dir, trust) = trust();
        let peer = "a".repeat(64);
        let old = grant(&trust, &peer);
        let (_, _, old_session) = trust.admit_bootstrap(Some(&old)).unwrap();
        let new = grant(&trust, &peer);
        assert!(!trust.still_current(&Credential::Session(old_session)));
        assert!(!trust.still_current(&Credential::Token(old)));
        let (_, _, new_session) = trust.admit_bootstrap(Some(&new)).unwrap();
        assert!(trust.still_current(&Credential::Session(new_session)));
    }

    /// Each revocation or grant moves the change counter a live stream waits on.
    #[test]
    fn trust_changes_wake_their_watchers() {
        let (_dir, trust) = trust();
        let mut changes = trust.changes();
        let peer = "a".repeat(64);
        grant(&trust, &peer);
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        trust.deny(&peer).unwrap();
        assert!(changes.has_changed().unwrap());
    }

    #[test]
    fn browser_sessions_stay_within_their_limits() {
        let (_dir, trust) = trust();
        let peer = "a".repeat(64);
        let token = grant(&trust, &peer);
        let first = trust.admit_bootstrap(Some(&token)).unwrap().2;
        let ids: Vec<_> = (0..SESSIONS_PER_DEVICE + 4)
            .map(|_| trust.admit_bootstrap(Some(&token)).unwrap().2)
            .collect();
        let count = |peer: &str| {
            trust
                .sessions
                .lock()
                .unwrap()
                .values()
                .filter(|s| s.peer.as_deref() == Some(peer))
                .count()
        };
        assert_eq!(count(&peer), SESSIONS_PER_DEVICE);
        assert_eq!(trust.role_for(&first), None);
        assert!(trust.role_for(ids.last().unwrap()).is_some());
        let owner = trust.owner_fragment().to_owned();
        // The owner's tabs do not share one device's limit.
        let first_owner = trust.admit_bootstrap(Some(&owner)).unwrap().2;
        for _ in 0..SESSIONS_PER_DEVICE + 1 {
            trust.admit_bootstrap(Some(&owner)).unwrap();
        }
        assert!(
            trust.role_for(&first_owner).is_some(),
            "a ninth owner tab ended the first"
        );
        for _ in 0..SESSIONS_TOTAL + 10 {
            trust.admit_bootstrap(Some(&owner)).unwrap();
        }
        assert!(trust.sessions.lock().unwrap().len() <= SESSIONS_TOTAL);
    }

    #[test]
    fn the_audit_trail_is_private_and_records_the_operation_not_the_payload() {
        let (dir, trust) = trust();
        trust.record(
            Context {
                role: Role::Owner,
                request_id: 7,
                device: None,
            },
            "terminal.messages",
            "allow",
            "session=s1",
        );
        let path = dir.path().join("logs/audit.log");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"op\":\"terminal.messages#7\""));
        assert!(text.contains("\"role\":\"owner\""));
        assert!(!text.contains("secret message"));
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_launch_code_opens_one_owner_session_and_then_expires() {
        let (_dir, trust) = trust();
        let code = trust.mint_bootstrap();
        assert_eq!(trust.authenticate(&code), Some((Role::Owner, None)));
        assert_eq!(trust.authenticate(&code), None);
        let expired = trust.mint_bootstrap();
        trust
            .bootstrap
            .lock()
            .unwrap()
            .insert(expired.clone(), Instant::now() - Duration::from_secs(1));
        assert_eq!(trust.authenticate(&expired), None);
    }

    /// A launch code opens a session only at login. A request that presents
    /// it as a bearer token is refused and does not use it up.
    #[test]
    fn a_launch_code_is_refused_as_a_bearer_token_and_still_opens_at_login() {
        let (_dir, trust) = trust();
        let code = trust.mint_bootstrap();
        assert_eq!(trust.bearer_identity(&code), None);
        assert!(matches!(
            trust.admit_bootstrap(Some(&code)),
            Ok((Role::Owner, None, _))
        ));
        assert!(trust.admit_bootstrap(Some(&code)).is_err());
    }

    #[test]
    fn an_unknown_token_never_authenticates() {
        let (_dir, trust) = trust();
        assert_eq!(trust.authenticate(""), None);
        assert_eq!(trust.authenticate(&"f".repeat(64)), None);
    }

    #[test]
    fn browser_requests_must_match_this_origin() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "127.0.0.1:8787".parse().unwrap());
        assert!(request_policy(&headers, &Method::GET, false).is_ok());
        headers.insert(header::ORIGIN, "http://127.0.0.1:8787".parse().unwrap());
        headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        assert!(request_policy(&headers, &Method::POST, true).is_ok());
        headers.insert(
            header::CONTENT_TYPE,
            "multipart/form-data; boundary=x".parse().unwrap(),
        );
        assert!(request_policy(&headers, &Method::POST, true).is_ok());
        headers.insert(
            header::CONTENT_TYPE,
            "application/x-www-form-urlencoded".parse().unwrap(),
        );
        assert!(request_policy(&headers, &Method::POST, true).is_err());
        headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        headers.insert(header::ORIGIN, "http://evil.test".parse().unwrap());
        assert!(request_policy(&headers, &Method::POST, true).is_err());
        headers.insert(header::ORIGIN, "http://127.0.0.1:8787".parse().unwrap());
        headers.insert(header::HOST, "evil.test:8787".parse().unwrap());
        assert!(request_policy(&headers, &Method::GET, false).is_err());
        headers.insert(header::HOST, "127.0.0.1:8787".parse().unwrap());
        headers.insert("x-forwarded-for", "127.0.0.1".parse().unwrap());
        assert!(request_policy(&headers, &Method::GET, false).is_err());
    }

    #[test]
    fn a_post_without_an_origin_is_not_a_browser_request() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "127.0.0.1:8787".parse().unwrap());
        headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        assert!(request_policy(&headers, &Method::POST, true).is_err());
    }

    #[test]
    fn public_paths_are_the_page_and_the_bootstrap() {
        for path in ["/", "/static/app.js", "/api/health", "/api/auth"] {
            assert!(public(path), "{path}");
        }
        for path in [
            "/api/state",
            "/api/sessions/x/messages",
            "/api/connect/start",
            "/api/connect/pair",
        ] {
            assert!(!public(path), "{path}");
        }
    }
}

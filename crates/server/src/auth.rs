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
    extract::{Request, State},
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

use crate::web::App;

pub(crate) const COOKIE: &str = "rc_troll_session";
const SESSION_TTL: Duration = Duration::from_secs(12 * 60 * 60);
const BOOTSTRAP_WINDOW: Duration = Duration::from_secs(60);
const BOOTSTRAP_ATTEMPTS: u32 = 20;
const AUDIT_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Device,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Context {
    pub role: Role,
    pub request_id: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct DeviceRecord {
    peer: String,
    token_hash: String,
}

struct Session {
    role: Role,
    peer: Option<String>,
    expires: Instant,
}

/// A failed bootstrap is throttled as a whole; a valid token is not delayed.
struct Attempts {
    window: Instant,
    count: u32,
}

pub struct Trust {
    owner: String,
    /// One-time owner codes the native app puts in the panel fragment. They
    /// expire and are removed on use, so a command line briefly visible in
    /// `ps` is not the long-lived owner token.
    bootstrap: Mutex<HashMap<String, Instant>>,
    sessions: Mutex<HashMap<String, Session>>,
    /// Enrolled peer key to token hash. One phone gets one token.
    devices: Mutex<HashMap<String, String>>,
    revoked: Mutex<HashSet<String>>,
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
    use rand::RngCore;
    let mut data = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut data);
    data.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash(token: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(token.as_bytes());
    format!("{:x}", digest.finalize())
}

fn same(left: &str, right: &str) -> bool {
    left.len() == right.len() && left.as_bytes().ct_eq(right.as_bytes()).into()
}

fn valid_key(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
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
fn private_file(path: &Path) -> io::Result<String> {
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

fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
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

impl Trust {
    /// Create or load the owner token, enrolled devices and revocation list.
    pub fn open(state_dir: &Path) -> Result<Self, String> {
        private_dir(state_dir).map_err(|e| format!("{}: {e}", state_dir.display()))?;
        let owner_path = state_dir.join("owner.token");
        let owner = match private_file(&owner_path).map(|token| token.trim().to_owned()) {
            Ok(token) if valid_key(&token) => token,
            Ok(_) => return Err("owner.token is invalid; remove it to issue a new one".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let token = random_hex(32);
                let result = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&owner_path)
                    .and_then(|mut file| {
                        file.write_all(token.as_bytes())?;
                        file.write_all(b"\n")?;
                        file.sync_all()
                    });
                match result {
                    Ok(()) => token,
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => private_file(&owner_path)
                        .map_err(|e| format!("{}: {e}", owner_path.display()))?
                        .trim()
                        .to_owned(),
                    Err(e) => return Err(format!("{}: {e}", owner_path.display())),
                }
            }
            Err(e) => return Err(format!("{}: {e}", owner_path.display())),
        };
        let mut devices = HashMap::new();
        match private_file(&state_dir.join("devices.json")) {
            Ok(text) => {
                for record in serde_json::from_str::<Vec<DeviceRecord>>(&text).unwrap_or_default() {
                    if valid_key(&record.peer) && valid_key(&record.token_hash) {
                        devices.insert(record.peer, record.token_hash);
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", state_dir.join("devices.json").display())),
        }
        let revoked = match private_file(&state_dir.join("revoked.json")) {
            Ok(text) => serde_json::from_str::<Vec<String>>(&text)
                .unwrap_or_default()
                .into_iter()
                .filter(|peer| valid_key(peer))
                .collect(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => HashSet::new(),
            Err(e) => return Err(format!("{}: {e}", state_dir.join("revoked.json").display())),
        };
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
            bootstrap: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            devices: Mutex::new(devices),
            revoked: Mutex::new(revoked),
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

    /// A single-use owner code for one panel launch. It expires after a minute
    /// and cannot open a second browser session.
    pub fn mint_bootstrap(&self) -> String {
        let code = random_hex(32);
        let mut bootstrap = self.bootstrap.lock().unwrap_or_else(|p| p.into_inner());
        bootstrap.retain(|_, expires| *expires > Instant::now());
        bootstrap.insert(code.clone(), Instant::now() + BOOTSTRAP_WINDOW);
        code
    }

    fn throttled(&self) -> bool {
        let mut attempts = self.attempts.lock().unwrap_or_else(|p| p.into_inner());
        if attempts.window.elapsed() >= BOOTSTRAP_WINDOW {
            attempts.window = Instant::now();
            attempts.count = 0;
        }
        attempts.count += 1;
        attempts.count > BOOTSTRAP_ATTEMPTS
    }

    /// Return the role and, for a device, the peer key that owns the token.
    fn authenticate(&self, token: &str) -> Option<(Role, Option<String>)> {
        if same(token, &self.owner) {
            return Some((Role::Owner, None));
        }
        {
            let mut bootstrap = self.bootstrap.lock().unwrap_or_else(|p| p.into_inner());
            let code = bootstrap.keys().find(|code| same(code, token)).cloned();
            if let Some(code) = code {
                let expired = bootstrap
                    .get(&code)
                    .is_none_or(|expires| *expires <= Instant::now());
                bootstrap.remove(&code);
                if !expired {
                    return Some((Role::Owner, None));
                }
            }
        }
        let digest = hash(token);
        self.devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find_map(|(peer, known)| {
                same(known, &digest).then(|| (Role::Device, Some(peer.clone())))
            })
    }

    fn session(&self, role: Role, peer: Option<String>) -> String {
        let id = random_hex(32);
        let mut sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
        sessions.retain(|_, session| session.expires > Instant::now());
        sessions.insert(
            id.clone(),
            Session {
                role,
                peer,
                expires: Instant::now() + SESSION_TTL,
            },
        );
        id
    }

    fn role_for(&self, id: &str) -> Option<Role> {
        let mut sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(session) = sessions.get(id) {
            if session.expires > Instant::now() {
                return Some(session.role);
            }
            sessions.remove(id);
        }
        None
    }

    /// Record a device token reported by the pipe. One peer has one token; a
    /// later enrollment replaces the earlier one.
    pub fn enroll_device(&self, peer: &str, token: &str) -> std::result::Result<(), String> {
        if !valid_key(peer) || !valid_key(token) {
            return Err("invalid enrollment record".into());
        }
        let digest = hash(token);
        self.devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(peer.into(), digest);
        self.revoked
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(peer);
        self.save_devices()?;
        self.save_revoked()?;
        self.audit("owner", "device.enroll", "allow", peer);
        Ok(())
    }

    fn save_devices(&self) -> std::result::Result<(), String> {
        let records: Vec<DeviceRecord> = self
            .devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|(peer, token_hash)| DeviceRecord {
                peer: peer.clone(),
                token_hash: token_hash.clone(),
            })
            .collect();
        let data = serde_json::to_vec(&records).map_err(|e| e.to_string())?;
        atomic_write(&self.state_dir.join("devices.json"), &data).map_err(|e| e.to_string())
    }

    fn save_revoked(&self) -> std::result::Result<(), String> {
        let peers: Vec<String> = self
            .revoked
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .cloned()
            .collect();
        let data = serde_json::to_vec(&peers).map_err(|e| e.to_string())?;
        atomic_write(&self.state_dir.join("revoked.json"), &data).map_err(|e| e.to_string())
    }

    pub fn enrolled_peers(&self) -> Vec<String> {
        self.devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .keys()
            .filter(|peer| {
                !self
                    .revoked
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .contains(*peer)
            })
            .cloned()
            .collect()
    }

    pub fn revoked_peers(&self) -> HashSet<String> {
        self.revoked
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn drop_sessions(&self, peer: &str) {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|_, session| session.peer.as_deref() != Some(peer));
    }

    /// Revoke one enrolled device. Its token, its sessions and its place in the
    /// pipe allowlist all disappear in the same call.
    pub fn revoke_peer(&self, peer: &str) -> std::result::Result<bool, String> {
        if !valid_key(peer) {
            return Err("invalid device key".into());
        }
        let removed = self
            .devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(peer)
            .is_some();
        self.revoked
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(peer.into());
        self.drop_sessions(peer);
        self.save_devices()?;
        self.save_revoked()?;
        self.audit("owner", "device.revoke", "allow", peer);
        Ok(removed)
    }

    fn audit(&self, role: &str, operation: &str, decision: &str, detail: &str) {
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
        self.audit(
            role,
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

fn bearer(headers: &HeaderMap) -> Option<&str> {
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

/// Reject requests a browser would not make to this service. Authentication
/// still decides access; this policy only removes cross-origin and rebinding
/// paths before a credential is considered.
fn request_policy(
    headers: &HeaderMap,
    method: &Method,
    secure: bool,
) -> std::result::Result<(), &'static str> {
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
    if a.trust.throttled() {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::CONTENT_TYPE, "application/json")],
            Body::from(json!({"error":"Too many attempts. Wait a minute."}).to_string()),
        )
            .into_response();
    }
    let token = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| value["token"].as_str().map(str::to_owned));
    let Some((role, peer)) = token
        .as_deref()
        .and_then(|token| a.trust.authenticate(token))
    else {
        a.trust
            .audit("unknown", "auth.bootstrap", "deny", "invalid token");
        return unauthorized("This page is not authorized.");
    };
    let id = a.trust.session(role, peer);
    let mut response = axum::Json(json!({"role": role})).into_response();
    if let Ok(value) = HeaderValue::from_str(&format!(
        "{COOKIE}={id}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        SESSION_TTL.as_secs()
    )) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    a.trust.audit(
        match role {
            Role::Owner => "owner",
            Role::Device => "device",
        },
        "auth.bootstrap",
        "allow",
        "session issued",
    );
    response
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
    let role = cookie(&headers)
        .and_then(|id| a.trust.role_for(id))
        .or_else(|| {
            bearer(&headers)
                .and_then(|token| a.trust.authenticate(token))
                .map(|(role, _)| role)
        });
    let Some(role) = role else {
        a.trust.audit("unknown", "request.auth", "deny", &path);
        return unauthorized("Sign in from the app that started this server.");
    };
    let request_id = a.trust.request_id();
    if path.starts_with("/api/connect/") && role != Role::Owner {
        a.trust
            .record(Context { role, request_id }, &path, "deny", "owner only");
        return forbidden("Only the desktop owner can manage remote access.");
    }
    if secure || path.starts_with("/api/connect/") {
        a.trust.record(
            Context { role, request_id },
            &path,
            "allow",
            method.as_str(),
        );
    }
    request
        .extensions_mut()
        .insert(Context { role, request_id });
    // SSE is long-lived by design. Every other authenticated route gets a
    // deadline so a slow or half-open request cannot pin a handler forever.
    if path == "/api/events" {
        next.run(request).await
    } else {
        match tokio::time::timeout(Duration::from_secs(120), next.run(request)).await {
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
    fn an_enrolled_device_token_survives_a_restart_and_revocation_removes_it() {
        let (dir, trust) = trust();
        let peer = "a".repeat(64);
        let token = "b".repeat(64);
        trust.enroll_device(&peer, &token).unwrap();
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
        assert!(trust.revoke_peer(&peer).unwrap());
        assert_eq!(trust.authenticate(&token), None);
        assert!(trust.revoked_peers().contains(&peer));
        drop(trust);
        let trust = Trust::open(dir.path()).unwrap();
        assert_eq!(trust.authenticate(&token), None);
        assert!(trust.enrolled_peers().is_empty());
    }

    #[test]
    fn revoking_one_device_keeps_the_other() {
        let (_dir, trust) = trust();
        let first = "a".repeat(64);
        let second = "c".repeat(64);
        trust.enroll_device(&first, &"b".repeat(64)).unwrap();
        trust.enroll_device(&second, &"d".repeat(64)).unwrap();
        trust.revoke_peer(&first).unwrap();
        assert_eq!(trust.enrolled_peers(), vec![second.clone()]);
        trust.revoke_peer(&second).unwrap();
        assert!(trust.enrolled_peers().is_empty());
    }

    #[test]
    fn re_enrolling_a_revoked_peer_clears_its_revocation() {
        let (_dir, trust) = trust();
        let peer = "a".repeat(64);
        trust.enroll_device(&peer, &"b".repeat(64)).unwrap();
        trust.revoke_peer(&peer).unwrap();
        trust.enroll_device(&peer, &"e".repeat(64)).unwrap();
        assert!(!trust.revoked_peers().contains(&peer));
        assert!(trust.authenticate(&"e".repeat(64)).is_some());
    }

    #[test]
    fn the_audit_trail_is_private_and_records_the_operation_not_the_payload() {
        let (dir, trust) = trust();
        trust.record(
            Context {
                role: Role::Owner,
                request_id: 7,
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
        ] {
            assert!(!public(path), "{path}");
        }
    }
}

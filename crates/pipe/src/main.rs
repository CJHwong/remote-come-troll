//! The Mac side of the pipe: generate a stable reachability ticket, or listen
//! for a phone.
//!
//! `generate-ticket` derives the ticket from IROH_SECRET without starting a
//! listener. `listen --port N` accepts iroh connections and forwards each one to
//! the studio.
//!
//! Reaching the endpoint is not authorization. A peer must be in the allowlist
//! file, or present the studio's current single-use pairing code. The first
//! accepted connection from a new device receives a random device token, which
//! the phone keeps and the server checks on every HTTP request.

mod log;
mod protocol;
mod relay;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use iroh::{Endpoint, SecretKey, endpoint::presets};
use iroh_tickets::endpoint::EndpointTicket;
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::Semaphore;

use protocol::{ALPN, HANDSHAKE, Hello, Reply, transport};

const MAX_CONNECTIONS: usize = 64;
const MAX_CONCURRENT_STREAMS: usize = 128;
const MAX_STREAMS_PER_CONNECTION: usize = 32;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

fn secret_text() -> Result<String> {
    let text = std::env::var("IROH_SECRET").context("IROH_SECRET is not set")?;
    SecretKey::from_str(&text).context("IROH_SECRET is not a 32 byte hex key")?;
    Ok(text)
}

fn secret() -> Result<SecretKey> {
    SecretKey::from_str(&secret_text()?).context("IROH_SECRET is not a 32 byte hex key")
}

fn ticket_for(secret: &SecretKey) -> EndpointTicket {
    EndpointTicket::new(iroh::EndpointAddr::new(secret.public()))
}

async fn generate_ticket() -> Result<()> {
    println!("{}", ticket_for(&secret()?));
    Ok(())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn random_token() -> Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .context("cannot read the system random source")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn read_keys(path: &Path) -> HashSet<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return HashSet::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|line| line.len() == 64 && line.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned)
        .collect()
}

#[derive(Deserialize)]
struct Pairing {
    code: String,
    expires: u64,
}

/// Consume the studio's current code. Renaming the file is the test for
/// single use: only one peer can move it away.
fn take_pairing(path: &Path, code: &str) -> bool {
    if code.is_empty() {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(pairing) = serde_json::from_str::<Pairing>(&text) else {
        return false;
    };
    if pairing.expires <= now_ms()
        || pairing.code.len() != code.len()
        || !bool::from(pairing.code.as_bytes().ct_eq(code.as_bytes()))
    {
        return false;
    }
    let used = path.with_extension("used");
    match std::fs::rename(path, used) {
        Ok(()) => true,
        Err(_) => false,
    }
}

struct Active {
    counts: HashMap<String, usize>,
    handles: Vec<(u64, String, iroh::endpoint::Connection)>,
}
impl Active {
    fn add(&mut self, id: u64, peer: &str, connection: &iroh::endpoint::Connection) -> bool {
        self.handles.push((id, peer.to_owned(), connection.clone()));
        let count = self.counts.entry(peer.to_owned()).or_insert(0);
        *count += 1;
        *count == 1
    }
    fn remove(&mut self, id: u64) -> bool {
        let Some(index) = self.handles.iter().position(|(handle, _, _)| *handle == id) else {
            return false;
        };
        let (_, peer, _) = self.handles.remove(index);
        let Some(count) = self.counts.get_mut(&peer) else {
            return false;
        };
        *count = count.saturating_sub(1);
        if *count == 0 {
            self.counts.remove(&peer);
            true
        } else {
            false
        }
    }
    fn close_disallowed(&mut self, allowed: &HashSet<String>) {
        let mut closed = HashSet::new();
        self.handles.retain(|(_, peer, connection)| {
            if allowed.contains(peer) {
                true
            } else {
                connection.close(2u32.into(), b"device revoked");
                closed.insert(peer.clone());
                false
            }
        });
        for peer in closed {
            self.counts.remove(&peer);
            log::device(&peer, "idle");
        }
    }
}

async fn watch_allowlist(
    path: PathBuf,
    allowed: Arc<Mutex<HashSet<String>>>,
    active: Arc<Mutex<Active>>,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(2));
    loop {
        interval.tick().await;
        let next = read_keys(&path);
        let changed = {
            let mut allowed = allowed.lock().unwrap_or_else(|p| p.into_inner());
            if *allowed == next {
                false
            } else {
                *allowed = next;
                true
            }
        };
        if changed {
            let allowed = allowed.lock().unwrap_or_else(|p| p.into_inner()).clone();
            active
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .close_disallowed(&allowed);
        }
    }
}

async fn listen(
    port: u16,
    host: String,
    identity: Option<PathBuf>,
    seeded: HashSet<String>,
    allow_file: Option<PathBuf>,
    pair_file: Option<PathBuf>,
) -> Result<()> {
    let text = secret_text()?;
    let secret = SecretKey::from_str(&text).context("IROH_SECRET is not a 32 byte hex key")?;
    let ticket = ticket_for(&secret);
    let endpoint = Endpoint::builder(presets::N0)
        .secret_key(secret)
        .alpns(vec![ALPN.to_vec()])
        .transport_config(transport())
        .bind()
        .await?;
    println!("{ticket}");
    let allowed = Arc::new(Mutex::new(match &allow_file {
        Some(path) if path.exists() => read_keys(path),
        _ => seeded,
    }));
    let active = Arc::new(Mutex::new(Active {
        counts: HashMap::new(),
        handles: Vec::new(),
    }));
    let next_connection = Arc::new(AtomicU64::new(1));
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let streams = Arc::new(Semaphore::new(MAX_CONCURRENT_STREAMS));
    if let Some(path) = allow_file.clone() {
        tokio::spawn(watch_allowlist(path, allowed.clone(), active.clone()));
    }
    // The parent holds the write end of stdin. When it dies, the read sees EOF
    // and this listener exits, so a killed server cannot leave a listener with
    // an old identity behind.
    let mut stdin = tokio::io::stdin();
    let mut byte = [0u8; 1];
    let mut ticker = tokio::time::interval(Duration::from_secs(2));
    loop {
        let incoming = tokio::select! {
            _ = ticker.tick() => {
                if let Some(path) = &identity {
                    let stale = std::fs::read_to_string(path)
                        .map(|current| current.trim() != text)
                        .unwrap_or(true);
                    if stale {
                        break;
                    }
                }
                continue;
            }
            _ = stdin.read(&mut byte) => break,
            incoming = endpoint.accept() => incoming,
            _ = tokio::signal::ctrl_c() => break,
        };
        let Some(incoming) = incoming else {
            break;
        };
        let Ok(accepting) = incoming.accept() else {
            continue;
        };
        let Ok(connection_permit) = connections.clone().try_acquire_owned() else {
            // The accept queue is bounded; a flood cannot spawn unbounded
            // handshake tasks.
            continue;
        };
        let active = active.clone();
        let allowed = allowed.clone();
        let pair_file = pair_file.clone();
        let host = host.clone();
        let streams = streams.clone();
        let id = next_connection.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(async move {
            let _connection_permit = connection_permit;
            let Ok(connection) = accepting.await else {
                return;
            };
            let peer = connection.remote_id().to_string();
            if active
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .add(id, &peer, &connection)
            {
                log::device(&peer, "active");
            }
            serve_connection(
                connection,
                port,
                &host,
                peer.clone(),
                allowed,
                pair_file,
                streams,
            )
            .await;
            if active.lock().unwrap_or_else(|p| p.into_inner()).remove(id) {
                log::device(&peer, "idle");
            }
        });
    }
    // Close every connection a revoked or departed device still holds.
    active
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .close_disallowed(&HashSet::new());
    endpoint.close().await;
    // The blocking stdin read never returns while the parent lives, and a runtime
    // shutdown waits for it. The endpoint is closed, so leave now.
    std::process::exit(0);
}

/// Every request a phone sends on one connection, each on its own stream, until it closes.
async fn serve_connection(
    connection: iroh::endpoint::Connection,
    port: u16,
    host: &str,
    peer: String,
    allowed: Arc<Mutex<HashSet<String>>>,
    pair_file: Option<PathBuf>,
    global_streams: Arc<Semaphore>,
) {
    let name = format!("connection from {}", &peer[..peer.len().min(10)]);
    log::line(&format!("{name} accepted"));
    tokio::spawn(log::watch_paths(connection.clone(), name.clone()));
    let connection_streams = Arc::new(Semaphore::new(MAX_STREAMS_PER_CONNECTION));
    while let Ok((send, recv)) = connection.accept_bi().await {
        let (Ok(local), Ok(global)) = (
            connection_streams.clone().try_acquire_owned(),
            global_streams.clone().try_acquire_owned(),
        ) else {
            // One peer cannot pin the server with unbounded in-flight streams.
            continue;
        };
        let host = host.to_owned();
        let peer = peer.clone();
        let allowed = allowed.clone();
        let pair_file = pair_file.clone();
        let name = name.clone();
        tokio::spawn(async move {
            let _local = local;
            let _global = global;
            if let Err(error) =
                forward_stream(send, recv, &peer, allowed, pair_file, port, &host).await
            {
                log::line(&format!("{name} forward failed: {error:#}"));
            }
        });
    }
}

async fn forward_stream(
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    peer: &str,
    allowed: Arc<Mutex<HashSet<String>>>,
    pair_file: Option<PathBuf>,
    port: u16,
    host: &str,
) -> Result<()> {
    let greeting = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        let mut handshake = [0u8; HANDSHAKE.len()];
        recv.read_exact(&mut handshake).await?;
        if handshake != HANDSHAKE {
            bail!("invalid handshake");
        }
        protocol::read_greeting(&mut recv).await
    })
    .await
    .map_err(|_| anyhow::anyhow!("the peer did not greet in time"))??;
    let greeting: Hello = serde_json::from_slice(&greeting)?;
    let known = allowed
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .contains(peer);
    let enrolled = if known {
        false
    } else {
        let Some(path) = pair_file.as_deref() else {
            bail!("the peer is not enrolled");
        };
        if !take_pairing(path, &greeting.code) {
            protocol::write_greeting(
                &mut send,
                &Reply {
                    ok: false,
                    error: "device not enrolled".into(),
                    ..Reply::default()
                },
            )
            .await?;
            bail!("the peer is not enrolled and the pairing code is not valid");
        }
        tracing_allowed(&allowed, peer);
        true
    };
    // A configured or paired peer that has no device token yet gets one on its
    // first connection. The server stores only its hash; the phone keeps it.
    let token = if enrolled || greeting.token.is_empty() {
        let token = random_token()?;
        log::enroll(peer, &token);
        token
    } else {
        String::new()
    };
    protocol::write_greeting(
        &mut send,
        &Reply {
            ok: true,
            token,
            error: String::new(),
        },
    )
    .await?;
    let tcp = TcpStream::connect((host, port))
        .await
        .with_context(|| format!("cannot connect to {host}:{port}"))?;
    let (tcp_read, tcp_write) = tcp.into_split();
    relay::relay(recv, send, tcp_read, tcp_write).await?;
    Ok(())
}

fn tracing_allowed(allowed: &Arc<Mutex<HashSet<String>>>, peer: &str) {
    allowed
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(peer.to_owned());
}

#[tokio::main]
async fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().collect();
    match arguments.get(1).map(String::as_str) {
        Some("generate-ticket") => generate_ticket().await,
        Some("device-allowlist-version") => {
            println!("2");
            Ok(())
        }
        Some("listen") => {
            let value = |name: &str| {
                arguments
                    .windows(2)
                    .find(|pair| pair[0] == name)
                    .map(|pair| pair[1].clone())
            };
            let port = value("--port")
                .and_then(|port| port.parse::<u16>().ok())
                .context("listen needs --port N")?;
            let host = value("--host").unwrap_or_else(|| "127.0.0.1".into());
            let identity = value("--identity").map(PathBuf::from);
            let allow_file = value("--allow-file").map(PathBuf::from);
            let pair_file = value("--pair-file").map(PathBuf::from);
            let seeded = match value("--allow") {
                Some(keys) => keys
                    .split(',')
                    .filter(|key| !key.is_empty())
                    .map(str::to_owned)
                    .collect::<HashSet<_>>(),
                None => HashSet::new(),
            };
            listen(port, host, identity, seeded, allow_file, pair_file).await
        }
        _ => {
            eprintln!(
                "usage: rc-troll-pipe generate-ticket | listen --port N [--host H] [--allow-file P] [--pair-file P]"
            );
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pairing_code_is_single_use_and_expires() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pairing.json");
        let now = now_ms();
        std::fs::write(
            &path,
            serde_json::json!({"code":"a".repeat(32),"expires":now + 60_000}).to_string(),
        )
        .unwrap();
        assert!(!take_pairing(&path, &"b".repeat(32)));
        assert!(path.exists());
        assert!(take_pairing(&path, &"a".repeat(32)));
        // The first use moved the file away, so the code cannot enroll again.
        assert!(!path.exists());
        assert!(!take_pairing(&path, &"a".repeat(32)));
        std::fs::write(
            &path,
            serde_json::json!({"code":"c".repeat(32),"expires":now.saturating_sub(1)}).to_string(),
        )
        .unwrap();
        assert!(!take_pairing(&path, &"c".repeat(32)));
    }

    #[test]
    fn an_empty_allow_file_authorizes_nobody() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("allow");
        std::fs::write(&path, "").unwrap();
        assert!(read_keys(&path).is_empty());
        assert!(read_keys(&dir.path().join("missing")).is_empty());
        let bad = dir.path().join("bad");
        std::fs::write(&bad, "not-a-key\n").unwrap();
        assert!(read_keys(&bad).is_empty());
    }
}

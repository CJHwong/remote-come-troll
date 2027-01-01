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
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{Notify, Semaphore, oneshot};

use protocol::{ALPN, HANDSHAKE, Hello, Reply, transport};

/// The reads of the identity file, two seconds apart, that must fail in a row.
const UNREADABLE_LIMIT: u32 = 3;
const MAX_CONNECTIONS: usize = 64;
const MAX_CONCURRENT_STREAMS: usize = 128;
const MAX_STREAMS_PER_CONNECTION: usize = 32;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the studio has to answer one enrollment request.
const ENROLL_TIMEOUT: Duration = Duration::from_secs(5);
/// The control protocol version. The studio refuses any other value.
const ALLOWLIST_VERSION: &str = "3";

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

/// One studio answer to one enrollment request.
#[derive(Deserialize)]
struct Answer {
    request: u64,
    ok: bool,
    #[serde(default)]
    token: String,
    #[serde(default)]
    error: String,
}

/// The studio's control channel. Requests leave on stdout. Answers and reload
/// pushes arrive on stdin. The pipe never decides enrollment itself.
#[derive(Default)]
struct Control {
    next: AtomicU64,
    waiting: Mutex<HashMap<u64, oneshot::Sender<Answer>>>,
    reload: Notify,
    admissions: Mutex<Admissions>,
    /// The allowlist the studio writes. An admission is checked against it again.
    allow_file: Option<PathBuf>,
}

impl Control {
    /// Ask the studio to enroll `peer` with `code`, or, with an empty code, to
    /// issue a token to an allowed peer. Returns the token the studio issued.
    async fn enroll(&self, peer: &str, code: &str) -> Result<String> {
        self.enroll_within(peer, code, ENROLL_TIMEOUT).await
    }

    async fn enroll_within(&self, peer: &str, code: &str, limit: Duration) -> Result<String> {
        let request = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.waiting
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request, sender);
        log::enroll_request(request, peer, code);
        let outcome = tokio::time::timeout(limit, receiver).await;
        self.waiting
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&request);
        match outcome {
            Ok(Ok(answer)) if answer.ok => Ok(answer.token),
            Ok(Ok(answer)) => bail!(answer.error),
            Ok(Err(_)) => bail!("the computer stopped answering"),
            Err(_) => bail!("the computer did not answer in time"),
        }
    }

    /// Deliver an answer to the request it names. An answer for a request that
    /// already timed out has no waiter, so it is dropped.
    fn answer(&self, answer: Answer) {
        let waiter = self
            .waiting
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&answer.request);
        if let Some(waiter) = waiter {
            let _ = waiter.send(answer);
        }
    }
}

/// Read the studio's control lines until stdin closes. Closing means the studio
/// is gone, so the listener must stop too.
async fn read_control<R: tokio::io::AsyncBufRead + Unpin>(
    mut lines: tokio::io::Lines<R>,
    control: Arc<Control>,
    shutdown: Arc<Notify>,
) {
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match value["kind"].as_str() {
            Some("reload") => control.reload.notify_one(),
            Some("reply") => {
                if let Ok(answer) = serde_json::from_value::<Answer>(value) {
                    control.answer(answer);
                }
            }
            _ => {}
        }
    }
    shutdown.notify_one();
}

/// What the pipe does with one greeting, before it asks the studio anything.
#[derive(Debug, PartialEq)]
enum Admission {
    /// An allowed peer with a token. The studio checks the token on each HTTP
    /// request, so the pipe needs no answer.
    Forward,
    /// Ask the studio. This covers a pairing code, and an allowed peer that
    /// has lost its token.
    Ask,
    /// Refuse at once. The peer is unknown and sent no code.
    Refuse,
}

fn admission(known: bool, token: &str, code: &str) -> Admission {
    match (known, token.is_empty(), code.is_empty()) {
        (true, false, true) => Admission::Forward,
        (false, _, true) => Admission::Refuse,
        _ => Admission::Ask,
    }
}

/// Every open connection, kept so a revocation can close it. This does not
/// report device state. Only admitted streams do, through `AdmittedStream`.
struct Active {
    handles: Vec<(u64, String, iroh::endpoint::Connection)>,
}
impl Active {
    fn add(&mut self, id: u64, peer: &str, connection: &iroh::endpoint::Connection) {
        self.handles.push((id, peer.to_owned(), connection.clone()));
    }
    fn remove(&mut self, id: u64) {
        self.handles.retain(|(handle, _, _)| *handle != id);
    }
    fn close_disallowed(&mut self, allowed: &HashSet<String>) {
        self.handles.retain(|(_, peer, connection)| {
            if allowed.contains(peer) {
                true
            } else {
                connection.close(2u32.into(), b"device revoked");
                false
            }
        });
    }
}

/// Admitted streams per device. A device is active while one is open, so a
/// refused peer never gets a count and never reads as connected.
#[derive(Default)]
struct Admissions {
    open: HashMap<String, usize>,
}
impl Admissions {
    /// Count one more open stream. Returns true for the first one.
    fn open(&mut self, peer: &str) -> bool {
        let count = self.open.entry(peer.to_owned()).or_insert(0);
        *count += 1;
        *count == 1
    }
    /// Count one stream closed. Returns true when it was the last one.
    fn close(&mut self, peer: &str) -> bool {
        match self.open.get_mut(peer) {
            Some(count) if *count > 1 => {
                *count -= 1;
                false
            }
            Some(_) => {
                self.open.remove(peer);
                true
            }
            None => false,
        }
    }
}

/// One admitted stream. The device reads active on its first open stream and
/// idle when its last one closes.
struct AdmittedStream {
    control: Arc<Control>,
    peer: String,
}
impl AdmittedStream {
    fn open(control: Arc<Control>, peer: &str) -> Self {
        let first = control
            .admissions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .open(peer);
        if first {
            log::device(peer, "active");
        }
        Self {
            control,
            peer: peer.to_owned(),
        }
    }
}
impl Drop for AdmittedStream {
    fn drop(&mut self) {
        let last = self
            .control
            .admissions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .close(&self.peer);
        if last {
            log::device(&self.peer, "idle");
        }
    }
}

/// Keep the admitted set equal to the allow file. The studio pushes a reload
/// after each change. The two-second tick is only a backstop.
async fn watch_allowlist(
    path: PathBuf,
    allowed: Arc<Mutex<HashSet<String>>>,
    active: Arc<Mutex<Active>>,
    control: Arc<Control>,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(2));
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            _ = control.reload.notified() => {}
        }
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
        handles: Vec::new(),
    }));
    let next_connection = Arc::new(AtomicU64::new(1));
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let streams = Arc::new(Semaphore::new(MAX_CONCURRENT_STREAMS));
    let control = Arc::new(Control {
        allow_file: allow_file.clone(),
        ..Control::default()
    });
    let shutdown = Arc::new(Notify::new());
    if let Some(path) = allow_file.clone() {
        tokio::spawn(watch_allowlist(
            path,
            allowed.clone(),
            active.clone(),
            control.clone(),
        ));
    }
    // The parent holds the write end of stdin and answers on it. When the parent
    // dies, stdin closes and this listener exits, so a killed server cannot leave
    // a listener with an old identity behind.
    tokio::spawn(read_control(
        BufReader::new(tokio::io::stdin()).lines(),
        control.clone(),
        shutdown.clone(),
    ));
    let mut ticker = tokio::time::interval(Duration::from_secs(2));
    let mut unreadable = 0;
    loop {
        let incoming = tokio::select! {
            _ = ticker.tick() => {
                if let Some(path) = &identity {
                    let current = std::fs::read_to_string(path);
                    if is_replaced(current, &text, &mut unreadable) {
                        break;
                    }
                }
                continue;
            }
            _ = shutdown.notified() => break,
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
        let control = control.clone();
        let host = host.clone();
        let streams = streams.clone();
        let id = next_connection.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(async move {
            let _connection_permit = connection_permit;
            let Ok(connection) = accepting.await else {
                return;
            };
            let peer = connection.remote_id().to_string();
            active
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .add(id, &peer, &connection);
            serve_connection(
                connection,
                port,
                &host,
                peer.clone(),
                allowed,
                control,
                streams,
            )
            .await;
            active.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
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
    control: Arc<Control>,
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
        let control = control.clone();
        let name = name.clone();
        tokio::spawn(async move {
            let _local = local;
            let _global = global;
            if let Err(error) =
                forward_stream(send, recv, &peer, allowed, control, port, &host).await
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
    control: Arc<Control>,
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
    let known = is_admitted(&allowed, peer);
    let token = match admission(known, &greeting.token, &greeting.code) {
        Admission::Forward => String::new(),
        Admission::Refuse => {
            refuse(&mut send, "device not enrolled").await?;
            bail!("the peer is not enrolled and sent no pairing code");
        }
        Admission::Ask => match control.enroll(peer, &greeting.code).await {
            Ok(token) => {
                // The studio wrote the allow file before it answered. A revocation
                // that landed after the answer has already rewritten the file, so
                // a late answer cannot admit a peer the file no longer names.
                if !admit(&allowed, control.allow_file.as_deref(), peer) {
                    refuse(&mut send, "device not enrolled").await?;
                    bail!("the enrollment answer arrived after a revocation");
                }
                token
            }
            Err(error) => {
                let message = format!("{error:#}");
                refuse(&mut send, &message).await?;
                bail!("enrollment refused: {message}");
            }
        },
    };
    // Count the stream only after admission. It stays counted until this function returns.
    let _admitted = AdmittedStream::open(control.clone(), peer);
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

fn is_admitted(allowed: &Mutex<HashSet<String>>, peer: &str) -> bool {
    allowed
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .contains(peer)
}

/// Add a peer after the studio acknowledged it. Nothing else adds a peer. With an
/// allow file, the peer must still be in it, because the studio rewrites the file
/// before a revocation completes. Returns whether the peer was admitted.
fn admit(allowed: &Mutex<HashSet<String>>, allow_file: Option<&Path>, peer: &str) -> bool {
    // Hold the set across the read and the insert. The watcher replaces the set under
    // the same lock, so a revocation it reads lands after this insert, never before it.
    let mut allowed = allowed.lock().unwrap_or_else(|p| p.into_inner());
    if allow_file.is_some_and(|path| !read_keys(path).contains(peer)) {
        return false;
    }
    allowed.insert(peer.to_owned());
    true
}

async fn refuse(send: &mut iroh::endpoint::SendStream, error: &str) -> Result<()> {
    protocol::write_greeting(
        send,
        &Reply {
            ok: false,
            error: error.into(),
            ..Reply::default()
        },
    )
    .await
}

#[tokio::main]
async fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().collect();
    match arguments.get(1).map(String::as_str) {
        Some("generate-ticket") => generate_ticket().await,
        Some("device-allowlist-version") => {
            println!("{ALLOWLIST_VERSION}");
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
            let seeded = match value("--allow") {
                Some(keys) => keys
                    .split(',')
                    .filter(|key| !key.is_empty())
                    .map(str::to_owned)
                    .collect::<HashSet<_>>(),
                None => HashSet::new(),
            };
            listen(port, host, identity, seeded, allow_file).await
        }
        _ => {
            eprintln!(
                "usage: rc-troll-pipe generate-ticket | listen --port N [--host H] [--allow-file P]"
            );
            std::process::exit(2);
        }
    }
}

/// Whether another identity took the place of this one. One failed read proves nothing: a full
/// table of open files, for example, fails it too. So the file must stay unreadable.
fn is_replaced(current: std::io::Result<String>, text: &str, unreadable: &mut u32) -> bool {
    let Ok(current) = current else {
        *unreadable += 1;
        return *unreadable >= UNREADABLE_LIMIT;
    };
    *unreadable = 0;
    current.trim() != text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_failed_identity_read_does_not_stop_the_listener() {
        let missing = || Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        let mut unreadable = 0;
        assert!(!is_replaced(missing(), "key", &mut unreadable));
        assert!(!is_replaced(missing(), "key", &mut unreadable));
        assert!(!is_replaced(Ok("key\n".into()), "key", &mut unreadable));
        assert!(!is_replaced(missing(), "key", &mut unreadable));
        assert!(!is_replaced(missing(), "key", &mut unreadable));
        assert!(is_replaced(missing(), "key", &mut unreadable));
        assert!(is_replaced(Ok("other".into()), "key", &mut 0));
    }

    /// Start a request, wait until it is registered, then answer it.
    async fn answer_when_waiting(control: Arc<Control>, answer: Answer) {
        while control
            .waiting
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty()
        {
            tokio::task::yield_now().await;
        }
        control.answer(answer);
    }

    #[tokio::test]
    async fn a_studio_answer_reaches_its_own_request() {
        let control = Arc::new(Control::default());
        let asking = tokio::spawn({
            let control = control.clone();
            async move {
                control
                    .enroll_within("peer", "code", Duration::from_secs(5))
                    .await
            }
        });
        answer_when_waiting(
            control.clone(),
            Answer {
                request: 0,
                ok: true,
                token: "issued".into(),
                error: String::new(),
            },
        )
        .await;
        assert_eq!(asking.await.unwrap().unwrap(), "issued");
        assert!(control.waiting.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_refusal_carries_the_studio_reason() {
        let control = Arc::new(Control::default());
        let asking = tokio::spawn({
            let control = control.clone();
            async move {
                control
                    .enroll_within("peer", "", Duration::from_secs(5))
                    .await
            }
        });
        answer_when_waiting(
            control.clone(),
            Answer {
                request: 0,
                ok: false,
                token: String::new(),
                error: "The pairing code is wrong or has expired.".into(),
            },
        )
        .await;
        let error = asking.await.unwrap().unwrap_err();
        assert_eq!(
            error.to_string(),
            "The pairing code is wrong or has expired."
        );
    }

    /// A studio that never answers must not hold the stream open. The pipe
    /// refuses at the deadline and forgets the request.
    #[tokio::test]
    async fn an_unanswered_request_is_refused_at_the_deadline() {
        let control = Control::default();
        let error = control
            .enroll_within("peer", "code", Duration::from_millis(20))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("did not answer in time"));
        assert!(control.waiting.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_answer_for_an_unknown_request_is_dropped() {
        let control = Control::default();
        control.answer(Answer {
            request: 77,
            ok: true,
            token: "stray".into(),
            error: String::new(),
        });
        assert!(control.waiting.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_studio_closing_stdin_stops_the_listener() {
        let control = Arc::new(Control::default());
        let shutdown = Arc::new(Notify::new());
        read_control(BufReader::new(&b""[..]).lines(), control, shutdown.clone()).await;
        tokio::time::timeout(Duration::from_secs(1), shutdown.notified())
            .await
            .expect("EOF on stdin must stop the listener");
    }

    #[tokio::test]
    async fn a_reload_line_wakes_the_allowlist_watcher() {
        let control = Arc::new(Control::default());
        let shutdown = Arc::new(Notify::new());
        read_control(
            BufReader::new(&b"{\"kind\":\"reload\"}\n"[..]).lines(),
            control.clone(),
            shutdown,
        )
        .await;
        tokio::time::timeout(Duration::from_secs(1), control.reload.notified())
            .await
            .expect("a reload line must reach the watcher");
    }

    /// Only an allowed device with a token skips the studio. Everything else
    /// is decided by the studio, or refused when it has no code.
    /// A device reads active only while an admitted stream is open. The first
    /// open and the last close are the only transitions the log reports.
    #[test]
    fn a_device_is_active_only_while_an_admitted_stream_is_open() {
        let mut admissions = Admissions::default();
        assert!(
            admissions.open("p"),
            "the first admitted stream activates the device"
        );
        assert!(
            !admissions.open("p"),
            "a second stream is not a new transition"
        );
        assert!(!admissions.close("p"), "one stream is still open");
        assert!(
            admissions.close("p"),
            "the last close makes the device idle"
        );
        assert!(
            !admissions.close("p"),
            "a close with nothing open reports nothing"
        );
        assert!(
            admissions.open("p"),
            "a new stream starts a new active period"
        );
    }

    /// The server writes these reply lines, and its test asserts the same shapes.
    /// The pipe must read them as answers, or every pairing times out.
    #[test]
    fn the_server_reply_lines_parse_as_pipe_answers() {
        let granted: Answer =
            serde_json::from_str(r#"{"kind":"reply","request":7,"ok":true,"token":"t0k"}"#)
                .unwrap();
        assert_eq!((granted.request, granted.ok), (7, true));
        assert_eq!(granted.token, "t0k");
        assert!(granted.error.is_empty());
        let refused: Answer = serde_json::from_str(
            r#"{"kind":"reply","request":8,"ok":false,"error":"The pairing code is wrong or has expired."}"#,
        )
        .unwrap();
        assert_eq!((refused.request, refused.ok), (8, false));
        assert!(refused.token.is_empty());
        assert_eq!(refused.error, "The pairing code is wrong or has expired.");
    }

    #[test]
    fn the_pipe_asks_the_studio_except_for_a_known_device_with_a_token() {
        assert_eq!(admission(true, "t", ""), Admission::Forward);
        assert_eq!(admission(true, "", ""), Admission::Ask);
        assert_eq!(admission(true, "t", "c"), Admission::Ask);
        assert_eq!(admission(false, "", "c"), Admission::Ask);
        assert_eq!(admission(false, "t", ""), Admission::Refuse);
        assert_eq!(admission(false, "", ""), Admission::Refuse);
    }

    /// A late enrollment answer must not admit a peer the allowlist already dropped.
    #[test]
    fn a_late_answer_does_not_admit_a_revoked_peer() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("connect-allow.txt");
        let peer = "d".repeat(64);
        let allowed = Mutex::new(HashSet::new());
        std::fs::write(&file, "").unwrap();
        assert!(!admit(&allowed, Some(&file), &peer));
        assert!(!is_admitted(&allowed, &peer));
        std::fs::write(&file, format!("{peer}\n")).unwrap();
        assert!(admit(&allowed, Some(&file), &peer));
        assert!(is_admitted(&allowed, &peer));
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

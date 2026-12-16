#![warn(clippy::undocumented_unsafe_blocks)]
//! The phone side of a dumbpipe connection, in this process.
//!
//! A standalone dumbpipe process aborts on Android because iroh needs the Java
//! VM and application context for DNS. This library receives both from
//! MainActivity, then runs the same connect-tcp loop as dumbpipe: bind a local
//! TCP port and forward every accepted connection to the ticket's endpoint.

use std::ffi::{CStr, c_char, c_int};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use iroh::{
    Endpoint, EndpointAddr, SecretKey,
    endpoint::{Connection, presets},
};
use iroh_tickets::endpoint::EndpointTicket;
use jni::EnvUnowned;
use jni::objects::JObject;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

mod log;
mod protocol;
mod relay;

use protocol::{ALPN, HANDSHAKE, Hello, Reply, transport};

/// Any app on the phone can open loopback connections. Each one holds a task
/// and an iroh stream, so the count is bounded like the desktop side.
const MAX_LOCAL_CONNECTIONS: usize = 64;

/// Take a slot for an accepted connection. When none is free the socket is
/// dropped at once, so the asker sees a close and the accept loop never waits.
fn admit(tcp: TcpStream, slots: &Arc<Semaphore>) -> Option<(TcpStream, OwnedSemaphorePermit)> {
    let permit = Arc::clone(slots).try_acquire_owned().ok()?;
    Some((tcp, permit))
}

struct Pipe {
    token: CancellationToken,
    runtime: tokio::runtime::Runtime,
}

static PIPE: Mutex<Option<Pipe>> = Mutex::new(None);
static INIT: Once = Once::new();
/// The device token issued by the studio on enrollment. Dart reads it once the
/// first probe has crossed the tunnel, then stores it in secure storage.
static DEVICE_TOKEN: Mutex<Option<String>> = Mutex::new(None);

/// The studio's last refusal of this device, such as "device not enrolled".
/// Dart reads it when the console stops answering, so a revoked phone is not
/// shown as merely offline. A greeting the studio accepts clears it.
static REFUSAL: Mutex<Option<String>> = Mutex::new(None);

fn record_refusal(reply: &Reply) {
    let mut slot = REFUSAL.lock().unwrap_or_else(|p| p.into_inner());
    *slot = (!reply.ok).then(|| reply.error.clone());
}

/// Copy the last refusal text into `output`. Returns its byte length, 0 when
/// there is none, and -1 on bad arguments. A longer text is cut at `length`.
///
/// # Safety
/// `output` must be valid for `length` bytes when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rct_pipe_refusal(output: *mut u8, length: usize) -> c_int {
    if output.is_null() || length == 0 {
        return -1;
    }
    let refusal = REFUSAL.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let Some(text) = refusal else {
        return 0;
    };
    let count = text.len().min(length).min(c_int::MAX as usize);
    // SAFETY: the caller guarantees `length` writable bytes and count <= length.
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), output, count) };
    count as c_int
}

/// Return the device public key as 64 hexadecimal bytes.
///
/// # Safety
/// The secret must be null-terminated and the output must hold 64 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rct_pipe_device_key(secret: *const c_char, output: *mut u8) -> c_int {
    if secret.is_null() || output.is_null() {
        return -1;
    }
    // SAFETY: the caller passes a null-terminated string for this call.
    let Ok(secret) = (unsafe { CStr::from_ptr(secret) }).to_str() else {
        return -2;
    };
    let Ok(secret) = SecretKey::from_str(secret) else {
        return -2;
    };
    let key = secret.public().to_string();
    if key.len() != 64 {
        return -3;
    }
    // SAFETY: the output holds 64 bytes, the key is 64 bytes, and they do not overlap.
    unsafe { std::ptr::copy_nonoverlapping(key.as_ptr(), output, key.len()) };
    0
}

/// Copy the endpoint id of `ticket` into `output` as 64 hexadecimal bytes.
/// Returns 0 on success, -1 on bad arguments, -2 for text that is not UTF-8,
/// and -3 for text that is not an endpoint ticket. The phone keys a device
/// token by this id, because the ticket text changes with relays and addresses
/// while the computer stays the same.
///
/// # Safety
/// `ticket` must be null-terminated, and `output` must be valid for `length` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rct_ticket_endpoint(
    ticket: *const c_char,
    output: *mut u8,
    length: usize,
) -> c_int {
    if ticket.is_null() || output.is_null() || length < 64 {
        return -1;
    }
    // SAFETY: the caller passes a null-terminated ticket string.
    let Ok(text) = (unsafe { CStr::from_ptr(ticket) }).to_str() else {
        return -2;
    };
    let Some(id) = ticket_endpoint(text) else {
        return -3;
    };
    // SAFETY: the caller guarantees `length` >= 64 writable bytes and the id is 64 bytes.
    unsafe { std::ptr::copy_nonoverlapping(id.as_ptr(), output, 64) };
    0
}

fn ticket_endpoint(text: &str) -> Option<String> {
    let ticket = text.parse::<EndpointTicket>().ok()?;
    let id = ticket.endpoint_addr().id.to_string();
    (id.len() == 64).then_some(id)
}

/// Store the Java VM and application context that iroh's Android resolver needs.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_hoss_remote_1come_1troll_1phone_MainActivity_nativeInit<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    context: JObject<'local>,
) {
    // Android can recreate the activity while the original VM stays alive.
    if INIT.is_completed() {
        return;
    }
    env.with_env(|env| -> jni::errors::Result<()> {
        let vm = env.get_java_vm()?;
        let global = env.new_global_ref(context)?;
        INIT.call_once(|| {
            // SAFETY: the VM outlives the application. Transfer the global
            // reference to the process-wide resolver exactly once so it
            // remains valid on other threads after this JNI call returns.
            unsafe {
                ndk_context::initialize_android_context(
                    vm.get_raw().cast(),
                    global.into_raw().cast(),
                );
            }
        });
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

/// Start forwarding the local port to the ticket. 0 means the runtime started.
/// `secret` is the device's own stable 32 byte hex key, so one device keeps one
/// identity across app restarts. `token` and `code` are optional; pass a stored
/// device token for a returning phone, or the scanned single-use code for a new
/// one. The studio issues a token on the first accepted connection.
///
/// # Safety
/// Non-null pointers must refer to valid, null-terminated strings for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rct_pipe_start(
    ticket: *const c_char,
    port: u16,
    secret: *const c_char,
    token: *const c_char,
    code: *const c_char,
) -> c_int {
    if ticket.is_null() || secret.is_null() {
        return -1;
    }
    // SAFETY: the caller passes a null-terminated ticket string.
    let Ok(text) = (unsafe { CStr::from_ptr(ticket) }).to_str() else {
        return -2;
    };
    let Ok(ticket) = text.parse::<EndpointTicket>() else {
        return -3;
    };
    // SAFETY: the caller passes a null-terminated secret string.
    let Ok(secret_text) = (unsafe { CStr::from_ptr(secret) }).to_str() else {
        return -6;
    };
    let Ok(secret) = SecretKey::from_str(secret_text) else {
        return -6;
    };
    let optional = |pointer: *const c_char| -> Option<String> {
        if pointer.is_null() {
            return None;
        }
        // SAFETY: the caller passes a null-terminated string or null.
        unsafe { CStr::from_ptr(pointer) }
            .to_str()
            .ok()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let token = optional(token);
    let code = optional(code);
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    else {
        return -4;
    };
    rct_pipe_stop();
    // Bind before returning. A port already in use and an endpoint that cannot start
    // are answers the app can show; a task that fails after this call returns is a
    // timeout six seconds later with no cause.
    let endpoint = match runtime.block_on(
        Endpoint::builder(presets::N0)
            .secret_key(secret)
            .alpns(vec![ALPN.to_vec()])
            .transport_config(transport())
            .bind(),
    ) {
        Ok(endpoint) => endpoint,
        Err(_) => return -7,
    };
    let listener = match runtime.block_on(TcpListener::bind(("127.0.0.1", port))) {
        Ok(listener) => listener,
        Err(_) => return -8,
    };
    if let Ok(mut slot) = DEVICE_TOKEN.lock() {
        *slot = token.clone();
    }
    let stop = CancellationToken::new();
    let cancel = stop.clone();
    runtime.spawn(async move {
        if let Err(error) = run(ticket, endpoint, listener, cancel, token, code).await {
            log::line(&format!("listener stopped: {error}"));
        }
    });
    if let Ok(mut slot) = PIPE.lock() {
        *slot = Some(Pipe {
            token: stop,
            runtime,
        });
        0
    } else {
        -5
    }
}

/// Copy the device token issued on enrollment into `output`. Returns 0 when the
/// token is present, 1 when no enrollment has happened yet, and negative on bad
/// arguments. The output must hold 64 bytes.
///
/// # Safety
/// `output` must be valid for 64 bytes when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rct_pipe_token(output: *mut u8, length: usize) -> c_int {
    if output.is_null() || length < 64 {
        return -1;
    }
    let token = DEVICE_TOKEN
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let Some(token) = token.filter(|token| token.len() == 64) else {
        return 1;
    };
    // SAFETY: the caller guarantees 64 writable bytes and the token is 64 bytes.
    unsafe { std::ptr::copy_nonoverlapping(token.as_ptr(), output, 64) };
    0
}

/// Stop the listener and shut its runtime down. Safe to call more than once.
#[unsafe(no_mangle)]
pub extern "C" fn rct_pipe_stop() {
    let pipe = PIPE.lock().ok().and_then(|mut slot| slot.take());
    if let Some(pipe) = pipe {
        pipe.token.cancel();
        pipe.runtime
            .shutdown_timeout(std::time::Duration::from_secs(1));
    }
    if let Ok(mut slot) = DEVICE_TOKEN.lock() {
        *slot = None;
    }
    if let Ok(mut slot) = REFUSAL.lock() {
        *slot = None;
    }
}

async fn run(
    ticket: EndpointTicket,
    endpoint: Endpoint,
    listener: TcpListener,
    token: CancellationToken,
    device_token: Option<String>,
    pairing_code: Option<String>,
) -> Result<()> {
    let studio = Arc::new(Studio {
        endpoint: endpoint.clone(),
        addr: ticket.endpoint_addr().clone(),
        connection: tokio::sync::Mutex::new(None),
        awake: Awake::new(now_ms()),
        credential: Mutex::new(Credential {
            token: device_token,
            code: pairing_code,
        }),
        enroll: tokio::sync::Mutex::new(()),
    });
    let ticking = Arc::clone(&studio);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        loop {
            ticker.tick().await;
            ticking.awake.tick(now_ms());
        }
    });
    let slots = Arc::new(Semaphore::new(MAX_LOCAL_CONNECTIONS));
    // Log the first refusal of a run of them, so a flood does not fill the log.
    let mut refusing = false;
    // A listener that keeps failing would spin a core while the studio is unreachable.
    let mut failures: u32 = 0;
    loop {
        let accepted = tokio::select! {
            _ = token.cancelled() => break,
            result = listener.accept() => result,
        };
        let (tcp, _) = match accepted {
            Ok(pair) => {
                failures = 0;
                pair
            }
            Err(error) => {
                failures += 1;
                if failures >= 32 {
                    return Err(anyhow::anyhow!(
                        "the listener failed 32 times in a row: {error}"
                    ));
                }
                tokio::time::sleep(std::time::Duration::from_millis(
                    100 * u64::from(failures.min(10)),
                ))
                .await;
                continue;
            }
        };
        let Some((tcp, permit)) = admit(tcp, &slots) else {
            if !refusing {
                log::line("refusing local connections: too many are open");
            }
            refusing = true;
            continue;
        };
        refusing = false;
        let studio = Arc::clone(&studio);
        tokio::spawn(async move {
            let _permit = permit;
            // A forward ends when either side closes. The cause is kept as one line, with
            // no ticket or prompt in it.
            match forward(tcp, &studio).await {
                Err(error) if !asker_left(&error) => {
                    log::line(&format!("forward failed: {error:#}"))
                }
                _ => {}
            }
        });
    }
    endpoint.close().await;
    Ok(())
}

/// The studio machine and the one connection every request shares.
///
/// A connection per request sent each handshake to the cached direct address only, and when the
/// shared Wi-Fi dropped traffic between the two machines, every new request waited out the
/// handshake timeout. One long-lived connection already holds the relay path, so when the
/// direct path dies its requests move to the relay with no new handshake.
struct Studio {
    endpoint: Endpoint,
    addr: EndpointAddr,
    connection: tokio::sync::Mutex<Option<Connection>>,
    awake: Awake,
    credential: Mutex<Credential>,
    /// Serializes the first handshake so concurrent WebView requests do not
    /// spend the same single-use pairing code twice.
    enroll: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Credential {
    token: Option<String>,
    code: Option<String>,
}

impl Studio {
    fn credential(&self) -> (Option<String>, Option<String>) {
        let credential = self.credential.lock().unwrap_or_else(|p| p.into_inner());
        (credential.token.clone(), credential.code.clone())
    }
    fn enrolled(&self, token: String) {
        let mut credential = self.credential.lock().unwrap_or_else(|p| p.into_inner());
        credential.token = Some(token.clone());
        credential.code = None;
        if let Ok(mut slot) = DEVICE_TOKEN.lock() {
            *slot = Some(token);
        }
    }
}

/// A gap in the wall clock between two ticks this long means the process did not run.
const PAUSED_AFTER_MS: u64 = 3000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Whether the process stopped running since the last request.
///
/// Android freezes the app while it is in the background, the image picker included. A frozen
/// process answers nothing, so the studio closes the connection after its idle limit, but the
/// phone's own timers stop with it and it still holds that connection when it wakes. Requests
/// sent then went into the dead connection and failed: an upload picked in the picker was lost.
/// The wall clock keeps running through a freeze and a deep sleep, so a gap between ticks shows
/// both.
struct Awake {
    last: AtomicU64,
    paused: AtomicBool,
}

impl Awake {
    fn new(now: u64) -> Self {
        Awake {
            last: AtomicU64::new(now),
            paused: AtomicBool::new(false),
        }
    }

    fn tick(&self, now: u64) {
        let last = self.last.swap(now, Ordering::SeqCst);
        if now.saturating_sub(last) > PAUSED_AFTER_MS {
            self.paused.store(true, Ordering::SeqCst);
        }
    }

    /// True once after a pause. A request can arrive before the first tick after a freeze, so
    /// it reads the clock itself.
    fn take_pause(&self, now: u64) -> bool {
        self.tick(now);
        self.paused.swap(false, Ordering::SeqCst)
    }
}

/// The WebView or the app closed its socket before the answer was all written.
///
/// That ends a request normally: the app's server check reads only the status line and
/// closes. Only the local TCP socket carries an operating system error code. An error from
/// the iroh side has none, so a lost connection to the studio is still reported.
fn asker_left(error: &anyhow::Error) -> bool {
    error.downcast_ref::<std::io::Error>().is_some_and(|error| {
        error.raw_os_error().is_some()
            && matches!(
                error.kind(),
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
            )
    })
}

impl Studio {
    /// A new stream to the studio, on the shared connection, or on a new one when that has closed.
    async fn open(&self) -> Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream)> {
        let mut slot = self.connection.lock().await;
        if self.awake.take_pause(now_ms())
            && let Some(connection) = slot.take()
        {
            log::line("the app was paused, reconnecting");
            connection.close(0u32.into(), b"paused");
        }
        if let Some(connection) = slot.as_ref() {
            match connection.close_reason() {
                None => match connection.open_bi().await {
                    Ok(pair) => return Ok(pair),
                    Err(error) => log::line(&format!("stream refused, reconnecting: {error}")),
                },
                Some(reason) => log::line(&format!("connection gone, reconnecting: {reason}")),
            }
        }
        let started = std::time::Instant::now();
        log::line("connecting");
        let connection = match self.endpoint.connect(self.addr.clone(), ALPN).await {
            Ok(connection) => connection,
            Err(error) => {
                log::line(&format!(
                    "connect failed after {} ms: {error:#}",
                    started.elapsed().as_millis()
                ));
                return Err(error.into());
            }
        };
        log::line(&format!(
            "connected in {} ms",
            started.elapsed().as_millis()
        ));
        tokio::spawn(log::watch_paths(
            connection.clone(),
            "connection".to_string(),
        ));
        let pair = connection.open_bi().await?;
        *slot = Some(connection);
        Ok(pair)
    }
}

async fn forward(tcp: tokio::net::TcpStream, studio: &Studio) -> Result<()> {
    let (tcp_read, tcp_write) = tcp.into_split();
    // Only the first connection from this process may need to enroll. Later
    // ones read the token without waiting on the enrollment lock.
    let (mut token, _) = studio.credential();
    let _enroll = if token.is_none() {
        Some(studio.enroll.lock().await)
    } else {
        None
    };
    let (current, code) = studio.credential();
    token = current;
    let (mut send, mut recv) = studio.open().await?;
    send.write_all(&HANDSHAKE).await?;
    protocol::write_greeting(
        &mut send,
        &Hello {
            token: token.unwrap_or_default(),
            code: code.unwrap_or_default(),
        },
    )
    .await?;
    let reply: Reply = serde_json::from_slice(&protocol::read_greeting(&mut recv).await?)?;
    record_refusal(&reply);
    if !reply.ok {
        anyhow::bail!("the studio did not accept this device: {}", reply.error);
    }
    if !reply.token.is_empty() {
        studio.enrolled(reply.token);
    }
    drop(_enroll);
    relay::relay(tcp_read, tcp_write, recv, send).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        ALPN, Awake, CancellationToken, MAX_LOCAL_CONNECTIONS, PAUSED_AFTER_MS, TcpListener, admit,
        asker_left, run, transport,
    };

    #[tokio::test]
    async fn connections_past_the_limit_are_closed_at_once() {
        use std::sync::Arc;
        use tokio::io::AsyncReadExt;
        use tokio::sync::Semaphore;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let slots = Arc::new(Semaphore::new(MAX_LOCAL_CONNECTIONS));
        let mut held = Vec::new();
        let mut clients = Vec::new();
        for _ in 0..MAX_LOCAL_CONNECTIONS {
            clients.push(
                tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .unwrap(),
            );
            let (tcp, _) = listener.accept().await.unwrap();
            held.push(admit(tcp, &slots).expect("a slot is free"));
        }
        let mut extra = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let (tcp, _) = listener.accept().await.unwrap();
        assert!(admit(tcp, &slots).is_none());
        let mut byte = [0u8; 1];
        let read = tokio::time::timeout(std::time::Duration::from_secs(2), extra.read(&mut byte))
            .await
            .expect("the refused socket closes promptly");
        assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
        // A finished forward returns its slot.
        held.pop();
        let _next = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let (tcp, _) = listener.accept().await.unwrap();
        assert!(admit(tcp, &slots).is_some());
        drop(clients);
    }

    /// Two tickets for one computer with different addresses share one id, so a
    /// token keyed by that id survives a relay or address change.
    #[test]
    fn a_ticket_endpoint_ignores_addresses() {
        use iroh::{EndpointAddr, SecretKey, TransportAddr};
        use iroh_tickets::endpoint::EndpointTicket;
        use std::str::FromStr;

        let key = SecretKey::from_str(&"07".repeat(32)).expect("a valid test key");
        let bare = EndpointTicket::new(EndpointAddr::new(key.public())).to_string();
        let addressed = EndpointTicket::new(EndpointAddr::from_parts(
            key.public(),
            [TransportAddr::Ip(
                "192.0.2.1:4433".parse().expect("an address"),
            )],
        ))
        .to_string();
        assert_ne!(bare, addressed);
        let id = super::ticket_endpoint(&bare).expect("the bare ticket parses");
        assert_eq!(id, key.public().to_string());
        assert_eq!(super::ticket_endpoint(&addressed), Some(id.clone()));
        assert_eq!(super::ticket_endpoint("endpointnot-a-ticket"), None);

        let text = std::ffi::CString::new(bare).expect("no interior null");
        let mut output = [0u8; 64];
        // SAFETY: the ticket is null-terminated and the output holds 64 bytes.
        let result =
            unsafe { super::rct_ticket_endpoint(text.as_ptr(), output.as_mut_ptr(), output.len()) };
        assert_eq!(result, 0);
        assert_eq!(std::str::from_utf8(&output).expect("hex"), id);
        // SAFETY: a short buffer is refused before any write.
        let short = unsafe { super::rct_ticket_endpoint(text.as_ptr(), output.as_mut_ptr(), 10) };
        assert_eq!(short, -1);
    }

    /// A refusal stays readable until an accepted greeting clears it.
    #[test]
    fn a_refusal_is_kept_until_a_greeting_succeeds() {
        use super::{Reply, rct_pipe_refusal, record_refusal};
        let read = |length: usize| {
            let mut output = vec![0u8; length];
            // SAFETY: the output holds `length` bytes.
            let count = unsafe { rct_pipe_refusal(output.as_mut_ptr(), length) };
            output.truncate(count.max(0) as usize);
            (count, String::from_utf8(output).expect("utf-8"))
        };
        record_refusal(&Reply {
            ok: false,
            error: "device not enrolled".into(),
            ..Reply::default()
        });
        assert_eq!(read(256), (19, "device not enrolled".into()));
        assert_eq!(read(6), (6, "device".into()));
        record_refusal(&Reply {
            ok: true,
            ..Reply::default()
        });
        assert_eq!(read(256).0, 0);
        // SAFETY: a null output is refused before any write.
        assert_eq!(unsafe { rct_pipe_refusal(std::ptr::null_mut(), 8) }, -1);
    }

    #[test]
    fn a_gap_between_ticks_marks_one_pause() {
        let awake = Awake::new(1_000);
        awake.tick(2_000);
        assert!(!awake.take_pause(3_000));
        awake.tick(3_000 + PAUSED_AFTER_MS + 1);
        assert!(awake.take_pause(3_000 + PAUSED_AFTER_MS + 2));
        assert!(!awake.take_pause(3_000 + PAUSED_AFTER_MS + 3));
    }

    #[test]
    fn a_request_after_a_freeze_sees_the_pause_before_any_tick() {
        let awake = Awake::new(1_000);
        assert!(awake.take_pause(1_000 + 60_000));
    }

    #[test]
    fn a_clock_set_back_is_no_pause() {
        let awake = Awake::new(10_000);
        assert!(!awake.take_pause(5_000));
    }

    #[test]
    fn a_socket_the_asker_closed_is_not_a_failure() {
        // EPIPE is 32 on both, ECONNRESET is 104 on Android and Linux, 54 on macOS.
        let reset = if cfg!(target_os = "macos") { 54 } else { 104 };
        for code in [32, reset] {
            let error = anyhow::Error::from(std::io::Error::from_raw_os_error(code));
            assert!(asker_left(&error), "os error {code}");
        }
    }

    #[test]
    fn a_lost_studio_connection_is_still_a_failure() {
        let lost = std::io::Error::new(std::io::ErrorKind::ConnectionReset, "connection lost");
        assert!(!asker_left(&anyhow::Error::from(lost)));
        let timeout = std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out");
        assert!(!asker_left(&anyhow::Error::from(timeout)));
    }

    const CODE: &str = "round-trip-code";

    /// The phone enrolls over real iroh streams with the real listener process. The test plays
    /// the studio on the listener's stdio and answers its enrollment request.
    ///
    /// It needs n0 relay and discovery access, so it is ignored by default. Run it with
    /// `cargo test -p rc-troll-pipe a_phone_enrolls -- --ignored` after building the package.
    #[tokio::test]
    #[ignore = "needs n0 relay and discovery access"]
    async fn a_phone_enrolls_through_the_real_listener() {
        use iroh::{Endpoint, SecretKey, endpoint::presets};
        use iroh_tickets::endpoint::EndpointTicket;
        use std::process::Stdio;
        use std::str::FromStr;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let exe = std::env::current_exe().expect("the test binary has a path");
        let listener_binary = exe
            .parent()
            .and_then(std::path::Path::parent)
            .map(|dir| dir.join("rc-troll-pipe"))
            .expect("the test binary sits in a target directory");
        let mut listener = tokio::process::Command::new(&listener_binary)
            .args(["listen", "--port", "1", "--host", "127.0.0.1"])
            .env("IROH_SECRET", "07".repeat(32))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("the listener binary starts");
        let mut studio_in = listener.stdin.take().expect("piped stdin");
        let mut studio_out = BufReader::new(listener.stdout.take().expect("piped stdout")).lines();
        let ticket_line = studio_out
            .next_line()
            .await
            .expect("the listener writes its ticket")
            .expect("the listener prints a ticket line");
        let ticket = EndpointTicket::from_str(&ticket_line).expect("the printed ticket parses");

        let phone_key = SecretKey::from_str(&"09".repeat(32)).expect("a valid test key");
        let phone = Endpoint::builder(presets::N0)
            .secret_key(phone_key)
            .alpns(vec![ALPN.to_vec()])
            .transport_config(transport())
            .bind()
            .await
            .expect("the phone endpoint binds");
        let local = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("the local listener binds");
        let port = local.local_addr().expect("a local address").port();
        let stop = CancellationToken::new();
        tokio::spawn(run(
            ticket,
            phone.clone(),
            local,
            stop.clone(),
            None,
            Some(CODE.to_owned()),
        ));
        // The WebView's first request opens the stream that starts the enrollment.
        let _webview = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("the local listener accepts");

        let token = "ab".repeat(32);
        let asked = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            while let Ok(Some(line)) = studio_out.next_line().await {
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                if value["kind"].as_str() != Some("enroll") {
                    continue;
                }
                assert_eq!(value["code"].as_str(), Some(CODE));
                let request = value["request"].as_u64().expect("a request number");
                let reply = format!(
                    "{{\"kind\":\"reply\",\"request\":{request},\"ok\":true,\"token\":\"{token}\"}}\n"
                );
                studio_in
                    .write_all(reply.as_bytes())
                    .await
                    .expect("the listener reads the reply");
                return true;
            }
            false
        })
        .await;
        assert_eq!(
            asked,
            Ok(true),
            "the listener never asked the studio to enroll"
        );

        let mut stored = None;
        for _ in 0..300 {
            let current = super::DEVICE_TOKEN
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if current.is_some() {
                stored = current;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        stop.cancel();
        phone.close().await;
        assert_eq!(
            stored.as_deref(),
            Some(token.as_str()),
            "the phone did not keep the token"
        );
    }

    /// The phone side of `tests/enrollment-live-probe.py`. The probe starts a real server and
    /// passes a pairing link from it through the environment. The test writes the token the
    /// phone keeps, so the probe can use it on the server.
    #[tokio::test]
    #[ignore = "driven by tests/enrollment-live-probe.py"]
    async fn a_phone_enrolls_from_the_environment() {
        use iroh::{Endpoint, SecretKey, endpoint::presets};
        use iroh_tickets::endpoint::EndpointTicket;
        use std::str::FromStr;

        let ticket_text = std::env::var("RCT_PAIR_TICKET").expect("the probe sets RCT_PAIR_TICKET");
        let code = std::env::var("RCT_PAIR_CODE").expect("the probe sets RCT_PAIR_CODE");
        let output = std::env::var("RCT_TOKEN_OUT").expect("the probe sets RCT_TOKEN_OUT");
        let ticket = EndpointTicket::from_str(&ticket_text).expect("the pairing ticket parses");
        let phone = Endpoint::builder(presets::N0)
            .secret_key(SecretKey::from_str(&"09".repeat(32)).expect("a valid test key"))
            .alpns(vec![ALPN.to_vec()])
            .transport_config(transport())
            .bind()
            .await
            .expect("the phone endpoint binds");
        let local = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("the local listener binds");
        let port = local.local_addr().expect("a local address").port();
        let stop = CancellationToken::new();
        tokio::spawn(run(
            ticket,
            phone.clone(),
            local,
            stop.clone(),
            None,
            Some(code),
        ));
        // The app's webview dials again after a failed forward. The probe does the same,
        // so one lookup that misses in the first seconds does not end the enrollment.
        let dialer = {
            let stop = stop.clone();
            tokio::spawn(async move {
                let mut attempts = 0_u32;
                let mut open = Vec::new();
                while !stop.is_cancelled() {
                    attempts += 1;
                    if let Ok(stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                        open.push(stream);
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                }
                (attempts, open.len())
            })
        };

        let token = tokio::time::timeout(std::time::Duration::from_secs(90), async {
            loop {
                let stored = super::DEVICE_TOKEN
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                if let Some(token) = stored {
                    return token;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the studio did not enroll the phone in time");
        stop.cancel();
        let (attempts, accepted) = dialer.await.expect("the dialer ends");
        eprintln!("phone dials {attempts}, accepted {accepted}");
        phone.close().await;
        std::fs::write(output, token).expect("the probe's token file is writable");
    }
}

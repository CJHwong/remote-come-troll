//! A single-use HTTPS listener. The phone pins the temporary certificate from its QR code.
use crate::error::{ApiError, Result};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hyper::server::conn::http1;
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use rand::{RngCore, rngs::OsRng};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::{
    net::TcpListener,
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
};

fn pairing(status: u16, msg: &str) -> ApiError {
    ApiError::new(status, "pairing", msg)
}
fn token(n: usize) -> String {
    let mut bytes = vec![0; n];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}
fn fingerprint(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for b in Sha256::digest(bytes) {
        write!(hex, "{b:02x}").unwrap()
    }
    hex
}
fn same(candidate: &Value, expected: &str) -> bool {
    candidate.as_str().is_some_and(|v| {
        !expected.is_empty() && bool::from(v.as_bytes().ct_eq(expected.as_bytes()))
    })
}
#[derive(Default)]
struct Request {
    id: String,
    receipt: String,
    key: String,
    label: String,
    print: String,
    result: String,
}
struct Claim {
    invitation: String,
    token: String,
    deadline: Instant,
    request: Request,
}
impl Claim {
    fn live(&self) -> Result<()> {
        if Instant::now() >= self.deadline {
            Err(pairing(410, "The pairing invitation has expired."))
        } else {
            Ok(())
        }
    }
    fn info(&self) -> Value {
        if self.live().is_err() {
            return json!({"state":"expired","expiresIn":0});
        }
        let r = &self.request;
        let state = if !r.result.is_empty() {
            "approved"
        } else if !r.id.is_empty() {
            "pending"
        } else {
            "ready"
        };
        let mut v = json!({"state":state,"expiresIn":self.deadline.saturating_duration_since(Instant::now()).as_secs()+1,"invitationId":self.invitation});
        if !r.id.is_empty() {
            v["requestId"] = json!(r.id);
            v["label"] = json!(r.label);
            v["fingerprint"] = json!(r.print)
        }
        v
    }
    fn claim(&mut self, v: &Value) -> Result<Value> {
        self.live()?;
        if !same(&v["token"], &self.token) {
            return Err(pairing(403, "Invalid invitation."));
        }
        let key = v["publicKey"].as_str().unwrap_or("");
        if key.len() != 64
            || !key
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        {
            return Err(pairing(400, "Invalid public key."));
        }
        let label = v["label"].as_str().unwrap_or("");
        if label.trim().is_empty() || label.trim().chars().count() > 80 || !printable_label(label) {
            return Err(pairing(400, "Invalid device name."));
        }
        if !self.request.id.is_empty() {
            return Err(pairing(409, "This invitation has already been claimed."));
        }
        let decoded = (0..64)
            .step_by(2)
            .map(|i| u8::from_str_radix(&key[i..i + 2], 16).unwrap())
            .collect::<Vec<_>>();
        self.request = Request {
            id: token(16),
            receipt: token(32),
            key: format!("nodekey:{key}"),
            print: fingerprint(&decoded)[..12].into(),
            label: label.trim().into(),
            result: String::new(),
        };
        let r = &self.request;
        Ok(json!({"state":"pending","requestId":r.id,"receipt":r.receipt,"fingerprint":r.print}))
    }
    fn status(&self, v: &Value) -> Result<Value> {
        self.live()?;
        let r = &self.request;
        if !same(&v["receipt"], &r.receipt) || !same(&v["requestId"], &r.id) {
            return Err(pairing(403, "Invalid receipt."));
        }
        Ok(if r.result.is_empty() {
            json!({"state":"pending"})
        } else {
            json!({"state":"approved","pairUri":r.result})
        })
    }
}
fn printable_label(label: &str) -> bool {
    static HIDDEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[\p{C}\p{Z}&&[^ ]]").expect("Unicode nonprinting character classes")
    });
    !HIDDEN.is_match(label)
}
type Shared = Arc<Mutex<Claim>>;
fn phone_body(headers: &HeaderMap, bytes: &Bytes) -> Result<Value> {
    if headers.contains_key("origin") || headers.contains_key("x-studio-private-key") {
        return Err(pairing(403, "Pairing requires the phone app."));
    }
    let lengths = headers.get_all("content-length");
    let raw = lengths
        .iter()
        .next()
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if headers.contains_key("transfer-encoding")
        || !headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            })
    {
        return Err(pairing(400, "Send a JSON object."));
    }
    if lengths.iter().count() != 1
        || raw.len() > 4
        || !raw.bytes().all(|b| b.is_ascii_digit())
        || raw.parse::<usize>().ok() != Some(bytes.len())
        || !(1..=2048).contains(&bytes.len())
    {
        return Err(pairing(400, "Invalid pairing request size."));
    }
    serde_json::from_slice(bytes)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| pairing(400, "Invalid JSON."))
}
fn response(result: Result<Value>) -> Response {
    let (code, v) = match result {
        Ok(v) => (StatusCode::OK, v),
        Err(e) => (
            StatusCode::from_u16(e.status).unwrap(),
            json!({"error":e.message}),
        ),
    };
    (code, [("cache-control", "no-store")], Json(v)).into_response()
}
async fn request(State(c): State<Shared>, h: HeaderMap, b: Bytes) -> Response {
    response(phone_body(&h, &b).and_then(|v| c.lock().unwrap().claim(&v)))
}
async fn status(State(c): State<Shared>, h: HeaderMap, b: Bytes) -> Response {
    response(phone_body(&h, &b).and_then(|v| c.lock().unwrap().status(&v)))
}
fn address() -> Result<Ipv4Addr> {
    let ip = (|| -> std::io::Result<_> {
        let s = UdpSocket::bind(("0.0.0.0", 0))?;
        s.connect(("192.0.2.1", 9))?;
        s.local_addr()
    })();
    if let Ok(SocketAddr::V4(a)) = ip
        && (a.ip().is_private() || a.ip().is_link_local())
    {
        return Ok(*a.ip());
    }
    Err(pairing(
        409,
        "Connect the host and phone to the same local network.",
    ))
}
pub struct Invite {
    claim: Shared,
    uri: String,
    task: JoinHandle<()>,
    deadline_changed: Arc<tokio::sync::Notify>,
}
impl Invite {
    pub async fn start() -> Result<Self> {
        Self::bind(address()?).await
    }
    async fn bind(ip: Ipv4Addr) -> Result<Self> {
        let fail = |_| pairing(409, "Could not open phone pairing.");
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).map_err(fail)?;
        let pin = fingerprint(cert.cert.der().as_ref());
        let tls = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.cert.der().clone()],
                PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()).into(),
            )
            .map_err(|_| pairing(409, "Could not configure pairing TLS."))?;
        let tls = TlsAcceptor::from(Arc::new(tls));
        let socket = TcpListener::bind((ip, 0))
            .await
            .map_err(|_| pairing(409, "Could not open the pairing port."))?;
        let port = socket
            .local_addr()
            .map_err(|_| pairing(409, "Could not open the pairing port."))?
            .port();
        let secret = token(32);
        let uri =
            format!("remote-come-troll://pair?v=2&host={ip}&port={port}&token={secret}&pin={pin}");
        let claim = Arc::new(Mutex::new(Claim {
            invitation: token(16),
            token: secret,
            deadline: Instant::now() + Duration::from_secs(120),
            request: Request::default(),
        }));
        let state = claim.clone();
        let app = Router::new()
            .route("/pair/request", post(request))
            .route("/pair/status", post(status))
            .layer(DefaultBodyLimit::max(2048))
            .with_state(state.clone());
        let deadline_changed = Arc::new(tokio::sync::Notify::new());
        let wake = deadline_changed.clone();
        let task = tokio::spawn(async move {
            let mut workers = JoinSet::new();
            loop {
                let until = state.lock().unwrap().deadline;
                if until <= Instant::now() {
                    break;
                }
                tokio::select! {
                    _ = tokio::time::sleep_until(until.into()) => {},
                    _ = wake.notified() => {},
                    Some(_) = workers.join_next(), if !workers.is_empty() => {},
                    incoming = socket.accept() => {
                        let Ok((tcp, _)) = incoming else { break };
                        if workers.len() >= 8 { continue }
                        let tls = tls.clone();
                        let service = TowerToHyperService::new(app.clone());
                        workers.spawn(async move {
                            let connection = async move {
                                if let Ok(stream) = tls.accept(tcp).await {
                                    let _ = http1::Builder::new()
                                        .keep_alive(false)
                                        .serve_connection(TokioIo::new(stream), service).await;
                                }
                            };
                            let _ = timeout(Duration::from_secs(3), connection).await;
                        });
                    }
                }
            }
        });
        Ok(Self {
            claim,
            uri,
            task,
            deadline_changed,
        })
    }
    pub fn info(&self) -> Value {
        self.claim.lock().unwrap().info()
    }
    pub fn uri(&self) -> &str {
        &self.uri
    }
    pub fn approval_key(&self, id: &str) -> Result<String> {
        let c = self.claim.lock().unwrap();
        c.live()?;
        if c.request.id.is_empty() || c.request.id != id || !c.request.result.is_empty() {
            return Err(pairing(
                409,
                "This phone approval request is no longer pending.",
            ));
        }
        Ok(c.request.key.clone())
    }
    pub fn finish(&self, uri: String) {
        let mut c = self.claim.lock().unwrap();
        c.request.result = uri;
        c.deadline = Instant::now() + Duration::from_secs(30);
        self.deadline_changed.notify_one();
    }
}
impl Drop for Invite {
    fn drop(&mut self) {
        self.task.abort();
        self.claim.lock().unwrap().deadline = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receipt_is_bound_to_one_request_and_expiry() {
        let mut c = Claim {
            invitation: "invitation".into(),
            token: token(32),
            deadline: Instant::now() + Duration::from_secs(120),
            request: Request::default(),
        };
        let mut v = json!({"token":"wrong","publicKey":"10".repeat(32),"label":"Phone"});
        assert_eq!(c.claim(&v).unwrap_err().status, 403);
        v["token"] = json!(c.token);
        let grant = c.claim(&v).unwrap();
        assert_eq!(c.claim(&v).unwrap_err().status, 409);
        assert_eq!(
            c.status(&json!({"receipt":grant["receipt"],"requestId":"wrong"}))
                .unwrap_err()
                .status,
            403
        );
        assert_eq!(c.status(&grant).unwrap()["state"], "pending");
        c.request.result = "test-uri".into();
        assert_eq!(c.status(&grant).unwrap()["pairUri"], "test-uri");
        c.deadline = Instant::now();
        assert_eq!(c.status(&grant).unwrap_err().status, 410);
    }
}

#[cfg(test)]
#[test]
fn phone_names_allow_spaces_and_reject_invisible_controls() {
    assert!(printable_label("客廳 Phone"));
    assert!(!printable_label("Phone\u{202e}1"));
    assert!(!printable_label("Phone\n1"));
}

//! The entry through the real router and guard.
use super::*;
use crate::{
    Discovery,
    config::Config,
    discovery::Session,
    web::{router, tests::test_app},
};
use axum::{body::Body, http::Request};
use tower::util::ServiceExt;

struct Entry {
    app: Shared,
    folder: tempfile::TempDir,
}

fn session(id: &str, host: &str) -> Session {
    Session {
        session_id: id.into(),
        runtime: "claude".into(),
        host: host.into(),
        pane_id: "%1".into(),
        agent_pid: 4242,
        cwd: "/work".into(),
        title: format!("{id} on {host}"),
        status: "idle".into(),
        ..Session::default()
    }
}

async fn entry(enabled: bool) -> Entry {
    let folder = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.agents.state_dir = folder.path().into();
    config.agent_messages.enabled = enabled;
    config.remote.push(crate::config::RemoteConfig {
        name: "lab".into(),
        ssh: "unused".into(),
        ..Default::default()
    });
    let discovery = Discovery::new(config.clone());
    let local = vec![session("s-22", "Local")];
    let lab = vec![session("s-22", "lab")];
    discovery.seed(local, &[("lab", lab)]).await;
    let trust = Arc::new(auth::Trust::open(folder.path()).unwrap());
    Entry {
        app: test_app(&config, discovery, trust),
        folder,
    }
}

type Headers<'a> = &'a [(&'a str, &'a str)];

impl Entry {
    async fn call(
        &self,
        method: &str,
        uri: &str,
        headers: Headers<'_>,
        body: &str,
    ) -> (u16, Value) {
        let mut request = Request::builder().method(method).uri(uri);
        if !headers.iter().any(|(name, _)| *name == "host") {
            request = request.header("host", "127.0.0.1:8788");
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Body::from(body.to_owned())).unwrap();
        let response = router(self.app.clone()).oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        let body = serde_json::from_slice(&bytes.unwrap()).unwrap_or(Value::Null);
        (status, body)
    }
    /// A complete and correct request of an agent.
    async fn ask(&self, method: &str, uri: &str, body: &str) -> (u16, Value) {
        let token = format!("Bearer {}", self.app.trust.agent_token());
        let headers = [
            ("authorization", token.as_str()),
            ("a2a-version", "1.0"),
            ("content-type", "application/a2a+json"),
        ];
        self.call(method, uri, &headers, body).await
    }
    fn switch(&self, enabled: bool) {
        self.app.runtime.send_modify(|runtime| {
            let mut config = runtime.config.clone();
            config.agent_messages.enabled = enabled;
            let discovery = runtime.discovery.reconfigured(&config);
            *runtime = Arc::new(crate::web::Runtime { config, discovery });
        });
    }
    fn audit(&self) -> String {
        std::fs::read_to_string(self.folder.path().join("logs/audit.log")).unwrap()
    }
}

fn reason(answer: &Value) -> &str {
    answer["error"]["details"][0]["reason"]
        .as_str()
        .unwrap_or_default()
}

const ROUTES: [(&str, &str); 7] = [
    ("GET", "/api/a2a/agents"),
    ("GET", "/api/a2a/Local/s-22/.well-known/agent-card.json"),
    ("POST", "/api/a2a/Local/s-22/message:send"),
    ("GET", "/api/a2a/Local/s-22/tasks"),
    ("GET", "/api/a2a/Local/s-22/tasks/3f9a1c20"),
    ("POST", "/api/a2a/Local/s-22/tasks/3f9a1c20:cancel"),
    ("GET", "/api/a2a/somewhere"),
];

fn send_body(configuration: Value) -> String {
    json!({"message":{"messageId":"m-1","role":"ROLE_USER","parts":[{"text":"secret words"}],
        "metadata":{"urn:rc-troll:sender:v1":{"session":"s-11"}}},"configuration":configuration})
    .to_string()
}

#[tokio::test]
async fn no_other_credential_opens_the_paths_of_agents() {
    let entry = entry(true).await;
    let trust = &entry.app.trust;
    let phone = {
        let mut next = trust.snapshot();
        let token = next.grant(&"d".repeat(64));
        trust.commit(next).unwrap();
        token
    };
    let owner = trust.owner_fragment().to_owned();
    let (_, _, cookie) = trust.admit_bootstrap(Some(&owner)).unwrap();
    let launch = trust.mint_bootstrap();
    let refused = [
        ("authorization", format!("Bearer {owner}")),
        ("authorization", format!("Bearer {phone}")),
        ("authorization", format!("Bearer {launch}")),
        ("authorization", "Bearer ".into()),
        ("cookie", format!("{}={cookie}", auth::COOKIE)),
        (
            "cookie",
            format!("{}={}", auth::COOKIE, trust.agent_token()),
        ),
        ("x-other", "nothing".into()),
    ];
    for (method, uri) in ROUTES {
        for (name, value) in &refused {
            let headers = [(*name, value.as_str()), ("a2a-version", "1.0")];
            let (status, body) = entry.call(method, uri, &headers, "").await;
            assert_eq!(
                (status, reason(&body)),
                (401, "UNAUTHORIZED"),
                "{uri} {name}"
            );
        }
    }
    // The same credentials are good, only not here.
    let bearer = format!("Bearer {phone}");
    let state = entry
        .call("GET", "/api/state", &[("authorization", &bearer)], "")
        .await;
    assert_eq!(state.0, 200);
}

#[tokio::test]
async fn the_agent_token_opens_nothing_else() {
    let entry = entry(true).await;
    let token = entry.app.trust.agent_token().to_owned();
    let bearer = format!("Bearer {token}");
    let cookie = format!("{}={token}", auth::COOKIE);
    for (method, uri) in [
        ("GET", "/api/state"),
        ("GET", "/api/events?once=1"),
        ("GET", "/api/session"),
        ("GET", "/api/usage"),
        ("POST", "/api/usage/refresh"),
        ("GET", "/api/sessions/s-22/screen?host=Local"),
        ("GET", "/api/sessions/s-22/held?host=Local"),
        ("POST", "/api/sessions/s-22/held"),
        ("GET", "/api/sessions/s-22/page?host=Local&path=a.html"),
        ("POST", "/api/sessions/s-22/messages"),
        ("POST", "/api/sessions/s-22/attachments"),
        ("POST", "/api/auth/launch"),
        ("GET", "/api/connect/status"),
        ("POST", "/api/connect/pair"),
        // Not below /api/a2a/, so these are paths of the console.
        ("GET", "/api/a2a"),
        ("GET", "/api/a2astate"),
        ("GET", "/api/%612a/agents"),
    ] {
        for (name, value) in [("authorization", &bearer), ("cookie", &cookie)] {
            let headers = [
                (name, value.as_str()),
                ("origin", "http://127.0.0.1:8788"),
                ("content-type", "application/json"),
            ];
            let (status, _) = entry.call(method, uri, &headers, "{}").await;
            assert_eq!(status, 401, "{method} {uri} {name}");
        }
    }
    // It buys no browser session either.
    let headers = [
        ("origin", "http://127.0.0.1:8788"),
        ("content-type", "application/json"),
    ];
    let body = json!({"token":token}).to_string();
    let (status, _) = entry.call("POST", "/api/auth", &headers, &body).await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn a_request_from_a_page_or_a_proxy_is_refused_before_the_token() {
    let entry = entry(true).await;
    let bearer = format!("Bearer {}", entry.app.trust.agent_token());
    let good = ("authorization", bearer.as_str());
    for odd in [
        ("origin", "http://127.0.0.1:8788"),
        ("origin", "null"),
        ("host", "example.test"),
        ("host", "example.test:8788"),
        ("x-forwarded-for", "127.0.0.1"),
        ("forwarded", "for=127.0.0.1"),
        ("x-forwarded-host", "127.0.0.1"),
        ("x-real-ip", "127.0.0.1"),
        ("authorization", bearer.as_str()),
    ] {
        let (status, body) = entry.call("GET", "/api/a2a/agents", &[good, odd], "").await;
        assert_eq!((status, reason(&body)), (403, "REFUSED"), "{odd:?}");
    }
    assert_eq!(entry.ask("GET", "/api/a2a/agents", "").await.0, 200);
}

#[tokio::test]
async fn the_switch_closes_every_route_and_counts_at_once() {
    let entry = entry(false).await;
    for (method, uri) in ROUTES {
        let (status, body) = entry.ask(method, uri, &send_body(json!({}))).await;
        assert_eq!((status, reason(&body)), (403, "OFF"), "{uri}");
    }
    let bearer = format!("Bearer {}", entry.app.trust.owner_fragment());
    let headers = [
        ("authorization", bearer.as_str()),
        ("origin", "http://127.0.0.1:8788"),
        ("content-type", "application/json"),
    ];
    for method in ["GET", "POST"] {
        let uri = "/api/sessions/s-22/held?host=Local";
        let (status, body) = entry.call(method, uri, &headers, "{}").await;
        assert_eq!((status, &body["code"]), (403, &json!("off")));
    }
    assert!(!entry.audit().contains("agents."), "a use case ran");

    entry.switch(true);
    assert_eq!(entry.ask("GET", "/api/a2a/agents", "").await.0, 200);
}

#[tokio::test]
async fn each_host_of_a_shared_id_has_its_own_card() {
    let entry = entry(true).await;
    let (_, list) = entry.ask("GET", "/api/a2a/agents", "").await;
    let mut cards: Vec<_> = list["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|agent| agent["card"].as_str().unwrap().to_owned())
        .collect();
    cards.sort();
    let base = "http://127.0.0.1:8788";
    let end = "s-22/.well-known/agent-card.json";
    assert_eq!(
        cards,
        [
            format!("{base}/api/a2a/Local/{end}"),
            format!("{base}/api/a2a/lab/{end}"),
        ]
    );
    for (address, host) in cards.iter().zip(["Local", "lab"]) {
        let path = address.strip_prefix(base).unwrap();
        // The card needs no version: a client learns it there.
        let bearer = format!("Bearer {}", entry.app.trust.agent_token());
        let (status, card) = entry
            .call("GET", path, &[("authorization", &bearer)], "")
            .await;
        assert_eq!(
            (status, &card["name"]),
            (200, &json!(format!("s-22 on {host}")))
        );
        let url = format!("{base}/api/a2a/{host}/s-22");
        assert_eq!(card["supportedInterfaces"][0]["url"], url);
    }
    let missing = "/api/a2a/Local/s-33/.well-known/agent-card.json";
    let (status, body) = entry.ask("GET", missing, "").await;
    assert_eq!((status, reason(&body)), (404, "NOT_FOUND"));
}

#[tokio::test]
async fn an_operation_needs_the_version_in_a_header_or_in_the_address() {
    let entry = entry(true).await;
    let bearer = format!("Bearer {}", entry.app.trust.agent_token());
    let path = "/api/a2a/Local/s-22/message:stream";
    for (uri, version, expected) in [
        (path.to_owned(), None, "VERSION_NOT_SUPPORTED"),
        (path.to_owned(), Some("0.3"), "VERSION_NOT_SUPPORTED"),
        (path.to_owned(), Some("1.0"), "UNSUPPORTED_OPERATION"),
        (
            format!("{path}?A2A-Version=1.0"),
            None,
            "UNSUPPORTED_OPERATION",
        ),
    ] {
        let mut headers = vec![("authorization", bearer.as_str())];
        headers.extend(version.map(|version| ("a2a-version", version)));
        let (status, body) = entry.call("POST", &uri, &headers, "").await;
        assert_eq!(
            (status, reason(&body)),
            (400, expected),
            "{uri} {version:?}"
        );
    }
}

/// The server forgot this task, so each look at it fails. The client must not take that for
/// a failed send, and it gets its answer before the limit of a request.
#[tokio::test(start_paused = true)]
async fn a_waiting_send_ends_in_time_with_the_newest_known_task() {
    use crate::terminal::messages::tests::task;
    use rc_troll_core::l1_entities::turns::Reply;
    let entry = entry(true).await;
    let to = Place {
        host: "Local".into(),
        session: "s-22".into(),
    };
    let reply = || Reply {
        text: "Port 80".into(),
        truncated: false,
    };
    for (state, waits) in [
        (Progress::Sent, true),
        (Progress::Working(Some(reply())), true),
        (Progress::Held("why"), false),
        (Progress::Waiting(None), false),
        (Progress::Done(reply()), false),
    ] {
        let start = Instant::now();
        let first = task(state);
        let last = follow(&entry.app, first.clone(), &to, start + PATIENCE).await;
        assert_eq!(last.unwrap(), first);
        let time = start.elapsed();
        let expected = if waits { 100..=110 } else { 0..=0 };
        assert!(
            expected.contains(&time.as_secs()),
            "{:?} {time:?}",
            first.state
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_waiting_send_ends_when_the_owner_turns_the_messages_off() {
    use crate::terminal::messages::tests::task;
    let entry = entry(true).await;
    let to = Place {
        host: "Local".into(),
        session: "s-22".into(),
    };
    let start = Instant::now();
    let wait = follow(&entry.app, task(Progress::Sent), &to, start + PATIENCE);
    let turn_off = async {
        tokio::time::sleep(PAUSE * 3).await;
        entry.switch(false);
    };
    let (last, ()) = tokio::join!(wait, turn_off);
    assert_eq!(last.unwrap_err().code, "off");
    assert!(start.elapsed() <= PAUSE * 4, "{:?}", start.elapsed());
}

#[tokio::test]
async fn a_paired_phone_may_decide_and_a_wrong_decision_has_its_code() {
    let entry = entry(true).await;
    let trust = &entry.app.trust;
    let phone = {
        let mut next = trust.snapshot();
        let token = next.grant(&"d".repeat(64));
        trust.commit(next).unwrap();
        format!("Bearer {token}")
    };
    let headers = [
        ("authorization", phone.as_str()),
        ("origin", "http://127.0.0.1:8788"),
        ("content-type", "application/json"),
    ];
    let path = "/api/sessions/s-22/held";
    let list = format!("{path}?host=Local");
    let answer = entry.call("GET", &list, &headers, "").await;
    assert_eq!(answer, (200, json!({"held":[]})));
    let task = "3f9a1c20";
    for (body, status, code) in [
        (
            json!({"task":task,"action":"release","receiverMode":"plan","expectedHost":"Local"}),
            404,
            "not_found",
        ),
        (
            json!({"task":task,"action":"release","expectedHost":"Local"}),
            400,
            "receiverMode",
        ),
        (
            json!({"task":task,"action":"drop","expectedHost":"Local"}),
            404,
            "not_found",
        ),
        (
            json!({"task":task,"action":"keep","expectedHost":"Local"}),
            400,
            "action",
        ),
        (
            json!({"task":"other","action":"drop","expectedHost":"Local"}),
            400,
            "task",
        ),
        (json!({"task":task,"action":"drop"}), 400, "host"),
    ] {
        let answer = entry.call("POST", path, &headers, &body.to_string()).await;
        assert_eq!(
            (answer.0, &answer.1["code"]),
            (status, &json!(code)),
            "{body}"
        );
    }
    let log = entry.audit();
    assert!(log.contains("agents.release#") && log.contains("agents.drop#"));
    assert!(log.contains("device:dddddddddddd"), "{log}");
}

/// Every check of the entry passes, and the use case then refuses the sender.
#[tokio::test]
async fn a_refused_ask_reaches_the_client_and_the_log_without_its_text() {
    let entry = entry(true).await;
    let path = "/api/a2a/Local/s-22/message:send";
    let (status, body) = entry.ask("POST", path, &send_body(json!({}))).await;
    assert_eq!((status, reason(&body)), (409, "UNKNOWN_SENDER"));
    let log = entry.audit();
    let detail = "code=unknown_sender from=s-11 to=Local/s-22";
    assert!(
        log.contains(detail) && !log.contains("secret words"),
        "{log}"
    );
}

/// A client library turns this reason into an error of its own. Our name would tell it nothing.
#[tokio::test]
async fn an_unknown_task_has_the_reason_that_the_standard_names() {
    let entry = entry(true).await;
    for (method, end) in [("GET", ""), ("POST", ":cancel")] {
        let path = format!("/api/a2a/Local/s-22/tasks/3f9a1c20{end}");
        let (status, body) = entry.ask(method, &path, "").await;
        assert_eq!((status, reason(&body)), (404, "TASK_NOT_FOUND"), "{path}");
        assert_eq!(
            body["error"]["details"][0]["domain"], "a2a-protocol.org",
            "{path}"
        );
    }
}

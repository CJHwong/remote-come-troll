use super::*;
use rc_troll_core::l1_entities::{failure::Kind, rights::Rights, task::Party};
use std::time::Duration;

const BASE: &str = "127.0.0.1:8787";

fn moment() -> Moment {
    Moment {
        steady: Instant::now() + Duration::from_secs(60),
        unix: 1_767_323_105_007,
    }
}

fn party(title: &str, session: &str) -> Party {
    Party {
        host: "Local".into(),
        session: session.into(),
        title: title.into(),
        agent: "claude".into(),
        rights: Rights::Full,
    }
}

/// A task that changed one minute before `now`.
fn sample(state: State, now: Moment) -> Task {
    let changed = now.steady - Duration::from_secs(60);
    Task {
        id: TaskId::from_number(0x3f9a_1c20),
        from: party("Plan", "s-11"),
        to: party("Fix login", "s-22"),
        step: 1,
        text: "Which port?".into(),
        state,
        mixed: true,
        made: changed,
        changed,
    }
}

fn reply(text: &str, truncated: bool) -> Reply {
    Reply {
        text: text.into(),
        truncated,
    }
}

#[test]
fn each_state_has_its_own_complete_answer() {
    let now = moment();
    let failure = |code| Failure::new(Kind::Conflict, code, "A sentence.");
    let said = |text: &str| {
        json!({"messageId":"3f9a1c20-status","taskId":"3f9a1c20","contextId":"s-22",
            "role":"ROLE_AGENT","parts":[{"text":text}]})
    };
    let coded = |text: &str, code: &str| {
        let mut message = said(text);
        message["metadata"] = json!({"code":code});
        message
    };
    let hold = "The mode is unknown. The user must open the session \"Fix login\" (Local/s-22) in the console, and release or drop the message there.";
    let half = || Some(reply("Half", false));
    for (state, name, message) in [
        (
            State::Held("The mode is unknown."),
            "AUTH_REQUIRED",
            Some(coded(hold, "held")),
        ),
        (State::Sent, "SUBMITTED", None),
        (State::Working(None), "WORKING", None),
        (State::Working(half()), "WORKING", Some(said("Half"))),
        (State::Waiting(None), "INPUT_REQUIRED", None),
        (State::Waiting(half()), "INPUT_REQUIRED", Some(said("Half"))),
        (
            State::Failed(failure("unconfirmed")),
            "FAILED",
            Some(coded("A sentence.", "unconfirmed")),
        ),
        (
            State::Rejected(failure("hold_dropped")),
            "REJECTED",
            Some(coded("A sentence.", "hold_dropped")),
        ),
    ] {
        let mut expected = json!({"id":"3f9a1c20","contextId":"s-22","status":{
            "state":format!("TASK_STATE_{name}"),"timestamp":"2026-01-02T03:04:05.007Z"}});
        if let Some(message) = message {
            expected["status"]["message"] = message;
        }
        assert_eq!(task(&sample(state, now), now), expected, "{name}");
    }
    assert_eq!(
        task(&sample(State::Done(reply("Port 80", true)), now), now),
        json!({"id":"3f9a1c20","contextId":"s-22",
            "status":{"state":"TASK_STATE_COMPLETED","timestamp":"2026-01-02T03:04:05.007Z"},
            "artifacts":[{"artifactId":"reply","parts":[{"text":"Port 80"}],
                "metadata":{"mixed":true,"truncated":true}}]})
    );
}

fn agent(host: &str, id: &str, title: &str, activity: Activity, offline: bool) -> Agent {
    Agent {
        id: id.into(),
        title: title.into(),
        folder: "/work".into(),
        activity,
        host: host.into(),
        pane: "%1".into(),
        offline,
        needs_input: false,
        agent: Some(rc_troll_agents::CODEX),
        row: Session::default(),
    }
}

#[test]
fn the_list_names_each_session_and_the_address_of_its_card() {
    let row = |host: &str, activity, offline| agent(host, "s-22", "Fix login", activity, offline);
    let rows = [
        row("Local", Activity::Idle, false),
        row("lab/2 é", Activity::Busy, true),
    ];
    assert_eq!(
        agents(&rows, BASE),
        json!({"agents":[
            {"host":"Local","session":"s-22","title":"Fix login","agent":"Codex","state":"idle","folder":"/work",
             "card":"http://127.0.0.1:8787/api/a2a/Local/s-22/.well-known/agent-card.json"},
            {"host":"lab/2 é","session":"s-22","title":"Fix login","agent":"Codex","state":"offline","folder":"/work",
             "card":"http://127.0.0.1:8787/api/a2a/lab%2F2%20%C3%A9/s-22/.well-known/agent-card.json"}]})
    );
    for (state, word) in [
        (Activity::Busy, "busy"),
        (Activity::Waiting, "waiting"),
        (Activity::Unknown, "unknown"),
    ] {
        assert_eq!(activity(&row("Local", state, false)), word);
    }
}

#[test]
fn a_card_asks_for_the_sender_and_offers_only_what_works() {
    let row = agent("Local", "s-22", "Fix login", Activity::Idle, false);
    assert_eq!(
        card(&row, BASE),
        json!({"name":"Fix login","description":"A Codex session on Local.","version":env!("CARGO_PKG_VERSION"),
            "supportedInterfaces":[{"url":"http://127.0.0.1:8787/api/a2a/Local/s-22","protocolBinding":"HTTP+JSON","protocolVersion":"1.0"}],
            "capabilities":{"streaming":false,"pushNotifications":false,"extendedAgentCard":false,
                "extensions":[{"uri":"urn:rc-troll:sender:v1","description":"Names the session that sends the message.","required":true}]},
            "securitySchemes":{"agent":{"httpAuthSecurityScheme":{"scheme":"Bearer"}}},
            "securityRequirements":[{"schemes":{"agent":{"list":[]}}}],
            "defaultInputModes":["text/plain"],"defaultOutputModes":["text/plain"],
            "skills":[{"id":"ask","name":"Ask","description":"Send a request to this session and get its answer.","tags":["coding"]}]})
    );
    let nameless = agent("Local", "s-22", "", Activity::Idle, false);
    assert_eq!(card(&nameless, BASE)["name"], "s-22");
}

fn place() -> Place {
    Place {
        host: "Local".into(),
        session: "s-22".into(),
    }
}

fn send() -> Value {
    json!({"message":{"messageId":"m-1","role":"ROLE_USER","contextId":"s-22","parts":[{"text":"Which port?"}],
        "metadata":{"urn:rc-troll:sender:v1":{"session":"s-11"}}},
        "configuration":{"returnImmediately":true}})
}

#[test]
fn a_send_becomes_a_question() {
    let (read, waits) = question(send().to_string().as_bytes(), place()).unwrap();
    let expected = Question {
        queue_seconds: 0,
        sender: "s-11".into(),
        to: place(),
        text: "Which port?".into(),
        request: "m-1".into(),
    };
    assert_eq!((read, waits), (expected, false));
    let mut body = send();
    body.as_object_mut().unwrap().remove("configuration");
    assert!(question(body.to_string().as_bytes(), place()).unwrap().1);
}

#[test]
fn a_send_with_something_else_is_refused_by_its_reason() {
    for (path, value, reason) in [
        ("/message/messageId", json!(null), "INVALID_REQUEST"),
        ("/message/messageId", json!(""), "INVALID_REQUEST"),
        ("/message/contextId", json!("s-33"), "INVALID_REQUEST"),
        ("/message/parts", json!([]), "INVALID_REQUEST"),
        (
            "/message/parts",
            json!([{"text":"a"},{"text":"b"}]),
            "INVALID_REQUEST",
        ),
        (
            "/message/parts/0",
            json!({"url":"file"}),
            "CONTENT_TYPE_NOT_SUPPORTED",
        ),
        ("/message/metadata", json!({}), "NO_SENDER"),
        (
            "/message/metadata",
            json!({"urn:rc-troll:sender:v1":{"session":"a b"}}),
            "NO_SENDER",
        ),
        (
            "/message/metadata",
            json!({"urn:rc-troll:sender:v1":{"session":""}}),
            "NO_SENDER",
        ),
        (
            "/configuration/returnImmediately",
            json!("yes"),
            "INVALID_REQUEST",
        ),
        (
            "/configuration",
            json!({"taskPushNotificationConfig":{}}),
            "PUSH_NOTIFICATION_NOT_SUPPORTED",
        ),
    ] {
        let mut body = send();
        *body.pointer_mut(path).unwrap() = value;
        let refusal = question(body.to_string().as_bytes(), place()).unwrap_err();
        assert_eq!(
            (refusal.status, refusal.reason.as_str()),
            (400, reason),
            "{path}"
        );
    }
    let mut body = send();
    body["message"]["taskId"] = json!("3f9a1c20");
    let refusal = question(body.to_string().as_bytes(), place()).unwrap_err();
    assert_eq!(refusal.reason, "UNSUPPORTED_OPERATION");
    for body in ["", "[]", "\"text\"", "{}"] {
        assert_eq!(question(body.as_bytes(), place()).unwrap_err().status, 400);
    }
}

#[test]
fn every_operation_of_a2a_has_an_answer() {
    let id = || TaskId::from_number(0x3f9a_1c20);
    for (method, path, expected) in [
        ("GET", ".well-known/agent-card.json", Operation::Card),
        ("POST", "message:send", Operation::Send),
        ("GET", "tasks", Operation::List),
        ("GET", "tasks/3f9a1c20", Operation::Read(id())),
        ("POST", "tasks/3f9a1c20:cancel", Operation::Cancel(id())),
    ] {
        assert_eq!(operation(method, path).unwrap(), expected);
    }
    let push = "PUSH_NOTIFICATION_NOT_SUPPORTED";
    for (method, path, status, reason) in [
        ("POST", "message:stream", 400, "UNSUPPORTED_OPERATION"),
        (
            "GET",
            "tasks/3f9a1c20:subscribe",
            400,
            "UNSUPPORTED_OPERATION",
        ),
        (
            "POST",
            "tasks/3f9a1c20:subscribe",
            400,
            "UNSUPPORTED_OPERATION",
        ),
        ("GET", "extendedAgentCard", 400, "UNSUPPORTED_OPERATION"),
        ("POST", "tasks/3f9a1c20/pushNotificationConfigs", 400, push),
        ("GET", "tasks/3f9a1c20/pushNotificationConfigs", 400, push),
        ("GET", "tasks/3f9a1c20/pushNotificationConfigs/a", 400, push),
        (
            "DELETE",
            "tasks/3f9a1c20/pushNotificationConfigs/a",
            400,
            push,
        ),
        ("GET", "tasks/other", 404, "TASK_NOT_FOUND"),
        ("POST", "tasks/other:cancel", 404, "TASK_NOT_FOUND"),
        ("DELETE", "tasks/3f9a1c20", 404, "UNKNOWN_PATH"),
        ("GET", "message:send", 404, "UNKNOWN_PATH"),
        ("GET", "screen", 404, "UNKNOWN_PATH"),
    ] {
        let refusal = operation(method, path).unwrap_err();
        assert_eq!(
            (refusal.status, refusal.reason.as_str()),
            (status, reason),
            "{method} {path}"
        );
    }
}

#[test]
fn a_list_of_tasks_comes_in_pages_without_the_replies() {
    let now = moment();
    let all = [
        sample(State::Done(reply("Port 80", false)), now),
        sample(State::Sent, now),
        sample(State::Working(None), now),
    ];
    let query = |pairs: &[(&str, &str)]| -> Query {
        let owned = |(name, value): &(&str, &str)| ((*name).to_owned(), (*value).to_owned());
        pairs.iter().map(owned).collect()
    };
    let ask = |pairs: &[(&str, &str)]| tasks(&all, &page(&query(pairs)).unwrap(), now);
    let first = ask(&[("pageSize", "2")]);
    let row = |state: &str| json!({"id":"3f9a1c20","contextId":"s-22","status":{"state":state,"timestamp":"2026-01-02T03:04:05.007Z"}});
    assert_eq!(
        first,
        json!({"tasks":[row("TASK_STATE_COMPLETED"),row("TASK_STATE_SUBMITTED")],
            "nextPageToken":"2","pageSize":2,"totalSize":3})
    );
    assert_eq!(
        ask(&[("pageSize", "2"), ("pageToken", "2")]),
        json!({"tasks":[row("TASK_STATE_WORKING")],"nextPageToken":"","pageSize":2,"totalSize":3})
    );
    let full = ask(&[("includeArtifacts", "true"), ("pageToken", "")]);
    assert_eq!(full["pageSize"], 50);
    assert_eq!(
        full["tasks"][0]["artifacts"][0]["parts"][0]["text"],
        "Port 80"
    );
    for wrong in [
        ("pageSize", "0"),
        ("pageSize", "101"),
        ("pageToken", "next"),
        ("status", "TASK_STATE_WORKING"),
    ] {
        assert_eq!(page(&query(&[wrong])).unwrap_err().status, 400, "{wrong:?}");
    }
}

#[test]
fn the_version_and_the_media_type_must_fit() {
    check_version(Some("1.0")).unwrap();
    for version in [None, Some(""), Some("0.3"), Some("1.0, 0.3")] {
        let refusal = check_version(version).unwrap_err();
        assert_eq!(refusal.reason, "VERSION_NOT_SUPPORTED");
    }
    check_media_type(Some("application/a2a+json")).unwrap();
    check_media_type(Some("Application/JSON; charset=utf-8")).unwrap();
    for kind in [None, Some("text/plain")] {
        assert_eq!(check_media_type(kind).unwrap_err().status, 400);
    }
}

#[test]
fn an_error_has_the_shape_of_google_rpc() {
    let own =
        Refusal::from(Failure::new(Kind::Conflict, "chain_limit", "Too long.").with_detail("4"));
    assert_eq!(
        own.json(),
        json!({"error":{"code":409,"status":"FAILED_PRECONDITION","message":"Too long.","details":[
            {"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"CHAIN_LIMIT","domain":"rc-troll",
             "metadata":{"detail":"4"}}]}})
    );
    let standard = check_version(None).unwrap_err();
    assert_eq!(
        standard.json(),
        json!({"error":{"code":400,"status":"FAILED_PRECONDITION","message":"Send the header A2A-Version: 1.0.","details":[
            {"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"VERSION_NOT_SUPPORTED","domain":"a2a-protocol.org"}]}})
    );
    for (kind, status, word) in [
        (Kind::Missing, 404, "NOT_FOUND"),
        (Kind::Invalid, 400, "INVALID_ARGUMENT"),
        (Kind::TooLarge, 413, "INVALID_ARGUMENT"),
        (Kind::Full, 429, "RESOURCE_EXHAUSTED"),
        (Kind::Broken, 502, "UNAVAILABLE"),
        (Kind::Late, 504, "DEADLINE_EXCEEDED"),
    ] {
        let error = Refusal::from(Failure::new(kind, "code", "Text.")).json();
        assert_eq!(
            (&error["error"]["code"], &error["error"]["status"]),
            (&json!(status), &json!(word))
        );
    }
}

#[test]
fn a_queue_deadline_is_bounded_and_distinct_from_a_paste() {
    let mut body = send();
    for n in [0, 1, 1800, 3600, 3601, -1] {
        body["message"]["metadata"][SENDER]["queueSeconds"] = json!(n);
        let result = question(body.to_string().as_bytes(), place());
        if (0..=3600).contains(&n) {
            assert_eq!(result.unwrap().0.queue_seconds, n as u64);
        } else {
            assert!(result.is_err());
        }
    }
    let now = moment();
    let queued = task(
        &sample(State::Queued(now.steady + Duration::from_secs(60)), now),
        now,
    );
    assert_eq!(queued["metadata"]["queued"], true);
    assert_eq!(queued["status"]["state"], "TASK_STATE_SUBMITTED");
    assert_eq!(
        task(&sample(State::Canceled, now), now)["status"]["state"],
        "TASK_STATE_CANCELED"
    );
}

//! Run `rc-troll agents`, `ask` and `task` against a stand-in for the server.
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
};

const TOKEN: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

/// One request as the server saw it.
#[derive(Clone, Debug)]
struct Request {
    head: String,
    body: Value,
}

struct StandIn {
    port: u16,
    requests: Arc<Mutex<Vec<Request>>>,
}

fn read_request(stream: &mut TcpStream) -> Request {
    let mut raw = Vec::new();
    let mut byte = [0];
    while !raw.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
        raw.push(byte[0]);
    }
    let head = String::from_utf8(raw).unwrap();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))
        .map_or(0, |length| length.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).unwrap();
    Request {
        head,
        body: serde_json::from_slice(&body).unwrap_or_default(),
    }
}

impl StandIn {
    /// Answer each request with the next raw text, and the last one from then on.
    fn start(answers: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        thread::spawn(move || {
            for (index, stream) in listener.incoming().enumerate() {
                let mut stream = stream.unwrap();
                seen.lock().unwrap().push(read_request(&mut stream));
                let answer = &answers[index.min(answers.len() - 1)];
                stream.write_all(answer.as_bytes()).unwrap();
            }
        });
        Self { port, requests }
    }
    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
}

fn http(status: u16, body: &Value) -> String {
    let body = body.to_string();
    format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/a2a+json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn refusal(status: u16, reason: &str, message: &str) -> String {
    http(
        status,
        &json!({"error":{"code":status,"status":"X","message":message,"details":[
            {"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":reason,"domain":"rc-troll"}]}}),
    )
}

fn task(state: &str) -> Value {
    json!({"id":"3f9a1c20","contextId":"5b77","status":{"state":format!("TASK_STATE_{state}"),
        "timestamp":"2026-01-02T03:04:05.000Z"}})
}

fn with_message(state: &str, code: Option<&str>, words: &str) -> Value {
    let mut task = task(state);
    task["status"]["message"] = json!({"messageId":"q","role":"ROLE_AGENT","parts":[{"text":words}],
        "metadata":code.map_or(json!({}), |code| json!({"code":code}))});
    task
}

fn done(reply: &str, metadata: &Value) -> Value {
    let mut task = task("COMPLETED");
    task["artifacts"] =
        json!([{"artifactId":"reply","parts":[{"text":reply}],"metadata":metadata}]);
    task
}

struct Home {
    folder: tempfile::TempDir,
}

struct Outcome {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Home {
    fn new() -> Self {
        let home = Self {
            folder: tempfile::tempdir().unwrap(),
        };
        fs::create_dir_all(home.token().parent().unwrap()).unwrap();
        fs::write(home.token(), format!("{TOKEN}\n")).unwrap();
        home.protect(0o600);
        home
    }
    fn token(&self) -> PathBuf {
        self.folder.path().join(".local/state/rc-troll/agent.token")
    }
    fn protect(&self, mode: u32) {
        fs::set_permissions(self.token(), fs::Permissions::from_mode(mode)).unwrap();
    }
    fn command(&self, port: u16, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rc-troll"));
        command
            .env_clear()
            .env("HOME", self.folder.path())
            .env("CLAUDE_CODE_SESSION_ID", "s-11")
            .args(args)
            .args(["--port", &port.to_string()]);
        command
    }
    fn run(&self, port: u16, args: &[&str]) -> Outcome {
        outcome(&mut self.command(port, args))
    }
}

fn outcome(command: &mut Command) -> Outcome {
    let output = command.output().unwrap();
    Outcome {
        code: output.status.code().unwrap(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

const TASK: [&str; 2] = ["task", "Local/5b77/3f9a1c20"];
const ASK: [&str; 3] = ["ask", "Local/5b77", "Which port?"];

#[test]
fn the_list_has_one_line_per_other_session() {
    let row = |host: &str, session: &str, title: &str, state: &str| {
        json!({"host":host,"session":session,"title":title,"agent":"Codex","state":state,
            "folder":"/work/api","card":"http://x"})
    };
    let server = StandIn::start(vec![http(
        200,
        &json!({"agents":[
            row("Local", "s-11", "me", "busy"),
            row("lab", "s-11", "same id elsewhere", "idle"),
            row("Local", "5b77", "api\ttests\nLocal/x\tidle \u{1b}[31mred", "waiting"),
            row("Local", "5b78", "", "offline"),
        ]}),
    )]);
    let result = Home::new().run(server.port, &["agents"]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(
        result.stdout,
        "lab/s-11\tidle\tCodex\tsame id elsewhere\t/work/api\n\
         Local/5b77\twaiting\tCodex\tapi tests Local/x idle [31mred\t/work/api\n\
         Local/5b78\toffline\tCodex\t\t/work/api\n"
    );
    let head = &server.requests()[0].head;
    assert!(head.starts_with("GET /api/a2a/agents HTTP/1.1\r\n"));
    assert!(head.contains(&format!("\r\nHost: 127.0.0.1:{}\r\n", server.port)));
    assert!(head.contains(&format!("\r\nAuthorization: Bearer {TOKEN}\r\n")));
    assert!(!head.to_lowercase().contains("origin:"));
}

#[test]
fn an_ask_names_its_sender_and_prints_the_next_command() {
    let server = StandIn::start(vec![http(200, &json!({"task":task("SUBMITTED")}))]);
    let home = Home::new();
    let result = home.run(
        server.port,
        &["ask", "Build Mac/5b77", "- it's \"one\"\nand two"],
    );
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(
        result.stdout,
        format!(
            "Build Mac/5b77/3f9a1c20 sent\nrc-troll task 'Build Mac/5b77/3f9a1c20' --wait --port {}\n",
            server.port
        )
    );
    let request = &server.requests()[0];
    assert!(
        request
            .head
            .starts_with("POST /api/a2a/Build%20Mac/5b77/message:send HTTP/1.1\r\n")
    );
    assert!(request.head.contains("\r\nA2A-Version: 1.0\r\n"));
    let message = &request.body["message"];
    assert_eq!(
        message["parts"],
        json!([{"text":"- it's \"one\"\nand two"}])
    );
    assert_eq!(
        message["metadata"]["urn:rc-troll:sender:v1"],
        json!({"session":"s-11","queueSeconds":1800})
    );
    assert_eq!(request.body["configuration"]["returnImmediately"], true);
    // Two messages must not look like a repeat of one.
    home.run(server.port, &ASK);
    let ids: Vec<_> = server
        .requests()
        .iter()
        .map(|request| request.body["message"]["messageId"].clone())
        .collect();
    assert_eq!(ids[0].as_str().unwrap().len(), 32);
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn a_dash_reads_the_text_from_standard_input() {
    let server = StandIn::start(vec![http(200, &json!({"task":task("SUBMITTED")}))]);
    let home = Home::new();
    let mut child = home
        .command(server.port, &["ask", "Local/5b77", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let text = "one\ntwo";
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    assert!(child.wait_with_output().unwrap().status.success());
    let requests = server.requests();
    assert_eq!(requests[0].body["message"]["parts"][0]["text"], text);
}

#[test]
fn a_held_message_needs_a_person_and_a_failed_one_is_an_error() {
    let home = Home::new();
    let held = with_message("AUTH_REQUIRED", Some("held"), "Open the session \"api\".");
    let server = StandIn::start(vec![http(200, &json!({"task":held}))]);
    let result = home.run(server.port, &ASK);
    assert_eq!(result.code, 4);
    assert!(result.stdout.starts_with("Local/5b77/3f9a1c20 held\n"));
    assert!(
        result
            .stdout
            .contains("\nrc-troll task Local/5b77/3f9a1c20 --wait")
    );
    assert!(result.stdout.ends_with("\n\nOpen the session \"api\".\n"));
    let failed = with_message("FAILED", Some("unconfirmed"), "Delivery is uncertain.");
    let server = StandIn::start(vec![http(200, &json!({"task":failed}))]);
    let result = home.run(server.port, &ASK);
    assert_eq!(result.code, 1);
    assert!(
        result
            .stdout
            .starts_with("Local/5b77/3f9a1c20 failed (unconfirmed)\n\n")
    );
    assert!(result.stdout.contains("Do not send the message again."));
}

#[test]
fn a_task_shows_each_state_with_its_exit_code() {
    let home = Home::new();
    let mixed = json!({"mixed":true});
    for (task, code, text) in [
        (task("SUBMITTED"), 3, "sent\n"),
        (task("WORKING"), 3, "working\n"),
        (
            with_message("WORKING", None, "Tests run."),
            3,
            "working\n\nTests run.\n",
        ),
        (
            with_message("INPUT_REQUIRED", None, "It waits."),
            4,
            "waiting\n\nIt waits.\n",
        ),
        (
            with_message("AUTH_REQUIRED", Some("held"), "Release it."),
            4,
            "held\n\nRelease it.\n",
        ),
        (done("4310\n", &json!({})), 0, "done\n\n4310\n"),
        (done("4310", &mixed), 0, "done (mixed)\n\n4310\n"),
        (
            with_message("FAILED", Some("api"), "The model failed."),
            1,
            "failed (api)\n\nThe model failed.\n",
        ),
        (
            with_message("REJECTED", Some("hold_dropped"), "Dropped."),
            1,
            "rejected (hold_dropped)\n\nDropped.\n\nThe user does not want this message. Do not send it again.\n",
        ),
    ] {
        let server = StandIn::start(vec![http(200, &task)]);
        let result = home.run(server.port, &TASK);
        assert_eq!((result.code, result.stdout.as_str()), (code, text));
        assert_eq!(result.stderr, "");
        let head = server.requests()[0].head.clone();
        assert!(head.starts_with("GET /api/a2a/Local/5b77/tasks/3f9a1c20 HTTP/1.1\r\n"));
    }
}

/// The real pace of three seconds, so this runs the wait of the finished command once.
#[test]
fn a_wait_prints_once_at_the_end() {
    let server = StandIn::start(vec![
        http(200, &task("WORKING")),
        http(200, &done("4310", &json!({}))),
    ]);
    let started = std::time::Instant::now();
    let result = Home::new().run(server.port, &[TASK[0], TASK[1], "--wait"]);
    assert_eq!((result.code, result.stdout.as_str()), (0, "done\n\n4310\n"));
    assert_eq!(server.requests().len(), 2);
    assert!(started.elapsed().as_millis() >= 3000);
}

#[test]
fn every_refusal_is_an_error_with_its_code() {
    let home = Home::new();
    for (status, reason) in [
        (403, "OFF"),
        (400, "NO_SENDER"),
        (409, "UNKNOWN_SENDER"),
        (404, "NOT_FOUND"),
        (400, "SELF"),
        (409, "OFFLINE"),
        (409, "UNKNOWN_AGENT"),
        (409, "CHAIN_LIMIT"),
        (409, "BUSY"),
        (409, "WAITING"),
        (409, "DRAFT"),
        (400, "EMPTY"),
        (413, "TOO_LARGE"),
        (429, "FULL"),
    ] {
        let server = StandIn::start(vec![refusal(status, reason, "Why\nit is so.")]);
        let result = home.run(server.port, &ASK);
        assert_eq!((result.code, result.stdout.as_str()), (1, ""), "{reason}");
        let start = format!("error {}: Why it is so.", reason.to_lowercase());
        assert!(result.stderr.starts_with(&start), "{}", result.stderr);
        assert_eq!(result.stderr.lines().count(), 1);
        assert_eq!(server.requests().len(), 1, "{reason}");
    }
}

#[test]
fn a_forgotten_task_has_an_unknown_outcome() {
    for reason in ["NOT_FOUND", "TASK_NOT_FOUND"] {
        let server = StandIn::start(vec![refusal(404, reason, "Task not found")]);
        let result = Home::new().run(server.port, &[TASK[0], TASK[1], "--wait"]);
        assert_eq!((result.code, result.stdout.as_str()), (1, ""));
        assert!(result.stderr.starts_with("error not_found: "));
        assert!(result.stderr.contains("the outcome is unknown"));
        assert!(result.stderr.contains("Do not send the message again"));
    }
}

/// The text may be in the pane, so an unclear answer is never an invitation to repeat.
#[test]
fn a_lost_answer_to_an_ask_is_unconfirmed_and_nothing_is_sent_twice() {
    let whole = http(200, &json!({"task":task("SUBMITTED")}));
    for answer in [
        String::new(),
        whole[..whole.len() - 20].to_owned(),
        http(500, &json!({})),
        http(200, &json!({"task":task("NEW_STATE")})),
    ] {
        let server = StandIn::start(vec![answer.clone()]);
        let result = Home::new().run(server.port, &ASK);
        assert_eq!((result.code, result.stdout.as_str()), (1, ""), "{answer}");
        assert!(result.stderr.starts_with("error unconfirmed: "), "{answer}");
        assert!(result.stderr.contains("Do not send the message again"));
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn a_missing_server_says_what_to_do() {
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let home = Home::new();
    // Without a server, a missing token is no news.
    fs::remove_file(home.token()).unwrap();
    for args in [&["agents"][..], &ASK, &TASK] {
        let result = home.run(port, args);
        assert_eq!((result.code, result.stdout.as_str()), (1, ""));
        assert_eq!(
            result.stderr,
            "error server: Remote Come Troll does not run on this Mac. Open the app.\n"
        );
    }
}

#[test]
fn a_token_that_others_could_read_is_refused() {
    let server = StandIn::start(vec![http(200, &json!({"agents":[]}))]);
    let home = Home::new();
    assert_eq!(home.run(server.port, &["agents"]).code, 0);
    let refused = |why: &str| {
        let result = home.run(server.port, &["agents"]);
        assert_eq!((result.code, result.stdout.as_str()), (1, ""), "{why}");
        assert!(result.stderr.starts_with("error token: "), "{why}");
        assert!(!result.stderr.contains(TOKEN), "{why}");
    };
    home.protect(0o644);
    refused("others can read it");
    home.protect(0o600);
    fs::write(home.token(), "x\r\nOrigin: http://x\n").unwrap();
    refused("it is no token");
    let real = home.token().with_file_name("owner.token");
    fs::write(&real, TOKEN).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(home.token()).unwrap();
    refused("it is missing, and the token of the owner is no replacement");
    symlink(&real, home.token()).unwrap();
    refused("it is a link");
    let sent = server.requests();
    assert!(
        sent.iter().skip(1).all(|request| request.head.is_empty()),
        "a request went out without a good token: {sent:?}"
    );
}

#[test]
fn another_program_on_the_port_is_named_and_401_is_about_the_token() {
    let home = Home::new();
    let server = StandIn::start(vec!["HTTP/1.1 404 X\r\n\r\n<html>".into()]);
    let result = home.run(server.port, &TASK);
    assert_eq!(result.code, 1);
    assert!(
        result.stderr.starts_with("error server: "),
        "{}",
        result.stderr
    );
    assert!(result.stderr.contains("HTTP 404"));
    let server = StandIn::start(vec![refusal(401, "UNAUTHORIZED", "x")]);
    let result = home.run(server.port, &["agents"]);
    assert!(
        result.stderr.starts_with("error token: "),
        "{}",
        result.stderr
    );
}

#[test]
fn two_senders_need_a_choice_and_no_sender_cannot_ask() {
    let home = Home::new();
    let server = StandIn::start(vec![http(200, &json!({"task":task("SUBMITTED")}))]);
    let both = |args: &[&str]| {
        outcome(
            home.command(server.port, args)
                .env("CODEX_THREAD_ID", "s-22"),
        )
    };
    let result = both(&ASK);
    assert_eq!(result.code, 2);
    assert!(result.stderr.starts_with("error two_senders: "));
    assert!(server.requests().is_empty());
    for (choice, sender) in [("claude", "s-11"), ("codex", "s-22")] {
        assert_eq!(both(&[&ASK[..], &["--from", choice]].concat()).code, 0);
        let body = server.requests().last().unwrap().body.clone();
        assert_eq!(
            body["message"]["metadata"]["urn:rc-troll:sender:v1"]["session"],
            sender
        );
    }
    let result = outcome(
        home.command(server.port, &ASK)
            .env_remove("CLAUDE_CODE_SESSION_ID"),
    );
    assert_eq!(result.code, 1);
    assert!(result.stderr.starts_with("error no_sender: "));
    assert_eq!(server.requests().len(), 2);
}

#[test]
fn wrong_usage_has_its_own_exit_code() {
    let home = Home::new();
    for args in [
        &["ask", "Local/5b77"][..],
        &["ask", "5b77", "text"],
        &["ask", "Local/5b77/3f9a1c20", "text"],
        &["task", "Local/5b77"],
        &["task", "3f9a1c20", "--wait"],
        &["agents", "--from", "robot"],
    ] {
        assert_eq!(home.run(1, args).code, 2, "{args:?}");
    }
}

#[test]
fn queued_task_has_one_address_and_can_be_withdrawn() {
    let mut queued = task("SUBMITTED");
    queued["metadata"] = json!({"queued":true});
    let server = StandIn::start(vec![
        http(200, &json!({"task":queued})),
        http(200, &task("CANCELED")),
    ]);
    let home = Home::new();
    let result = home.run(
        server.port,
        &[
            "ask",
            "--queue-seconds",
            "45",
            "--request-id",
            "repeat",
            "Local/s-22",
            "hi",
        ],
    );
    assert!(
        result.stdout.starts_with("Local/s-22/3f9a1c20 queued"),
        "{} {}",
        result.stdout,
        result.stderr
    );
    let canceled = home.run(server.port, &["task", "Local/s-22/3f9a1c20", "--cancel"]);
    assert_eq!(canceled.stdout, "canceled\n");
    let requests = server.requests();
    assert_eq!(requests[0].body["message"]["messageId"], "repeat");
    assert_eq!(
        requests[0].body["message"]["metadata"]["urn:rc-troll:sender:v1"]["queueSeconds"],
        45
    );
    assert!(
        requests[1]
            .head
            .starts_with("POST /api/a2a/Local/s-22/tasks/3f9a1c20:cancel ")
    );
}

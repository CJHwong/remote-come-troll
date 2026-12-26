//! The part of A2A that the three commands need, over loopback, with the token for agents.
use super::{SessionAddress, TaskAddress};
use rc_troll_usage::http::{Fetch, parse_response};
use serde_json::{Value, json};
use std::{
    io::{self, ErrorKind, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    path::PathBuf,
    time::Duration,
};

const SENDER: &str = "urn:rc-troll:sender:v1";
const TOKEN: &str = "agent.token";
const LOOK: Duration = Duration::from_secs(10);
/// The server checks, pastes and checks again before it answers.
const DELIVERY: Duration = Duration::from_secs(35);
/// The longest reply is 256 KiB, and JSON can write one byte as six.
const MOST_ANSWER: u64 = 8 << 20;

/// Why there is no result. It decides whether a wait goes on, and what an `ask` says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cause {
    /// A clear refusal, or something here that a person must repair.
    Refused,
    /// No server took the request.
    NoServer,
    /// The server has a problem of its own and says that it did not do the work.
    Broken,
    /// The request went out, and nobody knows what became of it.
    NoClearAnswer,
}

#[derive(Debug, PartialEq)]
pub struct Problem {
    pub code: String,
    pub sentence: String,
    pub cause: Cause,
    pub exit: i32,
}

impl Problem {
    pub fn new(code: &str, sentence: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            sentence: sentence.into(),
            cause: Cause::Refused,
            exit: 1,
        }
    }
    pub fn usage(code: &str, sentence: &str) -> Self {
        Self {
            exit: 2,
            ..Self::new(code, sentence)
        }
    }
    fn unreachable(sentence: impl Into<String>) -> Self {
        Self {
            cause: Cause::NoServer,
            ..Self::new("server", sentence)
        }
    }
    fn no_clear_answer(reason: &str) -> Self {
        Self {
            cause: Cause::NoClearAnswer,
            ..Self::new(
                "server",
                format!(
                    "Remote Come Troll gave no clear answer ({reason}). Run the command again."
                ),
            )
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum State {
    Queued,
    Canceled,
    Held,
    #[default]
    Sent,
    Working,
    Waiting,
    Done,
    Failed,
    Rejected,
}

impl State {
    fn read(name: &str) -> Option<Self> {
        Some(match name {
            "TASK_STATE_CANCELED" => Self::Canceled,
            "TASK_STATE_AUTH_REQUIRED" => Self::Held,
            "TASK_STATE_SUBMITTED" => Self::Sent,
            "TASK_STATE_WORKING" => Self::Working,
            "TASK_STATE_INPUT_REQUIRED" => Self::Waiting,
            "TASK_STATE_COMPLETED" => Self::Done,
            "TASK_STATE_FAILED" => Self::Failed,
            "TASK_STATE_REJECTED" => Self::Rejected,
            _ => return None,
        })
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Task {
    pub id: String,
    pub state: State,
    pub code: Option<String>,
    pub mixed: bool,
    pub truncated: bool,
    /// The reply, what the agent said so far, or why the task stands where it stands.
    pub words: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct Agent {
    pub host: String,
    pub session: String,
    pub title: String,
    pub agent: String,
    pub state: String,
    pub folder: String,
}

pub fn is_task_id(text: &str) -> bool {
    text.len() == 8 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn encoded(part: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
    part.bytes()
        .map(|b| {
            if plain(b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn words(parts: &Value) -> String {
    parts
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .collect()
}

fn read_task(value: &Value) -> Option<Task> {
    let status = &value["status"];
    let mut state = State::read(status["state"].as_str()?)?;
    if state == State::Sent && value["metadata"]["queued"] == true {
        state = State::Queued;
    }
    let id = value["id"].as_str().filter(|id| is_task_id(id))?;
    let artifact = &value["artifacts"][0];
    let words = if state == State::Done {
        words(&artifact["parts"])
    } else {
        words(&status["message"]["parts"])
    };
    Some(Task {
        id: id.into(),
        state,
        code: status["message"]["metadata"]["code"]
            .as_str()
            .map(str::to_owned),
        mixed: artifact["metadata"]["mixed"] == true,
        truncated: artifact["metadata"]["truncated"] == true,
        words,
    })
}

/// The refusal of the server in its own words. Without a reason in the body, another program
/// or an older version has answered. The server names a reason for its time limits too: a
/// message that may have arrived comes back as a task, and never as an error.
fn refusal(status: u16, body: &[u8]) -> Problem {
    let body: Value = serde_json::from_slice(body).unwrap_or_default();
    let error = &body["error"];
    let reason = error["details"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|detail| detail["reason"].as_str());
    if status == 401 {
        return Problem::new(
            "token",
            "The server does not accept agent.token. It is an older version, or it uses another state folder. Ask the user to update and restart the app.",
        );
    }
    if let Some(reason) = reason {
        return Problem {
            cause: if status >= 500 {
                Cause::Broken
            } else {
                Cause::Refused
            },
            ..Problem::new(&reason.to_lowercase(), text(&error["message"]))
        };
    }
    if status >= 500 {
        return Problem::no_clear_answer(&format!("HTTP {status}"));
    }
    Problem::new(
        "server",
        format!(
            "The program on the server port answered HTTP {status}. It is an older version of Remote Come Troll or another program. Tell the user."
        ),
    )
}

pub struct Server {
    host: String,
    port: u16,
    token: PathBuf,
}

impl Server {
    pub fn new(config: &rc_troll_config::Config) -> Self {
        Self {
            host: config.server.host.clone(),
            port: config.server.port,
            token: config.agents.state_dir.join(TOKEN),
        }
    }

    pub fn agents(&self) -> Result<Vec<Agent>, Problem> {
        let answer = self.call("GET", "/api/a2a/agents", None)?;
        let rows = answer["agents"]
            .as_array()
            .ok_or_else(|| Problem::no_clear_answer("no list of agents"))?;
        Ok(rows
            .iter()
            .map(|row| Agent {
                host: text(&row["host"]),
                session: text(&row["session"]),
                title: text(&row["title"]),
                agent: text(&row["agent"]),
                state: text(&row["state"]),
                folder: text(&row["folder"]),
            })
            .collect())
    }

    /// Send one message once. If the answer is lost, the text may be in the pane, so nothing
    /// here tries again.
    pub fn ask(
        &self,
        to: &SessionAddress,
        sender: &str,
        request: &str,
        text: &str,
        seconds: u64,
    ) -> Result<Task, Problem> {
        let body = json!({
            "message": {
                "messageId": request,
                "role": "ROLE_USER",
                "parts": [{"text": text}],
                "extensions": [SENDER],
                "metadata": {SENDER: {"session": sender,"queueSeconds":seconds}},
            },
            "configuration": {"returnImmediately": true},
        });
        let path = format!("{}/message:send", agent_path(to));
        self.call("POST", &path, Some(&body))
            .and_then(|answer| {
                read_task(&answer["task"])
                    .ok_or_else(|| Problem::no_clear_answer("no task in the answer"))
            })
            .map_err(|problem| match problem.cause {
                Cause::NoClearAnswer => Problem::new(
                    "unconfirmed",
                    "The message went out, but the server gave no clear answer.",
                ),
                _ => problem,
            })
    }

    pub fn cancel(&self, address: &TaskAddress, sender: &str) -> Result<Task, Problem> {
        let path = format!("{}/tasks/{}:cancel", agent_path(&address.to), address.task);
        let answer = self.call(
            "POST",
            &path,
            Some(&json!({"metadata":{SENDER:{"session":sender}}})),
        )?;
        read_task(&answer).ok_or_else(|| Problem::no_clear_answer("no task in the answer"))
    }
    pub fn task(&self, address: &TaskAddress) -> Result<Task, Problem> {
        let path = format!("{}/tasks/{}", agent_path(&address.to), address.task);
        let answer = self.call("GET", &path, None).map_err(forgotten)?;
        read_task(&answer).ok_or_else(|| Problem::no_clear_answer("no task in the answer"))
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Problem> {
        // Connect first: without a server, a missing token is not what the user must repair.
        let mut stream = self.connect()?;
        let token = self.token()?;
        let limit = if body.is_some() { DELIVERY } else { LOOK };
        let request = self.request(method, path, &token, body);
        stream
            .set_read_timeout(Some(limit))
            .and(stream.set_write_timeout(Some(LOOK)))
            .and_then(|()| stream.write_all(&request))
            .map_err(|error| {
                Problem::unreachable(format!(
                    "Could not send the request: {error}. Run the command again."
                ))
            })?;
        let mut raw = Vec::new();
        stream
            .take(MOST_ANSWER)
            .read_to_end(&mut raw)
            .map_err(|error| Problem::no_clear_answer(&error.to_string()))?;
        match parse_response(&raw) {
            Ok(Fetch::Response { status: 200, body }) => serde_json::from_slice(&body)
                .map_err(|_| Problem::no_clear_answer("the answer is not complete")),
            Ok(Fetch::Response { status, body }) => Err(refusal(status, &body)),
            Ok(Fetch::Refused) => Err(Problem::no_clear_answer("no answer")),
            Err(reason) => Err(Problem::no_clear_answer(&reason)),
        }
    }

    fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn request(&self, method: &str, path: &str, token: &str, body: Option<&Value>) -> Vec<u8> {
        let body = body.map(Value::to_string).unwrap_or_default();
        format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\nA2A-Version: 1.0\r\nA2A-Extensions: {SENDER}\r\nAccept: application/a2a+json, application/json\r\nContent-Type: application/a2a+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.authority(),
            body.len(),
        )
        .into_bytes()
    }

    fn connect(&self) -> Result<TcpStream, Problem> {
        let mut failure = io::Error::from(ErrorKind::AddrNotAvailable);
        let addresses = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|error| no_connection(&error))?;
        for address in addresses.filter(|address| address.ip().is_loopback()) {
            match TcpStream::connect_timeout(&address, LOOK) {
                Ok(stream) => return Ok(stream),
                Err(error) => failure = error,
            }
        }
        Err(no_connection(&failure))
    }

    /// The same checks as for the token of the owner: a private file of this user, no link.
    fn token(&self) -> Result<String, Problem> {
        let token = rc_troll_server::private_file(&self.token).map_err(|error| {
            let sentence = if error.kind() == ErrorKind::NotFound {
                format!(
                    "There is no {}. The server is an older version, or it uses another state folder. Ask the user to update and restart the app.",
                    self.token.display()
                )
            } else {
                format!("{error}. Tell the user.")
            };
            Problem::new("token", sentence)
        })?;
        let token = token.trim();
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Problem::new(
                "token",
                format!("{} is not a token. Tell the user.", self.token.display()),
            ));
        }
        Ok(token.to_owned())
    }
}

fn agent_path(to: &SessionAddress) -> String {
    format!("/api/a2a/{}/{}", encoded(&to.host), encoded(&to.session))
}

/// The server forgets a task after its end. Nobody knows then what became of it.
fn forgotten(problem: Problem) -> Problem {
    if !matches!(problem.code.as_str(), "not_found" | "task_not_found") {
        return problem;
    }
    Problem::new(
        "not_found",
        "The server does not know this task. It forgets a task one hour after its end, or when it restarts after the end, so the outcome is unknown. Do not send the message again before the user has looked at the session.",
    )
}

fn no_connection(error: &io::Error) -> Problem {
    match error.kind() {
        ErrorKind::ConnectionRefused => {
            Problem::unreachable("Remote Come Troll does not run on this Mac. Open the app.")
        }
        ErrorKind::PermissionDenied => Problem::new(
            "sandbox",
            "A sandbox blocks the connection to Remote Come Troll. Tell the user.",
        ),
        _ => Problem::unreachable(format!(
            "Remote Come Troll does not answer on this Mac: {error}. Check the app."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blocked_connection_is_not_a_missing_server() {
        let code = |kind: ErrorKind| no_connection(&kind.into());
        let refused = code(ErrorKind::ConnectionRefused);
        assert_eq!(refused.code, "server");
        assert_eq!(
            refused.sentence,
            "Remote Come Troll does not run on this Mac. Open the app."
        );
        let blocked = code(ErrorKind::PermissionDenied);
        assert_eq!(
            (blocked.code.as_str(), blocked.cause),
            ("sandbox", Cause::Refused)
        );
        assert_eq!(code(ErrorKind::TimedOut).code, "server");
    }

    /// A wait goes on after a problem of the server, and an `ask` must not call a clear
    /// refusal uncertain.
    #[test]
    fn a_refusal_a_broken_server_and_no_answer_differ() {
        let body = json!({"error":{"message":"Why.","details":[{"reason":"TMUX"}]}}).to_string();
        for (status, body, code, cause) in [
            (409, body.as_str(), "tmux", Cause::Refused),
            (502, &body, "tmux", Cause::Broken),
            (504, &body, "tmux", Cause::Broken),
            (504, "", "server", Cause::NoClearAnswer),
            (500, "", "server", Cause::NoClearAnswer),
            (404, "", "server", Cause::Refused),
            (401, &body, "token", Cause::Refused),
        ] {
            let problem = refusal(status, body.as_bytes());
            assert_eq!((problem.code.as_str(), problem.cause), (code, cause));
        }
    }

    #[test]
    fn each_part_of_a_path_is_encoded() {
        let to = SessionAddress {
            host: "Büro 1".into(),
            session: "a?b#c".into(),
        };
        assert_eq!(agent_path(&to), "/api/a2a/B%C3%BCro%201/a%3Fb%23c");
    }

    #[test]
    fn a_task_with_a_strange_state_or_mark_is_no_task() {
        let task = |id: &str, state: &str| read_task(&json!({"id":id,"status":{"state":state}}));
        assert!(task("3f9a1c20", "TASK_STATE_SUBMITTED").is_some());
        assert!(task("3f9a1c20", "TASK_STATE_UNKNOWN").is_none());
        assert!(task("3f9a\n1c2", "TASK_STATE_SUBMITTED").is_none());
    }
}

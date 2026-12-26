//! `rc-troll agents`, `ask` and `task`: one agent asks another one through the server on this
//! Mac. This file reads the arguments and the environment, `client` talks to the server, and
//! `output` writes the words and picks the exit code.
mod client;
mod output;
use clap::{Args, ValueEnum};
use client::{Cause, Problem, Server, State, Task};
use std::{
    env,
    io::{Read, Write},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

/// The server refuses a longer text in any case. This only bounds what is read.
const MOST_INPUT: u64 = 1 << 20;

/// A client with many skills does not name each of them to its model.
const NOTE: &str = "The user lets agent sessions ask each other. If the user wants another session \
    involved, or if one clearly holds what you need, use the skill \
    remote-come-troll:ask-another-agent.";

/// What the model of a new session reads while the switch is on.
pub fn note() -> Option<&'static str> {
    let config = rc_troll_config::Config::load(None);
    config
        .is_ok_and(|config| config.agent_messages.enabled)
        .then_some(NOTE)
}

/// Where the server is. The same options select it for `rc-troll serve` and `doctor`.
#[derive(Args)]
struct Place {
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    port: Option<u16>,
}

/// The session that runs this command. A program cannot name another one here.
#[derive(Args)]
struct Sender {
    /// Which session runs this command, if the environment names more than one.
    #[arg(long, value_enum)]
    from: Option<Program>,
}

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
enum Program {
    Claude,
    Codex,
    Pi,
}

impl Program {
    /// Its name for people.
    fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Pi => "Pi",
        }
    }
    /// Its name after `--from`.
    fn option(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Pi => "pi",
        }
    }
}

#[derive(Args)]
pub struct List {
    #[command(flatten)]
    sender: Sender,
    #[command(flatten)]
    place: Place,
}

#[derive(Args)]
pub struct Ask {
    /// Refuse instead of waiting when the receiver cannot take a message.
    #[arg(long, conflicts_with = "queue_seconds")]
    no_queue: bool,
    /// Maximum time in the queue, in seconds (default 1800).
    #[arg(long,value_parser=clap::value_parser!(u64).range(1..=3600))]
    queue_seconds: Option<u64>,
    /// Reuse the original request ID for a retry.
    #[arg(long)]
    request_id: Option<String>,
    /// The session to ask, from the first column of `rc-troll agents`.
    #[arg(value_name = "HOST/SESSION", value_parser = SessionAddress::read)]
    to: SessionAddress,
    /// The message. `-` reads it from standard input.
    #[arg(allow_hyphen_values = true)]
    text: String,
    #[command(flatten)]
    sender: Sender,
    #[command(flatten)]
    place: Place,
}

#[derive(Args)]
pub struct Follow {
    /// Cancel an undelivered message from this session.
    #[arg(long, conflicts_with = "wait")]
    cancel: bool,
    #[command(flatten)]
    sender: Sender,
    /// The first word that `rc-troll ask` printed.
    #[arg(value_name = "HOST/SESSION/TASK", value_parser = TaskAddress::read)]
    task: TaskAddress,
    /// Return when the task ends or needs a person, or after 9 minutes.
    #[arg(long)]
    wait: bool,
    #[command(flatten)]
    place: Place,
}

#[derive(Clone, Debug, PartialEq)]
struct SessionAddress {
    host: String,
    session: String,
}

impl SessionAddress {
    fn read(text: &str) -> Result<Self, String> {
        match text.split_once('/') {
            Some((host, session))
                if !host.is_empty() && !session.is_empty() && !session.contains('/') =>
            {
                Ok(Self {
                    host: host.into(),
                    session: session.into(),
                })
            }
            _ => Err("use HOST/SESSION, as `rc-troll agents` prints it".into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct TaskAddress {
    to: SessionAddress,
    task: String,
}

impl TaskAddress {
    fn read(text: &str) -> Result<Self, String> {
        let parts = text.rsplit_once('/').and_then(|(to, task)| {
            let to = SessionAddress::read(to).ok()?;
            let task = client::is_task_id(task).then(|| task.to_owned())?;
            Some(Self { to, task })
        });
        parts.ok_or_else(|| "use HOST/SESSION/TASK, as `rc-troll ask` prints it".into())
    }
}

/// How often and how long to look at a task.
struct Pace {
    every: Duration,
    /// Claude Code stops a command after 10 minutes.
    at_most: Duration,
    /// The server may be away for this long, such as during a restart.
    without_server: Duration,
    /// The agent said something and its background work goes on. That can be a server that
    /// never ends, so words that stay the same for this long go to the caller.
    same_words: Duration,
}

const PACE: Pace = Pace {
    every: Duration::from_secs(3),
    at_most: Duration::from_secs(9 * 60),
    without_server: Duration::from_secs(60),
    same_words: Duration::from_secs(2 * 60),
};

pub fn list(options: List) -> i32 {
    let answer = || {
        let sender = sender(options.sender.from, &session_variable)?;
        let agents = server(&options.place)?.agents()?;
        Ok(output::agents(&agents, sender.as_deref()))
    };
    finish(answer())
}

pub fn ask(options: Ask) -> i32 {
    let next = options.place.arguments();
    let answer = || {
        let sender = sender(options.sender.from, &session_variable)?.ok_or_else(no_sender)?;
        let text = message(options.text)?;
        let request = options
            .request_id
            .unwrap_or_else(|| format!("{:032x}", rand::random::<u128>()));
        let seconds = if options.no_queue {
            0
        } else {
            options.queue_seconds.unwrap_or(1800)
        };
        let task = server(&options.place)?.ask(&options.to, &sender, &request, &text, seconds)?;
        Ok(output::asked(&options.to, &task, &next))
    };
    finish(answer())
}

pub fn follow(options: Follow) -> i32 {
    let answer = || {
        let server = server(&options.place)?;
        let read = || server.task(&options.task);
        let task = if options.cancel {
            let sender = sender(options.sender.from, &session_variable)?.ok_or_else(no_sender)?;
            server.cancel(&options.task, &sender)?
        } else if options.wait {
            wait(&PACE, read)?
        } else {
            read()?
        };
        Ok(output::task(&task))
    };
    finish(answer())
}

/// Print the result and give its exit code. A reader that closed the pipe loses the words, so
/// that is an error too.
fn finish(answer: Result<(String, i32), Problem>) -> i32 {
    let (text, code) = match answer {
        Ok(answer) => answer,
        Err(problem) => {
            let codex = session_variable(Program::Codex).is_some();
            eprint!("{}", output::problem(&problem, codex.then(codex_program)));
            return problem.exit;
        }
    };
    let mut stdout = std::io::stdout().lock();
    match stdout.write_all(text.as_bytes()).and(stdout.flush()) {
        Ok(()) => code,
        Err(error) => {
            eprintln!("error output: Could not print the result: {error}.");
            1
        }
    }
}

impl Place {
    /// The options that the next command needs to reach the same server.
    fn arguments(&self) -> Vec<String> {
        let mut words = Vec::new();
        if let Some(path) = &self.config {
            words.extend(["--config".into(), path.display().to_string()]);
        }
        if let Some(port) = self.port {
            words.extend(["--port".into(), port.to_string()]);
        }
        words
    }
}

fn server(place: &Place) -> Result<Server, Problem> {
    rc_troll_config::Config::load_with(place.config.as_deref(), place.port, &[])
        .map(|config| Server::new(&config))
        .map_err(|error| Problem::new("config", format!("{error}. Tell the user.")))
}

fn session_variable(program: Program) -> Option<String> {
    let name = match program {
        Program::Claude => "CLAUDE_CODE_SESSION_ID",
        Program::Codex => "CODEX_THREAD_ID",
        Program::Pi => "PI_SESSION_ID",
    };
    env::var(name).ok().filter(|id| !id.trim().is_empty())
}

/// The session that runs this command. One program can start another one, which inherits its
/// variables, so the environment can name several. Only the caller knows which one it is.
fn sender(
    from: Option<Program>,
    variable: &dyn Fn(Program) -> Option<String>,
) -> Result<Option<String>, Problem> {
    if let Some(program) = from {
        return variable(program).map(Some).ok_or_else(no_sender);
    }
    let programs = Program::value_variants().iter().copied();
    let mut named: Vec<_> = programs
        .filter_map(|program| Some((program, variable(program)?)))
        .collect();
    if named.len() > 1 {
        let programs: Vec<_> = named.iter().map(|(program, _)| *program).collect();
        return Err(several_senders(&programs));
    }
    Ok(named.pop().map(|(_, session)| session))
}

fn several_senders(programs: &[Program]) -> Problem {
    let sessions = programs
        .iter()
        .map(|program| format!("a {} session", program.name()));
    let choices = programs
        .iter()
        .map(|program| format!("`--from {}`", program.option()));
    let (sessions, choices) = (
        listed(sessions.collect(), "and"),
        listed(choices.collect(), "or"),
    );
    Problem::usage(
        "two_senders",
        &format!("The environment names {sessions}. Add {choices} for the one you are."),
    )
}

/// `a, b and c`
fn listed(mut words: Vec<String>, last: &str) -> String {
    let end = words.pop().unwrap_or_default();
    if words.is_empty() {
        return end;
    }
    format!("{} {last} {end}", words.join(", "))
}

fn no_sender() -> Problem {
    Problem::new(
        "no_sender",
        "The environment does not name the session that asks. Run this command from a shell command of Claude Code, Codex or Pi.",
    )
}

fn message(text: String) -> Result<String, Problem> {
    if text != "-" {
        return Ok(text);
    }
    let mut text = String::new();
    std::io::stdin()
        .take(MOST_INPUT + 1)
        .read_to_string(&mut text)
        .map_err(|error| Problem::new("message", format!("Could not read the text: {error}.")))?;
    if text.len() as u64 > MOST_INPUT {
        return Err(Problem::new(
            "too_large",
            "The message is too long. Write it into a file and send the path.",
        ));
    }
    Ok(text)
}

/// What a wait saw last.
struct Watch {
    answered: Instant,
    words: String,
    words_since: Instant,
}

impl Watch {
    fn new(now: Instant) -> Self {
        Self {
            answered: now,
            words: String::new(),
            words_since: now,
        }
    }
    /// Take one result in, and tell whether the caller must have it now.
    fn ends(&mut self, pace: &Pace, result: &Result<Task, Problem>, now: Instant) -> bool {
        let task = match result {
            Ok(task) => task,
            Err(problem) => {
                return problem.cause == Cause::Refused
                    || now - self.answered >= pace.without_server;
            }
        };
        self.answered = now;
        if task.words != self.words {
            self.words.clone_from(&task.words);
            self.words_since = now;
        }
        match task.state {
            State::Queued | State::Sent => false,
            State::Working => !self.words.is_empty() && now - self.words_since >= pace.same_words,
            _ => true,
        }
    }
}

/// Look at a task until it ends, needs a person, or the time is over.
fn wait(pace: &Pace, mut read: impl FnMut() -> Result<Task, Problem>) -> Result<Task, Problem> {
    let started = Instant::now();
    let mut watch = Watch::new(started);
    loop {
        let result = read();
        let now = Instant::now();
        if watch.ends(pace, &result, now) || now - started + pace.every > pace.at_most {
            return result;
        }
        thread::sleep(pace.every);
    }
}

/// The first `rc-troll` in PATH. Codex compares this path with the one it finds, so it must
/// stay as it is, with no link resolved.
fn codex_program() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let runs = |path: &PathBuf| {
        path.metadata()
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    env::split_paths(&env::var_os("PATH")?)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join("rc-troll"))
        .find(runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(state: State) -> Result<Task, Problem> {
        Ok(Task {
            id: "3f9a1c20".into(),
            state,
            ..Task::default()
        })
    }

    fn lost() -> Result<Task, Problem> {
        Err(Problem {
            cause: Cause::NoServer,
            ..Problem::new("server", "It does not run.")
        })
    }

    fn says(words: &str) -> Result<Task, Problem> {
        task(State::Working).map(|task| Task {
            words: words.into(),
            ..task
        })
    }

    const FAST: Pace = Pace {
        every: Duration::from_millis(5),
        at_most: Duration::from_millis(1000),
        ..PACE
    };

    /// Give the result for each look, counted from 1.
    fn waited(
        result: impl Fn(usize) -> Result<Task, Problem>,
    ) -> (Result<Task, Problem>, usize, Duration) {
        let started = Instant::now();
        let mut looks = 0;
        let result = wait(&FAST, || {
            looks += 1;
            result(looks)
        });
        (result, looks, started.elapsed())
    }

    /// The second at which a wait gives its result to the caller. `result` tells what each look
    /// sees. The time is not real, so a slow machine changes nothing.
    fn ends_at(result: impl Fn(u64) -> Result<Task, Problem>) -> Option<u64> {
        let start = Instant::now();
        let mut watch = Watch::new(start);
        let mut looks = (0..PACE.at_most.as_secs()).step_by(PACE.every.as_secs() as usize);
        looks.find(|second| {
            let now = start + Duration::from_secs(*second);
            watch.ends(&PACE, &result(*second), now)
        })
    }

    #[test]
    fn a_wait_ends_with_the_task_or_when_a_person_is_needed() {
        for last in [
            State::Done,
            State::Held,
            State::Waiting,
            State::Failed,
            State::Rejected,
        ] {
            let (result, looks, _) = waited(|look| match look {
                1 => task(State::Sent),
                2 => task(State::Working),
                _ => task(last),
            });
            assert_eq!((result.unwrap().state, looks), (last, 3));
        }
    }

    #[test]
    fn a_wait_stops_at_its_limit_and_shows_the_last_state() {
        let (result, looks, took) = waited(|_| task(State::Working));
        assert_eq!(result.unwrap().state, State::Working);
        assert!(looks > 2, "{looks}");
        assert!(took >= FAST.at_most - 2 * FAST.every, "{took:?}");
        assert!(PACE.at_most + PACE.every < Duration::from_secs(10 * 60));
    }

    /// A development server in the background can keep a turn open for hours.
    #[test]
    fn a_wait_gives_up_early_only_when_the_words_stay_the_same() {
        assert_eq!(ends_at(|_| says("The server runs.")), Some(120));
        assert_eq!(ends_at(|_| says("")), None);
        assert_eq!(ends_at(|second| says(&format!("Step {second}"))), None);
        let slow = |second| says(&format!("Step {}", second / 117));
        assert_eq!(ends_at(slow), None);
    }

    #[test]
    fn a_wait_survives_a_restart_of_the_server_but_not_a_refusal() {
        let two_restarts = |second| match second {
            3..60 | 63..120 => lost(),
            150.. => task(State::Done),
            _ => task(State::Working),
        };
        assert_eq!(ends_at(two_restarts), Some(150));
        assert_eq!(ends_at(|_| lost()), Some(60));
        let refused = |second| match second {
            0 => task(State::Working),
            _ => Err(Problem::new("not_found", "Unknown.")),
        };
        assert_eq!(ends_at(refused), Some(3));
    }

    #[test]
    fn the_sender_comes_from_the_environment_and_two_need_a_choice() {
        use Program::{Claude, Codex, Pi};
        let pick = |from, claude: Option<&str>, codex: Option<&str>| {
            let variable = |program| match program {
                Claude => claude.map(str::to_owned),
                Codex => codex.map(str::to_owned),
                Pi => None,
            };
            sender(from, &variable).map_err(|problem| (problem.code, problem.exit))
        };
        let found = |id: &str| Ok(Some(id.to_owned()));
        let refused = |code: &str, exit| Err((code.to_owned(), exit));
        assert_eq!(pick(None, Some("a"), None), found("a"));
        assert_eq!(pick(None, None, Some("b")), found("b"));
        assert_eq!(pick(None, None, None), Ok(None));
        assert_eq!(pick(None, Some("a"), Some("b")), refused("two_senders", 2));
        assert_eq!(pick(Some(Claude), Some("a"), Some("b")), found("a"));
        assert_eq!(pick(Some(Codex), Some("a"), Some("b")), found("b"));
        assert_eq!(pick(Some(Codex), Some("a"), None), refused("no_sender", 1));
        assert_eq!(pick(Some(Claude), None, Some("b")), refused("no_sender", 1));
    }

    /// Claude Code can start Pi, and Pi inherits its variables.
    #[test]
    fn pi_names_its_own_session_and_the_error_names_every_choice() {
        use Program::{Claude, Codex, Pi};
        let with = |programs: &'static [Program]| {
            move |program: Program| {
                let named = programs.contains(&program);
                named.then(|| program.option().to_owned())
            }
        };
        let id = |from, programs| sender(from, &with(programs)).unwrap();
        assert_eq!(id(None, &[Pi]).as_deref(), Some("pi"));
        assert_eq!(id(Some(Pi), &[Claude, Codex, Pi]).as_deref(), Some("pi"));
        assert_eq!(id(Some(Claude), &[Claude, Pi]).as_deref(), Some("claude"));
        let error = |from, programs| sender(from, &with(programs)).unwrap_err();
        assert_eq!(error(Some(Pi), &[Claude]).code, "no_sender");
        let two = error(None, &[Claude, Pi]);
        assert_eq!((two.code.as_str(), two.exit), ("two_senders", 2));
        assert_eq!(
            two.sentence,
            "The environment names a Claude Code session and a Pi session. Add `--from claude` or `--from pi` for the one you are."
        );
        assert_eq!(
            error(None, &[Claude, Codex, Pi]).sentence,
            "The environment names a Claude Code session, a Codex session and a Pi session. Add `--from claude`, `--from codex` or `--from pi` for the one you are."
        );
    }

    #[test]
    fn an_address_is_complete_or_wrong() {
        let to = SessionAddress::read("Build Mac/5b77-x").unwrap();
        assert_eq!(
            (to.host.as_str(), to.session.as_str()),
            ("Build Mac", "5b77-x")
        );
        for wrong in ["", "Local", "Local/", "/5b77", "Local/5b77/3f9a1c20"] {
            assert!(SessionAddress::read(wrong).is_err(), "{wrong}");
        }
        let task = TaskAddress::read("Local/5b77/3f9a1c20").unwrap();
        assert_eq!(
            (task.to.session.as_str(), task.task.as_str()),
            ("5b77", "3f9a1c20")
        );
        for wrong in [
            "3f9a1c20",
            "Local/3f9a1c20",
            "Local/5b77/3F9A1C20",
            "Local/5b77/3f9a",
        ] {
            assert!(TaskAddress::read(wrong).is_err(), "{wrong}");
        }
    }
}

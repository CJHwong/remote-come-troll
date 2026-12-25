//! A console with one session on a scripted terminal, and a log of what was done to it.
use super::boundaries::{
    Activity, AgentGateway, Answering, ClockGateway, QuestionGateway, Readiness, Session,
    SessionGateway, TerminalGateway,
};
use crate::l1_entities::{
    dialog::{Dialog, Row},
    failure::{Failure, Kind},
    input_box::{Draft, View},
    message::Input,
    question::{Choice, Open, Question},
    rights::Rights,
    safety::Safety,
};
use std::{
    pin::{Pin, pin},
    sync::{Arc, LazyLock, Mutex},
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

/// Every stand-in answers at once, except at the step where it is stuck.
pub fn poll_once<Work: Future>(work: Pin<&mut Work>) -> Option<Work::Output> {
    match work.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => Some(result),
        Poll::Pending => None,
    }
}
pub fn run<Work: Future>(work: Work) -> Work::Output {
    poll_once(pin!(work)).expect("a stand-in waits only inside `within`")
}

static MARKERS: LazyLock<[String; 1]> = LazyLock::new(|| ["Do you want".into()]);
pub fn safety(refuse_on_prompt: bool) -> Safety<'static> {
    Safety {
        refuse_on_prompt,
        prompt_markers: &*MARKERS,
        max_message_bytes: 100,
    }
}

pub struct Robot {
    readiness: Readiness,
    answering: Answering,
}
/// It reports what it waits for, and it opens a row for an own answer.
pub static ROBOT: Robot = Robot {
    readiness: Readiness::LiveStatus,
    answering: Answering::OwnRow,
};
/// Its thread must be confirmed, and it takes an own answer as a note.
pub static THREADED: Robot = Robot {
    readiness: Readiness::ConfirmedThread,
    answering: Answering::Note,
};
impl AgentGateway for Robot {
    fn name(&self) -> &'static str {
        "Robot"
    }
    /// A screen with rows is a dialog. The page with `Send` in its first row ends a set.
    fn dialog(&self, screen: &str) -> Option<Dialog> {
        let rows: Vec<Row> = screen.lines().filter_map(row).collect();
        (!rows.is_empty()).then(|| Dialog {
            own_answer: "Other",
            submit: Some("Send"),
            place: None,
            text: screen.into(),
            rows,
            on_next: screen.lines().any(|line| line == "> Next"),
        })
    }
    fn answering(&self) -> Answering {
        self.answering
    }
    fn refuses(&self, text: &str) -> Option<Failure> {
        text.starts_with('/')
            .then(|| Failure::new(Kind::Conflict, "terminal_command", "a command"))
    }
    fn refuses_paste(&self, text: &str) -> Option<Failure> {
        self.refuses(text)
    }
    fn readiness(&self) -> Readiness {
        self.readiness
    }
    /// The last row is the input box: `> ` and the draft.
    fn draft(&self, view: &View) -> Draft {
        match view.rows.last().and_then(|row| row.strip_prefix("> ")) {
            Some("") => Draft::Empty,
            Some(_) => Draft::Text,
            None => Draft::Unreadable,
        }
    }
    fn shown_rights(&self, view: &View) -> Option<Rights> {
        let mode = view.rows.iter().find_map(|row| row.strip_prefix("mode "))?;
        Some(match mode {
            "full" => Rights::Full,
            other => Rights::Limited(other.into()),
        })
    }
}

/// One row of a dialog, such as `> 2. [x] Blue`. The `>` is the focus.
fn row(line: &str) -> Option<Row> {
    let (number, text) = line.trim_start_matches(['>', ' ']).split_once(". ")?;
    let (ticked, label) = match text.split_at_checked(4) {
        Some(("[x] ", label)) => (Some(true), label),
        Some(("[ ] ", label)) => (Some(false), label),
        _ => (None, text),
    };
    Some(Row {
        number: number.parse().ok()?,
        focused: line.starts_with('>'),
        ticked,
        label: label.into(),
    })
}

/// How the robot shows the question that a console has by default.
pub const ASK: &str = "Which one?\n> 1. Red\n  2. Blue\n  3. Other";

pub fn question(text: &str, many: bool, choices: &[&str]) -> Question {
    let choice = |label: &&str| Choice {
        label: (*label).into(),
        description: String::new(),
    };
    Question {
        text: text.into(),
        header: String::new(),
        many,
        choices: choices.iter().map(choice).collect(),
    }
}

type Log = Arc<Mutex<Vec<String>>>;

/// The pane stays locked until this is dropped.
pub struct Held(Log);
impl Drop for Held {
    fn drop(&mut self) {
        self.0.lock().unwrap().push("unlock".into());
    }
}

pub struct Console {
    pub agent: Option<&'static Robot>,
    /// The events belong to the thread in the pane.
    pub confirmed: bool,
    pub needs_input: bool,
    /// The dialog the client reports, or an error when it does not answer.
    pub dialog: Result<Option<&'static str>, &'static str>,
    pub offline: bool,
    pub host: &'static str,
    pub pane: &'static str,
    /// What the pane shows: the first now, and one more after each write or key. The last
    /// one stays. A look at `gone` fails.
    pub screens: Vec<&'static str>,
    /// The step that never ends, such as `look` or `press 2`.
    pub stuck: &'static str,
    /// The step that fails.
    pub broken: &'static str,
    /// What the agent asks, under the id `q1`.
    pub questions: Vec<Question>,
    /// The transcript drops the question when a key arrives.
    pub records: bool,
    pub log: Log,
    pub clock: Mutex<Instant>,
}
impl Default for Console {
    fn default() -> Self {
        Self {
            agent: Some(&ROBOT),
            confirmed: true,
            needs_input: false,
            dialog: Ok(None),
            offline: false,
            host: "Local",
            pane: "%1",
            screens: vec!["ready"],
            stuck: "",
            broken: "",
            questions: vec![question("Which one?", false, &["Red", "Blue"])],
            records: true,
            log: Log::default(),
            clock: Mutex::new(Instant::now()),
        }
    }
}
impl Console {
    fn note(&self, step: impl Into<String>) {
        self.log.lock().unwrap().push(step.into());
    }
    /// Note a step on the terminal, which may be the one that hangs or fails.
    async fn step(&self, step: impl Into<String> + Send) -> Result<(), Failure> {
        let step = step.into();
        let (stuck, broken) = (step == self.stuck, step == self.broken);
        self.note(step);
        if stuck {
            std::future::pending::<()>().await;
        }
        if broken { Err(gone()) } else { Ok(()) }
    }
    pub fn steps(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
    /// The steps that change the terminal.
    pub fn writes(&self) -> Vec<String> {
        let kinds = ["write ", "type ", "paste ", "press "];
        let mut steps = self.steps();
        steps.retain(|step| kinds.iter().any(|kind| step.starts_with(kind)));
        steps
    }
}
fn gone() -> Failure {
    Failure::new(Kind::Broken, "tmux", "the pane is gone")
}

impl SessionGateway for Console {
    type Row = ();
    async fn find(&self, id: &str, _host: Option<&str>) -> Result<Session<()>, Failure> {
        self.note("find");
        Ok(Session {
            id: id.into(),
            title: "Fix login".into(),
            folder: "/work".into(),
            activity: Activity::Idle,
            host: self.host.into(),
            pane: self.pane.into(),
            offline: self.offline,
            needs_input: self.needs_input,
            agent: self.agent.map(|agent| agent as &dyn AgentGateway),
            row: (),
        })
    }
    async fn find_now(&self, id: &str, host: &str) -> Result<Session<()>, Failure> {
        self.find(id, Some(host)).await
    }
    async fn list(&self) -> Vec<Session<()>> {
        self.find("s1", None).await.into_iter().collect()
    }
    async fn confirms_thread(&self, _session: &Session<()>) -> bool {
        self.note("thread");
        self.confirmed
    }
    async fn open_dialog(&self, _session: &Session<()>) -> Result<Option<String>, String> {
        self.note("status");
        let dialog = self.dialog.map_err(String::from)?;
        Ok(dialog.map(String::from))
    }
}
impl TerminalGateway for Console {
    type Terminal = ();
    type Guard = Held;
    type Image = ();
    fn terminal(&self, _session: &Session<()>) -> Result<(), Failure> {
        Ok(())
    }
    async fn lock(&self, _session: &Session<()>) -> Held {
        self.note("lock");
        Held(self.log.clone())
    }
    async fn verify_owner(&self, _terminal: &()) -> Result<(), Failure> {
        let owned = self.step("owner").await;
        owned.map_err(|_| Failure::stale("another program has the pane"))
    }
    async fn look(&self, _terminal: &()) -> Result<String, Failure> {
        self.step("look").await?;
        let shown = self.writes().len().min(self.screens.len() - 1);
        match self.screens[shown] {
            "gone" => Err(gone()),
            screen => Ok(screen.into()),
        }
    }
    async fn look_in_color(&self, terminal: &()) -> Result<String, Failure> {
        self.look(terminal).await
    }
    async fn verified_look(&self, terminal: &()) -> Result<String, Failure> {
        self.verify_owner(terminal).await?;
        self.look(terminal).await
    }
    async fn view(&self, terminal: &()) -> Result<View, Failure> {
        let screen = self.look(terminal).await?;
        Ok(View {
            rows: screen.lines().map(String::from).collect(),
            cursor: (0, 0),
            scrolled: false,
        })
    }
    async fn write(&self, _terminal: &(), text: &str, input: Input) -> Result<(), Failure> {
        let kind = match input {
            Input::Message => "write",
            Input::Typed => "type",
            Input::Pasted => "paste",
        };
        self.step(format!("{kind} {text}")).await
    }
    async fn press(&self, _terminal: &(), key: &str) -> Result<(), String> {
        let pressed = self.step(format!("press {key}")).await;
        pressed.map_err(|error| error.message)
    }
    async fn store_image(&self, _terminal: &(), _image: ()) -> Result<String, Failure> {
        self.note("store");
        Ok("/image.png".into())
    }
}
impl ClockGateway for Console {
    fn now(&self) -> Instant {
        *self.clock.lock().unwrap()
    }
    async fn sleep(&self, time: Duration) {
        *self.clock.lock().unwrap() += time;
    }
    async fn within<Work>(&self, _limit: Duration, work: Work) -> Option<Work::Output>
    where
        Work: Future + Send,
        Work::Output: Send,
    {
        poll_once(pin!(work))
    }
}
impl QuestionGateway<()> for Console {
    async fn question(&self, session: &Session<()>) -> Result<Option<Open>, Failure> {
        let recorded = self.records && !self.writes().is_empty();
        // As on the server, nobody can read the transcript of an unknown agent.
        if session.agent.is_none() || recorded {
            return Ok(None);
        }
        Ok(Some(Open {
            id: "q1".into(),
            questions: self.questions.clone(),
        }))
    }
}

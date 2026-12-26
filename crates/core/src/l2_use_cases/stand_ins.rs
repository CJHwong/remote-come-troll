//! A console with one session on a scripted terminal, and a log of what was done to it.
use super::boundaries::{
    Activity, AgentGateway, Answering, ClockGateway, ConversationGateway, Look, QuestionGateway,
    Readiness, Seen, Session, SessionGateway, Standing, TerminalGateway,
};
use crate::l1_entities::{
    dialog::{Dialog, Row},
    envelope::TaskId,
    failure::{Failure, Kind},
    input_box::{Draft, View},
    message::Input,
    question::{Choice, Open, Question},
    rights::Rights,
    safety::Safety,
    turns::Turns,
};
use std::{
    pin::{Pin, pin},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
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
    fn after_image(&self) -> &'static str {
        "+"
    }
    fn opens_files(&self, text: &str) -> bool {
        text.contains(" @")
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
    fn shows_menu(&self, view: &View) -> bool {
        view.rows.iter().any(|row| row == "menu")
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

/// The session that sends a message to another one.
pub const ASKER: &str = "a1";
const ASKER_PANE: &str = "%9";

pub struct Console {
    /// What the list says about a session, and what a look at the machine says.
    pub activity: Activity,
    pub activity_now: Option<Activity>,
    /// Sessions that no list has any more.
    pub gone: Vec<&'static str>,
    /// Sessions that the list does not have yet. A look at the machine finds them.
    pub fresh: Vec<&'static str>,
    /// A look at the machine fails.
    pub blind: bool,
    pub asker_screen: &'static str,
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
    /// Somebody looks at older rows of the pane.
    pub scrolled: bool,
    /// Somebody pressed Ctrl+Z, and the shell reads the pane.
    pub stopped: bool,
    /// What somebody else did while this one waited for the pane.
    pub meanwhile: Option<Box<dyn Fn() + Send + Sync>>,
    /// How the step begins that never ends, such as `look` or `press 2`.
    pub stuck: &'static str,
    /// How the step begins that fails.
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
            activity: Activity::Idle,
            activity_now: None,
            gone: vec![],
            fresh: vec![],
            blind: false,
            asker_screen: "mode full\n> ",
            agent: Some(&ROBOT),
            confirmed: true,
            needs_input: false,
            dialog: Ok(None),
            offline: false,
            host: "Local",
            pane: "%1",
            screens: vec!["ready"],
            scrolled: false,
            stopped: false,
            meanwhile: None,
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
        let begins = |name: &str| !name.is_empty() && step.starts_with(name);
        let (stuck, broken) = (begins(self.stuck), begins(self.broken));
        self.note(step);
        if stuck {
            std::future::pending::<()>().await;
        }
        if broken { Err(gone()) } else { Ok(()) }
    }
    pub fn steps(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
    /// `ASKER` is the session that sends messages to the others. It has a pane of its own.
    fn session(&self, id: &str, activity: Activity) -> Result<Session<()>, Failure> {
        let asks = id == ASKER;
        if self.gone.contains(&id) {
            return Err(Failure::stale("this session is no longer live"));
        }
        Ok(Session {
            id: id.into(),
            title: if asks { "Plan" } else { "Fix login" }.into(),
            folder: "/work".into(),
            activity: if asks { Activity::Busy } else { activity },
            host: self.host.into(),
            pane: if asks { ASKER_PANE } else { self.pane }.into(),
            offline: self.offline && !asks,
            needs_input: self.needs_input,
            agent: self.agent.map(|agent| agent as &dyn AgentGateway),
            row: (),
        })
    }
    fn screen(&self, pane: &str) -> Result<String, Failure> {
        if pane == ASKER_PANE {
            return Ok(self.asker_screen.into());
        }
        let shown = self.writes().len().min(self.screens.len() - 1);
        match self.screens[shown] {
            "gone" => Err(gone()),
            screen => Ok(screen.into()),
        }
    }
    fn shown(&self, screen: &str) -> View {
        View {
            rows: screen.lines().map(String::from).collect(),
            cursor: (0, 0),
            scrolled: self.scrolled,
        }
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
        if self.fresh.contains(&id) {
            return Err(Failure::stale("this session is no longer live"));
        }
        self.session(id, self.activity)
    }
    async fn find_now(&self, id: &str, _host: &str) -> Result<Option<Session<()>>, Failure> {
        self.note("find now");
        if self.blind {
            return Err(Failure::new(Kind::Broken, "scan", "tmux does not answer"));
        }
        let activity = self.activity_now.unwrap_or(self.activity);
        Ok(self.session(id, activity).ok())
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
    /// The name of the pane.
    type Terminal = &'static str;
    type Guard = Held;
    type Image = ();
    fn terminal(&self, session: &Session<()>) -> Result<&'static str, Failure> {
        Ok(match session.id.as_str() {
            ASKER => ASKER_PANE,
            _ => self.pane,
        })
    }
    async fn lock(&self, _session: &Session<()>) -> Held {
        self.note("lock");
        if let Some(meanwhile) = &self.meanwhile {
            meanwhile();
        }
        Held(self.log.clone())
    }
    async fn verify_owner(&self, _terminal: &&'static str) -> Result<(), Failure> {
        let owned = self.step("owner").await;
        owned.map_err(|_| Failure::stale("another program has the pane"))
    }
    async fn verify_reader(&self, terminal: &&'static str) -> Result<(), Failure> {
        self.verify_owner(terminal).await?;
        if !self.stopped {
            return Ok(());
        }
        let message = "the shell reads the pane";
        Err(Failure::new(Kind::Conflict, "permission_prompt", message))
    }
    async fn look(&self, terminal: &&'static str) -> Result<String, Failure> {
        self.step("look").await?;
        self.screen(terminal)
    }
    async fn look_in_color(&self, terminal: &&'static str) -> Result<String, Failure> {
        self.look(terminal).await
    }
    async fn verified_look(&self, terminal: &&'static str) -> Result<Look, Failure> {
        self.verify_reader(terminal).await?;
        let text = self.look(terminal).await?;
        Ok(Look {
            view: self.shown(&text),
            text,
        })
    }
    async fn view(&self, terminal: &&'static str) -> Result<View, Failure> {
        self.step(format!("view {terminal}")).await?;
        Ok(self.shown(&self.screen(terminal)?))
    }
    async fn write(
        &self,
        _terminal: &&'static str,
        text: &str,
        input: Input,
    ) -> Result<(), Failure> {
        let kind = match input {
            Input::Message => "write",
            Input::Typed => "type",
            Input::Pasted => "paste",
        };
        self.step(format!("{kind} {text}")).await
    }
    async fn press(&self, _terminal: &&'static str, key: &str) -> Result<(), String> {
        let pressed = self.step(format!("press {key}")).await;
        pressed.map_err(|error| error.message)
    }
    async fn store_image(&self, _terminal: &&'static str, _image: ()) -> Result<String, Failure> {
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

/// What the transcripts of the two sessions hold.
pub struct Transcripts {
    pub asker: Standing,
    /// The list has the asker without its transcript. Only a second look finds it.
    pub late: AtomicBool,
    pub turns: Mutex<Turns>,
    /// How long the transcript of the receiver has not grown.
    pub quiet: Duration,
    /// The session with a transcript that nobody can read.
    pub unreadable: &'static str,
}
impl Default for Transcripts {
    fn default() -> Self {
        Self {
            asker: Standing {
                step: 0,
                rights: Rights::Full,
            },
            late: AtomicBool::new(false),
            turns: Mutex::default(),
            quiet: Duration::ZERO,
            unreadable: "",
        }
    }
}
impl Transcripts {
    fn readable(&self, session: &Session<()>) -> Result<(), Failure> {
        if session.id == self.unreadable {
            return Err(untold());
        }
        Ok(())
    }
}
fn untold() -> Failure {
    Failure::new(Kind::Broken, "transcript", "no transcript")
}
impl ConversationGateway<()> for Transcripts {
    async fn standing(&self, session: &Session<()>) -> Result<Standing, Failure> {
        self.readable(session)?;
        if session.id == ASKER {
            let late = self.late.swap(false, Ordering::Relaxed);
            return if late {
                Err(untold())
            } else {
                Ok(self.asker.clone())
            };
        }
        let turns = self.turns.lock().unwrap();
        Ok(Standing {
            step: turns.step(),
            rights: turns.rights.clone(),
        })
    }
    async fn seen(&self, session: &Session<()>, task: &TaskId) -> Result<Seen, Failure> {
        self.readable(session)?;
        Ok(Seen {
            course: self.turns.lock().unwrap().find(task).cloned(),
            quiet: self.quiet,
        })
    }
}

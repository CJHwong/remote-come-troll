//! The file with the open messages between agents, so that a restart does not lose them. It
//! holds their text, so only this user can read it. A message leaves the file when it ends.
use crate::{auth::atomic_write, discovery::Session};
use rc_troll_core::{
    l1_entities::{
        envelope::TaskId,
        rights::{Rights, hold_reason},
        task::{Party, State, Task},
    },
    l2_use_cases::{
        boundaries::{OpenTask, TaskGateway},
        tasks::Tasks,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const FILE: &str = "agent-messages.json";
const LOCK: &str = ".agent-messages.lock";
const VERSION: u32 = 1;
/// The longest time that a sender can ask for. A clock that jumped must not make it longer.
const LONGEST_QUEUE: Duration = Duration::from_secs(60 * 60);

#[derive(Serialize, Deserialize)]
struct Document {
    version: u32,
    messages: Vec<Message>,
}

#[derive(Serialize, Deserialize)]
struct Message {
    id: String,
    request: String,
    pane: String,
    from: Side,
    to: Side,
    step: u8,
    text: String,
    state: Progress,
    made: u64,
}

/// Times are milliseconds since 1970, because the clock of a process ends with it.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Progress {
    Queued { until: u64 },
    Held { since: u64 },
    Sent,
}

#[derive(Serialize, Deserialize)]
struct Side {
    host: String,
    session: String,
    title: String,
    agent: String,
    rights: Mode,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Full,
    Limited(String),
    Unknown,
}

/// One moment on both clocks.
struct Clocks {
    process: Instant,
    wall: Duration,
}
impl Clocks {
    fn now() -> Self {
        let wall = SystemTime::now().duration_since(UNIX_EPOCH);
        Self {
            process: Instant::now(),
            wall: wall.unwrap_or_default(),
        }
    }
    fn written(&self, at: Instant) -> u64 {
        let ahead = at.saturating_duration_since(self.process);
        let behind = self.process.saturating_duration_since(at);
        (self.wall + ahead).saturating_sub(behind).as_millis() as u64
    }
    fn read(&self, at: u64) -> Instant {
        let at = Duration::from_millis(at);
        let ahead = at.saturating_sub(self.wall).min(LONGEST_QUEUE);
        let behind = self.wall.saturating_sub(at);
        // Not every clock can go back to a time before the machine started.
        let past = self.process.checked_sub(behind);
        past.unwrap_or(self.process) + ahead
    }
}

impl From<&Party> for Side {
    fn from(party: &Party) -> Self {
        Self {
            host: party.host.clone(),
            session: party.session.clone(),
            title: party.title.clone(),
            agent: party.agent.clone(),
            rights: match &party.rights {
                Rights::Full => Mode::Full,
                Rights::Limited(mode) => Mode::Limited(mode.clone()),
                Rights::Unknown => Mode::Unknown,
            },
        }
    }
}
impl From<Side> for Party {
    fn from(side: Side) -> Self {
        Self {
            host: side.host,
            session: side.session,
            title: side.title,
            agent: side.agent,
            rights: match side.rights {
                Mode::Full => Rights::Full,
                Mode::Limited(mode) => Rights::Limited(mode),
                Mode::Unknown => Rights::Unknown,
            },
        }
    }
}

impl Message {
    fn of(open: &OpenTask, clocks: &Clocks) -> Self {
        let task = &open.task;
        Self {
            id: task.id.as_str().into(),
            request: open.request.clone(),
            pane: open.pane.clone(),
            from: (&task.from).into(),
            to: (&task.to).into(),
            step: task.step,
            text: task.text.clone(),
            state: match task.state {
                State::Queued(until) => Progress::Queued {
                    until: clocks.written(until),
                },
                State::Held(_) => Progress::Held {
                    since: clocks.written(task.changed),
                },
                _ => Progress::Sent,
            },
            made: clocks.written(task.made),
        }
    }
    /// Nothing for a message that this version cannot understand.
    fn open(self, clocks: &Clocks) -> Option<OpenTask> {
        let (from, to): (Party, Party) = (self.from.into(), self.to.into());
        let (state, changed) = match self.state {
            Progress::Queued { until } => (State::Queued(clocks.read(until)), clocks.process),
            Progress::Held { since } => {
                // The same rule gives the same reason. A message without a reason never waited.
                let same_agent = from.agent == to.agent;
                let reason = hold_reason(&from.rights, &to.rights, same_agent, true)?;
                (State::Held(reason), clocks.read(since))
            }
            // The transcript gets its time again to show the message.
            Progress::Sent => (State::Sent, clocks.process),
        };
        Some(OpenTask {
            task: Task {
                id: TaskId::read(&self.id)?,
                from,
                to,
                step: self.step,
                text: self.text,
                state,
                mixed: false,
                made: clocks.read(self.made),
                changed,
            },
            request: self.request,
            pane: self.pane,
        })
    }
}

/// The messages of the last server, and the place for the new ones. A server without the file
/// works, but its messages end with it.
pub fn restore(state_dir: &Path) -> Tasks<Session> {
    match OpenTasks::open(state_dir) {
        Ok(file) => {
            let open = file.load();
            Tasks::restored(Box::new(file), open)
        }
        Err(error) => {
            tracing::warn!(%error, "a restart will lose the messages between agents");
            Tasks::default()
        }
    }
}

struct OpenTasks {
    path: PathBuf,
    /// Two servers with one list would both deliver its messages.
    lock: fs::File,
}
impl Drop for OpenTasks {
    /// A child process holds a copy of each open file until it executes. To close this file is
    /// then not enough: the next server could find the list locked.
    fn drop(&mut self) {
        if let Err(error) = self.lock.unlock() {
            tracing::warn!(%error, "could not unlock the messages between agents");
        }
    }
}
impl OpenTasks {
    fn open(state_dir: &Path) -> io::Result<Self> {
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(state_dir.join(LOCK))?;
        lock.try_lock().map_err(|error| match error {
            fs::TryLockError::WouldBlock => {
                io::Error::other("another server uses this state folder")
            }
            fs::TryLockError::Error(error) => error,
        })?;
        Ok(Self {
            path: state_dir.join(FILE),
            lock,
        })
    }
    /// A file that nobody can read must not stop the server.
    fn load(&self) -> Vec<OpenTask> {
        self.read().unwrap_or_else(|error| {
            tracing::warn!(%error, "could not read the open messages between agents");
            Vec::new()
        })
    }
    fn read(&self) -> io::Result<Vec<OpenTask>> {
        let text = match fs::read(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            text => text?,
        };
        let document: Document = serde_json::from_slice(&text)?;
        if document.version != VERSION {
            return Err(io::Error::other("the file has another version"));
        }
        let clocks = Clocks::now();
        let messages = document.messages.into_iter();
        Ok(messages
            .filter_map(|message| message.open(&clocks))
            .collect())
    }
    fn write(&self, open: &[OpenTask]) -> io::Result<()> {
        if open.is_empty() {
            return self.remove();
        }
        let clocks = Clocks::now();
        let messages = open.iter().map(|open| Message::of(open, &clocks));
        let document = Document {
            version: VERSION,
            messages: messages.collect(),
        };
        atomic_write(&self.path, &serde_json::to_vec(&document)?)
    }
    fn remove(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}
impl TaskGateway for OpenTasks {
    /// An old list is worse than none: a message in it could arrive a second time.
    fn save(&self, open: &[OpenTask]) {
        let Err(error) = self.write(open) else {
            return;
        };
        tracing::warn!(%error, "could not save the open messages, so a restart will lose them");
        if let Err(error) = self.remove() {
            tracing::error!(%error, "could not remove the old list of open messages");
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::terminal::messages::tests::task;
    use std::os::unix::fs::PermissionsExt;

    fn open(state: State, rights: Rights) -> OpenTask {
        let mut task = task(state);
        task.from.rights = rights;
        OpenTask {
            task,
            request: "r1".into(),
            pane: "%7".into(),
        }
    }
    /// What a server that ended left behind.
    pub(crate) fn write(state_dir: &Path, tasks: &[Task]) {
        let open = |task: &Task| OpenTask {
            task: task.clone(),
            request: "r1".into(),
            pane: "%7".into(),
        };
        let open: Vec<_> = tasks.iter().map(open).collect();
        OpenTasks::open(state_dir).unwrap().save(&open);
    }
    /// Milliseconds get lost on the way.
    fn close(one: Instant, other: Instant) -> bool {
        let apart = one.max(other) - one.min(other);
        apart < Duration::from_secs(1)
    }

    #[test]
    fn the_open_messages_come_back_as_they_were() {
        let folder = tempfile::tempdir().unwrap();
        let file = OpenTasks::open(folder.path()).unwrap();
        assert!(file.load().is_empty());
        let until = Instant::now() + Duration::from_secs(600);
        let limited = || Rights::Limited("plan".into());
        let reason = hold_reason(&limited(), &Rights::Full, true, false).unwrap();
        let saved = [
            open(State::Queued(until), Rights::Full),
            open(State::Held(reason), limited()),
            open(State::Sent, Rights::Unknown),
        ];
        file.save(&saved);
        let mode = fs::metadata(&file.path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let loaded = file.load();
        assert_eq!(loaded.len(), 3);
        for (before, after) in saved.iter().zip(&loaded) {
            let mut same = after.clone();
            same.task.made = before.task.made;
            same.task.changed = before.task.changed;
            if let State::Queued(at) = after.task.state {
                assert!(close(at, until));
                same.task.state = before.task.state.clone();
            }
            assert_eq!(&same, before);
            assert!(close(after.task.made, before.task.made));
        }
        file.save(&[]);
        assert!(!file.path.exists());
    }

    #[test]
    fn only_one_server_at_a_time_has_the_list() {
        let folder = tempfile::tempdir().unwrap();
        let first = OpenTasks::open(folder.path()).unwrap();
        first.save(&[open(State::Held("reason"), Rights::Unknown)]);
        assert!(restore(folder.path()).held().is_empty());
        drop(first);
        assert_eq!(restore(folder.path()).held().len(), 1);
    }

    #[test]
    fn a_copy_of_the_lock_in_a_child_process_does_not_keep_the_list() {
        let folder = tempfile::tempdir().unwrap();
        let first = OpenTasks::open(folder.path()).unwrap();
        let copy = first.lock.try_clone().unwrap();
        drop(first);
        assert!(OpenTasks::open(folder.path()).is_ok());
        drop(copy);
    }

    #[test]
    fn a_time_never_moves_further_away_than_a_queue_is_long() {
        let clocks = Clocks::now();
        let hour = Duration::from_secs(60 * 60);
        let past = clocks.written(clocks.process) - 5_000;
        assert!(close(
            clocks.read(past),
            clocks.process - Duration::from_secs(5)
        ));
        assert_eq!(clocks.read(u64::MAX), clocks.process + hour);
    }

    #[test]
    fn a_broken_file_and_another_version_give_no_message() {
        let folder = tempfile::tempdir().unwrap();
        let file = OpenTasks::open(folder.path()).unwrap();
        for text in ["{", "[]", r#"{"version":2,"messages":[]}"#] {
            fs::write(&file.path, text).unwrap();
            assert!(file.load().is_empty(), "{text}");
        }
    }
}

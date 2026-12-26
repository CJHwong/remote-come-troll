//! The messages between agents that nobody forgot yet. The open ones outlive a restart, and the
//! ended ones live in memory only.
use super::boundaries::{OpenTask, Session, TaskGateway};
use crate::l1_entities::{
    envelope::TaskId,
    failure::{Failure, Kind},
    task::{Address, Party, State, Task},
};
use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

const CAPACITY: usize = 64;
/// After this time a message that waits for the user is out of date.
const HELD: Duration = Duration::from_secs(30 * 60);
/// Nobody follows a message for longer.
const OPEN: Duration = Duration::from_secs(2 * 60 * 60);
/// A sender that was interrupted can still fetch its answer in this time.
const FINISHED: Duration = Duration::from_secs(60 * 60);

struct Entry<Row> {
    task: Task,
    /// Chosen by the sender. The same id again means the same message.
    request: String,
    /// The receiver as somebody saw it last. Its transcript outlives the session.
    receiver: Option<Arc<Session<Row>>>,
    /// The pane of the receiver. After a restart it is known before the receiver is.
    pane: Option<String>,
}

/// What outlives the server, and what it holds now.
struct Saved {
    gateway: Box<dyn TaskGateway>,
    last: Mutex<Vec<OpenTask>>,
}

/// Newest last. `Row` is what the server knows about a session.
pub struct Tasks<Row> {
    entries: Mutex<Vec<Entry<Row>>>,
    saved: Option<Saved>,
}
impl<Row> Default for Tasks<Row> {
    fn default() -> Self {
        Self {
            entries: Mutex::default(),
            saved: None,
        }
    }
}

impl<Row> Tasks<Row> {
    /// Go on with the messages that were open when the last server ended.
    pub fn restored(gateway: Box<dyn TaskGateway>, open: Vec<OpenTask>) -> Self {
        let last = Mutex::new(open.clone());
        let entry = |open: OpenTask| Entry {
            task: open.task,
            request: open.request,
            receiver: None,
            pane: Some(open.pane),
        };
        Self {
            entries: Mutex::new(open.into_iter().map(entry).collect()),
            saved: Some(Saved { gateway, last }),
        }
    }
    /// Every message that waits for a free receiver, the oldest first.
    pub fn queued(&self) -> Vec<Task> {
        let entries = self.entries();
        let queued = entries.iter().filter(|entry| entry.is_queued());
        queued.map(|entry| entry.task.clone()).collect()
    }
    /// Every task of one receiver, the newest first. It does not look at the terminal.
    pub fn of(&self, host: &str, session: &str) -> Vec<Task> {
        let to = Address { host, session };
        let entries = self.entries();
        let own = entries.iter().rev().filter(|entry| entry.is_for(to));
        own.map(|entry| entry.task.clone()).collect()
    }
    pub fn cancel(&self, to: Address<'_>, id: &TaskId, sender: &str) -> Option<Task> {
        self.update(|entries| {
            let e = find(entries, to, id)?;
            if e.task.from.session != sender || !e.is_queued() {
                return None;
            }
            e.change(State::Canceled, Instant::now());
            Some(e.task.clone())
        })
    }
    pub fn first_queued(&self, to: Address<'_>) -> Option<TaskId> {
        self.entries()
            .iter()
            .find(|e| e.is_for(to) && e.is_queued())
            .map(|e| e.task.id.clone())
    }
    pub(super) fn claim_queued(
        &self,
        task: &Task,
        to: Party,
        next: State,
    ) -> Result<Task, Failure> {
        self.update(|entries| {
            let addr = to.address();
            if next == State::Sent {
                free(entries, addr)?;
            }
            let e = find(entries, addr, &task.id).ok_or_else(unknown_task)?;
            if !e.is_queued() {
                return Err(unknown_task());
            }
            e.task.to = to;
            e.change(next, Instant::now());
            Ok(e.task.clone())
        })
    }
    /// Every message that waits for the user, with its receiver.
    pub fn held(&self) -> Vec<(TaskId, Party)> {
        let entries = self.entries();
        let held = entries.iter().filter(|entry| entry.is_held());
        held.map(|entry| (entry.task.id.clone(), entry.task.to.clone()))
            .collect()
    }
    pub fn find(&self, host: &str, session: &str, id: &TaskId) -> Option<Task> {
        let mut entries = self.entries();
        let entry = find(&mut entries, Address { host, session }, id)?;
        Some(entry.task.clone())
    }

    /// The task of an earlier message with the same id from the same sender.
    pub(super) fn repeated(
        &self,
        from: Address<'_>,
        to: Address<'_>,
        request: &str,
    ) -> Option<Task> {
        let entries = self.entries();
        let same = |entry: &&Entry<Row>| {
            entry.request == request && entry.task.from.address() == from && entry.is_for(to)
        };
        entries.iter().find(same).map(|entry| entry.task.clone())
    }
    /// Remember a new message. A message that goes at once needs a receiver that owes nobody
    /// an answer.
    pub(super) fn add(&self, task: &Task, request: &str) -> Result<(), Failure> {
        self.update(|entries| {
            if task.state == State::Sent {
                free(entries, task.to.address())?;
            }
            make_room(entries)?;
            entries.push(Entry {
                task: task.clone(),
                request: request.to_owned(),
                receiver: None,
                pane: None,
            });
            Ok(())
        })
    }
    /// A message is saved from its first receiver on.
    pub(super) fn saw(&self, to: Address<'_>, id: &TaskId, receiver: &Arc<Session<Row>>) {
        self.update(|entries| {
            if let Some(entry) = find(entries, to, id) {
                entry.pane = Some(receiver.pane.clone());
                entry.receiver = Some(receiver.clone());
            }
        });
    }
    pub(super) fn pane(&self, to: Address<'_>, id: &TaskId) -> Option<String> {
        find(&mut self.entries(), to, id)?.pane.clone()
    }
    pub(super) fn last_seen(&self, to: Address<'_>, id: &TaskId) -> Option<Arc<Session<Row>>> {
        find(&mut self.entries(), to, id)?.receiver.clone()
    }
    /// The receiver has other rights than the user saw, so the user must decide again.
    pub(super) fn hold_again(
        &self,
        id: &TaskId,
        to: Party,
        reason: &'static str,
    ) -> Result<(), Failure> {
        self.update(|entries| {
            let entry = find(entries, to.address(), id).ok_or_else(unknown_task)?;
            if !entry.is_held() {
                return Err(not_held());
            }
            entry.task.to = to;
            entry.task.state = State::Held(reason);
            Ok(())
        })
    }
    /// Take a held message for one delivery. If two people release it at the same time, only
    /// one of them gets it.
    pub(super) fn claim(&self, to: Address<'_>, id: &TaskId) -> Result<Task, Failure> {
        self.update(|entries| {
            free(entries, to)?;
            let entry = find(entries, to, id).ok_or_else(unknown_task)?;
            if !entry.is_held() {
                return Err(not_held());
            }
            entry.change(State::Sent, Instant::now());
            Ok(entry.task.clone())
        })
    }
    /// The delivery failed before the text reached the pane, so the message waits again. Only
    /// the release that took it may put it back.
    pub(super) fn put_back(&self, held: &Task) {
        self.update(|entries| {
            let entry = find(entries, held.to.address(), &held.id);
            if let Some(entry) = entry.filter(|entry| entry.task.state == State::Sent) {
                entry.task.state = held.state.clone();
            }
        });
    }
    /// The user throws a held message away.
    pub(super) fn drop_held(&self, to: Address<'_>, id: &TaskId) -> Result<Task, Failure> {
        self.update(|entries| {
            let entry = find(entries, to, id).ok_or_else(unknown_task)?;
            if !entry.is_held() {
                return Err(not_held());
            }
            let dropped = Failure::new(
                Kind::Conflict,
                "hold_dropped",
                "The user did not let this message go.",
            );
            entry.change(State::Rejected(dropped), Instant::now());
            Ok(entry.task.clone())
        })
    }
    /// Write down what became of a message. A final state stays as it is, and a look that
    /// began before a release does not hold the message again.
    pub(super) fn change(
        &self,
        to: Address<'_>,
        id: &TaskId,
        state: State,
        mixed: bool,
    ) -> Result<Task, Failure> {
        self.update(|entries| {
            let entry = find(entries, to, id).ok_or_else(unknown_task)?;
            entry.task.mixed |= mixed;
            if !matches!(state, State::Held(_)) {
                entry.change(state, Instant::now());
            }
            Ok(entry.task.clone())
        })
    }
    /// The text never reached the pane, so the sender may try again.
    pub(super) fn forget(&self, id: &TaskId) {
        self.update(|entries| entries.retain(|entry| entry.task.id != *id));
    }

    /// Change the messages, and save the open ones before anybody acts on the change.
    fn update<Out>(&self, work: impl FnOnce(&mut Vec<Entry<Row>>) -> Out) -> Out {
        let mut entries = self.entries();
        let out = work(&mut entries);
        self.save(&entries);
        out
    }
    fn save(&self, entries: &[Entry<Row>]) {
        if let Some(saved) = &self.saved {
            saved.keep(entries.iter().filter_map(Entry::open).collect());
        }
    }

    /// Every look first ends what is too old, and forgets what nobody needs any more.
    fn entries(&self) -> MutexGuard<'_, Vec<Entry<Row>>> {
        self.entries_at(Instant::now())
    }
    fn entries_at(&self, now: Instant) -> MutexGuard<'_, Vec<Entry<Row>>> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let is_open = |entry: &&Entry<Row>| !entry.task.state.is_final();
        let open = entries.iter().filter(is_open).count();
        entries.iter_mut().for_each(|entry| entry.grow_old(now));
        if entries.iter().filter(is_open).count() < open {
            self.save(&entries);
        }
        entries.retain(|entry| {
            let rest = now.duration_since(entry.task.changed);
            !entry.task.state.is_final() || rest < FINISHED
        });
        entries
    }
}

impl Saved {
    /// A reader looks every few seconds, and most looks change nothing.
    fn keep(&self, open: Vec<OpenTask>) {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if *last != open {
            self.gateway.save(&open);
            *last = open;
        }
    }
}

impl<Row> Entry<Row> {
    /// What outlives the server. The words of the receiver stay in its transcript only.
    fn open(&self) -> Option<OpenTask> {
        if self.task.state.is_final() {
            return None;
        }
        let mut task = self.task.clone();
        if !self.is_queued() && !self.is_held() {
            task.state = State::Sent;
            task.mixed = false;
            task.changed = task.made;
        }
        Some(OpenTask {
            task,
            request: self.request.clone(),
            pane: self.pane.clone()?,
        })
    }
    fn is_queued(&self) -> bool {
        matches!(self.task.state, State::Queued(_))
    }
    fn is_for(&self, to: Address<'_>) -> bool {
        self.task.to.address() == to
    }
    fn is_held(&self) -> bool {
        matches!(self.task.state, State::Held(_))
    }
    fn change(&mut self, state: State, now: Instant) {
        if self.task.state.is_final() || self.task.state == state {
            return;
        }
        self.task.state = state;
        self.task.changed = now;
    }
    fn grow_old(&mut self, now: Instant) {
        let age = now.duration_since(self.task.made);
        let end = match &self.task.state {
            State::Queued(until) if now >= *until => State::Failed(Failure::new(
                Kind::Late,
                "expired",
                "The queue deadline passed.",
            )),
            State::Held(_) if now.duration_since(self.task.changed) >= HELD => {
                State::Rejected(Failure::new(
                    Kind::Conflict,
                    "hold_expired",
                    "The user did not release this message in 30 minutes.",
                ))
            }
            // Its background work never came to an end, so these are its last words.
            State::Working(Some(words)) | State::Waiting(Some(words)) if age >= OPEN => {
                State::Done(words.clone())
            }
            state if state.owes_an_answer() && age >= OPEN => State::Failed(Failure::new(
                Kind::Late,
                "expired",
                "No answer came in two hours. Nobody follows this message any more.",
            )),
            _ => return,
        };
        self.change(end, now);
    }
}

fn find<'a, Row>(
    entries: &'a mut [Entry<Row>],
    to: Address<'_>,
    id: &TaskId,
) -> Option<&'a mut Entry<Row>> {
    entries
        .iter_mut()
        .find(|entry| entry.task.id == *id && entry.is_for(to))
}

/// A second message would join the turn of the first one, and one answer would go to both.
fn free<Row>(entries: &[Entry<Row>], to: Address<'_>) -> Result<(), Failure> {
    let owes = |entry: &Entry<Row>| entry.is_for(to) && entry.task.state.owes_an_answer();
    if entries.iter().any(owes) {
        return Err(Failure::new(
            Kind::Conflict,
            "busy",
            "This session still owes an answer to an earlier message from an agent.",
        ));
    }
    Ok(())
}

fn make_room<Row>(entries: &mut Vec<Entry<Row>>) -> Result<(), Failure> {
    if entries.len() < CAPACITY {
        return Ok(());
    }
    let finished = entries
        .iter()
        .position(|entry| entry.task.state.is_final())
        .ok_or_else(|| {
            Failure::new(
                Kind::Full,
                "full",
                "Too many messages between agents wait for an answer.",
            )
        })?;
    entries.remove(finished);
    Ok(())
}

pub(super) fn unknown_task() -> Failure {
    Failure::new(
        Kind::Missing,
        "not_found",
        "Nobody knows this message. The server forgets a message some time after its end, and every ended message when it restarts.",
    )
}

pub(super) fn not_held() -> Failure {
    Failure::new(
        Kind::Conflict,
        "not_held",
        "This message does not wait for you any more.",
    )
}

#[cfg(test)]
mod tests;

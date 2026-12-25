//! The turns of one conversation, followed record by record. They tell what became of a
//! message from another agent. The adapter of each agent translates its records into these
//! calls, in the order of the transcript.
use super::{
    envelope::{Envelope, TaskId},
    rights::Rights,
};
use std::collections::{HashSet, VecDeque};

/// Messages from agents that stay known. A session has rarely more than one at a time.
const KEPT: usize = 64;
/// The longest reply that goes back, in characters.
pub const REPLY_LENGTH: usize = 20_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub text: String,
    /// The end is missing, because the reply was too long.
    pub truncated: bool,
}
impl Reply {
    fn new(words: &str) -> Self {
        let text: String = words.trim().chars().take(REPLY_LENGTH).collect();
        Self {
            truncated: text.len() < words.trim().len(),
            text,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The client keeps it until the running turn can take it.
    Queued,
    /// A turn runs.
    Running,
    /// No turn runs, but background work of this turn will wake the agent.
    Resting,
    /// The turn ended. Only work that the transcript does not name can still add to it.
    Ended,
    /// Something else began, so nothing can add to it.
    Closed,
    /// A person stopped the turn, or took the message back.
    Stopped,
    /// The model gave an error, and the client may still try again. A client that is free
    /// does not.
    Faltered,
    /// The model gave an error and no answer.
    Failed,
}
impl Phase {
    /// The message still belongs to the current turn.
    fn is_current(self) -> bool {
        matches!(
            self,
            Self::Running | Self::Resting | Self::Ended | Self::Faltered
        )
    }
}

/// How one message from another agent went so far.
#[derive(Debug, Clone, PartialEq)]
pub struct Course {
    pub task: TaskId,
    pub phase: Phase,
    /// What the agent said at the last end of a turn.
    pub words: Option<Reply>,
    /// Another message went into the same turn, so the words may answer that one too.
    pub mixed: bool,
}

#[derive(Default)]
pub struct Turns {
    running: bool,
    /// Background work that this turn started and that wakes the agent when it ends.
    helpers: HashSet<String>,
    /// The step of the message the agent works on, or 0 when a person started the turn.
    step: u8,
    /// What the client lets the agent do, as the newest record says.
    pub rights: Rights,
    /// Newest last.
    messages: VecDeque<Course>,
}
impl Turns {
    pub fn step(&self) -> u8 {
        self.step
    }
    pub fn is_running(&self) -> bool {
        self.running
    }
    pub fn find(&self, task: &TaskId) -> Option<&Course> {
        self.messages
            .iter()
            .rev()
            .find(|course| course.task == *task)
    }

    /// The client keeps this message until it can take it.
    pub fn queued(&mut self, text: &str) {
        if let Some((envelope, _)) = Envelope::open(text) {
            self.set(envelope.task, Phase::Queued, false);
        }
    }
    /// A person took a queued message back into the input box.
    pub fn withdrawn(&mut self, text: &str) {
        if let Some((envelope, _)) = Envelope::open(text) {
            self.set(envelope.task, Phase::Stopped, false);
        }
    }
    /// The agent got a message. `waited` tells that the client kept it for a while, so it
    /// may have gone into a turn that already ran.
    pub fn message(&mut self, text: &str, waited: bool) {
        let joins = waited && self.running;
        if joins {
            self.current().for_each(|course| course.mixed = true);
        } else {
            self.close();
            self.step = 0;
        }
        self.running = true;
        if let Some((envelope, _)) = Envelope::open(text) {
            self.step = self.step.max(envelope.step);
            self.set(envelope.task, Phase::Running, joins);
        }
    }
    /// The turn ended by itself, with these last words.
    pub fn ended(&mut self, words: &str) {
        self.running = false;
        let phase = if self.helpers.is_empty() {
            Phase::Ended
        } else {
            Phase::Resting
        };
        for course in self.current() {
            course.phase = phase;
            if !words.trim().is_empty() {
                course.words = Some(Reply::new(words));
            }
        }
    }
    /// What comes next has another cause than the last message, so its answer is complete.
    pub fn concluded(&mut self) {
        if !self.running && self.current().any(|course| course.phase == Phase::Ended) {
            self.close();
        }
    }
    /// A person stopped the turn.
    pub fn stopped(&mut self) {
        self.broken(Phase::Stopped);
    }
    /// The model gave an error, and the client does not try again.
    pub fn failed(&mut self) {
        self.broken(Phase::Failed);
    }
    /// The model gave an error, and nothing tells yet whether the client tries again.
    pub fn faltered(&mut self) {
        self.running = false;
        self.current()
            .for_each(|course| course.phase = Phase::Faltered);
    }
    /// The agent goes on with the same message after an end or an error.
    pub fn resumed(&mut self) {
        self.wake(true);
    }

    pub fn helper_started(&mut self, id: &str) {
        self.helpers.insert(id.to_owned());
    }
    /// Background work ended, and the client has a notice for the agent. A free agent takes
    /// it at once.
    pub fn helper_reports(&mut self, id: &str) {
        if !self.running {
            self.wake(self.helpers.contains(id));
        }
    }
    /// The agent got the notice.
    pub fn helper_taken(&mut self, id: &str) {
        let own = self.helpers.remove(id);
        if !self.running {
            self.wake(own);
        }
    }

    /// The agent works again without a new message. Only work of this turn continues it.
    fn wake(&mut self, own: bool) {
        if !own {
            self.close();
        }
        self.running = true;
        self.current()
            .for_each(|course| course.phase = Phase::Running);
    }
    fn broken(&mut self, phase: Phase) {
        self.running = false;
        self.helpers.clear();
        self.current().for_each(|course| course.phase = phase);
    }
    /// The next turn begins. A message whose turn has no end was stopped before the agent
    /// said a word, because some clients leave no record of that.
    fn close(&mut self) {
        self.helpers.clear();
        for course in self.current() {
            course.phase = match (course.phase, &course.words) {
                (Phase::Faltered, _) => Phase::Failed,
                (_, Some(_)) => Phase::Closed,
                (_, None) => Phase::Stopped,
            };
        }
    }
    fn current(&mut self) -> impl Iterator<Item = &mut Course> {
        self.messages
            .iter_mut()
            .filter(|course| course.phase.is_current())
    }
    fn set(&mut self, task: TaskId, phase: Phase, mixed: bool) {
        self.messages.retain(|course| course.task != task);
        if self.messages.len() == KEPT {
            self.messages.pop_front();
        }
        self.messages.push_back(Course {
            task,
            phase,
            words: None,
            mixed,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(number: u32) -> TaskId {
        TaskId::from_number(number)
    }
    fn ask(number: u32, step: u8) -> String {
        let envelope = Envelope {
            task: task(number),
            step,
            title: "Fix login".into(),
            agent: "claude".into(),
            host: "Local".into(),
        };
        envelope.seal("Which port?")
    }
    /// The phase of a message and the last words in its turn.
    fn course(turns: &Turns, number: u32) -> (Phase, &str, bool) {
        let course = turns.find(&task(number)).expect("a known message");
        let words = course.words.as_ref().map_or("", |reply| &reply.text);
        (course.phase, words, course.mixed)
    }

    #[test]
    fn the_last_words_of_the_turn_are_the_reply() {
        let mut turns = Turns::default();
        turns.message(&ask(1, 1), false);
        assert_eq!(course(&turns, 1), (Phase::Running, "", false));
        turns.ended(" Port 80. ");
        assert_eq!(course(&turns, 1), (Phase::Ended, "Port 80.", false));
        turns.message("Now deploy it", false);
        turns.ended("Deployed.");
        assert_eq!(course(&turns, 1), (Phase::Closed, "Port 80.", false));
        assert!(turns.find(&task(2)).is_none());
    }

    #[test]
    fn an_error_is_final_only_when_the_next_message_comes() {
        let mut turns = Turns::default();
        turns.message(&ask(1, 1), false);
        turns.faltered();
        assert_eq!(course(&turns, 1), (Phase::Faltered, "", false));
        assert!(!turns.is_running());
        turns.resumed();
        assert_eq!(course(&turns, 1), (Phase::Running, "", false));
        turns.faltered();
        turns.message("Go on", false);
        assert_eq!(course(&turns, 1), (Phase::Failed, "", false));
        // Without a message there is nothing to change.
        turns.ended("Done.");
        turns.resumed();
        assert_eq!(course(&turns, 1), (Phase::Failed, "", false));
    }

    /// An agent often ends its turn with "I started the tests" and speaks again at their end.
    #[test]
    fn background_work_of_the_turn_belongs_to_the_reply() {
        let mut turns = Turns::default();
        turns.message(&ask(1, 1), false);
        turns.helper_started("tests");
        turns.helper_started("review");
        turns.ended("Two helpers run.");
        assert_eq!(
            course(&turns, 1),
            (Phase::Resting, "Two helpers run.", false)
        );
        turns.helper_reports("tests");
        assert_eq!(course(&turns, 1).0, Phase::Running);
        turns.helper_taken("tests");
        turns.ended("The tests pass.");
        assert_eq!(course(&turns, 1).0, Phase::Resting);
        // The second one ends while the agent speaks. It takes the notice after its turn.
        turns.helper_taken("review");
        turns.helper_reports("review");
        turns.ended("All good.");
        assert_eq!(course(&turns, 1), (Phase::Ended, "All good.", false));
    }

    #[test]
    fn later_background_work_of_another_turn_changes_nothing() {
        let mut turns = Turns::default();
        turns.message(&ask(1, 1), false);
        turns.helper_started("server");
        turns.ended("The server runs.");
        turns.message(&ask(2, 1), false);
        assert_eq!(
            course(&turns, 1),
            (Phase::Closed, "The server runs.", false)
        );
        turns.ended("Two.");
        turns.helper_reports("server");
        turns.helper_taken("server");
        turns.ended("The server stopped.");
        assert_eq!(course(&turns, 2), (Phase::Closed, "Two.", false));
        assert_eq!(course(&turns, 1).1, "The server runs.");
    }

    #[test]
    fn a_shared_turn_gives_one_reply_for_two() {
        let mut turns = Turns::default();
        turns.message(&ask(1, 1), false);
        turns.message("And check the port", true);
        turns.ended("Both done.");
        assert_eq!(course(&turns, 1), (Phase::Ended, "Both done.", true));

        turns.message("A person asks", false);
        turns.queued(&ask(2, 1));
        assert_eq!(course(&turns, 2).0, Phase::Queued);
        turns.message(&ask(2, 1), true);
        turns.ended("Here you are.");
        assert_eq!(course(&turns, 2), (Phase::Ended, "Here you are.", true));

        // It waited, but the turn before it ended first. So it has a turn of its own.
        turns.message(&ask(3, 1), true);
        assert_eq!(course(&turns, 3), (Phase::Running, "", false));
    }

    #[test]
    fn a_turn_that_does_not_end_gives_no_reply() {
        let mut turns = Turns::default();
        turns.message(&ask(1, 1), false);
        turns.stopped();
        assert_eq!(course(&turns, 1), (Phase::Stopped, "", false));
        turns.message(&ask(2, 1), false);
        turns.failed();
        assert_eq!(course(&turns, 2), (Phase::Failed, "", false));
        // Escape before the first word leaves no record, only the next message.
        turns.message(&ask(3, 1), false);
        turns.message("Something else", false);
        turns.ended("Other words.");
        assert_eq!(course(&turns, 3), (Phase::Stopped, "", false));
        turns.queued(&ask(4, 1));
        turns.withdrawn(&ask(4, 1));
        assert_eq!(course(&turns, 4), (Phase::Stopped, "", false));
        // The first end is not the reply when the rest of the work was stopped.
        turns.message(&ask(5, 1), false);
        turns.helper_started("tests");
        turns.ended("The tests run.");
        turns.helper_reports("tests");
        turns.stopped();
        assert_eq!(course(&turns, 5), (Phase::Stopped, "The tests run.", false));
    }

    #[test]
    fn the_step_is_that_of_the_message_the_agent_works_on() {
        let mut turns = Turns::default();
        turns.message(&ask(1, 2), false);
        assert_eq!(turns.step(), 2);
        turns.message("A person helps", true);
        assert_eq!(turns.step(), 2);
        turns.ended("Done.");
        turns.message("A person asks", false);
        assert_eq!(turns.step(), 0);
        turns.message(&ask(2, 3), true);
        assert_eq!(turns.step(), 3);
    }

    #[test]
    fn the_memory_and_a_reply_have_a_limit() {
        let mut turns = Turns::default();
        for number in 0..70 {
            turns.message(&ask(number, 1), false);
            turns.ended("Done.");
        }
        assert!(turns.find(&task(5)).is_none() && turns.find(&task(6)).is_some());
        turns.message(&ask(100, 1), false);
        turns.ended(&"字".repeat(REPLY_LENGTH + 1));
        let reply = turns.find(&task(100)).unwrap().words.clone().unwrap();
        assert!(reply.truncated && reply.text.chars().count() == REPLY_LENGTH);
        turns.ended(&"字".repeat(REPLY_LENGTH));
        let reply = turns.find(&task(100)).unwrap().words.clone().unwrap();
        assert!(!reply.truncated && reply.text.chars().count() == REPLY_LENGTH);
    }
}

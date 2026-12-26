//! One agent sends a message to another one: check both sides, then deliver it, or hold it for
//! the user.
use super::{
    boundaries::{
        Activity, AgentGateway, ClockGateway, ConversationGateway, Session, Standing,
        TerminalGateway,
    },
    open_terminal::{known_agent, online, still_there},
    read_task::work_out,
    send_message::{Delivery, in_time},
    tasks::{Tasks, not_held, unknown_task},
};
pub use crate::l1_entities::task::Address;
use crate::l1_entities::{
    envelope::{Envelope, LAST_STEP, TaskId},
    failure::{Failure, Kind},
    input_box::{Draft, View},
    message::{check_message, visible},
    rights::{Rights, hold_reason},
    safety::Safety,
    task::{Party, State, Task},
};
use std::sync::{Arc, atomic::AtomicBool};

pub struct Ask<'a> {
    pub from: Address<'a>,
    pub to: Address<'a>,
    pub text: &'a str,
    /// Chosen by the sender. A repeat gets the first task, and nothing is sent again.
    pub request: &'a str,
    /// Any number that is hard to guess. It becomes the mark in the text.
    pub number: u32,
    pub queue: Option<std::time::Duration>,
}

/// A refusal before the text reaches the pane is an error and leaves no task. After that,
/// the result is always a task, which can be `Failed`.
pub async fn ask_agent<Gateways, Conversations>(
    gateways: &Gateways,
    conversations: &Conversations,
    safety: &Safety<'_>,
    tasks: &Tasks<Gateways::Row>,
    ask: Ask<'_>,
) -> Result<Task, Failure>
where
    Gateways: TerminalGateway + ClockGateway,
    Conversations: ConversationGateway<Gateways::Row>,
{
    if let Some(first) = tasks.repeated(ask.from, ask.to, ask.request) {
        return Ok(first);
    }
    let post = Post {
        gateways,
        conversations,
        safety: strict(safety),
        tasks,
    };
    let id = TaskId::from_number(ask.number);
    let written = AtomicBool::new(false);
    let result = in_time(gateways, &written, post.ask(&ask, &id, &written)).await;
    let result = post.settle(ask.to, &id, result);
    if result.is_err() {
        tasks.forget(&id);
    }
    result
}

fn temporary(f: &Failure) -> bool {
    matches!(f.code, "busy" | "waiting" | "draft" | "permission_prompt")
}

/// What can pass while a message waits in the queue. The machine of the receiver can be out of
/// reach at every step before the paste, and then nobody knows that the receiver is gone.
fn passes(f: &Failure) -> bool {
    let silent = matches!(f.kind, Kind::Broken | Kind::Late)
        || matches!(f.code, "offline" | "status_unavailable" | "thread_unknown");
    temporary(f) || silent
}

/// A single retry. The pane lock and atomic claim exclude other workers and cancellation.
pub async fn retry_queued<G, C>(
    gateways: &G,
    conversations: &C,
    safety: &Safety<'_>,
    tasks: &Tasks<G::Row>,
    queued: &Task,
    enabled: impl Fn() -> bool + Sync,
) -> Result<Task, Failure>
where
    G: TerminalGateway + ClockGateway,
    C: ConversationGateway<G::Row>,
{
    let post = Post {
        gateways,
        conversations,
        safety: strict(safety),
        tasks,
    };
    let written = AtomicBool::new(false);
    let addr = queued.to.address();
    let attempt = async {
        let (from, step) = post.sender(queued.from.address()).await?;
        if from.rights != queued.from.rights
            || from.agent != queued.from.agent
            || step > queued.step
        {
            return Err(Failure::stale(
                "The sender changed while the message waited.",
            ));
        }
        let text = sealed(&queued.id, queued.step, &queued.from, &queued.text);
        let pane = post.open(addr).await?;
        let delivery = post.delivery(&pane, &text);
        let (to, view) = post.check(&delivery).await?;
        if to.agent != queued.to.agent
            || tasks.pane(addr, &queued.id).as_ref() != Some(&pane.session.pane)
        {
            return Err(Failure::stale(
                "The recipient changed while the message waited.",
            ));
        }
        tasks.saw(addr, &queued.id, &pane.session);
        let hold = reason(&from, &to, &delivery)?;
        if hold.is_none() {
            shows_the_newest_rows(&view)?;
        }
        if !enabled() {
            return Err(Failure::stale("Messaging changed while queued."));
        }
        let task = tasks.claim_queued(queued, to, hold.map_or(State::Sent, State::Held))?;
        if hold.is_none() {
            delivery.send(&written).await?;
        }
        Ok(task)
    };
    match in_time(gateways, &written, attempt).await {
        Ok(task) => Ok(task),
        // A message that is not in the queue any more can be in the pane.
        Err(f)
            if passes(&f)
                && tasks
                    .find(addr.host, addr.session, &queued.id)
                    .is_some_and(|t| matches!(t.state, State::Queued(_))) =>
        {
            Ok(queued.clone())
        }
        Err(f) => tasks.change(addr, &queued.id, State::Failed(f), false),
    }
}

/// The user lets a held message go. It passes every check of a new message. `seen` names the
/// rights of the receiver that this user saw. If a check fails, the message stays held.
pub async fn release_task<Gateways, Conversations>(
    gateways: &Gateways,
    conversations: &Conversations,
    safety: &Safety<'_>,
    tasks: &Tasks<Gateways::Row>,
    to: Address<'_>,
    id: &TaskId,
    seen: &str,
) -> Result<Task, Failure>
where
    Gateways: TerminalGateway + ClockGateway,
    Conversations: ConversationGateway<Gateways::Row>,
{
    let held = tasks.find(to.host, to.session, id);
    let held = held.ok_or_else(unknown_task)?;
    if !matches!(held.state, State::Held(_)) {
        return Err(not_held());
    }
    let post = Post {
        gateways,
        conversations,
        safety: strict(safety),
        tasks,
    };
    let written = AtomicBool::new(false);
    let result = in_time(gateways, &written, post.release(&held, seen, &written)).await;
    post.settle(to, id, result)
}

/// The user throws a held message away.
pub fn drop_task<Row>(tasks: &Tasks<Row>, to: Address<'_>, id: &TaskId) -> Result<Task, Failure> {
    tasks.drop_held(to, id)
}

/// The owner can turn the prompt check off for messages of a person, who sees the terminal.
/// An agent does not see it.
fn strict<'a>(safety: &Safety<'a>) -> Safety<'a> {
    Safety {
        refuse_on_prompt: true,
        ..*safety
    }
}

/// The text for the receiver, with the line that names the sender.
fn sealed(id: &TaskId, step: u8, from: &Party, text: &str) -> String {
    let envelope = Envelope {
        task: id.clone(),
        step,
        title: from.title.clone(),
        agent: from.agent.clone(),
        host: from.host.clone(),
    };
    envelope.seal(text)
}

/// The pane of the receiver. No other message can go there while this lives.
struct Pane<Gateways: TerminalGateway> {
    session: Arc<Session<Gateways::Row>>,
    terminal: Gateways::Terminal,
    _guard: Gateways::Guard,
}

/// What both ways to deliver a message need.
struct Post<'a, Gateways: TerminalGateway, Conversations> {
    gateways: &'a Gateways,
    conversations: &'a Conversations,
    safety: Safety<'a>,
    tasks: &'a Tasks<Gateways::Row>,
}
impl<Gateways, Conversations> Post<'_, Gateways, Conversations>
where
    Gateways: TerminalGateway + ClockGateway,
    Conversations: ConversationGateway<Gateways::Row>,
{
    async fn ask(&self, ask: &Ask<'_>, id: &TaskId, written: &AtomicBool) -> Result<Task, Failure> {
        let limit = self.safety.max_message_bytes;
        // Each check must see the text that the receiver reads.
        let words = visible(ask.text);
        check_message::<()>(&[], &words, limit)?;
        if ask.from == ask.to {
            return Err(Failure::new(
                Kind::Invalid,
                "self",
                "A session cannot send a message to itself.",
            ));
        }
        let (from, step) = self.sender(ask.from).await?;
        let text = sealed(id, step, &from, &words);
        check_message::<()>(&[], &text, limit)?;
        self.has_no_prompt(&text)?;
        let pane = self.open(ask.to).await?;
        // The same message can have waited for the pane too.
        if let Some(first) = self.tasks.repeated(ask.from, ask.to, ask.request) {
            return Ok(first);
        }
        let delivery = self.delivery(&pane, &text);
        let checked = self
            .check(&delivery)
            .await
            .and_then(|(to, view)| {
                let reason = reason(&from, &to, &delivery)?;
                if reason.is_none() {
                    shows_the_newest_rows(&view)?;
                }
                Ok((to, reason))
            })
            .map_err(for_the_sender);
        let (to, state) = match checked {
            Ok((to, reason)) => (to, reason.map_or(State::Sent, State::Held)),
            Err(f) if temporary(&f) && ask.queue.is_some() => {
                let to = party(&pane.session, known_agent(&pane.session)?, Rights::Unknown);
                (to, State::Queued(self.gateways.now() + ask.queue.unwrap()))
            }
            Err(f) => return Err(f),
        };
        let now = self.gateways.now();
        let task = Task {
            id: id.clone(),
            from,
            to,
            step,
            text: words,
            state,
            mixed: false,
            made: now,
            changed: now,
        };
        let mut task = task;
        if task.state == State::Sent && self.tasks.first_queued(ask.to).is_some() {
            let ttl = ask.queue.ok_or_else(|| {
                Failure::new(Kind::Conflict, "busy", "Earlier messages are queued.")
            })?;
            task.state = State::Queued(now + ttl);
        }
        if let Err(f) = self.tasks.add(&task, ask.request) {
            if let Some(ttl) = ask.queue
                && temporary(&f)
            {
                task.state = State::Queued(now + ttl);
                self.tasks.add(&task, ask.request)?;
            } else {
                return Err(f);
            }
        }
        self.tasks.saw(ask.to, id, &pane.session);
        if task.state == State::Sent {
            delivery.send(written).await?;
        }
        Ok(task)
    }

    async fn release(
        &self,
        held: &Task,
        seen: &str,
        written: &AtomicBool,
    ) -> Result<Task, Failure> {
        let text = sealed(&held.id, held.step, &held.from, &held.text);
        let pane = self.open(held.to.address()).await?;
        let delivery = self.delivery(&pane, &text);
        let (to, _) = self.check(&delivery).await?;
        // Two devices can show the same message, and one of them can be out of date.
        if to.rights.name() != seen
            && let Some(reason) = reason(&held.from, &to, &delivery)?
        {
            self.tasks.hold_again(&held.id, to, reason)?;
            return Err(Failure::new(
                Kind::Conflict,
                "mode_changed",
                "The receiver has another permission mode now. Look at the message again before you send it.",
            ));
        }
        self.tasks.saw(held.to.address(), &held.id, &pane.session);
        let task = self.tasks.claim(held.to.address(), &held.id)?;
        let sent = delivery.send(written).await;
        let Err(failure) = sent else { return Ok(task) };
        if !failure.may_have_arrived() {
            self.tasks.put_back(held);
        }
        Err(failure)
    }

    /// Once the text may be in the pane, the result is a task that failed, not an error. The
    /// sender must not take it for a message that it can simply send again.
    fn settle(
        &self,
        to: Address<'_>,
        id: &TaskId,
        result: Result<Task, Failure>,
    ) -> Result<Task, Failure> {
        match result {
            Err(failure) if failure.may_have_arrived() => {
                self.tasks.change(to, id, State::Failed(failure), false)
            }
            other => other,
        }
    }

    /// Who asks, what its client lets it do, and the step of the new message.
    async fn sender(&self, from: Address<'_>) -> Result<(Party, u8), Failure> {
        let (session, standing) = self.standing(from).await?;
        let agent = known_agent(&session)?;
        if standing.step >= LAST_STEP {
            return Err(Failure::new(
                Kind::Conflict,
                "chain_limit",
                format!(
                    "This message is the last of {LAST_STEP} steps between agents. Answer it without another agent, or ask the user."
                ),
            ));
        }
        let terminal = self.gateways.terminal(&session)?;
        let view = self.gateways.view(&terminal).await?;
        // A person can change the mode without a record, so the screen wins.
        let rights = agent.shown_rights(&view).unwrap_or(standing.rights);
        Ok((party(&session, agent, rights), standing.step + 1))
    }

    /// A session gets its transcript with its first message, and the list can be older. So a
    /// sender without a transcript gets a second look.
    async fn standing(
        &self,
        from: Address<'_>,
    ) -> Result<(Session<Gateways::Row>, Standing), Failure> {
        let session = self.live(from).await?.ok_or_else(no_sender)?;
        if let Ok(standing) = self.conversations.standing(&session).await {
            return Ok((session, standing));
        }
        let session = self.gateways.find_now(from.session, from.host).await?;
        let session = session.ok_or_else(no_sender)?;
        let standing = self.conversations.standing(&session).await?;
        Ok((session, standing))
    }

    /// The list can be some seconds old, so a session that it does not have gets a second
    /// look. Nothing means that the session is not live.
    async fn live(&self, at: Address<'_>) -> Result<Option<Session<Gateways::Row>>, Failure> {
        match self.gateways.find(at.session, Some(at.host)).await {
            Ok(session) => Ok(Some(session)),
            Err(_) => self.gateways.find_now(at.session, at.host).await,
        }
    }

    /// Lock the pane of the receiver, and look at the machine once it is ours.
    async fn open(&self, to: Address<'_>) -> Result<Pane<Gateways>, Failure> {
        let known = online(self.live(to).await?.ok_or_else(no_receiver)?)?;
        let guard = self.gateways.lock(&known).await;
        let session = self.gateways.find_now(to.session, to.host).await?;
        let session = online(session.ok_or_else(no_receiver)?)?;
        still_there(&session, Some(&known.host), Some(&known.pane))?;
        let terminal = self.gateways.terminal(&session)?;
        Ok(Pane {
            session: Arc::new(session),
            terminal,
            _guard: guard,
        })
    }

    /// The check after the paste would take such words for an open question. The text would
    /// then stay in the input box of the receiver.
    fn has_no_prompt(&self, text: &str) -> Result<(), Failure> {
        let Some(words) = self.safety.open_prompt(text) else {
            return Ok(());
        };
        Err(Failure::new(
            Kind::Invalid,
            "prompt_words",
            format!(
                "The text has the words \"{words}\". On a screen they look like an open question. Say it in other words."
            ),
        ))
    }

    fn delivery<'b>(&'b self, pane: &'b Pane<Gateways>, text: &'b str) -> Delivery<'b, Gateways> {
        Delivery {
            gateways: self.gateways,
            safety: &self.safety,
            session: &pane.session,
            terminal: &pane.terminal,
            text,
        }
    }

    /// The receiver is free, nobody writes in its input box, and it owes no answer.
    async fn check(&self, delivery: &Delivery<'_, Gateways>) -> Result<(Party, View), Failure> {
        let session = delivery.session;
        let agent = known_agent(session)?;
        free(session.activity)?;
        self.follow_open_tasks(session).await?;
        let recorded = self.recorded_rights(session).await;
        delivery.check().await?;
        // This is the last look before the paste. A person can begin to type at any time.
        let view = self.gateways.view(delivery.terminal).await?;
        empty(agent.draft(&view))?;
        let rights = agent.shown_rights(&view).unwrap_or(recorded);
        Ok((party(session, agent, rights), view))
    }

    /// Nobody may have asked for an answer that is there. The receiver is free then.
    async fn follow_open_tasks(&self, session: &Session<Gateways::Row>) -> Result<(), Failure> {
        for task in self.tasks.of(&session.host, &session.id) {
            if !task.state.owes_an_answer() {
                continue;
            }
            let outcome = work_out(self.gateways, self.conversations, &task, session).await?;
            self.tasks
                .change(task.to.address(), &task.id, outcome.state, outcome.mixed)?;
        }
        Ok(())
    }

    /// A session without a transcript is not an error here: its rights are unknown, and the
    /// user decides.
    async fn recorded_rights(&self, session: &Session<Gateways::Row>) -> Rights {
        let standing = self.conversations.standing(session).await;
        standing.map_or(Rights::Unknown, |standing| standing.rights)
    }
}

fn party<Row>(session: &Session<Row>, agent: &dyn AgentGateway, rights: Rights) -> Party {
    Party {
        host: session.host.clone(),
        session: session.id.clone(),
        title: session.title.clone(),
        agent: agent.name().to_owned(),
        rights,
    }
}

/// Why the user must decide on this message.
fn reason<Gateways: TerminalGateway>(
    from: &Party,
    to: &Party,
    delivery: &Delivery<'_, Gateways>,
) -> Result<Option<&'static str>, Failure> {
    let opens_files = known_agent(delivery.session)?.opens_files(delivery.text);
    let same_agent = from.agent == to.agent;
    Ok(hold_reason(
        &from.rights,
        &to.rights,
        same_agent,
        opens_files,
    ))
}

fn no_sender() -> Failure {
    Failure::new(
        Kind::Conflict,
        "unknown_sender",
        "The session that sends this message is not in the list of live sessions.",
    )
}

fn no_receiver() -> Failure {
    Failure::new(
        Kind::Missing,
        "not_found",
        "No live session has this address.",
    )
}

fn free(activity: Activity) -> Result<(), Failure> {
    let (code, message) = match activity {
        Activity::Idle => return Ok(()),
        Activity::Waiting => ("waiting", "The other agent waits for its user."),
        Activity::Busy => ("busy", "The other agent works on something else."),
        Activity::Unknown => ("busy", "Nobody can tell whether the other agent is free."),
    };
    Err(Failure::new(Kind::Conflict, code, message))
}

/// The reason tells a person which key to press. The sender must not press it there itself.
fn for_the_sender(failure: Failure) -> Failure {
    if failure.code != "permission_prompt" {
        return failure;
    }
    Failure::new(
        Kind::Conflict,
        "waiting",
        "The other agent waits for its user, or its terminal shows something else.",
    )
    .with_detail(failure.detail)
}

/// A message ends the view of older rows in its pane. The user may do that, but no agent does
/// it to a person who reads there.
fn shows_the_newest_rows(view: &View) -> Result<(), Failure> {
    if !view.scrolled {
        return Ok(());
    }
    Err(Failure::new(
        Kind::Conflict,
        "busy",
        "Somebody looks at older rows in the terminal of the other agent.",
    ))
}

fn empty(draft: Draft) -> Result<(), Failure> {
    let message = match draft {
        Draft::Empty => return Ok(()),
        Draft::Text => "Somebody left text in the input box of the other agent.",
        Draft::Unreadable => "The other agent shows a menu, or its input box cannot be read.",
    };
    Err(Failure::new(Kind::Conflict, "draft", message))
}

#[cfg(test)]
mod tests;

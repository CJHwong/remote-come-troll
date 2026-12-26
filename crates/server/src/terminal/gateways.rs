//! What the use cases ask of tmux, discovery and the transcripts.
use super::*;
use rc_troll_core::{
    l1_entities::{envelope::TaskId, input_box::View, question::Open, turns::Turns},
    l2_use_cases::boundaries::{
        Activity, AgentGateway, ClockGateway, ConversationGateway, Look, QuestionGateway, Seen,
        Session as Live, SessionGateway, Standing,
    },
};
use std::time::{Duration, Instant};

/// What Claude Code reports while it waits for a choice that an Enter would make.
const DIALOGS: [&str; 4] = [
    "dialog open",
    "permission prompt",
    "sandbox request",
    "worker request",
];

pub(super) struct Gateways<'a> {
    pub config: &'a Config,
    pub discovery: &'a Discovery,
    /// Which sessions the caller may reach.
    pub scope: Scope,
}
impl<'a> Gateways<'a> {
    /// For a person, who can act only on a row that the console shows.
    pub fn console(config: &'a Config, discovery: &'a Discovery) -> Self {
        Self {
            config,
            discovery,
            scope: Scope::Tmux,
        }
    }
}

pub(super) struct Terminal<'a> {
    pub host: Host,
    pub binary: &'a str,
    pub session: Session,
}
impl Terminal<'_> {
    pub fn pane(&self) -> &str {
        &self.session.pane_id
    }
}

fn activity(row: &Session) -> Activity {
    // An open question that the user saw already has the status "idle".
    if row.needs_input {
        return Activity::Waiting;
    }
    match row.status.as_str() {
        // A reply that nobody read yet also calls for the user, but the prompt is free.
        "idle" | "needs_you" => Activity::Idle,
        "busy" => Activity::Busy,
        _ => Activity::Unknown,
    }
}

fn live(row: Session) -> Live<Session> {
    Live {
        id: row.session_id.clone(),
        title: row.title.clone(),
        folder: row.cwd.clone(),
        activity: activity(&row),
        host: row.host.clone(),
        pane: row.pane_id.clone(),
        offline: row.connection == "offline",
        needs_input: row.needs_input,
        agent: rc_troll_agents::find(&row.runtime).map(|agent| agent as &dyn AgentGateway),
        row,
    }
}

fn found(lookup: Lookup) -> Result<Option<Live<Session>>, Failure> {
    match lookup {
        Lookup::Found(session) => Ok(Some(live(*session))),
        Lookup::Ambiguous => Err(Failure::new(
            Kind::Conflict,
            "host",
            "Two machines have this session. Open it from the session list again.",
        )),
        Lookup::Missing => Ok(None),
    }
}

impl SessionGateway for Gateways<'_> {
    type Row = Session;

    async fn find(&self, id: &str, host: Option<&str>) -> Result<Live<Session>, Failure> {
        let session = found(self.discovery.lookup(id, host, self.scope).await)?;
        session.ok_or_else(|| Failure::stale("this session is no longer live"))
    }

    async fn find_now(&self, id: &str, host: &str) -> Result<Option<Live<Session>>, Failure> {
        let lookup = self.discovery.look_now(id, host, self.scope).await;
        found(lookup.map_err(|error| {
            let message = format!("The sessions on {host} could not be read. Try again.");
            Failure::new(Kind::Broken, "scan", message).with_detail(error)
        })?)
    }

    async fn list(&self) -> Vec<Live<Session>> {
        let rows = self.discovery.agents_view().await;
        rows.into_iter().map(live).collect()
    }

    async fn confirms_thread(&self, session: &Live<Session>) -> bool {
        let row = &session.row;
        let agent = rc_troll_agents::find(&row.runtime);
        agent.is_some_and(|agent| agent.takes_id(&row.session_id))
            && self.discovery.confirms_thread(row).await
    }

    async fn open_dialog(&self, session: &Live<Session>) -> Result<Option<String>, String> {
        let reason = self.discovery.claude_waiting_for(&session.row).await?;
        Ok(DIALOGS.contains(&reason.as_str()).then_some(reason))
    }
}

impl<'a> TerminalGateway for Gateways<'a> {
    type Terminal = Terminal<'a>;
    type Guard = OwnedMutexGuard<()>;
    type Image = Attachment;

    fn terminal(&self, session: &Live<Session>) -> Result<Terminal<'a>, Failure> {
        let (host, binary) = destination(self.config, &session.row)?;
        Ok(Terminal {
            host,
            binary,
            session: session.row.clone(),
        })
    }
    async fn lock(&self, session: &Live<Session>) -> OwnedMutexGuard<()> {
        lock_pane(&session.host, &session.pane).await
    }
    async fn verify_owner(&self, terminal: &Terminal<'a>) -> Result<(), Failure> {
        let owner = verify_owner(&terminal.host, terminal.binary, &terminal.session).await;
        owner.map(|_| ())
    }
    async fn verify_reader(&self, terminal: &Terminal<'a>) -> Result<(), Failure> {
        let owner = verify_owner(&terminal.host, terminal.binary, &terminal.session).await?;
        reads_the_pane(&owner)
    }
    async fn look(&self, terminal: &Terminal<'a>) -> Result<String, Failure> {
        capture(&terminal.host, terminal.binary, terminal.pane(), false).await
    }
    async fn look_in_color(&self, terminal: &Terminal<'a>) -> Result<String, Failure> {
        capture(&terminal.host, terminal.binary, terminal.pane(), true).await
    }
    async fn verified_look(&self, terminal: &Terminal<'a>) -> Result<Look, Failure> {
        let look = look(&terminal.host, terminal.binary, terminal.pane());
        let (reader, look) = tokio::join!(self.verify_reader(terminal), look);
        reader?;
        look
    }
    async fn view(&self, terminal: &Terminal<'a>) -> Result<View, Failure> {
        view(&terminal.host, terminal.binary, terminal.pane()).await
    }
    async fn write(
        &self,
        terminal: &Terminal<'a>,
        text: &str,
        input: Input,
    ) -> Result<(), Failure> {
        write_text(
            &terminal.host,
            terminal.binary,
            terminal.pane(),
            text,
            input,
        )
        .await
    }
    async fn press(&self, terminal: &Terminal<'a>, key: &str) -> Result<(), String> {
        press_key(&terminal.host, terminal.binary, terminal.pane(), key).await
    }
    async fn store_image(
        &self,
        terminal: &Terminal<'a>,
        image: Attachment,
    ) -> Result<String, Failure> {
        stage_image(self.config, &terminal.session, &terminal.host, image).await
    }
}

impl ClockGateway for Gateways<'_> {
    fn now(&self) -> Instant {
        Instant::now()
    }
    async fn sleep(&self, time: Duration) {
        tokio::time::sleep(time).await;
    }
    async fn within<Work>(&self, limit: Duration, work: Work) -> Option<Work::Output>
    where
        Work: Future + Send,
        Work::Output: Send,
    {
        tokio::time::timeout(limit, work).await.ok()
    }
}

impl QuestionGateway<Session> for Store {
    async fn question(&self, session: &Live<Session>) -> Result<Option<Open>, Failure> {
        Store::question(self, &session.row).await
    }
}

impl ConversationGateway<Session> for Store {
    async fn standing(&self, session: &Live<Session>) -> Result<Standing, Failure> {
        let standing = |turns: &Turns, _| Standing {
            step: turns.step(),
            rights: turns.rights.clone(),
        };
        let standing = self.turns(&session.row, standing).await?;
        standing.ok_or_else(|| {
            Failure::new(
                Kind::Broken,
                "transcript",
                "The server does not find the conversation of the session that asks.",
            )
        })
    }
    async fn seen(&self, session: &Live<Session>, task: &TaskId) -> Result<Seen, Failure> {
        let seen = |turns: &Turns, quiet| Seen {
            course: turns.find(task).cloned(),
            quiet,
        };
        let seen = self.turns(&session.row, seen).await?;
        Ok(seen.unwrap_or(Seen {
            course: None,
            quiet: Duration::ZERO,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_open_question_waits_for_the_user() {
        for (status, needs_input, expected) in [
            ("idle", false, Activity::Idle),
            ("needs_you", false, Activity::Idle),
            ("needs_you", true, Activity::Waiting),
            ("idle", true, Activity::Waiting),
            ("busy", false, Activity::Busy),
            ("busy", true, Activity::Waiting),
            ("unknown", false, Activity::Unknown),
            ("", false, Activity::Unknown),
        ] {
            let row = Session {
                status: status.into(),
                needs_input,
                ..Session::default()
            };
            assert_eq!(activity(&row), expected, "{status} {needs_input}");
        }
    }
}

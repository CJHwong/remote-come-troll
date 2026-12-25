//! Answer an open question with the keys its client expects. Every key follows a look
//! at the screen, so a client that draws something unexpected gets no more keys.
use super::{
    boundaries::{
        AgentGateway, Answering, ClockGateway, QuestionGateway, Session, TerminalGateway,
    },
    open_terminal::{known_agent, open_terminal},
    requests::{MAX_ID, Requests},
    send_message::SEND_BUDGET,
};
use crate::l1_entities::{
    dialog::Dialog,
    failure::{Failure, Kind},
    message::{Input, valid_input},
    question::{Answer, Open, Question},
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// A client redraws within milliseconds. A remote machine adds a round trip per look.
const REDRAW: Duration = Duration::from_secs(4);
const RECORDED: Duration = Duration::from_secs(5);
const LOOK_EVERY: Duration = Duration::from_millis(80);
const MAX_OTHER: usize = 2_000;

pub struct Reply<'a> {
    pub session: &'a str,
    /// The id of the question the page shows.
    pub question: &'a str,
    pub request: &'a str,
    /// Where the page saw the session.
    pub host: &'a str,
    pub pane: &'a str,
    pub answers: Vec<Answer>,
}

fn changed() -> Failure {
    Failure::new(
        Kind::Conflict,
        "question_changed",
        "Nothing was sent. The question has changed or is already answered.",
    )
}
fn elsewhere() -> Failure {
    Failure::new(
        Kind::Conflict,
        "question_moved",
        "Nothing was sent. The terminal does not show this question from its start. Answer it in the terminal.",
    )
}
fn halted(detail: &str) -> Failure {
    Failure::new(
        Kind::Broken,
        "unconfirmed",
        "The answer may be incomplete. Check the terminal before you continue.",
    )
    .with_detail(detail)
}

/// Give one set of answers, at most once per request id within the memory of `requests`.
pub async fn answer_question<Gateways, Questions>(
    gateways: &Gateways,
    questions: &Questions,
    requests: &Requests,
    reply: Reply<'_>,
) -> Result<(), Failure>
where
    Gateways: TerminalGateway + ClockGateway,
    Questions: QuestionGateway<Gateways::Row>,
{
    if reply.request.is_empty() || reply.request.len() > MAX_ID {
        return Err(Failure::new(
            Kind::Invalid,
            "request",
            "A valid request id is required.",
        ));
    }
    let typed = |text: &str| {
        text.is_empty() || (text.len() <= MAX_OTHER && valid_input(text, Input::Typed))
    };
    if !reply.answers.iter().all(|answer| typed(&answer.other)) {
        return Err(Failure::new(
            Kind::Invalid,
            "answers",
            "An answer of your own must be one line of at most 2,000 bytes.",
        ));
    }
    let key = format!("{}/{}/answer/{}", reply.host, reply.session, reply.request);
    requests
        .once(&key, answer_in_time(gateways, questions, &reply))
        .await
}

async fn answer_in_time<Gateways, Questions>(
    gateways: &Gateways,
    questions: &Questions,
    reply: &Reply<'_>,
) -> Result<(), Failure>
where
    Gateways: TerminalGateway + ClockGateway,
    Questions: QuestionGateway<Gateways::Row>,
{
    let written = AtomicBool::new(false);
    let work = answer(gateways, questions, reply, &written);
    match gateways.within(SEND_BUDGET, work).await {
        Some(Err(error)) if written.load(Ordering::Relaxed) && error.code != "unconfirmed" => {
            Err(halted(&error.message))
        }
        Some(result) => result,
        None if written.load(Ordering::Relaxed) => {
            Err(halted("the terminal did not answer in time"))
        }
        None => Err(Failure::new(
            Kind::Late,
            "timeout",
            "Nothing was sent. The terminal did not answer in time.",
        )),
    }
}

async fn answer<Gateways, Questions>(
    gateways: &Gateways,
    questions: &Questions,
    reply: &Reply<'_>,
    written: &AtomicBool,
) -> Result<(), Failure>
where
    Gateways: TerminalGateway + ClockGateway,
    Questions: QuestionGateway<Gateways::Row>,
{
    let expected = Some((reply.host, reply.pane));
    let held = open_terminal(gateways, reply.session, expected).await?;
    let session = gateways.find(reply.session, Some(reply.host)).await?;
    // Nobody can read the transcript of an unknown agent, so its question would look changed.
    let agent = known_agent(&session)?;
    // Read the question again under the pane lock. The page may be seconds behind.
    let open = questions.question(&session).await?;
    let open = open
        .filter(|open| open.id == reply.question)
        .ok_or_else(changed)?;
    if !fit(&reply.answers, &open) {
        return Err(Failure::new(
            Kind::Invalid,
            "answers",
            "Answer every question first.",
        ));
    }
    let client = Client {
        gateways,
        terminal: &held.terminal,
        agent,
        written,
    };
    let first = client.look().await?;
    if !first.is_some_and(|dialog| dialog.shows(&open, 0) && dialog.untyped(&open.questions[0])) {
        return Err(elsewhere());
    }
    client.answer_all(&open, &reply.answers).await?;
    recorded(gateways, questions, &session, &open).await
}

fn fit(answers: &[Answer], open: &Open) -> bool {
    open.questions.len() == answers.len()
        && open
            .questions
            .iter()
            .zip(answers)
            .all(|(question, answer)| answer.fits(question))
}

/// Wait until the transcript no longer has the question open.
async fn recorded<Gateways, Questions>(
    gateways: &Gateways,
    questions: &Questions,
    session: &Session<Gateways::Row>,
    open: &Open,
) -> Result<(), Failure>
where
    Gateways: TerminalGateway + ClockGateway,
    Questions: QuestionGateway<Gateways::Row>,
{
    let end = gateways.now() + RECORDED;
    while gateways.now() < end {
        // A failed read says nothing about the answer, so look again.
        if let Ok(now) = questions.question(session).await
            && now.is_none_or(|now| now.id != open.id)
        {
            return Ok(());
        }
        gateways.sleep(LOOK_EVERY).await;
    }
    Err(halted("the agent did not record the answer"))
}

/// The client that shows the question, in a pane this use case holds.
struct Client<'a, Gateways: TerminalGateway> {
    gateways: &'a Gateways,
    terminal: &'a Gateways::Terminal,
    agent: &'static dyn AgentGateway,
    written: &'a AtomicBool,
}
impl<Gateways: TerminalGateway + ClockGateway> Client<'_, Gateways> {
    async fn look(&self) -> Result<Option<Dialog>, Failure> {
        let screen = self.gateways.look(self.terminal).await?;
        Ok(self.agent.dialog(&screen))
    }
    async fn until(
        &self,
        what: &str,
        ready: impl Fn(&Dialog) -> bool + Send,
    ) -> Result<Dialog, Failure> {
        let end = self.gateways.now() + REDRAW;
        loop {
            if let Some(dialog) = self.look().await?.filter(|dialog| ready(dialog)) {
                return Ok(dialog);
            }
            if self.gateways.now() >= end {
                return Err(halted(what));
            }
            self.gateways.sleep(LOOK_EVERY).await;
        }
    }
    async fn press(&self, key: &str) -> Result<(), Failure> {
        self.written.store(true, Ordering::Relaxed);
        self.gateways
            .press(self.terminal, key)
            .await
            .map_err(|message| halted(&message))
    }
    async fn digit(&self, number: usize) -> Result<(), Failure> {
        self.press(&number.to_string()).await
    }
    async fn write(&self, text: &str) -> Result<(), Failure> {
        // Codex takes an Enter right after fast text as part of a paste, and the note
        // is lost. A marked paste has a clear end.
        let input = if self.agent.answering() == Answering::Note {
            Input::Pasted
        } else {
            Input::Typed
        };
        self.gateways
            .write(self.terminal, text, input)
            .await
            .map_err(|error| halted(&error.message))?;
        self.until("the typed answer is not on the screen", |dialog| {
            dialog.has(text)
        })
        .await?;
        Ok(())
    }

    /// One answer ends the question, so the client moves on by itself.
    async fn answer_one(
        &self,
        dialog: &Dialog,
        question: &Question,
        answer: &Answer,
    ) -> Result<(), Failure> {
        if let Some(place) = answer.picked.first() {
            return self.digit(place + 1).await;
        }
        let other = question.choices.len() + 1;
        if self.agent.answering() == Answering::Note {
            // A digit would send "None of the above" before the note is written.
            let from = dialog
                .focus()
                .ok_or_else(|| halted("no row has the focus"))?;
            for _ in from..other {
                self.press("Down").await?;
            }
            self.until("the last row has no focus", |dialog| {
                dialog.focus() == Some(other)
            })
            .await?;
            self.press("Tab").await?;
        } else {
            self.digit(other).await?;
        }
        self.write(&answer.other).await?;
        self.press("Enter").await
    }

    async fn answer_many(
        &self,
        dialog: &Dialog,
        question: &Question,
        answer: &Answer,
    ) -> Result<(), Failure> {
        let wanted = |place: usize| Some(answer.picked.contains(&place));
        let ticked =
            |dialog: &Dialog, place: usize| dialog.row(place + 1).and_then(|row| row.ticked);
        for place in 0..question.choices.len() {
            // Someone at the terminal may have ticked a choice already.
            if ticked(dialog, place) != wanted(place) {
                self.digit(place + 1).await?;
            }
        }
        self.until("the ticked choices differ", |dialog| {
            (0..question.choices.len()).all(|place| ticked(dialog, place) == wanted(place))
        })
        .await?;
        if !answer.other.is_empty() {
            self.digit(question.choices.len() + 1).await?;
            self.write(&answer.other).await?;
        }
        self.press("Tab").await?;
        let moved =
            |dialog: &Dialog| dialog.on_next || !dialog.has(&question.text) || dialog.review();
        if self.until("the question did not end", moved).await?.on_next {
            self.press("Enter").await?;
        }
        Ok(())
    }

    async fn answer_all(&self, open: &Open, answers: &[Answer]) -> Result<(), Failure> {
        for (place, (question, answer)) in open.questions.iter().zip(answers).enumerate() {
            let here = |dialog: &Dialog| dialog.shows(open, place) && dialog.untyped(question);
            let dialog = self
                .until("the next question is not on the screen", here)
                .await?;
            if question.many {
                self.answer_many(&dialog, question, answer).await?;
            } else {
                self.answer_one(&dialog, question, answer).await?;
            }
        }
        if self.agent.answering() == Answering::Note || open.questions.len() == 1 {
            return Ok(());
        }
        // The last page names every answer. Send it only if they are the ones asked for.
        let complete = |dialog: &Dialog| {
            dialog.review()
                && open
                    .questions
                    .iter()
                    .zip(answers)
                    .all(|(question, answer)| {
                        dialog.has(&answer.other)
                            && answer
                                .picked
                                .iter()
                                .all(|place| dialog.has(&question.choices[*place].label))
                    })
        };
        self.until("the list of answers differs", complete).await?;
        self.digit(1).await
    }
}

#[cfg(test)]
mod tests;

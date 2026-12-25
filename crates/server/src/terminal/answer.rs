//! Answer an open question with the keys its client expects. Every key follows a look
//! at the screen, so a client that draws something unexpected gets no more keys.
use super::*;
use crate::transcripts::Store;
use rc_troll_agents::{Agent, Answering, question::Dialog};
use rc_troll_core::l1_entities::question::{Answer, Open, Question};
use std::{sync::atomic::AtomicBool, time::Duration};
use tokio::time::Instant;

/// A client redraws within milliseconds. A remote machine adds a round trip per look.
const REDRAW: Duration = Duration::from_secs(4);
const RECORDED: Duration = Duration::from_secs(5);
const LOOK_EVERY: Duration = Duration::from_millis(80);
const MAX_OTHER: usize = 2_000;

pub struct Request<'a> {
    pub question: &'a str,
    pub request: &'a str,
    pub host: &'a str,
    pub pane: &'a str,
    pub answers: Vec<Answer>,
}

fn changed() -> ApiError {
    ApiError::new(
        409,
        "question_changed",
        "Nothing was sent. The question has changed or is already answered.",
    )
}
fn elsewhere() -> ApiError {
    ApiError::new(
        409,
        "question_moved",
        "Nothing was sent. The terminal does not show this question from its start. Answer it in the terminal.",
    )
}
fn halted(detail: &str) -> ApiError {
    let mut error = ApiError::new(
        502,
        "unconfirmed",
        "The answer may be incomplete. Check the terminal before you continue.",
    );
    error.detail = detail.into();
    error
}

struct Client<'a> {
    target: &'a TerminalTarget<'a>,
    agent: &'static dyn Agent,
    written: &'a AtomicBool,
}
impl Client<'_> {
    async fn look(&self) -> Result<Option<Dialog>, ApiError> {
        let screen = capture(
            &self.target.host,
            self.target.binary,
            &self.target.pane,
            false,
        )
        .await?;
        Ok(self.agent.dialog(&screen))
    }
    async fn until(&self, what: &str, ready: impl Fn(&Dialog) -> bool) -> Result<Dialog, ApiError> {
        let end = Instant::now() + REDRAW;
        loop {
            if let Some(dialog) = self.look().await?.filter(|dialog| ready(dialog)) {
                return Ok(dialog);
            }
            if Instant::now() >= end {
                return Err(halted(what));
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }
    async fn press(&self, key: &str) -> Result<(), ApiError> {
        self.written.store(true, Ordering::Relaxed);
        let args = ["send-keys", "-t", &self.target.pane, key];
        tmux(&self.target.host, self.target.binary, &args, None)
            .await
            .map_err(|message| halted(&message))?;
        Ok(())
    }
    async fn digit(&self, number: usize) -> Result<(), ApiError> {
        self.press(&number.to_string()).await
    }
    async fn write(&self, text: &str) -> Result<(), ApiError> {
        let target = self.target;
        // Codex takes an Enter right after fast text as part of a paste, and the note
        // is lost. A marked paste has a clear end.
        let mode = if self.agent.answering() == Answering::Note {
            InputMode::Pasted
        } else {
            InputMode::Typed
        };
        write_text(&target.host, target.binary, &target.pane, text, mode)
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
    ) -> Result<(), ApiError> {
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
    ) -> Result<(), ApiError> {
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
            |dialog: &Dialog| dialog.on_next() || !dialog.has(&question.text) || dialog.review();
        if self
            .until("the question did not end", moved)
            .await?
            .on_next()
        {
            self.press("Enter").await?;
        }
        Ok(())
    }

    async fn answer_all(&self, open: &Open, answers: &[Answer]) -> Result<(), ApiError> {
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

async fn run(
    config: &Config,
    discovery: &Discovery,
    store: &Store,
    id: &str,
    request: &Request<'_>,
    written: &AtomicBool,
) -> Result<Value, ApiError> {
    let expected = (request.host, request.pane);
    let target = resolve_terminal(config, discovery, id, Some(expected)).await?;
    let session = lookup_session(discovery, id, Some(request.host)).await?;
    // Nobody can read the transcript of an unknown agent, so its question would look changed.
    let agent = known_agent(&session)?;
    // Read the question again under the pane lock. The page may be seconds behind.
    let open = store.question(&session).await?;
    let open = open
        .filter(|open| open.id == request.question)
        .ok_or_else(changed)?;
    let fits = open.questions.len() == request.answers.len()
        && open
            .questions
            .iter()
            .zip(&request.answers)
            .all(|(question, answer)| answer.fits(question));
    if !fits {
        return Err(ApiError::new(
            400,
            "answers",
            "Answer every question first.",
        ));
    }
    let client = Client {
        target: &target,
        agent,
        written,
    };
    let first = client.look().await?;
    if !first.is_some_and(|dialog| dialog.shows(&open, 0) && dialog.untyped(&open.questions[0])) {
        return Err(elsewhere());
    }
    client.answer_all(&open, &request.answers).await?;
    let end = Instant::now() + RECORDED;
    while Instant::now() < end {
        // A failed read says nothing about the answer, so look again.
        if let Ok(now) = store.question(&session).await
            && now.is_none_or(|now| now.id != open.id)
        {
            return Ok(json!({"ok":true}));
        }
        tokio::time::sleep(LOOK_EVERY).await;
    }
    Err(halted("the agent did not record the answer"))
}

pub async fn answer(
    config: &Config,
    discovery: &Discovery,
    store: &Store,
    id: &str,
    request: Request<'_>,
) -> Result<Value, ApiError> {
    if request.request.is_empty() || request.request.len() > requests::MAX_ID {
        return Err(ApiError::new(
            400,
            "request",
            "A valid request id is required.",
        ));
    }
    let typed = |text: &str| {
        text.is_empty() || (text.len() <= MAX_OTHER && valid_input(text, InputMode::Typed))
    };
    if !request.answers.iter().all(|answer| typed(&answer.other)) {
        return Err(ApiError::new(
            400,
            "answers",
            "An answer of your own must be one line of at most 2,000 bytes.",
        ));
    }
    let key = format!("{}/{id}/answer/{}", request.host, request.request);
    if let Some(earlier) = requests::begin(&key) {
        return earlier;
    }
    let _pending = requests::Pending(&key);
    let written = AtomicBool::new(false);
    let work = run(config, discovery, store, id, &request, &written);
    let result = match tokio::time::timeout(SEND_BUDGET, work).await {
        Ok(Err(error)) if written.load(Ordering::Relaxed) && error.code != "unconfirmed" => {
            Err(halted(&error.message))
        }
        Ok(result) => result,
        Err(_) if written.load(Ordering::Relaxed) => {
            Err(halted("the terminal did not answer in time"))
        }
        Err(_) => Err(ApiError::new(
            504,
            "timeout",
            "Nothing was sent. The terminal did not answer in time.",
        )),
    };
    requests::finish(&key, &result);
    result
}

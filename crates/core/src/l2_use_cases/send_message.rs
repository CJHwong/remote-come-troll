//! Send one message to an agent: check, paste, check again, then Enter.
use super::{
    boundaries::{ClockGateway, Readiness, Session, TerminalGateway},
    open_terminal::{known_agent, live_session, still_there},
    requests::{MAX_ID, Requests},
};
use crate::l1_entities::{
    failure::{Failure, Kind},
    message::{Input, Part, check_message, sendable},
    safety::Safety,
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// One send gets this long on the server. It ends before the browser's 30 second
/// limit, so the server, not a browser abort, decides what the user is told.
pub(super) const SEND_BUDGET: Duration = Duration::from_secs(25);

pub struct Message<'a, Image> {
    pub session: &'a str,
    pub text: &'a str,
    /// Where the page saw the session.
    pub host: Option<&'a str>,
    pub pane: Option<&'a str>,
    pub parts: Vec<Part<Image>>,
    pub request: Option<&'a str>,
}

/// The text is in the terminal draft, and the Enter was never pressed, because the
/// check before it failed. The reason tells the user what to review.
fn draft_only(source: Failure) -> Failure {
    Failure::new(
        Kind::Broken,
        "draft_only",
        format!(
            "The text is in the terminal draft but was not submitted: {} Review the terminal.",
            source.message
        ),
    )
    .with_detail(source.code)
}

/// Deliver one message, at most once per request id within the memory of `requests`.
pub async fn send_message<Gateways: TerminalGateway + ClockGateway>(
    gateways: &Gateways,
    safety: &Safety<'_>,
    requests: &Requests,
    message: Message<'_, Gateways::Image>,
) -> Result<(), Failure> {
    let request = message.request.filter(|request| !request.is_empty());
    if request.is_some_and(|request| request.len() > MAX_ID) {
        return Err(Failure::new(
            Kind::Invalid,
            "request",
            "The request id is too long.",
        ));
    }
    let host = message.host.unwrap_or_default();
    let key = request.map(|request| format!("{host}/{}/{request}", message.session));
    let work = deliver_in_time(gateways, safety, message);
    match key {
        Some(key) => requests.once(&key, work).await,
        None => work.await,
    }
}

async fn deliver_in_time<Gateways: TerminalGateway + ClockGateway>(
    gateways: &Gateways,
    safety: &Safety<'_>,
    message: Message<'_, Gateways::Image>,
) -> Result<(), Failure> {
    let written = AtomicBool::new(false);
    in_time(
        gateways,
        &written,
        deliver(gateways, safety, message, &written),
    )
    .await
}

/// Stop a delivery that takes too long. `written` tells whether the text may be in the pane.
pub(super) async fn in_time<Gateways: ClockGateway, Value: Send>(
    gateways: &Gateways,
    written: &AtomicBool,
    delivery: impl Future<Output = Result<Value, Failure>> + Send,
) -> Result<Value, Failure> {
    match gateways.within(SEND_BUDGET, delivery).await {
        Some(result) => result,
        None if written.load(Ordering::Relaxed) => {
            Err(Failure::unconfirmed("the terminal did not answer in time"))
        }
        None => Err(Failure::new(
            Kind::Late,
            "timeout",
            "Not sent. The terminal did not answer in time.",
        )),
    }
}

async fn deliver<Gateways: TerminalGateway>(
    gateways: &Gateways,
    safety: &Safety<'_>,
    message: Message<'_, Gateways::Image>,
    written: &AtomicBool,
) -> Result<(), Failure> {
    check_message(&message.parts, message.text, safety.max_message_bytes)?;
    let session = live_session(gateways, message.session, message.host).await?;
    still_there(&session, message.host, message.pane)?;
    let agent = known_agent(&session)?;
    let refused = message.parts.iter().find_map(|part| match part {
        Part::Paste(text) => agent.refuses_paste(text),
        Part::Image(_) => None,
    });
    if let Some(reason) = refused {
        return Err(reason);
    }
    let terminal = gateways.terminal(&session)?;
    let _guard = gateways.lock(&session).await;
    let delivery = Delivery {
        gateways,
        safety,
        session: &session,
        terminal: &terminal,
        text: message.text,
    };
    delivery.check().await?;
    if message.parts.is_empty() {
        return delivery.send(written).await;
    }
    let pastes = delivery.prepare(message.parts).await?;
    written.store(true, Ordering::Relaxed);
    delivery.paste(&pastes).await?;
    delivery.submit().await
}

/// One message on its way to one locked pane.
pub(super) struct Delivery<'a, Gateways: TerminalGateway> {
    pub gateways: &'a Gateways,
    pub safety: &'a Safety<'a>,
    pub session: &'a Session<Gateways::Row>,
    pub terminal: &'a Gateways::Terminal,
    pub text: &'a str,
}
/// A text that the user attached keeps its own lines, so its last word never touches the next
/// part.
fn end_of_line(text: &str) -> &'static str {
    if text.ends_with('\n') { "" } else { "\n" }
}
impl<Gateways: TerminalGateway> Delivery<'_, Gateways> {
    /// The client is free, the pane is still its own, and no prompt or menu is on the screen.
    pub async fn check(&self) -> Result<(), Failure> {
        self.check_client().await?;
        if !self.safety.refuse_on_prompt {
            return self.gateways.verify_reader(self.terminal).await;
        }
        let look = self.gateways.verified_look(self.terminal).await?;
        let agent = known_agent(self.session)?;
        if agent.shows_menu(&look.view) {
            let name = agent.name();
            return Err(Failure::new(
                Kind::Conflict,
                "permission_prompt",
                format!("{name} shows a menu or another view. Close it in the terminal first."),
            ));
        }
        let Some(marker) = self.safety.open_prompt(&look.text) else {
            return Ok(());
        };
        Err(Failure::new(
            Kind::Conflict,
            "permission_prompt",
            "A prompt is open in the terminal. Review it before sending.",
        )
        .with_detail(marker))
    }

    /// Paste the text and press Enter.
    pub async fn send(&self, written: &AtomicBool) -> Result<(), Failure> {
        written.store(true, Ordering::Relaxed);
        self.gateways
            .write(self.terminal, &sendable(self.text), Input::Message)
            .await?;
        self.submit().await
    }

    async fn check_client(&self) -> Result<(), Failure> {
        let agent = known_agent(self.session)?;
        if let Some(reason) = agent.refuses(self.text) {
            return Err(reason);
        }
        match agent.readiness() {
            Readiness::ConfirmedThread => self.check_thread(agent.name()).await,
            Readiness::LiveStatus => self.check_status(agent.name()).await,
        }
    }

    async fn check_thread(&self, name: &str) -> Result<(), Failure> {
        // This holds whatever the safety setting says: the text could reach another thread.
        if !self.gateways.confirms_thread(self.session).await {
            return Err(Failure::new(
                Kind::Conflict,
                "thread_unknown",
                format!("Cannot verify which {name} thread owns this pane."),
            ));
        }
        if self.safety.refuse_on_prompt && self.session.needs_input {
            return Err(Failure::new(
                Kind::Conflict,
                "permission_prompt",
                format!("{name} needs input. Review the terminal before sending."),
            ));
        }
        Ok(())
    }

    async fn check_status(&self, name: &str) -> Result<(), Failure> {
        if !self.safety.refuse_on_prompt {
            return Ok(());
        }
        let dialog = self.gateways.open_dialog(self.session).await.map_err(|_| {
            Failure::new(
                Kind::Conflict,
                "status_unavailable",
                format!("Could not verify the current {name} session status."),
            )
        })?;
        let Some(dialog) = dialog else { return Ok(()) };
        Err(Failure::new(
            Kind::Conflict,
            "permission_prompt",
            format!("{name} has an open dialog. Review the terminal before sending."),
        )
        .with_detail(dialog))
    }

    /// Turn every part into text to paste. An image becomes its path on the machine.
    async fn prepare(&self, parts: Vec<Part<Gateways::Image>>) -> Result<Vec<String>, Failure> {
        let agent = known_agent(self.session)?;
        let mut pastes = Vec::with_capacity(parts.len() + 1);
        let mut uploaded = false;
        for part in parts {
            pastes.push(match part {
                Part::Paste(text) => (sendable(&text), end_of_line(&text)),
                Part::Image(image) => {
                    uploaded = true;
                    let path = self.gateways.store_image(self.terminal, image).await?;
                    (path, agent.after_image())
                }
            });
        }
        if !self.text.trim().is_empty() {
            pastes.push((sendable(self.text), ""));
        }
        // Nothing follows the last part.
        if let Some((_, end)) = pastes.last_mut() {
            *end = "";
        }
        // Uploading can take several seconds. Check the same agent, pane,
        // thread and prompt again while holding the per-pane send lock.
        if uploaded {
            self.check().await?;
        }
        Ok(pastes.into_iter().map(|(paste, end)| paste + end).collect())
    }

    /// Agents recognize an image when its path arrives as its own bracketed paste.
    async fn paste(&self, pastes: &[String]) -> Result<(), Failure> {
        for (index, paste) in pastes.iter().enumerate() {
            let sent = self
                .gateways
                .write(self.terminal, paste, Input::Pasted)
                .await;
            // After the first paste, any failure leaves part of the message in the draft.
            sent.map_err(|error| match index {
                0 => error,
                _ => Failure::unconfirmed(&error.message),
            })?;
        }
        Ok(())
    }

    /// Check once more, then press Enter. The check catches a dialog that opened while
    /// the text crossed the transport, because the Enter would answer it.
    async fn submit(&self) -> Result<(), Failure> {
        self.check().await.map_err(draft_only)?;
        // The text is already in the draft, so a failure here leaves the outcome uncertain.
        self.gateways
            .press(self.terminal, "Enter")
            .await
            .map_err(|message| Failure::unconfirmed(&message))
    }
}

#[cfg(test)]
mod tests;

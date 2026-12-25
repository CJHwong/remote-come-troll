//! Why an action did not finish, in words for the user.

/// What kind of failure it is. The web layer picks a status for each kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The request itself is wrong.
    Invalid,
    /// Nothing has this name.
    Missing,
    TooLarge,
    /// The session, the pane or the client is not in the state the request needs.
    Conflict,
    /// The terminal or the machine behind it failed.
    Broken,
    Busy,
    /// Too much waits already. Some of it must end first.
    Full,
    Late,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub kind: Kind,
    pub code: &'static str,
    pub message: String,
    pub detail: String,
}
impl Failure {
    pub fn new(kind: Kind, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            code,
            message: message.into(),
            detail: String::new(),
        }
    }
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }
    /// The text may be in the terminal, so nobody may send it again without a look.
    pub fn may_have_arrived(&self) -> bool {
        matches!(self.code, "unconfirmed" | "draft_only")
    }
    /// The session is not where the page last saw it.
    pub fn stale(message: &str) -> Self {
        Self::new(Kind::Conflict, "stale", message)
    }
    /// A write may have reached the pane: a paste or an Enter failed in a way that does
    /// not prove the terminal did nothing. Never retry this automatically.
    pub fn unconfirmed(source: &str) -> Self {
        Self::new(
            Kind::Broken,
            "unconfirmed",
            "Delivery is uncertain. The text may be in the terminal draft or already sent. Check the terminal before you send again.",
        )
        .with_detail(source)
    }
}

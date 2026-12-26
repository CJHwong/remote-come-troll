use crate::l1_entities::{
    dialog::Dialog,
    failure::Failure,
    input_box::{Draft, View},
    rights::Rights,
};

/// How one coding agent takes messages and answers.
pub trait AgentGateway: Send + Sync {
    /// Its name in text for the user.
    fn name(&self) -> &'static str;
    /// The question the client shows now, read from the visible pane.
    fn dialog(&self, screen: &str) -> Option<Dialog>;
    fn answering(&self) -> Answering;
    /// Why this message must not go to the client, if there is a reason.
    fn refuses(&self, text: &str) -> Option<Failure>;
    /// The same for text that arrives as one paste beside a message.
    fn refuses_paste(&self, text: &str) -> Option<Failure>;
    /// What must stand between the path of a picture and the next part. A client that shows a
    /// mark for the picture writes a space behind it.
    fn after_image(&self) -> &'static str;
    /// Whether the client opens a file that this text names, before its agent can ask for it.
    fn opens_files(&self, text: &str) -> bool;
    fn readiness(&self) -> Readiness;
    /// Whether a person left text in the input box.
    fn draft(&self, view: &View) -> Draft;
    /// Whether the client shows a menu or another view for sure, so that a text would not
    /// become a message, and an Enter could choose something.
    fn shows_menu(&self, view: &View) -> bool;
    /// What the client lets its agent do, if the screen names it. A transcript can be older
    /// than the screen, because a person may change the mode without a message.
    fn shown_rights(&self, view: &View) -> Option<Rights>;
}

/// How a client takes an answer that is not in the list, and how a set of answers ends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Answering {
    /// A digit opens a row to type in. The client shows a set once more before it takes it.
    OwnRow,
    /// Tab opens a note on the last row, and the text must be a marked paste.
    Note,
}

/// What shows that a client is free for a message.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    /// The client reports what it waits for.
    LiveStatus,
    /// Only the events tell, and they must belong to the thread in this pane.
    ConfirmedThread,
}

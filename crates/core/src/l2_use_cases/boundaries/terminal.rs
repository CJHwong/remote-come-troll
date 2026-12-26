use super::{Session, SessionGateway};
use crate::l1_entities::{failure::Failure, input_box::View, message::Input};

/// One look at a pane.
pub struct Look {
    /// The plain text, with some older rows above the visible ones.
    pub text: String,
    /// What the client draws now.
    pub view: View,
}

pub trait TerminalGateway: SessionGateway {
    /// One pane on one machine, and the agent that must own it.
    type Terminal: Send + Sync;
    type Guard: Send;
    type Image: Send;

    /// Name the terminal of a session. This does not touch it.
    fn terminal(&self, session: &Session<Self::Row>) -> Result<Self::Terminal, Failure>;
    /// Wait for the pane. No other action writes to it while the guard lives.
    fn lock(&self, session: &Session<Self::Row>) -> impl Future<Output = Self::Guard> + Send;
    /// Fail unless the pane still holds the agent of the session.
    fn verify_owner(
        &self,
        terminal: &Self::Terminal,
    ) -> impl Future<Output = Result<(), Failure>> + Send;
    /// The same, and fail also when another program reads the pane, such as the shell after a
    /// person pressed Ctrl+Z, or an editor that the agent opened. It would run a message as a
    /// command. Keys may go there: `fg` brings the agent back.
    fn verify_reader(
        &self,
        terminal: &Self::Terminal,
    ) -> impl Future<Output = Result<(), Failure>> + Send;
    /// The plain visible text. It checks no owner.
    fn look(
        &self,
        terminal: &Self::Terminal,
    ) -> impl Future<Output = Result<String, Failure>> + Send;
    /// The same text with its color codes.
    fn look_in_color(
        &self,
        terminal: &Self::Terminal,
    ) -> impl Future<Output = Result<String, Failure>> + Send;
    /// `verify_reader`, `look` and `view` in one step, so a remote machine can do them in one
    /// round trip. A failed check wins over a failed look.
    fn verified_look(
        &self,
        terminal: &Self::Terminal,
    ) -> impl Future<Output = Result<Look, Failure>> + Send;
    /// The rows with their color codes and the cursor, all from one moment. It checks no
    /// owner.
    fn view(&self, terminal: &Self::Terminal)
    -> impl Future<Output = Result<View, Failure>> + Send;
    /// Put text in the pane. The failure is `unconfirmed` when the text may be there.
    fn write(
        &self,
        terminal: &Self::Terminal,
        text: &str,
        input: Input,
    ) -> impl Future<Output = Result<(), Failure>> + Send;
    /// Press one named key. After an error the key may still have arrived.
    fn press(
        &self,
        terminal: &Self::Terminal,
        key: &str,
    ) -> impl Future<Output = Result<(), String>> + Send;
    /// Save an image on the machine of the pane and return its path there.
    fn store_image(
        &self,
        terminal: &Self::Terminal,
        image: Self::Image,
    ) -> impl Future<Output = Result<String, Failure>> + Send;
}

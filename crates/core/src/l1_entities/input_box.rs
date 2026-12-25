//! The input box of a client, as its terminal shows it.

/// One picture of a pane.
pub struct View {
    /// The rows from the top, with their color codes.
    pub rows: Vec<String>,
    /// The column and the row of the cursor. Both count from 0.
    pub cursor: (usize, usize),
    /// The terminal shows older rows, so the picture is not what the client draws now.
    pub scrolled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Draft {
    /// Nothing, or only spaces, or a hint of the client.
    Empty,
    /// Text of a person, which a new message would join.
    Text,
    /// The box has a form that this version does not know. Never write into it.
    Unreadable,
}

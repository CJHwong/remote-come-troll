//! Text for a terminal, and a message with its attachments.
use super::failure::{Failure, Kind};
use std::borrow::Cow;

/// How text reaches the program in the pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Typed,
    Pasted,
    /// The text of a message, as one paste. The Enter is a separate step, so the target
    /// can be checked once more before the Enter answers whatever is on screen.
    Message,
}

pub fn valid_input(text: &str, input: Input) -> bool {
    !text.is_empty()
        && !text
            .chars()
            .any(|c| c.is_control() && !(input == Input::Pasted && matches!(c, '\n' | '\r' | '\t')))
}

/// The text as it goes into the input box. For a last word such as `@notes` or `$name`, a
/// client can open a list, and the Enter then picks from the list and sends nothing. A space
/// closes the list. The clients cut it off again.
pub fn with_closed_list(text: &str) -> Cow<'_, str> {
    let last = text.lines().last().unwrap_or_default();
    if last.contains(['@', '$']) {
        Cow::Owned(format!("{text} "))
    } else {
        Cow::Borrowed(text)
    }
}

pub enum Part<Image> {
    Image(Image),
    Paste(String),
}

// Count UTF-8 bytes across the whole draft. Each paste will be replayed as
// terminal input, so apply the same control-character rules as a manual paste.
fn check_parts<Image>(parts: &[Part<Image>], text: &str, limit: usize) -> Result<(), Failure> {
    if !parts.is_empty() && !text.is_empty() && !valid_input(text, Input::Pasted) {
        return Err(Failure::new(
            Kind::Invalid,
            "paste",
            "The caption contains unsupported control characters.",
        ));
    }
    let mut size = text.len();
    for part in parts {
        let Part::Paste(paste) = part else { continue };
        if paste.trim().is_empty() || !valid_input(paste, Input::Pasted) {
            return Err(Failure::new(
                Kind::Invalid,
                "paste",
                "Pasted text is empty or contains unsupported control characters.",
            ));
        }
        size += paste.len();
    }
    if size > limit {
        return Err(Failure::new(
            Kind::TooLarge,
            "too_large",
            format!(
                "Message and pasted text total {size} bytes. Shorten them to {limit} bytes or less."
            ),
        ));
    }
    Ok(())
}

/// What can be refused from the message alone.
pub fn check_message<Image>(
    parts: &[Part<Image>],
    text: &str,
    limit: usize,
) -> Result<(), Failure> {
    if text.trim().is_empty() && parts.is_empty() {
        return Err(Failure::new(Kind::Invalid, "empty", "the message is empty"));
    }
    // Ordinary agent text must not carry terminal escapes. Newlines, carriage
    // returns and tabs stay because messages and code blocks use them.
    if parts.is_empty() && !valid_input(text, Input::Pasted) {
        return Err(Failure::new(
            Kind::Invalid,
            "message",
            "The message contains an unsupported control character.",
        ));
    }
    check_parts(parts, text, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pastes(texts: &[&str]) -> Vec<Part<()>> {
        texts
            .iter()
            .map(|text| Part::Paste((*text).into()))
            .collect()
    }

    #[test]
    fn a_name_at_the_end_leaves_no_list_open() {
        for (text, sent) in [
            ("Look at @notes", "Look at @notes "),
            ("Look at @\"my notes\"", "Look at @\"my notes\" "),
            ("What is $HOME", "What is $HOME "),
            ("看。@notes", "看。@notes "),
            ("Mail @me\nand go on", "Mail @me\nand go on"),
            ("/new", "/new"),
            ("Which port?", "Which port?"),
        ] {
            assert_eq!(with_closed_list(text), sent);
        }
    }

    #[test]
    fn pasted_text_shares_the_utf8_budget_with_the_caption() {
        let parts = pastes(&["台灣", "a\n\t"]);
        check_parts(&parts, "ok", 11).unwrap();
        assert_eq!(
            check_parts(&parts, "ok", 10).unwrap_err().kind,
            Kind::TooLarge
        );
    }

    #[test]
    fn paste_blocks_reject_empty_text_and_terminal_control_sequences() {
        for text in ["", "  \t\n", "a\x1b[201~b", "abc\0", "a\u{3}"] {
            let error = check_parts(&pastes(&["first", text]), "", 100).unwrap_err();
            assert_eq!(error.kind, Kind::Invalid);
        }
        let error = check_parts(&pastes(&["first"]), "a\x1b[201~", 100).unwrap_err();
        assert_eq!(error.kind, Kind::Invalid);
    }
}

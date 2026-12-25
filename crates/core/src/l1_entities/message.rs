//! Text for a terminal, and a message with its attachments.
use super::failure::{Failure, Kind};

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

/// The text as it goes into the input box, so that the Enter sends it. For a last word such
/// as `@notes`, `$name` or `:up`, a client can open a list, and the Enter then only picks
/// from the list. After a last `\`, it only starts a new line. A space at the end avoids
/// both, and the clients cut it off again.
pub fn sendable(text: &str) -> String {
    let mut text = text.replace(turns_the_text, "");
    let last = text.lines().last().unwrap_or_default();
    if last.contains(['@', '$', ':']) || last.ends_with('\\') {
        text.push(' ');
    }
    text
}
/// These characters turn the direction of the text around them, and nobody sees them. After a
/// paste with one of them, Claude Code takes no Enter.
const fn turns_the_text(c: char) -> bool {
    matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// The text without the characters that nobody sees. A client can take them out of a message,
/// and then it reads another text than the one that somebody checked.
pub fn visible(text: &str) -> String {
    text.replace(is_unseen, "")
}
/// The Unicode property `Default_Ignorable_Code_Point`, and the three marks after U+FFF8.
const fn is_unseen(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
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
    fn no_last_word_keeps_a_message_in_the_box() {
        for (text, sent) in [
            ("Look at @notes", "Look at @notes "),
            ("Look at @\"my notes\"", "Look at @\"my notes\" "),
            ("What is $HOME", "What is $HOME "),
            ("看。@notes", "看。@notes "),
            ("Explain the symbol :up", "Explain the symbol :up "),
            ("Mail @me\nand go on", "Mail @me\nand go on"),
            (r"It is in C:\temp\", r"It is in C:\temp\ "),
            ("Call \u{202a}+1 555\u{202c} \u{200e}now", "Call +1 555 now"),
            ("a \\\nb", "a \\\nb"),
            ("/new", "/new"),
            ("Which port?", "Which port?"),
        ] {
            assert_eq!(sendable(text), sent);
        }
    }

    #[test]
    fn a_visible_text_has_no_character_that_nobody_sees() {
        let signs =
            "\u{ad}\u{61c}\u{180e}\u{200b}\u{200e}\u{202e}\u{2066}\u{fe0f}\u{feff}\u{e0041}";
        for hidden in signs.chars() {
            assert_eq!(visible(&format!("{hidden}a{hidden}b")), "ab", "{hidden:?}");
        }
        let seen = "a b\n\tc  `@x` 看。한 é 👩💻";
        assert_eq!(visible(seen), seen);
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

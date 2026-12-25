//! The owner's limits on what the console may send.

#[derive(Debug, Clone, Copy)]
pub struct Safety<'a> {
    /// Refuse a message while the terminal shows a prompt that it would answer.
    pub refuse_on_prompt: bool,
    pub prompt_markers: &'a [String],
    pub max_message_bytes: usize,
}
impl<'a> Safety<'a> {
    /// The marker of a prompt on this screen.
    pub fn open_prompt(&self, screen: &str) -> Option<&'a str> {
        if !self.refuse_on_prompt {
            return None;
        }
        let plain = stripped(screen).to_lowercase();
        self.prompt_markers
            .iter()
            .find(|marker| !marker.is_empty() && plain.contains(&marker.to_lowercase()))
            .map(String::as_str)
    }
}

fn stripped(screen: &str) -> String {
    let mut chars = screen.chars().peekable();
    let mut plain = String::with_capacity(screen.len());
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.next_if_eq(&'[').is_some() {
            for param in chars.by_ref() {
                if ('@'..='~').contains(&param) {
                    break;
                }
            }
        } else {
            plain.push(ch);
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The console reads a pane with its colors, and a client may write in capitals.
    #[test]
    fn a_prompt_is_found_through_colors_and_capitals() {
        let markers = ["Do you want".to_owned()];
        let safety = |refuse_on_prompt| Safety {
            refuse_on_prompt,
            prompt_markers: &markers,
            max_message_bytes: 100,
        };
        let screen = "DO you \x1b[1mwant\x1b[0m to run it?";
        assert_eq!(safety(true).open_prompt(screen), Some("Do you want"));
        assert_eq!(safety(true).open_prompt("ready"), None);
        assert_eq!(safety(false).open_prompt(screen), None);
    }
}

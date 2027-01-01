//! The start of a reply as plain words, for a place that shows no Markdown.

/// The log keeps the reply in one line and may cut it, so a mark can miss its partner.
pub fn plain(reply: &str) -> String {
    let words = reply
        .split_whitespace()
        .filter(|word| !is_mark(word))
        .collect::<Vec<_>>()
        .join(" ");
    let text = without_links(&words).replace("**", "").replace('`', "");
    let text = text.trim();
    // A whole reply ends by itself, and a cut one ends in the middle of a sentence.
    let whole = text.is_empty() || text.ends_with(['.', '!', '?', ':', '。', '！', '？', '…', ')']);
    let cut = reply.chars().count() >= 120 && !whole;
    format!("{text}{}", if cut { "…" } else { "" })
}

/// A heading, a rule or a table frame that the single line left between the words.
fn is_mark(word: &str) -> bool {
    word.chars().all(|c| matches!(c, '#' | '|'))
        || (word.len() > 2
            && word
                .chars()
                .all(|c| matches!(c, '-' | '|' | ':' | '=' | '`')))
}

/// `[words](target)` becomes `words`.
fn without_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(middle) = rest.find("](") {
        let (Some(open), Some(close)) = (rest[..middle].rfind('['), rest[middle..].find(')'))
        else {
            out.push_str(&rest[..middle + 2]);
            rest = &rest[middle + 2..];
            continue;
        };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..middle]);
        rest = &rest[middle + close + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn a_reply_reads_like_a_sentence() {
        for (reply, words) in [
            ("**Done.** See `models.py`.", "Done. See models.py."),
            (
                "I read [API.md](docs/API.md) and [b](c).",
                "I read API.md and b.",
            ),
            ("## Result The tests pass.", "Result The tests pass."),
            ("| A | B | |---|---| | 1 | 2 |", "A B 1 2"),
            ("Use a list[0] and (x)", "Use a list[0] and (x)"),
            ("Broken [link](half", "Broken [link](half"),
            ("做好了，請看 `a.rs`。", "做好了，請看 a.rs。"),
            ("2 > 1", "2 > 1"),
            ("ok", "ok"),
            ("", ""),
        ] {
            assert_eq!(plain(reply), words, "{reply}");
        }
    }

    #[test]
    fn a_cut_reply_says_that_it_goes_on() {
        let long = "word ".repeat(60);
        assert!(plain(&long).ends_with("word…"));
        assert!(!plain(&format!("{long}end.")).ends_with('…'));
    }
}

//! Commands of a client that a message could run by accident.
use regex::Regex;
use std::sync::LazyLock;

static SLASH_COMMAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/[\w-]+(?:\s|$)").expect("static regex"));

pub(crate) fn is_slash_command(text: &str) -> bool {
    SLASH_COMMAND.is_match(text.trim_start())
}
/// `command`, such as `/rename`, with a name on one line. It keeps the session, unlike a
/// command such as `/new`, and with a name it opens no dialog.
pub(crate) fn gives_name(text: &str, command: &str) -> bool {
    text.strip_prefix(command)
        .and_then(|rest| rest.strip_prefix(' '))
        .is_some_and(|name| !name.trim().is_empty() && !name.contains(['\n', '\r']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_commands_are_not_file_paths() {
        assert!(is_slash_command("  /status\n"));
        assert!(is_slash_command("/test-plugin arg"));
        assert!(!is_slash_command("/status.html"));
        assert!(!is_slash_command("/ slash"));
        assert!(!is_slash_command("/skill:review the page"));
        // A client may get a rename with a name, and no other command behind it.
        assert!(gives_name("/rename Fix the /new page", "/rename"));
        for text in [
            "/rename",
            "/rename  ",
            "/renamed x",
            "/new",
            "/rename a\n/new",
            " /rename a",
        ] {
            assert!(!gives_name(text, "/rename"), "{text:?}");
        }
    }
}

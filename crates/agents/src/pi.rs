//! Pi: how it writes a conversation to its session file.
mod screen;

use crate::{
    Agent,
    commands::{gives_name, is_slash_command},
    file_name,
    screen::Screen,
    timeline::Timeline,
};
use rc_troll_core::{
    l1_entities::{
        dialog::Dialog,
        failure::{Failure, Kind},
        input_box::{Draft, View},
        rights::Rights,
    },
    l2_use_cases::boundaries::{AgentGateway, Answering, Readiness},
};
use serde_json::Value;

pub(crate) struct Pi;
impl Agent for Pi {
    fn runtime(&self) -> &'static str {
        "pi"
    }
    fn runs_as(&self, command: &str) -> bool {
        file_name(command) == "pi"
    }
    /// `pi --session-id` takes any name.
    fn takes_id(&self, id: &str) -> bool {
        !id.is_empty()
    }
    fn is_activity(&self, _record: &Value) -> bool {
        false
    }
    fn record(&self, _timeline: &mut Timeline, _record: &Value, _stop: i64) {}
}
impl AgentGateway for Pi {
    fn name(&self) -> &'static str {
        "Pi"
    }
    fn dialog(&self, _screen: &str) -> Option<Dialog> {
        None
    }
    fn answering(&self) -> Answering {
        Answering::OwnRow
    }
    fn refuses(&self, text: &str) -> Option<Failure> {
        if text.contains('\0') {
            return Some(Failure::new(
                Kind::Invalid,
                "invalid_text",
                "Pi messages cannot contain a null character.",
            ));
        }
        (is_command(text) && !gives_name(text, "/name")).then(|| {
            command(
                "Run slash commands in the Pi terminal, except /name with a name and /skill:NAME.",
            )
        })
    }
    fn refuses_paste(&self, text: &str) -> Option<Failure> {
        is_command(text).then(|| command("Run slash commands in the Pi terminal."))
    }
    /// The client only completes a file name. Its agent opens the file with a tool.
    fn opens_files(&self, _text: &str) -> bool {
        false
    }
    fn readiness(&self) -> Readiness {
        Readiness::ConfirmedThread
    }
    fn draft(&self, view: &View) -> Draft {
        Screen::read(view).map_or(Draft::Unreadable, |screen| screen::draft(&screen))
    }
    /// An extension of the user can hide every event of a dialog, so only the screen tells it.
    fn shows_menu(&self, view: &View) -> bool {
        Screen::read(view).is_some_and(|screen| screen::shows_menu(&screen))
    }
    /// Pi asks for no permission.
    fn shown_rights(&self, _view: &View) -> Option<Rights> {
        Some(Rights::Full)
    }
}
/// When two extensions have the same command, Pi names them `/review:1` and `/review:2`. The
/// text `/skill:NAME` is a message with the words of the skill.
fn is_command(text: &str) -> bool {
    let first = text.split_whitespace().next().unwrap_or_default();
    let numbered = first.split_once(':').map(|(name, _)| name);
    is_slash_command(text)
        || numbered.is_some_and(|name| name != "/skill" && is_slash_command(name))
}

fn command(message: &str) -> Failure {
    Failure::new(Kind::Conflict, "terminal_command", message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_of_the_client_is_no_message() {
        assert!(Pi.readiness() == Readiness::ConfirmedThread);
        let refused = |text| Pi.refuses(text).map(|reason| reason.code);
        for text in [
            "/new",
            " /model",
            "/name",
            "/name a\n/new",
            "/help me",
            "/review:1",
            " /review:2 the page",
        ] {
            assert_eq!(refused(text), Some("terminal_command"), "{text:?}");
        }
        assert_eq!(refused("a\0"), Some("invalid_text"));
        // A person who types `!ls` wants the shell, as in the other clients.
        for text in [
            "/name Fix login",
            "/skill:review",
            "/skill:review it",
            "!ls",
            "/etc/hosts",
            "/etc/hosts:3 is wrong",
            "see: /new",
        ] {
            assert_eq!(refused(text), None, "{text:?}");
        }
        let refused_paste = |text| Pi.refuses_paste(text).map(|reason| reason.code);
        assert_eq!(refused_paste("/name x"), Some("terminal_command"));
        assert_eq!(refused_paste("/review:1"), Some("terminal_command"));
        assert_eq!(refused_paste("see /new"), None);
        assert!(!Pi.opens_files("Look at @notes.txt"));
    }

    #[test]
    fn pi_asks_for_no_permission() {
        let view = View {
            rows: vec![],
            cursor: (0, 0),
            scrolled: true,
        };
        assert_eq!(Pi.shown_rights(&view), Some(Rights::Full));
    }
}

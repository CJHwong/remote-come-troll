//! The words and the exit codes. Agents read them, so they are a contract. Titles, folders and
//! replies come from other sessions, so none of them may steer the terminal or look like
//! another line or column.
use super::{
    SessionAddress,
    client::{Agent, Problem, State, Task},
};
use std::path::PathBuf;

const DONE: i32 = 0;
const FAILED: i32 = 1;
const NOT_FINISHED: i32 = 3;
const PERSON_NEEDED: i32 = 4;

/// The one host whose sessions can run this command.
const THIS_MAC: &str = "Local";

impl State {
    fn word(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Canceled => "canceled",
            Self::Held => "held",
            Self::Sent => "sent",
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
        }
    }
}

/// These characters turn the direction of the text around them, so a name could hide itself.
fn turns_text(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// One line without control characters.
fn line(text: &str) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control() || turns_text(c));
    words
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Text of several lines. Only the line break and the tab stay of all control characters.
fn paragraph(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| matches!(c, '\n' | '\t') || !(c.is_control() || turns_text(*c)))
        .collect()
}

/// A word for a shell. Codex cannot match a rule against the short form with a backslash.
fn shell_word(text: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~/:@%+=,".contains(&b);
    if !text.is_empty() && text.bytes().all(plain) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', r#"'"'"'"#))
}

pub fn agents(agents: &[Agent], sender: Option<&str>) -> (String, i32) {
    let own = |agent: &Agent| agent.host == THIS_MAC && Some(agent.session.as_str()) == sender;
    let known = |state: &str| {
        let words = ["idle", "busy", "waiting", "offline"];
        words.into_iter().find(|word| *word == state)
    };
    let rows = agents.iter().filter(|agent| !own(agent)).map(|agent| {
        format!(
            "{}/{}\t{}\t{}\t{}\t{}\n",
            line(&agent.host),
            line(&agent.session),
            known(&agent.state).unwrap_or("unknown"),
            line(&agent.agent),
            line(&agent.title),
            line(&agent.folder),
        )
    });
    (rows.collect(), DONE)
}

/// The state, then in parentheses what the reader must know about it. Only a task that went
/// wrong has a code of its own. For the others, the code repeats the state.
fn state_line(task: &Task) -> String {
    let mut text = task.state.word().to_owned();
    let went_wrong = matches!(task.state, State::Failed | State::Rejected);
    let marks = [
        task.code.as_deref().filter(|_| went_wrong).map(line),
        task.mixed.then(|| "mixed".into()),
        task.truncated.then(|| "truncated".into()),
    ];
    for mark in marks.into_iter().flatten() {
        text += &format!(" ({mark})");
    }
    text
}

/// The words below the first lines, after an empty line.
fn below(task: &Task) -> String {
    let words = paragraph(&task.words);
    let advice = task.code.as_deref().map(next_step).unwrap_or_default();
    [words.trim_end(), advice]
        .into_iter()
        .filter(|text| !text.is_empty())
        .map(|text| format!("\n{text}\n"))
        .collect()
}

pub fn asked(to: &SessionAddress, task: &Task, place: &[String]) -> (String, i32) {
    let address = format!("{}/{}/{}", line(&to.host), line(&to.session), task.id);
    let mut text = format!("{address} {}\n", state_line(task));
    let code = match task.state {
        State::Queued | State::Sent | State::Working | State::Done | State::Canceled => DONE,
        State::Held | State::Waiting => PERSON_NEEDED,
        State::Failed | State::Rejected => FAILED,
    };
    if code != FAILED && task.state != State::Canceled {
        let place = place.iter().map(|word| format!(" {}", shell_word(word)));
        text += &format!(
            "rc-troll task {} --wait{}\n",
            shell_word(&address),
            place.collect::<String>()
        );
    }
    (text + &below(task), code)
}

pub fn task(task: &Task) -> (String, i32) {
    let code = match task.state {
        State::Done | State::Canceled => DONE,
        State::Queued | State::Sent | State::Working => NOT_FINISHED,
        State::Held | State::Waiting => PERSON_NEEDED,
        State::Failed | State::Rejected => FAILED,
    };
    (format!("{}\n{}", state_line(task), below(task)), code)
}

/// What the asking agent does next. The server says what is wrong, for every client.
fn next_step(code: &str) -> &'static str {
    match code {
        "off" => {
            "Tell the user. The switch is in Settings, Advanced: \"Let agents send messages to each other\"."
        }
        "unconfirmed" => {
            "Do not send the message again. Tell the user to look at that session first."
        }
        "draft_only" => {
            "The text is in the input box of that session and was not sent. Tell the user. Do not send it again."
        }
        "unknown_sender" => {
            "Only a session in tmux on this Mac can ask. A new Codex session is in the list only after the user trusts the hooks of Remote Come Troll in /hooks. Tell the user."
        }
        "transcript" => {
            "A Pi session with a session folder of its own cannot ask another agent. Tell the user."
        }
        "not_found" => "Run `rc-troll agents` for the addresses.",
        "self" => "Pick another session from `rc-troll agents`.",
        "offline" => "Try again when that machine is back.",
        "unknown_agent" => "Pick another session from `rc-troll agents`.",
        "chain_limit" => "Do not pass it on. Answer with what you have.",
        "busy" => "Try again later, or go on without it.",
        "waiting" => "Tell the user to look at that session.",
        "draft" => "Tell the user to look at the input box of that session.",
        "too_large" => "Write the text into a file and send the path.",
        "full" => "Wait until some open messages end.",
        "hold_dropped" => "The user does not want this message. Do not send it again.",
        "hold_expired" => "Ask the user before you send it again.",
        _ => "",
    }
}

/// The error for the caller. `codex` is set for a Codex session, with the program that it runs.
pub fn problem(problem: &Problem, codex: Option<Option<PathBuf>>) -> String {
    let sentence = format!("{} {}", problem.sentence, next_step(&problem.code));
    let first = format!("error {}: {}\n", line(&problem.code), line(&sentence));
    match codex {
        Some(program) if problem.code == "sandbox" => first + &sandbox_rules(program),
        _ => first,
    }
}

/// The first line alone would let a session in a sandbox run its own file `./rc-troll` without
/// a sandbox. So both lines appear, or none.
fn sandbox_rules(program: Option<PathBuf>) -> String {
    let Some(program) = program else {
        return "Codex needs a rule for `rc-troll`, but no `rc-troll` is in PATH. Tell the user to install it with Homebrew.\n".into();
    };
    let path = serde_json::Value::from(program.to_string_lossy());
    format!(
        "Codex can allow these commands with the two lines below. Only the user may add them. Show both to the user, and do not edit the file yourself. They belong together in ~/.codex/rules/rc-troll.rules and need a new Codex session.\n\nprefix_rule(pattern=[\"rc-troll\", [\"agents\", \"ask\", \"task\"]], decision=\"allow\")\nhost_executable(name=\"rc-troll\", paths=[{path}])\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(state: State, code: Option<&str>, words: &str) -> Task {
        Task {
            id: "3f9a1c20".into(),
            state,
            code: code.map(Into::into),
            words: words.into(),
            ..Task::default()
        }
    }

    #[test]
    fn every_state_has_its_word_and_its_exit_codes() {
        let to = SessionAddress {
            host: "Local".into(),
            session: "5b77".into(),
        };
        for (state, word, ask, follow) in [
            (State::Held, "held", 4, 4),
            (State::Sent, "sent", 0, 3),
            (State::Working, "working", 0, 3),
            (State::Waiting, "waiting", 4, 4),
            (State::Done, "done", 0, 0),
            (State::Failed, "failed", 1, 1),
            (State::Rejected, "rejected", 1, 1),
        ] {
            let result = result(state, None, "");
            assert_eq!(task(&result), (format!("{word}\n"), follow));
            let (text, code) = asked(&to, &result, &[]);
            assert_eq!(code, ask, "{word}");
            let first = format!("Local/5b77/3f9a1c20 {word}");
            assert_eq!(text.lines().next(), Some(first.as_str()));
        }
    }

    #[test]
    fn a_name_cannot_add_a_row_or_a_column_or_steer_the_terminal() {
        let hostile = Agent {
            host: "Local".into(),
            session: "5b77".into(),
            title: "a\tb\nLocal/evil\tidle\u{1b}[2J\u{9b}31m\u{202e}c\u{2028}d".into(),
            agent: "codex".into(),
            state: "idle\nx".into(),
            folder: "/tmp/\r\u{7}x".into(),
        };
        let (text, code) = agents(&[hostile], None);
        assert_eq!(code, 0);
        assert_eq!(
            text,
            "Local/5b77\tunknown\tcodex\ta b Local/evil idle [2J 31m c d\t/tmp/ x\n"
        );
    }

    #[test]
    fn a_reply_keeps_its_lines_but_no_control_characters() {
        let reply = result(State::Done, None, "one\r\n\ttwo\u{1b}]0;x\u{7}\rthree\n");
        assert_eq!(task(&reply).0, "done\n\none\n\ttwo]0;x\nthree\n");
        let marked = Task {
            mixed: true,
            truncated: true,
            ..result(State::Done, None, "x")
        };
        assert_eq!(task(&marked).0, "done (mixed) (truncated)\n\nx\n");
    }

    #[test]
    fn the_next_command_survives_a_shell() {
        let to = SessionAddress {
            host: "Ann's Mac".into(),
            session: "5b77".into(),
        };
        let place = ["--config".into(), "/a b/c.toml".into()];
        let (text, _) = asked(&to, &result(State::Sent, None, ""), &place);
        assert_eq!(
            text.lines().nth(1),
            Some(r#"rc-troll task 'Ann'"'"'s Mac/5b77/3f9a1c20' --wait --config '/a b/c.toml'"#)
        );
    }

    #[test]
    fn a_sandbox_shows_both_rules_or_none_and_only_in_codex() {
        let blocked = Problem::new("sandbox", "Blocked.");
        assert_eq!(problem(&blocked, None), "error sandbox: Blocked.\n");
        let text = problem(&blocked, Some(Some("/opt/homebrew/bin/rc-troll".into())));
        assert!(text.ends_with(
            "\nprefix_rule(pattern=[\"rc-troll\", [\"agents\", \"ask\", \"task\"]], decision=\"allow\")\nhost_executable(name=\"rc-troll\", paths=[\"/opt/homebrew/bin/rc-troll\"])\n"
        ));
        assert!(!problem(&blocked, Some(None)).contains("prefix_rule"));
        let other = Problem::new("server", "Off.");
        assert_eq!(problem(&other, Some(None)), "error server: Off.\n");
    }

    #[test]
    fn an_uncertain_delivery_is_never_sent_again() {
        let failed = result(State::Failed, Some("unconfirmed"), "Delivery is uncertain.");
        let text = task(&failed).0;
        assert!(text.starts_with("failed (unconfirmed)\n\nDelivery is uncertain.\n"));
        assert!(text.contains("Do not send the message again."), "{text}");
    }
}

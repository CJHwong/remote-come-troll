//! Claude Code: how it writes a conversation to its transcript.
mod turns;

use crate::{
    Agent, file_name,
    question::Form,
    screen::{Cell, Screen},
    timeline::{Call, MAX_QUEUED, Timeline, blocks, images, injected, join, str_at},
    tools,
};
use rc_troll_core::{
    l1_entities::{
        dialog::Dialog,
        failure::Failure,
        input_box::{Draft, View},
        rights::Rights,
    },
    l2_use_cases::boundaries::{AgentGateway, Answering, Readiness},
};
use serde_json::{Value, json};

const CLAUDE_INJECTED: &[&str] = &[
    "<local-command-caveat>",
    "<command-name>",
    "<local-command-stdout>",
    "<system-reminder>",
    "<user-prompt-submit-hook>",
    "<attachment>",
    "<task-notification>",
];

const FORM: Form = Form {
    foot: "esc to cancel",
    head: |line| line.trim().chars().count() > 9 && line.trim().chars().all(|c| c == '─'),
    own_answer: "Type something else",
    submit: Some("Submit answers"),
    place: |_| None,
};

pub(crate) struct Claude;
impl Agent for Claude {
    fn runtime(&self) -> &'static str {
        "claude"
    }
    fn editor_file(&self) -> &'static str {
        "/claude-prompt-"
    }
    fn record(&self, timeline: &mut Timeline, record: &Value, stop: i64) {
        turns::follow(timeline, record);
        self::record(timeline, record, stop);
    }
    fn runs_as(&self, command: &str) -> bool {
        let command = command.to_lowercase();
        file_name(&command) == "claude"
            || command.contains("/claude/versions/")
            || command.contains("/claude-code/")
    }
    fn is_activity(&self, record: &Value) -> bool {
        record["isSidechain"] != true
            && record["isMeta"] != true
            && matches!(str_at(record, "type"), "user" | "assistant")
    }
}
impl AgentGateway for Claude {
    fn name(&self) -> &'static str {
        "Claude"
    }
    fn dialog(&self, screen: &str) -> Option<Dialog> {
        FORM.read(screen)
    }
    fn answering(&self) -> Answering {
        Answering::OwnRow
    }
    fn refuses(&self, _text: &str) -> Option<Failure> {
        None
    }
    fn refuses_paste(&self, _text: &str) -> Option<Failure> {
        None
    }
    fn after_image(&self) -> &'static str {
        ""
    }
    /// The client adds the file of a word such as `@src/main.rs` to the message. Before that,
    /// it takes out characters that nobody sees. So only a sign right after a letter, a digit
    /// or an ASCII mark opens nothing for sure.
    fn opens_files(&self, text: &str) -> bool {
        let holds = |before: char| before.is_ascii_graphic() || before.is_alphanumeric();
        text.match_indices('@').any(|(at, sign)| {
            let next = text[at + sign.len()..].chars().next();
            let is_free = !text[..at].chars().next_back().is_some_and(holds);
            is_free && next.is_some_and(|c| !c.is_whitespace())
        })
    }
    fn readiness(&self) -> Readiness {
        Readiness::LiveStatus
    }
    fn draft(&self, view: &View) -> Draft {
        let screen = Screen::of(view);
        match screen.input_box(['❯', '\u{a0}']) {
            None => Draft::Unreadable,
            Some(text) if text.iter().all(Cell::is_blank) => Draft::Empty,
            Some(text) if screen.is_at_start() && is_hint(text) => Draft::Empty,
            Some(_) => Draft::Text,
        }
    }
    /// The live status tells about every menu, but not about the transcript view (Ctrl+O). This
    /// view has no input box, and it drops a text.
    fn shows_menu(&self, view: &View) -> bool {
        let screen = Screen::of(view);
        let below = screen.below_the_border();
        let is_transcript = |words: &&str| below.trim_start().starts_with(*words);
        !screen.is_in_a_box() && TRANSCRIPT.iter().any(is_transcript)
    }
    fn shown_rights(&self, view: &View) -> Option<Rights> {
        let screen = Screen::of(view);
        let footer = screen.footer(FOOTER);
        let mut shown = MODES
            .iter()
            .filter(|(words, _)| footer.iter().any(|row| row.contains(words)));
        match (shown.next(), shown.next()) {
            (Some((_, mode)), None) => Some(rights(mode)),
            // A narrow pane cuts the name, and a new mode has a name that nobody knows here.
            (None, _) if footer.iter().any(|row| names_a_mode(row)) => Some(Rights::Unknown),
            // A low pane has no row for the mode, and the transcript can have an old one.
            (None, _) if screen.ends_with_a_border() => Some(Rights::Unknown),
            _ => None,
        }
    }
}
fn names_a_mode(row: &str) -> bool {
    row.trim_start().starts_with(['⏵', '⏸'])
}

/// How the first row under the transcript view begins: at rest, while the agent works, with the
/// list of its keys, and with its search. A narrow pane cuts the rest of the row.
const TRANSCRIPT: [&str; 4] = ["Showing", "working · ", "q/ctrl+o", "⌕ "];
/// The rows at the bottom that can name the mode.
const FOOTER: usize = 8;
/// The words on the screen and the name of the mode in a transcript.
const MODES: [(&str, &str); 5] = [
    ("bypass permissions on", FULL),
    ("accept edits on", "acceptEdits"),
    ("plan mode on", "plan"),
    ("auto mode on", "auto"),
    ("manual mode on", "default"),
];
const FULL: &str = "bypassPermissions";
fn rights(mode: &str) -> Rights {
    match mode {
        FULL => Rights::Full,
        _ => Rights::Limited(mode.into()),
    }
}

/// A hint is dim, and the cursor makes its first letter inverse. A draft of one letter can
/// look like the start of a hint, so at least one dim letter must follow.
fn is_hint(text: &[Cell]) -> bool {
    let Some((first, rest)) = text.split_first() else {
        return false;
    };
    let mut letters = rest.iter().filter(|cell| !cell.is_blank()).peekable();
    !first.is_blank()
        && (first.inverse || first.dim)
        && letters.peek().is_some()
        && letters.all(|cell| cell.dim)
}

/// Claude Code wraps a queued mid-turn message in a `<pasted_content>` transport
/// element. The inner text is the user's message; the element is not content.
pub(crate) fn unwrap_pasted_content(text: &str) -> String {
    if !text.contains("<pasted_content") {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut changed = false;
    while let Some(start) = rest.find("<pasted_content") {
        let Some(open_end) = rest[start..].find('>') else {
            break;
        };
        let open_end = start + open_end + 1;
        let Some(close_start) = rest[open_end..].find("</pasted_content") else {
            break;
        };
        let close_start = open_end + close_start;
        let Some(close_end) = rest[close_start..].find('>') else {
            break;
        };
        let close_end = close_start + close_end + 1;
        out.push_str(&rest[..start]);
        out.push_str(&rest[open_end..close_start]);
        rest = &rest[close_end..];
        changed = true;
    }
    if !changed {
        return text.to_owned();
    }
    out.push_str(rest);
    out.trim().to_owned()
}
/// Claude Code wraps a local shell command and its result in `<bash-*>` transport
/// elements. The wrapped text is the command or output; the elements are not text.
fn strip_bash_transport(text: &str) -> String {
    if !text.contains("<bash-") {
        return text.to_owned();
    }
    text.replace("<bash-input>", "")
        .replace("</bash-input>", "\n")
        .replace("<bash-stdout>", "")
        .replace("</bash-stdout>", "\n")
        .replace("<bash-stderr>", "")
        .replace("</bash-stderr>", "\n")
        .trim()
        .to_owned()
}
pub(crate) fn clean_user_text(text: &str) -> String {
    strip_bash_transport(&unwrap_pasted_content(text))
}
struct BashOutput {
    text: String,
    failed: bool,
}
fn bash_input(text: &str) -> Option<String> {
    let command = text
        .trim()
        .strip_prefix("<bash-input>")?
        .strip_suffix("</bash-input>")?
        .trim();
    (!command.is_empty()).then(|| command.to_owned())
}
fn bash_output(text: &str) -> Option<BashOutput> {
    let body = text.trim();
    if !body.starts_with("<bash-stdout>") && !body.starts_with("<bash-stderr>") {
        return None;
    }
    let mut out = String::new();
    let mut failed = false;
    for (open, close, error) in [
        ("<bash-stdout>", "</bash-stdout>", false),
        ("<bash-stderr>", "</bash-stderr>", true),
    ] {
        let Some(start) = body.find(open) else {
            continue;
        };
        let start = start + open.len();
        let Some(end) = body[start..].find(close) else {
            continue;
        };
        let value = body[start..start + end].trim();
        if value.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(value);
        failed |= error;
    }
    (!out.is_empty()).then_some(BashOutput { text: out, failed })
}
fn record(timeline: &mut Timeline, rec: &Value, stop: i64) {
    let ts = &rec["timestamp"];
    let content = &rec["message"]["content"];
    match str_at(rec, "type") {
        "ai-title" | "custom-title" => {
            if let Some(title) = ["aiTitle", "customTitle", "title"]
                .iter()
                .find_map(|k| rec[k].as_str().map(str::trim).filter(|s| !s.is_empty()))
            {
                timeline.title = title.into()
            }
        }
        "queue-operation" if rec["operation"] == "enqueue" => {
            let text = clean_user_text(str_at(rec, "content"));
            if let Some((id, status)) = tools::notification(&text) {
                let status = match status.to_lowercase().as_str() {
                    "completed" | "ok" | "success" => "ok",
                    "failed" | "error" => "error",
                    "stopped" => "stopped",
                    _ => return,
                };
                timeline.change_task(id, "status", status.into());
                return;
            }
            if !text.trim().is_empty() && !injected(&text, CLAUDE_INJECTED) {
                let seq = {
                    let message = timeline.user_text(&text, ts);
                    message["seq"].as_i64().unwrap_or(0)
                };
                if timeline.queued_total < MAX_QUEUED {
                    timeline
                        .queued
                        .entry(text.trim().into())
                        .or_default()
                        .push_back(seq);
                    timeline.queued_total += 1;
                }
            }
        }
        "queue-operation"
            if rec["operation"] == "remove" && rec["reason"] == "absorbed_mid_turn" =>
        {
            let text = clean_user_text(str_at(rec, "content"));
            timeline.received_queued(&text, ts);
        }
        "attachment" => {
            let attachment = &rec["attachment"];
            if attachment["type"] != "queued_command" {
                return;
            }
            let prompt = &attachment["prompt"];
            let urls = images(prompt);
            let raw = prompt
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| join(prompt, &["text"]));
            let text = clean_user_text(&raw);
            if let Some(seq) = timeline.take_queued(&text) {
                if let Some(message) = timeline
                    .messages
                    .iter_mut()
                    .find(|message| message["seq"].as_i64() == Some(seq))
                {
                    if !urls.is_empty() {
                        message["images"] = json!(urls);
                    }
                    message["updatedAt"] = timeline.stamp.into();
                }
                timeline.mark_received(seq, ts);
            } else if !urls.is_empty() && !injected(&text, CLAUDE_INJECTED) {
                let seq = {
                    let message = timeline.user_text(&text, ts);
                    message["images"] = json!(urls);
                    message["seq"].as_i64().unwrap_or(0)
                };
                timeline.mark_received(seq, ts);
            }
        }
        _ if rec["isSidechain"] == true => (),
        "assistant" => {
            if let Some(text) = content.as_str() {
                if !text.trim().is_empty() {
                    timeline.emit("assistant", "text", text, ts);
                }
                return;
            }
            timeline.said(content, ts, stop, |block| {
                (block["type"] == "tool_use").then(|| Call {
                    id: str_at(block, "id"),
                    name: str_at(block, "name"),
                    input: &block["input"],
                })
            });
        }
        "user" if rec["isMeta"] != true => user(timeline, rec, content, ts),
        _ => (),
    }
}
/// Whether the client wrote this to note that the person stopped the agent. Most records have
/// no other mark. What a person types into the client is a plain text and not a list.
fn interrupted(content: &Value, text: &str) -> bool {
    let notes = [
        "[Request interrupted by user]",
        "[Request interrupted by user for tool use]",
    ];
    content.is_array() && notes.contains(&text.trim())
}
fn user(timeline: &mut Timeline, rec: &Value, content: &Value, ts: &Value) {
    let mut result = false;
    for b in blocks(content)
        .iter()
        .filter(|b| b["type"] == "tool_result")
    {
        result = true;
        let output = &b["content"];
        let text = output
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| join(output, &["text"]));
        timeline.finish(str_at(b, "tool_use_id"), b["is_error"] == true, &text);
    }
    if result || !rec["toolUseResult"].is_null() {
        return;
    }
    let raw = content
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| join(content, &["text"]));
    // The client wrote this, not the person. An old console still shows it as a user message.
    if rec["isCompactSummary"] == true {
        timeline.question = None;
        timeline.emit("user", "compact", &raw, ts);
        return;
    }
    if interrupted(content, &raw) {
        timeline.question = None;
        timeline.emit("user", "interrupted", &raw, ts);
        return;
    }
    if let Some(command) = bash_input(&raw) {
        let seq = {
            let message = timeline.emit("user", "shell", &command, ts);
            message["seq"].as_i64().unwrap_or(0)
        };
        timeline.pending_bash = Some(seq);
        return;
    }
    if let Some(output) = bash_output(&raw)
        && let Some(seq) = timeline.pending_bash.take()
    {
        if let Some(message) = timeline
            .messages
            .iter_mut()
            .find(|message| message["seq"].as_i64() == Some(seq))
        {
            message["output"] = output.text.into();
            message["failed"] = output.failed.into();
            message["updatedAt"] = timeline.stamp.into();
        }
        return;
    }
    let text = clean_user_text(&raw);
    if let Some((id, status)) = tools::notification(&text) {
        let status = match status.to_lowercase().as_str() {
            "completed" | "ok" | "success" => "ok",
            "failed" | "error" => "error",
            "stopped" => "stopped",
            _ => return,
        };
        timeline.change_task(id, "status", status.into());
        return;
    }
    if let Some(seq) = timeline.take_queued(&text) {
        timeline.mark_received(seq, ts);
    } else {
        timeline.user_message(&text, content, ts, CLAUDE_INJECTED);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "\u{1b}[38;5;244m────────────────────";
    /// The end of a Claude screen, as tmux gives it.
    fn view(input: &str, column: usize, footer: &str) -> View {
        let rows = ["plan mode on", "", LINE, input, LINE, footer, "", ""];
        View {
            rows: rows.map(String::from).into(),
            cursor: (column, 3),
            scrolled: false,
        }
    }
    fn draft(input: &str, column: usize) -> Draft {
        Claude.draft(&view(input, column, ""))
    }

    #[test]
    fn an_empty_box_shows_nothing_or_a_hint() {
        for empty in [
            "\x1b[39m❯\u{a0}\x1b[7m \x1b[0m      ",
            "\x1b[39m❯\u{a0}",
            // The client lost the focus, or it works.
            "\x1b[39m❯\u{a0}     ",
            "\x1b[38;5;248m❯\u{a0}\x1b[7m\x1b[39mP\x1b[0;2mress up to edit queued messages\x1b[0m",
            "\x1b[39m❯\u{a0}\x1b[2mTry this\x1b[0m",
        ] {
            assert_eq!(draft(empty, 2), Draft::Empty, "{empty:?}");
        }
        assert_eq!(draft("\x1b[39m❯\u{a0}   \x1b[7m \x1b[0m", 5), Draft::Empty);
    }

    /// The picture holds the newest rows then too.
    #[test]
    fn a_person_who_looks_at_older_rows_hides_nothing() {
        let mut view = view("❯\u{a0}", 2, "plan mode on");
        view.scrolled = true;
        assert_eq!(Claude.draft(&view), Draft::Empty);
        let plan = Rights::Limited("plan".into());
        assert_eq!(Claude.shown_rights(&view), Some(plan));
    }

    /// tmux does not repeat a style that the row above left on.
    #[test]
    fn a_hint_can_start_in_the_style_of_the_border() {
        let mut view = view("❯\u{a0}Try this", 2, "");
        view.rows[2] = "\x1b[2m────────────────────".into();
        assert_eq!(Claude.draft(&view), Draft::Empty);
    }

    #[test]
    fn letters_of_a_person_are_a_draft() {
        for (text, column) in [
            ("half\x1b[7m \x1b[0m", 6),
            ("\x1b[7mh\x1b[0malf", 2),
            // One letter, with the cursor before it.
            ("\x1b[7mh\x1b[0m     ", 2),
            ("half", 2),
            // A wide letter takes two columns, so the cursor is not at its place in the row.
            ("寫\x1b[7m \x1b[0m", 4),
            ("\x1b[7m寫\x1b[0m到一半", 2),
            ("😀\x1b[7m \x1b[0m", 4),
            // A hint has the cursor before it.
            ("\x1b[7mh\x1b[0;2malf", 3),
            // The rest of a command that the client offers behind the typed letters.
            ("r\x1b[7mu\x1b[0;2mn the tests\x1b[0m", 3),
        ] {
            let row = format!("\x1b[39m❯\u{a0}{text}");
            assert_eq!(draft(&row, column), Draft::Text, "{row:?}");
        }
    }

    #[test]
    fn another_form_of_the_box_is_never_empty() {
        for other in ["!\u{a0}", "❯ ", "❯", "", "  1. Yes", "│\u{a0}"] {
            assert_eq!(draft(other, 2), Draft::Unreadable, "{other:?}");
        }
        let empty = || view("❯\u{a0}", 2, "");
        for row in [2, 4] {
            let mut open = empty();
            open.rows[row] = "─────────".into();
            assert_eq!(Claude.draft(&open), Draft::Unreadable, "row {row}");
        }
        for row in [0, 7, 99] {
            let mut lost = empty();
            lost.cursor.1 = row;
            assert_eq!(Claude.draft(&lost), Draft::Unreadable, "row {row}");
        }
    }

    #[test]
    fn the_transcript_view_takes_no_message() {
        let shows_menu = |rows: &[&str], cursor| {
            Claude.shows_menu(&View {
                rows: rows.iter().map(|row| (*row).into()).collect(),
                cursor,
                scrolled: false,
            })
        };
        let hint = "  Showing detailed transcript · ctrl+o to toggle · ? for shortcuts";
        for footer in [
            &[hint][..],
            &["  Showing detailed tr…verbos", "                       e"],
            &["  Showing …verbo", "           se"],
            &["  working · Showing detailed transcript · ctrl+o to toggle"],
            &["  working · Sho…"],
            &[
                "  q/ctrl+o to exit     [ to print",
                "  ? to close",
                "  ↑/↓ to scroll",
            ],
            // A narrow pane has a row for each key.
            &[&["  q/ctrl+o to", "  exit"][..], &["  ? to close"; 12]].concat(),
            &["  ⌕ Search transcript…                 esc to cancel"],
        ] {
            let rows = [&["Done.", "", LINE], footer].concat();
            assert!(shows_menu(&rows, (0, rows.len() - 1)), "{footer:?}");
        }
        // The same words in the conversation, or in a status line of the user, change nothing.
        let own = ["⌕ find", hint, LINE, "❯\u{a0}", LINE, "  ⌕ main"];
        assert!(!shows_menu(&own, (2, 3)));
        // Some versions keep the cursor of the terminal outside of the box.
        assert!(!shows_menu(
            &[hint, LINE, "❯\u{a0}", LINE, "  ? for shortcuts"],
            (0, 4)
        ));
    }

    #[test]
    fn the_footer_names_the_mode() {
        let shown = |footer: &str| Claude.shown_rights(&view("❯\u{a0}", 2, footer));
        let limited = |mode: &str| Some(Rights::Limited(mode.into()));
        assert_eq!(
            shown("  ⏵⏵ bypass permissions on (shift+tab)"),
            Some(Rights::Full)
        );
        assert_eq!(shown("  ⏵⏵ accept edits on"), limited("acceptEdits"));
        assert_eq!(shown("  ⏸ plan mode on"), limited("plan"));
        let colors = "\x1b[38;5;220mauto\x1b[39m \x1b[38;5;220mmode\x1b[39m \x1b[38;5;220mon";
        assert_eq!(shown(colors), limited("auto"));
        assert_eq!(
            shown("  ⏸ manual mode on · ? for shortcuts"),
            limited("default")
        );
        // A new session draws its box at the top, with empty rows below it.
        let mut early = view("❯\u{a0}", 2, "plan mode on");
        early.rows.resize(40, "  ".into());
        assert_eq!(Claude.shown_rights(&early), limited("plan"));
        // A pane with few rows ends with the border of the box.
        let mut low = view("❯\u{a0}", 2, "");
        low.rows.truncate(5);
        assert_eq!(Claude.shown_rights(&low), Some(Rights::Unknown));
        // Words of the conversation above the box do not count.
        assert_eq!(shown("  ? for shortcuts"), None);
        assert_eq!(shown("plan mode on, auto mode on"), None);
        for cut in ["  ⏵⏵ bypass", "  ⏸ plan mo", "  ⏵⏵ new mode on"] {
            assert_eq!(shown(cut), Some(Rights::Unknown), "{cut:?}");
        }
    }

    #[test]
    fn a_word_with_an_at_sign_opens_a_file() {
        for text in [
            "@notes.txt",
            "Look at @~/notes.txt",
            "Read this:\n@\"my notes.txt\"",
            "看。@notes.txt",
            "Ask @agent-reviewer",
            // The client takes these out and then finds the file.
            "Look at \u{200b}@notes.txt",
            "Look at \u{fe0f}@notes.txt",
            "Look at \u{180e}@notes.txt",
            "\u{feff}@notes.txt",
        ] {
            assert!(Claude.opens_files(text), "{text:?}");
        }
        for text in [
            "",
            "Look at `@notes.txt`",
            "(@notes.txt)",
            "me@home",
            "https://host/@me",
            "One @ sign",
            "@",
        ] {
            assert!(!Claude.opens_files(text), "{text:?}");
        }
    }

    #[test]
    fn a_long_list_under_the_box_does_not_name_the_mode() {
        let mut list = view("/\u{a0}", 2, "plan mode on");
        list.rows
            .extend((0..8).map(|number| format!("  /{number}")));
        assert_eq!(Claude.shown_rights(&list), None);
    }

    /// Claude Code runs a command that arrives as a message, so the console refuses none.
    #[test]
    fn claude_takes_every_text_and_reports_its_status() {
        assert!(Claude.readiness() == Readiness::LiveStatus);
        assert!(Claude.answering() == Answering::OwnRow);
        for text in ["/new", "/rename x", "a\0"] {
            assert!(Claude.refuses(text).is_none(), "{text:?}");
            assert!(Claude.refuses_paste(text).is_none(), "{text:?}");
        }
    }
}

//! A question an agent asks its user: what the transcript records, and what the
//! client draws for it in the terminal.
use rc_troll_core::l1_entities::question::{Answer, Choice, Open, Question};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

/// A choice is picked with one digit, and the client adds a last row for other text.
const MAX_CHOICES: usize = 8;
const MAX_QUESTIONS: usize = 8;
/// Real questions are a few sentences. A longer one stays on the terminal keys.
const MAX_TEXT: usize = 4_000;

fn text(value: &Value, key: &str) -> Option<String> {
    let text = value[key].as_str().unwrap_or("").trim();
    (text.len() <= MAX_TEXT).then(|| text.to_owned())
}

fn read_question(value: &Value) -> Option<Question> {
    let choices = value["options"]
        .as_array()?
        .iter()
        .map(|choice| {
            Some(Choice {
                label: text(choice, "label").filter(|label| !label.is_empty())?,
                description: text(choice, "description")?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let question = Question {
        text: text(value, "question").filter(|text| !text.is_empty())?,
        header: text(value, "header")?,
        many: value["multiSelect"] == true,
        choices,
    };
    (1..=MAX_CHOICES)
        .contains(&question.choices.len())
        .then_some(question)
}

/// `None` for any other tool, and for a shape this code does not know. The console
/// then shows the terminal and its keys, which always work.
pub fn read_open(id: &str, tool: &str, input: &Value) -> Option<Open> {
    if id.is_empty() || !matches!(tool, "AskUserQuestion" | "request_user_input") {
        return None;
    }
    let decoded: Value;
    let input = match input.as_str() {
        Some(raw) => {
            decoded = serde_json::from_str(raw).ok()?;
            &decoded
        }
        None => input,
    };
    let questions = input["questions"]
        .as_array()?
        .iter()
        .map(read_question)
        .collect::<Option<Vec<_>>>()?;
    (1..=MAX_QUESTIONS)
        .contains(&questions.len())
        .then(|| Open {
            id: id.into(),
            questions,
        })
}
pub fn public(open: &Open) -> Value {
    let questions = open.questions.iter().map(|question| {
        let choices = question
            .choices
            .iter()
            .map(|choice| json!({"label": choice.label, "description": choice.description}));
        json!({"text": question.text, "header": question.header, "many": question.many,
            "choices": choices.collect::<Vec<_>>()})
    });
    json!({"id": open.id, "questions": questions.collect::<Vec<_>>()})
}

pub fn read_answer(value: &Value) -> Option<Answer> {
    let picked = value["picked"]
        .as_array()?
        .iter()
        .map(|place| place.as_u64().and_then(|place| usize::try_from(place).ok()))
        .collect::<Option<Vec<_>>>()?;
    Some(Answer {
        picked,
        other: value["other"].as_str().unwrap_or("").trim().to_owned(),
    })
}

/// Letters and digits only. A client wraps lines, draws borders and formats Markdown,
/// and none of that changes the letters.
fn letters(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
fn has(body: &str, text: &str) -> bool {
    let text = letters(text);
    text.is_empty() || body.contains(&text)
}

static ROW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*([❯›])?\s*(\d)\.\s+(?:\[(.)\]\s+)?(.*?)\s*$").expect("static regex")
});
static NEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*❯\s+(?:Next|Submit)\s*$").expect("static regex"));

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub number: usize,
    pub focused: bool,
    pub ticked: Option<bool>,
    label: String,
}
impl Row {
    /// A narrow pane wraps a label, so the row may hold only its start.
    fn is(&self, label: &str) -> bool {
        let (row, label) = (letters(&self.label), letters(label));
        !row.is_empty() && (row.starts_with(&label) || label.starts_with(&row))
    }
}

/// How one client draws a question.
pub(crate) struct Form {
    /// Text in the last line of the dialog.
    pub foot: &'static str,
    /// Finds the first line of the dialog.
    pub head: fn(&str) -> bool,
    /// The row for an answer that is not in the list, before anyone types in it.
    pub own_answer: &'static str,
    pub place: fn(&str) -> Option<(usize, usize)>,
}

/// The question a client shows now, read from the visible pane.
#[derive(Debug, Clone, PartialEq)]
pub struct Dialog {
    own_answer: &'static str,
    /// Its number in the set and the size of the set, when the client names them.
    place: Option<(usize, usize)>,
    text: String,
    letters: String,
    pub rows: Vec<Row>,
}
impl Dialog {
    /// The dialog must be the last thing on the screen. An answered question higher up
    /// has no footer, or it has the message box below it.
    pub(crate) fn read(form: &Form, screen: &str) -> Option<Self> {
        let lines: Vec<&str> = screen.lines().collect();
        let foot = lines.iter().rposition(|line| line.contains(form.foot))?;
        let below = lines[foot + 1..]
            .iter()
            .filter(|line| !line.trim().is_empty());
        let boxed = |line: &&&str| line.trim_start().starts_with(['❯', '›']);
        if below.clone().count() > 6 || below.clone().any(|line| boxed(&line)) {
            return None;
        }
        let head = lines[..foot].iter().rposition(|line| (form.head)(line))?;
        let body = &lines[head..foot];
        let rows = body.iter().filter_map(|line| {
            let found = ROW.captures(line)?;
            Some(Row {
                number: found[2].parse().ok()?,
                focused: found.get(1).is_some(),
                ticked: found.get(3).map(|mark| !mark.as_str().trim().is_empty()),
                label: found[4].to_owned(),
            })
        });
        let text = body.join("\n");
        Some(Self {
            own_answer: form.own_answer,
            place: (form.place)(&text),
            letters: letters(&text),
            rows: rows.collect(),
            text,
        })
    }
    pub fn has(&self, text: &str) -> bool {
        has(&self.letters, text)
    }
    pub fn row(&self, number: usize) -> Option<&Row> {
        self.rows.iter().rev().find(|row| row.number == number)
    }
    /// The choices under question `place` are the ones the transcript has.
    pub fn shows(&self, open: &Open, place: usize) -> bool {
        let question = &open.questions[place];
        let here = self
            .place
            .is_none_or(|shown| shown == (place + 1, open.questions.len()));
        here && !letters(&question.text).is_empty()
            && self.has(&question.text)
            && question
                .choices
                .iter()
                .enumerate()
                .all(|(at, choice)| self.row(at + 1).is_some_and(|row| row.is(&choice.label)))
            && self.row(question.choices.len() + 1).is_some()
    }
    /// Nobody typed an answer of their own at the terminal yet.
    pub fn untyped(&self, question: &Question) -> bool {
        self.row(question.choices.len() + 1)
            .is_some_and(|row| row.is(self.own_answer) && row.ticked != Some(true))
    }
    /// Claude shows all answers of a set once more before it takes them.
    pub fn review(&self) -> bool {
        self.row(1).is_some_and(|row| row.is("Submit answers"))
    }
    /// The focus is on the row that ends a question with several answers.
    pub fn on_next(&self) -> bool {
        NEXT.is_match(&self.text)
    }
    pub fn focus(&self) -> Option<usize> {
        self.rows
            .iter()
            .find(|row| row.focused)
            .map(|row| row.number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(agent: &str, screen: &str) -> Option<Dialog> {
        crate::find(agent).unwrap().dialog(screen)
    }

    fn claude_question(many: bool) -> Open {
        let input = json!({"questions":[{"question":"Which `services` should it show?","header":"Services",
            "multiSelect":many,"options":[{"label":"Sign in","description":"a"},{"label":"Search","description":"b"}]}]});
        read_open("q1", "AskUserQuestion", &input).unwrap()
    }
    // Copied from Claude Code 2.1.358.
    const CLAUDE: &str = "❯ Ask me\n\n────────────────────\n  Ask · Services\n\n  Which services should it\n  show?\n    1. [✔] Sign in\n           a\n    2. [ ] Search\n           b\n    3. [ ] Type something else\n  ❯    Submit\n\n  ↑/↓ to navigate · enter to confirm · esc to cancel\n\n";
    // Copied from Codex 0.180.0.
    const CODEX: &str = "› Plan it\n\n  Question 2/2 (1 unanswered)\n  How often?\n\n  › 1. Minute             Minute it is\n    2. Hourly             Hourly it is\n    3. None of the above  Optionally, add details in notes (tab)\n\n  tab to add notes | enter to submit all | ←/→ to navigate questions | esc to interrupt\n";

    #[test]
    fn a_claude_dialog_is_read_through_wrapping_and_markdown() {
        let dialog = read("claude", CLAUDE).unwrap();
        let open = claude_question(true);
        assert!(dialog.shows(&open, 0) && dialog.untyped(&open.questions[0]));
        assert_eq!(dialog.row(1).unwrap().ticked, Some(true));
        assert_eq!(dialog.row(2).unwrap().ticked, Some(false));
        assert!(dialog.on_next() && !dialog.review());
    }
    #[test]
    fn a_codex_dialog_must_be_at_the_same_place_in_the_set() {
        let choice = |label: &str| json!({"label":label,"description":""});
        let question = |text: &str| json!({"id":"x","header":"H","question":text,"options":[choice("Minute"),choice("Hourly")]});
        let input = json!({"questions":[question("Where?"),question("How often?")]}).to_string();
        let open = read_open("q", "request_user_input", &json!(input)).unwrap();
        let dialog = read("codex", CODEX).unwrap();
        assert!(dialog.shows(&open, 1) && !dialog.shows(&open, 0));
        assert_eq!(dialog.focus(), Some(1));
        assert!(dialog.untyped(&open.questions[1]));
    }
    #[test]
    fn an_answered_question_or_a_different_one_is_not_open() {
        let answered = format!("{CLAUDE}⏺ Done.\n────────────────────\n❯ \n────────────────────\n");
        assert_eq!(read("claude", &answered), None);
        let other = CLAUDE.replace("2. [ ] Search", "2. [ ] Upload");
        assert!(
            !read("claude", &other)
                .unwrap()
                .shows(&claude_question(true), 0)
        );
    }
    /// The console would add its text to the text that is already there, and send the mix.
    #[test]
    fn an_own_answer_from_the_terminal_is_seen() {
        let open = claude_question(true);
        for row in ["3. [ ] my text", "3. [✔] Type something else"] {
            let screen = CLAUDE.replace("3. [ ] Type something else", row);
            let dialog = read("claude", &screen).unwrap();
            assert!(dialog.shows(&open, 0), "{row}");
            assert!(!dialog.untyped(&open.questions[0]), "{row}");
        }
    }
    #[test]
    fn an_unknown_shape_is_left_to_the_terminal() {
        let options = |count: usize| vec![json!({"label":"a","description":""}); count];
        let ask = |options: Value| json!({"questions":[{"question":"Q?","options":options}]});
        for input in [
            json!({}),
            json!({"questions":[]}),
            ask(json!(["plain"])),
            ask(json!(options(9))),
            json!("{"),
        ] {
            assert_eq!(read_open("q", "AskUserQuestion", &input), None);
        }
        assert_eq!(read_open("q", "Bash", &ask(json!(options(2)))), None);
        assert_eq!(
            read_open("", "AskUserQuestion", &ask(json!(options(2)))),
            None
        );
    }
}

//! A question an agent asks its user: what the transcript records, and what the
//! client draws for it in the terminal.
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

/// A choice is picked with one digit, and the client adds a last row for other text.
const MAX_CHOICES: usize = 8;
const MAX_QUESTIONS: usize = 8;
/// Real questions are a few sentences. A longer one stays on the terminal keys.
const MAX_TEXT: usize = 4_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub label: String,
    pub description: String,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub text: String,
    pub header: String,
    pub many: bool,
    pub choices: Vec<Choice>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Open {
    pub id: String,
    pub questions: Vec<Question>,
}

fn text(value: &Value, key: &str) -> Option<String> {
    let text = value[key].as_str().unwrap_or("").trim();
    (text.len() <= MAX_TEXT).then(|| text.to_owned())
}

impl Question {
    fn read(value: &Value) -> Option<Self> {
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
        let question = Self {
            text: text(value, "question").filter(|text| !text.is_empty())?,
            header: text(value, "header")?,
            many: value["multiSelect"] == true,
            choices,
        };
        (1..=MAX_CHOICES)
            .contains(&question.choices.len())
            .then_some(question)
    }
}

impl Open {
    /// `None` for any other tool, and for a shape this code does not know. The console
    /// then shows the terminal and its keys, which always work.
    pub fn read(id: &str, tool: &str, input: &Value) -> Option<Self> {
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
            .map(Question::read)
            .collect::<Option<Vec<_>>>()?;
        (1..=MAX_QUESTIONS)
            .contains(&questions.len())
            .then(|| Self {
                id: id.into(),
                questions,
            })
    }
    pub fn public(&self) -> Value {
        let questions = self.questions.iter().map(|question| {
            let choices = question
                .choices
                .iter()
                .map(|choice| json!({"label": choice.label, "description": choice.description}));
            json!({"text": question.text, "header": question.header, "many": question.many,
                "choices": choices.collect::<Vec<_>>()})
        });
        json!({"id": self.id, "questions": questions.collect::<Vec<_>>()})
    }
}

/// The answer to one question: places in its list of choices, and text of the user's own.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    pub picked: Vec<usize>,
    pub other: String,
}
impl Answer {
    pub fn read(value: &Value) -> Option<Self> {
        let picked = value["picked"]
            .as_array()?
            .iter()
            .map(|place| place.as_u64().and_then(|place| usize::try_from(place).ok()))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            picked,
            other: value["other"].as_str().unwrap_or("").trim().to_owned(),
        })
    }
    pub fn fits(&self, question: &Question) -> bool {
        let known = self
            .picked
            .iter()
            .all(|place| *place < question.choices.len());
        let mut places = self.picked.clone();
        places.sort_unstable();
        places.dedup();
        let given = self.picked.len() + usize::from(!self.other.is_empty());
        known
            && places.len() == self.picked.len()
            && if question.many { given > 0 } else { given == 1 }
    }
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
static PLACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Question (\d+)/(\d+) \(").expect("static regex"));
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

/// The question a client shows now, read from the visible pane.
#[derive(Debug, Clone, PartialEq)]
pub struct Dialog {
    codex: bool,
    text: String,
    letters: String,
    pub rows: Vec<Row>,
}
impl Dialog {
    /// The dialog must be the last thing on the screen. An answered question higher up
    /// has no footer, or it has the message box below it.
    pub fn read(codex: bool, screen: &str) -> Option<Self> {
        let lines: Vec<&str> = screen.lines().collect();
        let foot = lines.iter().rposition(|line| {
            if codex {
                line.contains("enter to submit")
            } else {
                line.contains("esc to cancel")
            }
        })?;
        let below = lines[foot + 1..]
            .iter()
            .filter(|line| !line.trim().is_empty());
        let boxed = |line: &&&str| line.trim_start().starts_with(['❯', '›']);
        if below.clone().count() > 6 || below.clone().any(|line| boxed(&line)) {
            return None;
        }
        let head = lines[..foot].iter().rposition(|line| {
            if codex {
                PLACE.is_match(line)
            } else {
                line.trim().chars().count() > 9 && line.trim().chars().all(|c| c == '─')
            }
        })?;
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
            codex,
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
        let here = !self.codex
            || PLACE.captures(&self.text).is_some_and(|found| {
                found[1] == (place + 1).to_string() && found[2] == open.questions.len().to_string()
            });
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
        let label = if self.codex {
            "None of the above"
        } else {
            "Type something else"
        };
        self.row(question.choices.len() + 1)
            .is_some_and(|row| row.is(label) && row.ticked != Some(true))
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

    fn claude_question(many: bool) -> Open {
        let input = json!({"questions":[{"question":"Which `services` should it show?","header":"Services",
            "multiSelect":many,"options":[{"label":"Sign in","description":"a"},{"label":"Search","description":"b"}]}]});
        Open::read("q1", "AskUserQuestion", &input).unwrap()
    }
    // Copied from Claude Code 2.1.358.
    const CLAUDE: &str = "❯ Ask me\n\n────────────────────\n  Ask · Services\n\n  Which services should it\n  show?\n    1. [✔] Sign in\n           a\n    2. [ ] Search\n           b\n    3. [ ] Type something else\n  ❯    Submit\n\n  ↑/↓ to navigate · enter to confirm · esc to cancel\n\n";
    // Copied from Codex 0.180.0.
    const CODEX: &str = "› Plan it\n\n  Question 2/2 (1 unanswered)\n  How often?\n\n  › 1. Minute             Minute it is\n    2. Hourly             Hourly it is\n    3. None of the above  Optionally, add details in notes (tab)\n\n  tab to add notes | enter to submit all | ←/→ to navigate questions | esc to interrupt\n";

    #[test]
    fn a_claude_dialog_is_read_through_wrapping_and_markdown() {
        let dialog = Dialog::read(false, CLAUDE).unwrap();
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
        let open = Open::read("q", "request_user_input", &json!(input)).unwrap();
        let dialog = Dialog::read(true, CODEX).unwrap();
        assert!(dialog.shows(&open, 1) && !dialog.shows(&open, 0));
        assert_eq!(dialog.focus(), Some(1));
        assert!(dialog.untyped(&open.questions[1]));
    }
    #[test]
    fn an_answered_question_or_a_different_one_is_not_open() {
        let answered = format!("{CLAUDE}⏺ Done.\n────────────────────\n❯ \n────────────────────\n");
        assert_eq!(Dialog::read(false, &answered), None);
        let other = CLAUDE.replace("2. [ ] Search", "2. [ ] Upload");
        assert!(
            !Dialog::read(false, &other)
                .unwrap()
                .shows(&claude_question(true), 0)
        );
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
            assert_eq!(Open::read("q", "AskUserQuestion", &input), None);
        }
        assert_eq!(Open::read("q", "Bash", &ask(json!(options(2)))), None);
        assert_eq!(
            Open::read("", "AskUserQuestion", &ask(json!(options(2)))),
            None
        );
    }
    #[test]
    fn an_answer_must_fit_its_question() {
        let answer = |picked: &[usize], other: &str| Answer {
            picked: picked.into(),
            other: other.into(),
        };
        let (one, many) = (
            claude_question(false).questions.remove(0),
            claude_question(true).questions.remove(0),
        );
        assert!(answer(&[1], "").fits(&one) && answer(&[], "Both").fits(&one));
        assert!(
            !answer(&[0, 1], "").fits(&one)
                && !answer(&[1], "Both").fits(&one)
                && !answer(&[], "").fits(&one)
        );
        assert!(answer(&[0, 1], "More").fits(&many));
        assert!(
            !answer(&[0, 0], "").fits(&many)
                && !answer(&[2], "").fits(&many)
                && !answer(&[], "").fits(&many)
        );
    }
}

//! The question a client shows in its terminal now.
use super::question::{Open, Question};

/// Letters and digits only. A client wraps lines, draws borders and formats Markdown,
/// and none of that changes the letters.
fn letters(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub number: usize,
    pub focused: bool,
    pub ticked: Option<bool>,
    pub label: String,
}
impl Row {
    /// A narrow pane wraps a label, so the row may hold only its start.
    fn is(&self, label: &str) -> bool {
        let (row, label) = (letters(&self.label), letters(label));
        !row.is_empty() && (row.starts_with(&label) || label.starts_with(&row))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Dialog {
    /// The row for an answer that is not in the list, before anyone types in it.
    pub own_answer: &'static str,
    /// The first row of the page that shows a set of answers once more, if there is one.
    pub submit: Option<&'static str>,
    /// Its number in the set and the size of the set, when the client names them.
    pub place: Option<(usize, usize)>,
    pub text: String,
    pub rows: Vec<Row>,
    /// The focus is on the row that ends a question with several answers.
    pub on_next: bool,
}
impl Dialog {
    pub fn has(&self, text: &str) -> bool {
        let text = letters(text);
        text.is_empty() || letters(&self.text).contains(&text)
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
    /// The page that shows a set of answers once more, before the client takes it.
    pub fn review(&self) -> bool {
        let first = self.row(1).zip(self.submit);
        first.is_some_and(|(row, submit)| row.is(submit))
    }
    pub fn focus(&self) -> Option<usize> {
        self.rows
            .iter()
            .find(|row| row.focused)
            .map(|row| row.number)
    }
}

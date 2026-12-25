//! A question an agent asks its user, and the answer to it.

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

/// The answer to one question: places in its list of choices, and text of the user's own.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    pub picked: Vec<usize>,
    pub other: String,
}
impl Answer {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn services(many: bool) -> Question {
        let choice = |label: &str| Choice {
            label: label.into(),
            description: String::new(),
        };
        Question {
            text: "Which services should it show?".into(),
            header: "Services".into(),
            many,
            choices: vec![choice("Sign in"), choice("Search")],
        }
    }

    #[test]
    fn an_answer_must_fit_its_question() {
        let answer = |picked: &[usize], other: &str| Answer {
            picked: picked.into(),
            other: other.into(),
        };
        let (one, many) = (services(false), services(true));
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

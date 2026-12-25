//! What a client lets its agent do without a question.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Rights {
    /// No sandbox and no question.
    Full,
    /// A mode with limits, by its name.
    Limited(String),
    /// Nobody can tell. This is never the same as another unknown mode.
    #[default]
    Unknown,
}
impl Rights {
    /// The word for the user.
    pub fn name(&self) -> &str {
        match self {
            Self::Full => "full access",
            Self::Limited(mode) => mode,
            Self::Unknown => "unknown",
        }
    }
}

/// Why a message waits for the user, or nothing when it may go at once. A sender must not
/// get more done through the receiver than its own client allows. `opens_files` says that the
/// client of the receiver opens a file for a word of this message, before it asks anybody.
pub fn hold_reason(
    sender: &Rights,
    receiver: &Rights,
    same_agent: bool,
    opens_files: bool,
) -> Option<&'static str> {
    match (sender, receiver) {
        (Rights::Unknown, _) => Some("The permission mode of the sender is unknown."),
        (_, Rights::Unknown) => Some("The permission mode of the receiver is unknown."),
        (Rights::Full, _) => None,
        _ if !same_agent || sender != receiver => {
            Some("The receiver may be able to do more without a question than the sender.")
        }
        _ if opens_files => {
            Some("The text names a file with @. The receiver opens such a file without a question.")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn goes(sender: &Rights, receiver: &Rights, same_agent: bool) -> bool {
        hold_reason(sender, receiver, same_agent, false).is_none()
    }

    #[test]
    fn only_equal_or_fewer_rights_get_a_message_at_once() {
        let limited = |mode: &str| Rights::Limited(mode.into());
        assert!(goes(&Rights::Full, &Rights::Full, false));
        assert!(goes(&Rights::Full, &limited("default"), false));
        assert!(goes(&limited("default"), &limited("default"), true));
        for (sender, receiver, same_agent) in [
            (limited("default"), Rights::Full, true),
            (limited("default"), limited("acceptEdits"), true),
            // Two agents can use one word for two things.
            (limited("default"), limited("default"), false),
            (Rights::Unknown, Rights::Unknown, true),
            (Rights::Full, Rights::Unknown, true),
            (Rights::Unknown, limited("default"), true),
        ] {
            assert!(
                !goes(&sender, &receiver, same_agent),
                "{sender:?} to {receiver:?}"
            );
        }
    }

    /// Only a sender with full access could open the file itself.
    #[test]
    fn a_file_that_opens_without_a_question_needs_the_user() {
        let limited = Rights::Limited("default".into());
        let reason = hold_reason(&limited, &limited, true, true);
        assert!(reason.is_some_and(|reason| reason.contains('@')));
        assert_eq!(hold_reason(&Rights::Full, &limited, true, true), None);
    }
}

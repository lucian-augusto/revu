//! What the user asks the agent.

use thiserror::Error;

use super::prompt::clean_lines;

/// Longer than anyone types into a question box.
pub const MAX_QUESTION_CHARS: usize = 4_000;

/// One request to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// Review the whole pull request: the first turn of a session.
    FullReview,
    /// A question of the user's, about the pull request: a first turn, or
    /// a follow-up in the same session.
    Question(Question),
    /// Carry on a turn that stopped at the spending limit, in its session:
    /// the reviewer allowed more.
    Continue,
}

/// A question the user typed: cleaned, not empty, and not huge.
///
/// It goes into the prompt outside the data frame, as the reviewer's own
/// words, so it is cleaned like the pull request's text: a snippet pasted
/// from the pull request could carry hidden characters, such as tag
/// characters, that would otherwise reach the agent as the reviewer's
/// instructions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum QuestionError {
    #[error("Type a question first.")]
    Empty,
    #[error("A question can be at most {MAX_QUESTION_CHARS} characters.")]
    TooLong,
}

impl Question {
    pub fn parse(text: &str) -> Result<Self, QuestionError> {
        let text = clean_lines(text);
        let text = text.trim();
        if text.is_empty() {
            return Err(QuestionError::Empty);
        }
        if text.chars().count() > MAX_QUESTION_CHARS {
            return Err(QuestionError::TooLong);
        }
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_trimmed_not_empty_and_bounded() {
        assert_eq!(Question::parse("  why?\n").unwrap().as_str(), "why?");
        assert_eq!(Question::parse(" \n\t"), Err(QuestionError::Empty));
        assert!(Question::parse(&"x".repeat(MAX_QUESTION_CHARS)).is_ok());
        assert_eq!(
            Question::parse(&"x".repeat(MAX_QUESTION_CHARS + 1)),
            Err(QuestionError::TooLong)
        );
    }

    #[test]
    fn a_question_is_cleaned_keeping_its_lines() {
        // "A" as a tag character, a bidi override and a zero-width space.
        let question = Question::parse("Is\u{E0041} this\u{202E} safe?\u{200B}\nline 2").unwrap();
        assert_eq!(question.as_str(), "Is this safe?\nline 2");
        // Nothing but hidden characters is nothing.
        assert_eq!(
            Question::parse("\u{E0041}\u{202E}"),
            Err(QuestionError::Empty)
        );
    }
}

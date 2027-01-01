//! What the user asks the agent.

use revu_kernel::{CommitSha, LineAnchor};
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
    /// A question about one line of the diff, or none: explain it. A first
    /// turn, or a follow-up.
    AboutLine(LineAsk),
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

/// Diff lines kept on each side of the line asked about.
pub const LINES_AROUND: usize = 10;

/// The longest diff line kept, in characters; a longer one is cut, so a
/// minified line can't fill the prompt.
pub const MAX_LINE_CHARS: usize = 500;

/// One line of the diff the reviewer asks about: where it is, the commit
/// they saw it on, the diff lines around it as they saw them, and their
/// question, if any.
///
/// The path and the lines are the pull request's text, untrusted: the
/// prompt cleans them and frames them as data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineAsk {
    anchor: LineAnchor,
    commit: CommitSha,
    before: Vec<String>,
    line: String,
    after: Vec<String>,
    question: Option<Question>,
}

impl LineAsk {
    /// Each diff line after its number, sign first (`+`, `-` or a space), as
    /// in [`ContextFile::patch`](super::ContextFile::patch). Of `before` and `after`, only the [`LINES_AROUND`] nearest
    /// the line are kept; each line is cleaned, kept on one row, and cut
    /// at [`MAX_LINE_CHARS`].
    pub fn new(
        anchor: LineAnchor,
        commit: CommitSha,
        before: &[impl AsRef<str>],
        line: &str,
        after: &[impl AsRef<str>],
        question: Option<Question>,
    ) -> Self {
        let skip = before.len().saturating_sub(LINES_AROUND);
        Self {
            anchor,
            commit,
            before: before[skip..].iter().map(cut).collect(),
            line: cut(&line),
            after: after.iter().take(LINES_AROUND).map(cut).collect(),
            question,
        }
    }

    pub fn anchor(&self) -> &LineAnchor {
        &self.anchor
    }

    pub fn commit(&self) -> &CommitSha {
        &self.commit
    }

    pub fn before(&self) -> &[String] {
        &self.before
    }

    pub fn line(&self) -> &str {
        &self.line
    }

    pub fn after(&self) -> &[String] {
        &self.after
    }

    pub fn question(&self) -> Option<&Question> {
        self.question.as_ref()
    }
}

/// One diff line, cleaned and kept on one row, then cut at
/// [`MAX_LINE_CHARS`] with "…" for the rest: cleaned first, so hidden
/// characters can't use up the room and push the code out.
fn cut(line: &impl AsRef<str>) -> String {
    let line = clean_lines(line.as_ref()).replace('\n', " ");
    match line.char_indices().nth(MAX_LINE_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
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

    fn anchor() -> LineAnchor {
        LineAnchor {
            path: "src/a.rs".into(),
            line: 12,
            side: revu_kernel::DiffSide::Right,
        }
    }

    #[test]
    fn a_line_ask_keeps_the_nearest_lines_each_cut() {
        let before: Vec<String> = (0..15).map(|i| format!(" b{i}")).collect();
        let after: Vec<String> = (0..15).map(|i| format!(" a{i}")).collect();
        let long = format!("+{}", "é".repeat(MAX_LINE_CHARS + 5));
        let ask = LineAsk::new(
            anchor(),
            CommitSha::new("a".repeat(40)).unwrap(),
            &before,
            &long,
            &after,
            None,
        );
        assert_eq!(ask.before().len(), LINES_AROUND);
        assert_eq!(ask.before()[0], " b5", "the nearest ten");
        assert_eq!(ask.before()[LINES_AROUND - 1], " b14");
        assert_eq!(ask.after().len(), LINES_AROUND);
        assert_eq!((&*ask.after()[0], &*ask.after()[9]), (" a0", " a9"));
        assert_eq!(ask.line().chars().count(), MAX_LINE_CHARS + 1);
        assert!(ask.line().ends_with("é…"));

        let short = LineAsk::new(
            anchor(),
            CommitSha::new("a".repeat(40)).unwrap(),
            &[" x"],
            "+y",
            &[] as &[&str],
            Some(Question::parse("Why?").unwrap()),
        );
        assert_eq!(
            (short.before(), short.line()),
            (&[" x".to_owned()][..], "+y")
        );
        assert!(short.after().is_empty());
        assert_eq!(short.question().map(Question::as_str), Some("Why?"));
    }

    #[test]
    fn hidden_characters_dont_count_toward_the_cut() {
        let hidden = format!("+{}evil()", "\u{200B}".repeat(MAX_LINE_CHARS));
        let ask = LineAsk::new(
            anchor(),
            CommitSha::new("a".repeat(40)).unwrap(),
            &[hidden.as_str()],
            &hidden,
            &[] as &[&str],
            None,
        );
        assert_eq!(ask.line(), "+evil()");
        assert_eq!(ask.before(), ["+evil()"]);
    }
}

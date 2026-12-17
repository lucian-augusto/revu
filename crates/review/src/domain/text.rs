//! The text of anything revu posts: a comment, a reply, a review's body.

use std::fmt;

/// GitHub's limit for a comment or review body, in characters.
pub const MAX_COMMENT_CHARS: usize = 65_536;

/// Text that can be posted: not blank, and within [`MAX_COMMENT_CHARS`].
/// Kept as typed (Markdown, leading spaces and all); only checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentText(String);

/// Why a text can't be posted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TextError {
    #[error("the text is empty")]
    Blank,
    #[error("the text is {chars} characters long; GitHub takes at most {max}")]
    TooLong { chars: usize, max: usize },
}

impl CommentText {
    pub fn parse(text: impl Into<String>) -> Result<Self, TextError> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(TextError::Blank);
        }
        let chars = text.chars().count();
        if chars > MAX_COMMENT_CHARS {
            return Err(TextError::TooLong {
                chars,
                max: MAX_COMMENT_CHARS,
            });
        }
        Ok(Self(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CommentText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_kept_as_typed() {
        let text = CommentText::parse("  `code`\n\n- a point\n").unwrap();
        assert_eq!(text.as_str(), "  `code`\n\n- a point\n");
    }

    #[test]
    fn blank_text_is_refused() {
        for blank in ["", " ", "\n\t \n"] {
            assert_eq!(
                CommentText::parse(blank),
                Err(TextError::Blank),
                "{blank:?}"
            );
        }
    }

    #[test]
    fn the_limit_counts_characters_not_bytes() {
        let at_limit = "é".repeat(MAX_COMMENT_CHARS);
        assert!(CommentText::parse(at_limit).is_ok());
        let over = "é".repeat(MAX_COMMENT_CHARS + 1);
        assert_eq!(
            CommentText::parse(over),
            Err(TextError::TooLong {
                chars: MAX_COMMENT_CHARS + 1,
                max: MAX_COMMENT_CHARS
            })
        );
    }
}

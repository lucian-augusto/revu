use thiserror::Error;

use super::prompt::PromptError;

/// Why a turn couldn't start. Some of these are found only once the turn
/// runs in the background (checking the agent's program takes a moment);
/// those arrive as the text of a `Failed` event instead.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AssistError {
    #[error(transparent)]
    Prompt(#[from] PromptError),
    /// The agent's program isn't installed, or can't be found on `PATH`.
    #[error("{program} isn't installed, or isn't on your PATH.")]
    NotInstalled { program: String },
    /// The agent's program lacks an option revu needs to lock it down:
    /// revu won't run it without that.
    #[error(
        "{program} {found} is too old: it lacks {missing}, which revu needs to keep it from running commands or reading outside the pull request. Update it, then try again."
    )]
    TooOld {
        program: String,
        found: String,
        missing: String,
    },
    /// Only a turn stopped at the spending limit can be continued, in its
    /// session.
    #[error("There is nothing to continue: review the pull request or ask a question.")]
    NothingToContinue,
    /// Anything else on the way to starting it.
    #[error("The assistant couldn't start: {0}")]
    Start(String),
}

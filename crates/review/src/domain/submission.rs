//! A review ready to send, and what it says about the pull request.

use revu_kernel::{CommitSha, LineAnchor, PullRequestRef};

use super::text::CommentText;

/// What a review says about the pull request as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verdict {
    Approve,
    RequestChanges,
    /// Feedback without approving or blocking.
    Comment,
}

/// Why a draft can't be sent as it is.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReviewError {
    #[error("requesting changes needs a comment that says which")]
    ChangesNeedAnExplanation,
    #[error("a comment review needs a comment, here or on a line")]
    NothingToSay,
}

/// A review that meets the rules, ready for the code host. The only way to
/// get one is [`ReviewDraft::prepare`](super::ReviewDraft::prepare), so an
/// invalid review can't reach the gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewSubmission {
    pull_request: PullRequestRef,
    commit: CommitSha,
    verdict: Verdict,
    body: Option<CommentText>,
    comments: Vec<(LineAnchor, CommentText)>,
}

impl ReviewSubmission {
    pub(super) fn new(
        pull_request: PullRequestRef,
        commit: CommitSha,
        verdict: Verdict,
        body: Option<CommentText>,
        comments: Vec<(LineAnchor, CommentText)>,
    ) -> Self {
        Self {
            pull_request,
            commit,
            verdict,
            body,
            comments,
        }
    }

    pub fn pull_request(&self) -> &PullRequestRef {
        &self.pull_request
    }

    /// The commit the inline comments were written against.
    pub fn commit(&self) -> &CommitSha {
        &self.commit
    }

    pub fn verdict(&self) -> Verdict {
        self.verdict
    }

    pub fn body(&self) -> Option<&CommentText> {
        self.body.as_ref()
    }

    /// The inline comments, in the order they were written.
    pub fn comments(&self) -> &[(LineAnchor, CommentText)] {
        &self.comments
    }
}

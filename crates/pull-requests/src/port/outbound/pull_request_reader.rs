use std::time::Duration;

use async_trait::async_trait;
use revu_kernel::PullRequestRef;

use crate::domain::{
    ChangedFile, Comment, Gap, PullRequestDetails, PullRequestError, Review, ReviewComment,
    ThreadStatus,
};

/// A list as loaded: possibly cut at its limit, possibly with items skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded<T> {
    pub items: Vec<T>,
    /// What the host has that `items` doesn't.
    pub gap: Gap,
}

/// Reads one pull request from a code host. Each list is loaded up to a
/// limit, so a huge discussion can't make the screen wait without end.
#[async_trait]
pub trait PullRequestReader: Send + Sync {
    async fn details(&self, id: &PullRequestRef) -> Result<PullRequestDetails, PullRequestError>;
    async fn files(&self, id: &PullRequestRef) -> Result<Loaded<ChangedFile>, PullRequestError>;
    async fn reviews(&self, id: &PullRequestRef) -> Result<Loaded<Review>, PullRequestError>;
    /// Comments on the conversation tab.
    async fn conversation(&self, id: &PullRequestRef) -> Result<Loaded<Comment>, PullRequestError>;
    /// Inline comments on the diff.
    async fn review_comments(
        &self,
        id: &PullRequestRef,
    ) -> Result<Loaded<ReviewComment>, PullRequestError>;
    /// Whether each inline thread is resolved, and outdated, read `within`
    /// that time: what was read by then, cut short, if there was more. A
    /// pull request opens without it: its threads then say they don't know.
    async fn thread_statuses(
        &self,
        id: &PullRequestRef,
        within: Duration,
    ) -> Result<Loaded<ThreadStatus>, PullRequestError>;
}

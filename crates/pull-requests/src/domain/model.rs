use chrono::{DateTime, Utc};
use revu_kernel::{PullRequestRef, WebUrl};

/// Which slice of open pull requests the inbox shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InboxFilter {
    /// My review was requested, directly or through a team.
    ReviewRequested,
    /// I'm assigned, mentioned or have commented, and I didn't open it
    /// (GitHub's `involves`). Can overlap with [`Self::ReviewRequested`]
    /// when I've also commented on a pull request that awaits my review.
    Involved,
    /// I opened it.
    Authored,
}

impl InboxFilter {
    /// Every filter, in the order the inbox shows them.
    pub const ALL: [Self; 3] = [Self::ReviewRequested, Self::Involved, Self::Authored];

    pub fn label(self) -> &'static str {
        match self {
            Self::ReviewRequested => "Review requested",
            Self::Involved => "Involved",
            Self::Authored => "Mine",
        }
    }
}

/// Where a pull request stands with respect to required reviews.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

/// What one inbox filter found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InboxPage {
    pub pull_requests: Vec<PullRequestSummary>,
    /// How many pull requests matched the filter. Larger than
    /// `pull_requests.len()` when the list was cut short or some results
    /// couldn't be shown.
    pub total_matches: usize,
    /// Why some results may be missing (e.g. an organization that requires
    /// SSO authorization for the token).
    pub warnings: Vec<String>,
}

impl InboxPage {
    /// Whether every match is in `pull_requests`.
    pub fn is_complete(&self) -> bool {
        self.total_matches <= self.pull_requests.len()
    }
}

/// One row of the inbox.
#[derive(Debug, Clone, PartialEq)]
pub struct PullRequestSummary {
    pub id: PullRequestRef,
    pub title: String,
    pub author: String,
    pub url: WebUrl,
    pub is_draft: bool,
    pub updated_at: DateTime<Utc>,
    pub additions: u32,
    pub deletions: u32,
    /// `None` when the repository doesn't require reviews.
    pub review_decision: Option<ReviewDecision>,
}

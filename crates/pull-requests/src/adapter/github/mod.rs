//! GitHub implementation of the outbound ports, one file per port:
//! [`finder`] searches for pull requests, [`reader`] loads one, [`writer`]
//! changes its draft state.

mod finder;
mod reader;
mod required_checks;
mod writer;

use std::sync::Arc;

use revu_github::{GithubClient, GithubError};
use serde::Deserialize;

use crate::domain::{CiStatus, PullRequestError, ReviewDecision};

#[derive(Debug, Clone)]
pub struct GithubPullRequests {
    client: GithubClient,
    /// Base branches' protection, shared by every tab, refresh and clone.
    protections: Arc<required_checks::ProtectionCache>,
}

impl GithubPullRequests {
    pub fn new(client: GithubClient) -> Self {
        Self {
            client,
            protections: Arc::default(),
        }
    }
}

/// GitHub's errors, in this feature's terms.
fn to_domain_error(error: GithubError) -> PullRequestError {
    match error {
        GithubError::NoCredentials(_) | GithubError::InvalidToken | GithubError::Unauthorized => {
            PullRequestError::Unauthorized(error.to_string())
        }
        GithubError::RateLimited => PullRequestError::RateLimited,
        GithubError::NotFound(what) => PullRequestError::NotFound(what),
        other => PullRequestError::Provider(other.to_string()),
    }
}

/// GitHub's `PullRequestReviewDecision`; an unknown value is no decision.
fn review_decision(value: &str) -> Option<ReviewDecision> {
    match value {
        "APPROVED" => Some(ReviewDecision::Approved),
        "CHANGES_REQUESTED" => Some(ReviewDecision::ChangesRequested),
        "REVIEW_REQUIRED" => Some(ReviewDecision::ReviewRequired),
        _ => None,
    }
}

/// The CI status of the head commit, from `commits(last: 1)`; `None` if it
/// has no checks or statuses, or they can't be read.
fn latest_ci(commits: Option<Commits>) -> Option<CiStatus> {
    let commit = commits?.nodes.into_iter().flatten().last()?.commit;
    ci_status(&commit.status_check_rollup?.state)
}

/// GitHub's `StatusState`; an unknown state shows as no CI rather than a
/// guess.
fn ci_status(state: &str) -> Option<CiStatus> {
    match state {
        "SUCCESS" => Some(CiStatus::Passed),
        "FAILURE" | "ERROR" => Some(CiStatus::Failed),
        "PENDING" | "EXPECTED" => Some(CiStatus::Running),
        _ => None,
    }
}

#[derive(Deserialize)]
struct Commits {
    nodes: Vec<Option<CommitNode>>,
}

#[derive(Deserialize)]
struct CommitNode {
    commit: Commit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    status_check_rollup: Option<StatusCheckRollup>,
}

#[derive(Deserialize)]
struct StatusCheckRollup {
    state: String,
}

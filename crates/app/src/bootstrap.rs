//! Composition root: the only place that knows concrete adapters.

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context;

use crate::config::{Assistant, Config, CostCap};
use revu_ai_assistant::adapter::claude_code::{ClaudeCode, Limits};
use revu_ai_assistant::adapter::git::GitCheckouts;
use revu_ai_assistant::application::AssistantService;
use revu_ai_assistant::domain::CopyLimits;
use revu_ai_assistant::port::inbound::AssistReview;
use revu_github::{ChainTokenSource, GithubClient};
use revu_pull_requests::adapter::GithubPullRequests;
use revu_pull_requests::application::{PullRequestInspector, PullRequestService};
use revu_pull_requests::port::inbound::{BrowsePullRequests, InspectPullRequest};
use revu_review::adapter::github::GithubReviews;
use revu_review::application::ReviewService;
use revu_review::port::inbound::ReviewCommands;

/// The use cases the UI depends on, as inbound-port trait objects.
#[derive(Clone)]
pub struct Services {
    pub inbox: Arc<dyn BrowsePullRequests>,
    pub pull_request: Arc<dyn InspectPullRequest>,
    pub review: Arc<dyn ReviewCommands>,
    /// The AI assistant. Nothing runs until a turn is asked for; dropping
    /// the last handle, when revu exits, removes its conversations.
    pub assistant: Arc<dyn AssistReview>,
    /// The assistant's spending cap per turn, for the screen to say.
    pub cost_cap: CostCap,
}

impl fmt::Debug for Services {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Services").finish_non_exhaustive()
    }
}

/// Build the adapters and inject them into the feature services.
pub async fn wire(config: Config) -> anyhow::Result<Services> {
    let started = Instant::now();
    let github = GithubClient::connect(&ChainTokenSource::default_chain())
        .await
        .context("could not connect to GitHub")?;
    // Mostly finding the token: `gh auth token` runs a program.
    tracing::debug!(
        ms = started.elapsed().as_millis(),
        "connecting to GitHub took"
    );
    Ok(wire_with(github, config))
}

/// Inject `github` into the feature services: [`wire`] once connected, or a
/// test with a client for a fake GitHub.
pub fn wire_with(github: GithubClient, config: Config) -> Services {
    let reviews = Arc::new(GithubReviews::new(github.clone()));
    let review = Arc::new(ReviewService::new(reviews.clone(), reviews));
    let pull_requests = Arc::new(GithubPullRequests::new(github));
    let inbox = Arc::new(
        PullRequestService::new(pull_requests.clone(), pull_requests.clone())
            .with_favourites(config.favourites),
    );
    let pull_request = Arc::new(PullRequestInspector::new(pull_requests));
    // `claude` from PATH, checked on the first turn, not now: revu runs
    // without it until the assistant is asked for.
    let assistant = Arc::new(
        AssistantService::new(Arc::new(ClaudeCode::new(
            "claude",
            limits(&config.assistant),
        )))
        .with_checkouts(
            Arc::new(GitCheckouts::new(config.checkouts.clones().to_vec())),
            CopyLimits::default(),
        ),
    );

    Services {
        inbox,
        pull_request,
        review,
        assistant,
        cost_cap: config.assistant.max_cost_per_turn,
    }
}

/// The assistant's limits: the config's spending cap, the adapter's time and
/// tool-use limits.
fn limits(config: &Assistant) -> Limits {
    Limits {
        max_budget_usd: config.max_cost_per_turn.dollars(),
        ..Limits::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CostCap;

    #[test]
    fn the_configured_cap_is_the_agents() {
        assert_eq!(limits(&Assistant::default()).max_budget_usd, 1.0);
        let most = Assistant {
            max_cost_per_turn: CostCap::MAX,
        };
        let limits = limits(&most);
        assert_eq!(limits.max_budget_usd, 20.0);
        assert_eq!(limits.time, Limits::default().time);
        assert_eq!(limits.tool_uses, Limits::default().tool_uses);
    }
}

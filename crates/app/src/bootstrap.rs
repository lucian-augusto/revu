//! Composition root: the only place that knows concrete adapters.

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context;

use crate::config::Config;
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

    Services {
        inbox,
        pull_request,
        review,
    }
}

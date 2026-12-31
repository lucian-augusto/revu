//! Composition root: the only place that knows concrete adapters.

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context;

use crate::config::{Assistant, Checkouts, Config, CostCap};
use revu_ai_assistant::adapter::Limits;
use revu_ai_assistant::adapter::claude_code::ClaudeCode;
use revu_ai_assistant::adapter::git::GitCheckouts;
use revu_ai_assistant::application::AssistantService;
use revu_ai_assistant::domain::CopyLimits;
use revu_ai_assistant::port::inbound::AssistReview;
use revu_ai_assistant::port::outbound::ReviewAgent;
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
    let assistant = Arc::new(assistant(
        Arc::new(ClaudeCode::new("claude", limits(&config.assistant))),
        &config.checkouts,
    ));

    Services {
        inbox,
        pull_request,
        review,
        assistant,
        cost_cap: config.assistant.max_cost_per_turn,
    }
}

/// The assistant, with `agent` and the reviewer's clones: a repository
/// with one gets the project copied on each full review.
fn assistant(agent: Arc<dyn ReviewAgent>, checkouts: &Checkouts) -> AssistantService {
    AssistantService::new(agent).with_checkouts(
        Arc::new(GitCheckouts::new(checkouts.clones().to_vec())),
        CopyLimits::default(),
    )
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
    use revu_ai_assistant::domain::{AgentEvent, AgentTurn, Ask, AssistError, SessionId};
    use tokio::sync::mpsc;

    use super::*;
    use crate::config::CostCap;
    use crate::context::review_context;
    use crate::tui::fixtures;

    /// An agent that starts and says nothing.
    struct Quiet;

    impl ReviewAgent for Quiet {
        fn run(&self, _: AgentTurn) -> Result<mpsc::Receiver<AgentEvent>, AssistError> {
            Ok(mpsc::channel(1).1)
        }

        fn close(&self, _: &SessionId) {}
    }

    /// The first event of a full review of the fixture pull request
    /// (`acme/api`), with `config` as the config file.
    async fn first_event(config: &str) -> Option<AgentEvent> {
        let config = crate::config::parse(config).unwrap();
        let assistant = assistant(Arc::new(Quiet), &config.checkouts);
        let context = review_context(&fixtures::pull_request(1));
        let mut events = assistant.ask(&context, &Ask::FullReview, None).unwrap();
        events.recv().await
    }

    #[tokio::test]
    async fn a_configured_clone_reaches_the_assistant() {
        // A folder that isn't there: the copy is tried, and says why not.
        let missing = std::env::temp_dir().join("revu-no-such-clone");
        let config = format!(
            "[[checkouts]]\nrepo = \"ACME/api\"\npath = {:?}\n",
            missing.display().to_string()
        );
        let Some(AgentEvent::Note(note)) = first_event(&config).await else {
            panic!("no note");
        };
        assert!(note.starts_with("The project wasn't copied:"), "{note}");
        // No clone for the repository: no copy, and nothing said.
        let other = config.replace("ACME/api", "acme/web");
        assert_eq!(first_event(&other).await, None);
    }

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

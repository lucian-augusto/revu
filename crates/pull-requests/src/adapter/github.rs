//! GitHub implementation of the outbound ports, using the GraphQL search API.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use revu_github::{GithubClient, GithubError};
use revu_kernel::{PullRequestRef, RepoName, WebUrl};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::domain::{InboxFilter, InboxPage, PullRequestError, PullRequestSummary, ReviewDecision};
use crate::port::outbound::PullRequestFinder;

/// The only host whose links we hand to the browser.
const WEB_HOST: &str = "github.com";

/// How many pull requests one inbox tab shows.
const PAGE_SIZE: u32 = 50;

const SEARCH_QUERY: &str = "
query($q: String!, $first: Int!) {
  search(query: $q, type: ISSUE, first: $first) {
    issueCount
    nodes { ...PrFields }
  }
}
fragment PrFields on PullRequest {
  number title url isDraft updatedAt additions deletions reviewDecision
  author { login }
  repository { nameWithOwner }
}";

#[derive(Debug, Clone)]
pub struct GithubPullRequests {
    client: GithubClient,
}

impl GithubPullRequests {
    pub fn new(client: GithubClient) -> Self {
        Self { client }
    }
}

#[async_trait]
impl PullRequestFinder for GithubPullRequests {
    async fn find(&self, filter: InboxFilter) -> Result<InboxPage, PullRequestError> {
        let variables = json!({ "q": search_query(filter), "first": PAGE_SIZE });
        let response = self
            .client
            .graphql::<SearchData>(SEARCH_QUERY, variables)
            .await
            .map_err(to_domain_error)?;
        Ok(page_from_search(response.data.search, response.errors))
    }
}

/// Build the page, keeping what couldn't be shown visible: GitHub's errors
/// (e.g. SSO-protected organizations) become warnings, and `total_matches`
/// keeps the full count when results were cut at [`PAGE_SIZE`] or skipped.
fn page_from_search(results: SearchResults, errors: Vec<String>) -> InboxPage {
    let fetched = results.nodes.len();
    let pull_requests: Vec<_> = results
        .nodes
        .into_iter()
        .filter_map(summary_from_node)
        .collect();

    let mut warnings: Vec<String> = Vec::new();
    for error in errors {
        if !warnings.contains(&error) {
            warnings.push(error);
        }
    }
    let skipped = fetched - pull_requests.len();
    if skipped > 0 && warnings.is_empty() {
        warnings.push(format!(
            "{skipped} result(s) could not be read; see the log"
        ));
    }

    InboxPage {
        total_matches: results.issue_count.max(fetched),
        pull_requests,
        warnings,
    }
}

/// GitHub search syntax for each inbox filter.
fn search_query(filter: InboxFilter) -> String {
    let qualifiers = match filter {
        InboxFilter::ReviewRequested => "review-requested:@me",
        InboxFilter::Involved => "involves:@me -author:@me",
        InboxFilter::Authored => "author:@me",
    };
    format!("is:pr is:open archived:false {qualifiers} sort:updated-desc")
}

fn to_domain_error(error: GithubError) -> PullRequestError {
    match error {
        GithubError::NoCredentials(_) | GithubError::InvalidToken | GithubError::Unauthorized => {
            PullRequestError::Unauthorized(error.to_string())
        }
        GithubError::RateLimited => PullRequestError::RateLimited,
        other => PullRequestError::Provider(other.to_string()),
    }
}

/// A node that can't be read is logged and skipped rather than failing the
/// whole inbox.
fn summary_from_node(node: Value) -> Option<PullRequestSummary> {
    let node: PrNode = serde_json::from_value(node)
        .inspect_err(|error| tracing::warn!(%error, "skipping unreadable search result"))
        .ok()?;
    let repo: RepoName = node
        .repository
        .name_with_owner
        .parse()
        .inspect_err(|error| tracing::warn!(%error, "skipping search result"))
        .ok()?;
    let id = PullRequestRef::new(repo, node.number)
        .inspect_err(|error| tracing::warn!(%error, "skipping search result"))
        .ok()?;
    let url = WebUrl::parse(&node.url, WEB_HOST)
        .inspect_err(|error| tracing::warn!(%error, "skipping search result"))
        .ok()?;
    Some(PullRequestSummary {
        id,
        title: node.title,
        // A deleted account shows up as GitHub's "ghost" user.
        author: node.author.map_or_else(|| "ghost".to_owned(), |a| a.login),
        url,
        is_draft: node.is_draft,
        updated_at: node.updated_at,
        additions: node.additions,
        deletions: node.deletions,
        review_decision: node.review_decision.as_deref().and_then(review_decision),
    })
}

fn review_decision(value: &str) -> Option<ReviewDecision> {
    match value {
        "APPROVED" => Some(ReviewDecision::Approved),
        "CHANGES_REQUESTED" => Some(ReviewDecision::ChangesRequested),
        "REVIEW_REQUIRED" => Some(ReviewDecision::ReviewRequired),
        _ => None,
    }
}

// --- GitHub payloads (private to this adapter) ---

#[derive(Deserialize)]
struct SearchData {
    search: SearchResults,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchResults {
    issue_count: usize,
    /// Kept raw so one unexpected node can be skipped on its own.
    nodes: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrNode {
    number: u64,
    title: String,
    url: String,
    is_draft: bool,
    updated_at: DateTime<Utc>,
    additions: u32,
    deletions: u32,
    review_decision: Option<String>,
    author: Option<Actor>,
    repository: Repository,
}

#[derive(Deserialize)]
struct Actor {
    login: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node() -> Value {
        json!({
            "number": 42,
            "title": "Add inbox",
            "url": "https://github.com/o/r/pull/42",
            "isDraft": false,
            "updatedAt": "2026-12-01T10:00:00Z",
            "additions": 120,
            "deletions": 7,
            "reviewDecision": "CHANGES_REQUESTED",
            "author": { "login": "octocat" },
            "repository": { "nameWithOwner": "o/r" }
        })
    }

    #[test]
    fn maps_a_search_node_to_a_summary() {
        let pr = summary_from_node(node()).unwrap();
        assert_eq!(pr.id.to_string(), "o/r#42");
        assert_eq!(pr.title, "Add inbox");
        assert_eq!(pr.author, "octocat");
        assert_eq!((pr.additions, pr.deletions), (120, 7));
        assert_eq!(pr.review_decision, Some(ReviewDecision::ChangesRequested));
        assert_eq!(pr.updated_at.to_rfc3339(), "2026-12-01T10:00:00+00:00");
    }

    #[test]
    fn deleted_authors_become_ghost_and_unknown_decisions_none() {
        let mut node = node();
        node["author"] = Value::Null;
        node["reviewDecision"] = Value::Null;
        let pr = summary_from_node(node).unwrap();
        assert_eq!(pr.author, "ghost");
        assert_eq!(pr.review_decision, None);
    }

    #[test]
    fn unreadable_nodes_are_skipped() {
        assert!(summary_from_node(json!({})).is_none());
        let mut bad_repo = node();
        bad_repo["repository"]["nameWithOwner"] = json!("not-a-repo");
        assert!(summary_from_node(bad_repo).is_none());
        let mut traversal = node();
        traversal["repository"]["nameWithOwner"] = json!("o/../../user");
        assert!(summary_from_node(traversal).is_none());
        let mut link = node();
        link["url"] = json!("https://evil.example/o/r/pull/42");
        assert!(summary_from_node(link).is_none());
        let mut zero = node();
        zero["number"] = json!(0);
        assert!(summary_from_node(zero).is_none());
    }

    fn results(issue_count: usize, nodes: Vec<Value>) -> SearchResults {
        SearchResults { issue_count, nodes }
    }

    #[test]
    fn a_complete_page() {
        let page = page_from_search(results(1, vec![node()]), vec![]);
        assert_eq!((page.pull_requests.len(), page.total_matches), (1, 1));
        assert!(page.is_complete());
        assert!(page.warnings.is_empty());
    }

    #[test]
    fn a_page_cut_at_the_page_size_is_incomplete() {
        let page = page_from_search(results(120, vec![node(), node()]), vec![]);
        assert_eq!(page.total_matches, 120);
        assert!(!page.is_complete());
    }

    #[test]
    fn graphql_errors_become_deduplicated_warnings() {
        let sso = "Resource protected by organization SAML enforcement.".to_owned();
        let page = page_from_search(
            results(3, vec![node(), Value::Null, Value::Null]),
            vec![sso.clone(), sso.clone()],
        );
        assert_eq!(page.warnings, [sso]);
        assert_eq!((page.pull_requests.len(), page.total_matches), (1, 3));
    }

    #[test]
    fn skipped_results_without_an_explanation_get_a_warning() {
        let page = page_from_search(results(2, vec![node(), json!({})]), vec![]);
        assert_eq!(
            page.warnings,
            ["1 result(s) could not be read; see the log"]
        );
        assert!(!page.is_complete());
    }

    #[test]
    fn search_queries_per_filter() {
        assert_eq!(
            search_query(InboxFilter::ReviewRequested),
            "is:pr is:open archived:false review-requested:@me sort:updated-desc"
        );
        assert_eq!(
            search_query(InboxFilter::Involved),
            "is:pr is:open archived:false involves:@me -author:@me sort:updated-desc"
        );
        assert_eq!(
            search_query(InboxFilter::Authored),
            "is:pr is:open archived:false author:@me sort:updated-desc"
        );
    }
}

//! Changing a pull request's draft state through GitHub: one GraphQL read
//! for the facts, then one mutation, sent once.

use async_trait::async_trait;
use revu_github::GithubError;
use revu_kernel::PullRequestRef;
use serde::Deserialize;
use serde_json::json;

use super::{GithubPullRequests, to_domain_error};
use crate::domain::{ChangeError, ChangeOptions, DraftChange, PullRequestError, PullRequestState};
use crate::port::outbound::PullRequestWriter;

const OPTIONS_QUERY: &str = "
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      id title state isDraft viewerDidAuthor
    }
  }
}";

const READY_MUTATION: &str = "
mutation($id: ID!) {
  markPullRequestReadyForReview(input: {pullRequestId: $id}) { pullRequest { isDraft } }
}";

const DRAFT_MUTATION: &str = "
mutation($id: ID!) {
  convertPullRequestToDraft(input: {pullRequestId: $id}) { pullRequest { isDraft } }
}";

#[async_trait]
impl PullRequestWriter for GithubPullRequests {
    async fn change_options(&self, id: &PullRequestRef) -> Result<ChangeOptions, PullRequestError> {
        // GraphQL numbers are 32-bit; no pull request is numbered higher.
        let number =
            i32::try_from(id.number()).map_err(|_| PullRequestError::NotFound(id.to_string()))?;
        let variables = json!({
            "owner": id.repo().owner(),
            "name": id.repo().name(),
            "number": number,
        });
        let response = self
            .client
            .graphql::<OptionsData>(OPTIONS_QUERY, variables)
            .await
            .map_err(to_domain_error)?;
        for error in &response.errors {
            tracing::warn!(%id, %error, "GitHub reported an error with the pull request");
        }
        options_from(id, response.data)
    }

    async fn set_draft(&self, change: &DraftChange) -> Result<(), ChangeError> {
        let query = if change.to_draft() {
            DRAFT_MUTATION
        } else {
            READY_MUTATION
        };
        let response = self
            .client
            .graphql::<DraftData>(query, json!({ "id": change.node_id() }))
            .await
            .map_err(to_change_error)?;
        answer(response.data, &response.errors, change.to_draft())
    }
}

#[derive(Deserialize)]
struct OptionsData {
    repository: Option<OptionsRepository>,
}

#[derive(Deserialize)]
struct OptionsRepository {
    #[serde(rename = "pullRequest")]
    pull_request: Option<OptionsPullRequest>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OptionsPullRequest {
    id: String,
    title: String,
    state: String,
    is_draft: bool,
    viewer_did_author: bool,
}

/// Either mutation's answer: the field is `null` when GitHub refused it.
#[derive(Deserialize)]
struct DraftData {
    #[serde(
        alias = "markPullRequestReadyForReview",
        alias = "convertPullRequestToDraft"
    )]
    payload: Option<DraftPayload>,
}

#[derive(Deserialize)]
struct DraftPayload {
    #[serde(rename = "pullRequest")]
    pull_request: Option<DraftPullRequest>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DraftPullRequest {
    is_draft: bool,
}

fn options_from(id: &PullRequestRef, data: OptionsData) -> Result<ChangeOptions, PullRequestError> {
    let not_found = || PullRequestError::NotFound(id.to_string());
    let pr = data
        .repository
        .and_then(|repo| repo.pull_request)
        .ok_or_else(not_found)?;
    let state = match pr.state.as_str() {
        "OPEN" => PullRequestState::Open,
        "CLOSED" => PullRequestState::Closed,
        "MERGED" => PullRequestState::Merged,
        other => {
            return Err(PullRequestError::Provider(format!(
                "{id}: unknown state {other:?}"
            )));
        }
    };
    Ok(ChangeOptions {
        id: id.clone(),
        node_id: pr.id,
        title: pr.title,
        state,
        is_draft: pr.is_draft,
        authored_by_me: pr.viewer_did_author,
    })
}

/// What GitHub answered: done, refused with its reason, or an answer that
/// doesn't show the change.
fn answer(data: DraftData, errors: &[String], to_draft: bool) -> Result<(), ChangeError> {
    let Some(payload) = data.payload else {
        let reason = if errors.is_empty() {
            "GitHub gave no reason".to_owned()
        } else {
            errors.join("; ")
        };
        return Err(ChangeError::Refused(reason));
    };
    match payload.pull_request {
        Some(pr) if pr.is_draft == to_draft => Ok(()),
        Some(_) => Err(ChangeError::Failed(
            "GitHub answered, but the draft state did not change".to_owned(),
        )),
        None => Err(ChangeError::Failed(
            "GitHub answered without the pull request".to_owned(),
        )),
    }
}

/// GitHub's errors for a change, in this feature's terms. An unclear answer
/// may have changed the pull request.
fn to_change_error(error: GithubError) -> ChangeError {
    if error.outcome_unknown() {
        return ChangeError::Unknown(error.to_string());
    }
    match error {
        GithubError::NoCredentials(_) | GithubError::InvalidToken | GithubError::Unauthorized => {
            ChangeError::Unauthorized(error.to_string())
        }
        GithubError::NotFound(what) => ChangeError::NotFound(what),
        GithubError::Rejected(reason) | GithubError::GraphQl(reason) => {
            ChangeError::Refused(reason)
        }
        GithubError::RateLimited => ChangeError::RateLimited,
        other => ChangeError::Failed(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn id() -> PullRequestRef {
        PullRequestRef::new("acme/api".parse().unwrap(), 7).unwrap()
    }

    fn options(answer: Value) -> Result<ChangeOptions, PullRequestError> {
        let data: OptionsData = serde_json::from_value(answer).unwrap();
        options_from(&id(), data)
    }

    fn payload(answer: Value) -> DraftData {
        serde_json::from_value(answer).unwrap()
    }

    #[test]
    fn the_options_come_from_the_answer() {
        let read = options(json!({ "repository": { "pullRequest": {
            "id": "PR_kwDO7", "title": "Add rate limiting", "state": "OPEN",
            "isDraft": true, "viewerDidAuthor": true,
        } } }))
        .unwrap();
        assert_eq!(read.node_id, "PR_kwDO7");
        assert_eq!(read.title, "Add rate limiting");
        assert_eq!(read.state, PullRequestState::Open);
        assert!(read.is_draft);
        assert!(read.authored_by_me);
    }

    #[test]
    fn a_missing_pull_request_is_not_found() {
        let missing = options(json!({ "repository": null }));
        assert!(matches!(missing, Err(PullRequestError::NotFound(_))));
    }

    #[test]
    fn an_unknown_state_is_a_provider_error() {
        let odd = options(json!({ "repository": { "pullRequest": {
            "id": "PR_kwDO7", "title": "t", "state": "SOMETHING",
            "isDraft": false, "viewerDidAuthor": false,
        } } }));
        assert!(matches!(odd, Err(PullRequestError::Provider(_))));
    }

    #[test]
    fn a_change_that_shows_the_new_state_is_done() {
        let done = payload(json!({ "markPullRequestReadyForReview": {
            "pullRequest": { "isDraft": false } } }));
        assert_eq!(answer(done, &[], false), Ok(()));
        let drafted = payload(json!({ "convertPullRequestToDraft": {
            "pullRequest": { "isDraft": true } } }));
        assert_eq!(answer(drafted, &[], true), Ok(()));
    }

    #[test]
    fn a_null_payload_is_a_refusal_with_githubs_reason() {
        let refused = payload(json!({ "markPullRequestReadyForReview": null }));
        let errors = ["Resource not accessible by integration".to_owned()];
        assert_eq!(
            answer(refused, &errors, false),
            Err(ChangeError::Refused(
                "Resource not accessible by integration".into()
            ))
        );
        let silent = payload(json!({ "convertPullRequestToDraft": null }));
        assert_eq!(
            answer(silent, &[], true),
            Err(ChangeError::Refused("GitHub gave no reason".into()))
        );
    }

    #[test]
    fn a_state_that_did_not_change_is_a_failure() {
        let unchanged = payload(json!({ "markPullRequestReadyForReview": {
            "pullRequest": { "isDraft": true } } }));
        assert!(matches!(
            answer(unchanged, &[], false),
            Err(ChangeError::Failed(_))
        ));
    }

    #[test]
    fn a_graphql_failure_is_a_refusal_and_a_server_error_may_have_changed() {
        assert_eq!(
            to_change_error(GithubError::GraphQl("Something broke".into())),
            ChangeError::Refused("Something broke".into())
        );
        let unclear = to_change_error(GithubError::Http {
            status: 502,
            message: "Bad Gateway".into(),
        });
        assert!(unclear.may_have_changed());
        assert!(matches!(
            to_change_error(GithubError::Unauthorized),
            ChangeError::Unauthorized(_)
        ));
    }
}

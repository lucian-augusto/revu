//! Reading one pull request from GitHub: its details through GraphQL (the
//! only API with GitHub's overall review decision), its lists through REST,
//! and whether its inline threads are resolved through GraphQL (REST
//! doesn't say).

use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;
use revu_github::{MAX_PAGES, WEB_HOST};
use revu_kernel::{CommitSha, DiffSide, LineAnchor, PullRequestRef, WebUrl};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{Commits, GithubPullRequests, latest_ci, review_decision, to_domain_error};
use crate::domain::{
    Association, ChangedFile, Comment, DELETED_ACCOUNT, FileDiff, FileStatus, Gap, MergeQueueEntry,
    MergeQueueState, PatchBudget, PullRequestDetails, PullRequestError, PullRequestState,
    Resolution, Review, ReviewComment, ReviewState, ThreadStatus,
};
use crate::port::outbound::{Loaded, PullRequestReader};

/// Pages of 100 loaded for reviews and comments. Files use GitHub's own
/// cap of 3,000 ([`MAX_PAGES`]).
const DISCUSSION_PAGES: usize = 10;

const DETAILS_QUERY: &str = "
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      title body state isDraft createdAt updatedAt reviewDecision
      baseRefName baseRefOid headRefName headRefOid authorAssociation
      author { login }
      commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
      mergeQueueEntry { position state }
    }
  }
}";

/// A page of the pull request's inline threads: for each, what REST
/// doesn't say, and its first comment's id, to find it among REST's
/// (`fullDatabaseId`: `databaseId` is deprecated, as ids outgrew it).
const THREADS_QUERY: &str = "
query($owner: String!, $name: String!, $number: Int!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      reviewThreads(first: 100, after: $after) {
        pageInfo { hasNextPage endCursor }
        nodes {
          isResolved isOutdated
          resolvedBy { login }
          comments(first: 1) { nodes { fullDatabaseId } }
        }
      }
    }
  }
}";

#[async_trait]
impl PullRequestReader for GithubPullRequests {
    async fn details(&self, id: &PullRequestRef) -> Result<PullRequestDetails, PullRequestError> {
        let not_found = || PullRequestError::NotFound(id.to_string());
        // GraphQL numbers are 32-bit; no pull request is numbered higher.
        let number = i32::try_from(id.number()).map_err(|_| not_found())?;
        let variables = json!({
            "owner": id.repo().owner(),
            "name": id.repo().name(),
            "number": number,
        });
        let response = self
            .client
            .graphql::<DetailsData>(DETAILS_QUERY, variables)
            .await
            .map_err(to_domain_error)?;
        for error in &response.errors {
            tracing::warn!(%id, %error, "GitHub reported an error with the pull request");
        }
        let node = response
            .data
            .repository
            .and_then(|r| r.pull_request)
            .ok_or_else(not_found)?;
        details_from(id, node)
    }

    async fn files(&self, id: &PullRequestRef) -> Result<Loaded<ChangedFile>, PullRequestError> {
        // One budget for the whole PR, charged as each page arrives.
        let mut budget = PatchBudget::default();
        self.list(&path(id, "pulls", "files"), MAX_PAGES, |dto| {
            file_from(dto, &mut budget)
        })
        .await
    }

    async fn reviews(&self, id: &PullRequestRef) -> Result<Loaded<Review>, PullRequestError> {
        self.list(&path(id, "pulls", "reviews"), DISCUSSION_PAGES, review_from)
            .await
    }

    async fn conversation(&self, id: &PullRequestRef) -> Result<Loaded<Comment>, PullRequestError> {
        self.list(
            &path(id, "issues", "comments"),
            DISCUSSION_PAGES,
            comment_from,
        )
        .await
    }

    async fn review_comments(
        &self,
        id: &PullRequestRef,
    ) -> Result<Loaded<ReviewComment>, PullRequestError> {
        self.list(
            &path(id, "pulls", "comments"),
            DISCUSSION_PAGES,
            review_comment_from,
        )
        .await
    }

    /// Pages of 100 threads, as many as the inline comments' pages hold.
    /// The cursor is GitHub's own, passed back as a variable. A page that
    /// fails or runs out of time after the first keeps what was read, cut
    /// short.
    async fn thread_statuses(
        &self,
        id: &PullRequestRef,
        within: Duration,
    ) -> Result<Loaded<ThreadStatus>, PullRequestError> {
        let deadline = tokio::time::Instant::now() + within;
        let not_found = || PullRequestError::NotFound(id.to_string());
        let number = i32::try_from(id.number()).map_err(|_| not_found())?;
        let mut items = Vec::new();
        let mut skipped = 0;
        let mut after: Option<String> = None;
        for read in 0..DISCUSSION_PAGES {
            let variables = json!({
                "owner": id.repo().owner(),
                "name": id.repo().name(),
                "number": number,
                "after": after,
            });
            let page = self.client.graphql::<ThreadsData>(THREADS_QUERY, variables);
            let response = match tokio::time::timeout_at(deadline, page).await {
                Ok(Ok(response)) => response,
                Ok(Err(error)) if read > 0 => {
                    tracing::warn!(%id, %error, "the threads' later pages couldn't be read");
                    return Ok(loaded(items, true, skipped));
                }
                Ok(Err(error)) => return Err(to_domain_error(error)),
                Err(_) if read > 0 => {
                    tracing::warn!(%id, read, "the threads' later pages took too long");
                    return Ok(loaded(items, true, skipped));
                }
                Err(_) => {
                    return Err(PullRequestError::Provider(
                        "GitHub took too long to say which threads are resolved".into(),
                    ));
                }
            };
            for error in &response.errors {
                tracing::warn!(%id, %error, "GitHub reported an error with the threads");
            }
            let page = match response.data.repository.and_then(|r| r.pull_request) {
                Some(pull_request) => pull_request.review_threads,
                None if read > 0 => {
                    tracing::warn!(%id, "the threads' later pages lost the pull request");
                    return Ok(loaded(items, true, skipped));
                }
                None => return Err(not_found()),
            };
            skipped += map_items(page.nodes, status_from, &mut items, "reviewThreads");
            after = page
                .page_info
                .end_cursor
                .filter(|_| page.page_info.has_next_page);
            if after.is_none() {
                return Ok(loaded(items, false, skipped));
            }
        }
        Ok(loaded(items, true, skipped))
    }
}

fn loaded<T>(items: Vec<T>, cut: bool, skipped: usize) -> Loaded<T> {
    if skipped > 0 {
        tracing::warn!(skipped, "some threads were skipped");
    }
    Loaded {
        items,
        gap: Gap { cut, skipped },
    }
}

/// A thread without its first comment's id can't be found among REST's.
fn status_from(dto: ThreadDto) -> Option<ThreadStatus> {
    let first_comment = dto.comments.nodes.first()?.full_database_id.as_ref()?;
    let first_comment = first_comment.parse().ok()?;
    let resolution = if dto.is_resolved {
        Resolution::Resolved {
            by: login(dto.resolved_by),
        }
    } else {
        Resolution::Open
    };
    Some(ThreadStatus {
        first_comment,
        resolution,
        outdated: dto.is_outdated,
    })
}

impl GithubPullRequests {
    /// Load a REST list, mapping each page as it arrives and each item on
    /// its own: an item that can't be read is logged and skipped rather than
    /// failing the whole pull request.
    async fn list<D, T>(
        &self,
        path: &str,
        max_pages: usize,
        mut map: impl FnMut(D) -> Option<T> + Send,
    ) -> Result<Loaded<T>, PullRequestError>
    where
        D: DeserializeOwned,
        T: Send,
    {
        let mut items = Vec::new();
        let mut skipped = 0;
        let complete = self
            .client
            .get_pages::<Value, _>(path, max_pages, |page| {
                skipped += map_items(page, &mut map, &mut items, path);
            })
            .await
            .map_err(to_domain_error)?;
        if skipped > 0 {
            tracing::warn!(path, skipped, "some items were skipped");
        }
        Ok(Loaded {
            items,
            gap: Gap {
                cut: !complete,
                skipped,
            },
        })
    }
}

/// `/repos/{owner}/{name}/{kind}/{number}/{list}`. Owner and name are
/// validated `RepoName` parts and the number is an integer, so nothing in
/// the path comes from free text.
fn path(id: &PullRequestRef, kind: &str, list: &str) -> String {
    let repo = id.repo();
    format!(
        "/repos/{}/{}/{kind}/{}/{list}",
        repo.owner(),
        repo.name(),
        id.number()
    )
}

/// Map each item into `out`; returns how many were skipped, unreadable or
/// refused by `map`, so the screen can say that something is missing.
fn map_items<D: DeserializeOwned, T>(
    items: Vec<Value>,
    mut map: impl FnMut(D) -> Option<T>,
    out: &mut Vec<T>,
    path: &str,
) -> usize {
    let before = out.len() + items.len();
    out.extend(items.into_iter().filter_map(|item| {
        serde_json::from_value(item)
            .inspect_err(|error| tracing::warn!(path, %error, "skipping unreadable item"))
            .ok()
            .and_then(&mut map)
    }));
    before - out.len()
}

fn details_from(
    id: &PullRequestRef,
    node: DetailsNode,
) -> Result<PullRequestDetails, PullRequestError> {
    let provider = |what: String| PullRequestError::Provider(format!("{id}: {what}"));
    let state = match node.state.as_str() {
        "OPEN" => PullRequestState::Open,
        "CLOSED" => PullRequestState::Closed,
        "MERGED" => PullRequestState::Merged,
        other => return Err(provider(format!("unknown state {other:?}"))),
    };
    Ok(PullRequestDetails {
        url: WebUrl::pull_request(WEB_HOST, id).map_err(|e| provider(e.to_string()))?,
        id: id.clone(),
        title: node.title,
        body: node.body,
        author: login(node.author),
        author_association: association(&node.author_association),
        state,
        is_draft: node.is_draft,
        base_branch: node.base_ref_name,
        // A base that isn't a commit id is as good as none.
        base_sha: node.base_ref_oid.and_then(|oid| CommitSha::new(oid).ok()),
        head_branch: node.head_ref_name,
        head_sha: CommitSha::new(node.head_ref_oid).map_err(|e| provider(e.to_string()))?,
        review_decision: node.review_decision.as_deref().and_then(review_decision),
        ci: latest_ci(node.commits),
        merge_queue: node.merge_queue_entry.map(merge_queue_from),
        created_at: node.created_at,
        updated_at: node.updated_at,
    })
}

/// GitHub's `MergeQueueEntry`. An unknown state keeps the entry: that the
/// pull request is in the queue is still true.
fn merge_queue_from(dto: MergeQueueEntryDto) -> MergeQueueEntry {
    let state = match dto.state.as_str() {
        "QUEUED" => Some(MergeQueueState::Queued),
        "AWAITING_CHECKS" => Some(MergeQueueState::AwaitingChecks),
        "MERGEABLE" => Some(MergeQueueState::Mergeable),
        "UNMERGEABLE" => Some(MergeQueueState::Unmergeable),
        "LOCKED" => Some(MergeQueueState::Locked),
        _ => None,
    };
    MergeQueueEntry {
        position: dto.position,
        state,
    }
}

fn file_from(dto: FileDto, budget: &mut PatchBudget) -> Option<ChangedFile> {
    let status = match dto.status.as_str() {
        "added" => FileStatus::Added,
        "removed" => FileStatus::Removed,
        "modified" => FileStatus::Modified,
        "renamed" => FileStatus::Renamed,
        "copied" => FileStatus::Copied,
        // "changed" (mode only), "unchanged" and anything newer.
        _ => FileStatus::Changed,
    };
    Some(ChangedFile {
        diff: FileDiff::from_patch(dto.patch.as_deref(), budget),
        path: dto.filename,
        previous_path: dto.previous_filename,
        status,
        additions: dto.additions,
        deletions: dto.deletions,
    })
}

fn review_from(dto: ReviewDto) -> Option<Review> {
    let state = match dto.state.as_str() {
        "APPROVED" => ReviewState::Approved,
        "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
        "COMMENTED" => ReviewState::Commented,
        "DISMISSED" => ReviewState::Dismissed,
        "PENDING" => ReviewState::Pending,
        other => {
            // Guessing could turn an unknown state into an approval.
            tracing::warn!(state = other, "skipping review with an unknown state");
            return None;
        }
    };
    Some(Review {
        author: login(dto.user),
        association: association(&dto.author_association),
        state,
        body: dto.body.unwrap_or_default(),
        submitted_at: dto.submitted_at,
        commit: dto.commit_id.and_then(|sha| CommitSha::new(sha).ok()),
    })
}

fn comment_from(dto: CommentDto) -> Option<Comment> {
    Some(Comment {
        author: login(dto.user),
        association: association(&dto.author_association),
        body: dto.body.unwrap_or_default(),
        created_at: dto.created_at,
    })
}

fn review_comment_from(dto: ReviewCommentDto) -> Option<ReviewComment> {
    // `line` is null when the comment is outdated; on the whole file it is
    // 1, which isn't where the comment is.
    let on_file = dto.subject_type.as_deref() == Some("file");
    let line = dto.line.filter(|line| *line > 0 && !on_file);
    let anchor = line.map(|line| LineAnchor {
        path: dto.path.clone(),
        line,
        side: match dto.side.as_deref() {
            Some("LEFT") => DiffSide::Left,
            _ => DiffSide::Right,
        },
    });
    Some(ReviewComment {
        id: dto.id,
        in_reply_to: dto.in_reply_to_id,
        author: login(dto.user),
        association: association(&dto.author_association),
        body: dto.body.unwrap_or_default(),
        created_at: dto.created_at,
        path: dto.path,
        anchor,
        whole_file: dto.subject_type.as_deref().map(|subject| subject == "file"),
    })
}

/// A deleted account has no user; GitHub shows it as "ghost".
fn login(user: Option<User>) -> String {
    user.map_or_else(|| DELETED_ACCOUNT.to_owned(), |u| u.login)
}

/// Unknown values get the least trust.
fn association(value: &str) -> Association {
    match value {
        "OWNER" => Association::Owner,
        "MEMBER" => Association::Member,
        "COLLABORATOR" => Association::Collaborator,
        "CONTRIBUTOR" => Association::Contributor,
        "FIRST_TIME_CONTRIBUTOR" => Association::FirstTimeContributor,
        "FIRST_TIMER" => Association::FirstTimer,
        "MANNEQUIN" => Association::Mannequin,
        _ => Association::Unaffiliated,
    }
}

// --- GitHub payloads (private to this adapter) ---

#[derive(Deserialize)]
struct DetailsData {
    repository: Option<RepositoryNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryNode {
    pull_request: Option<DetailsNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetailsNode {
    title: String,
    body: String,
    state: String,
    is_draft: bool,
    created_at: Timestamp,
    updated_at: Timestamp,
    review_decision: Option<String>,
    base_ref_name: String,
    /// Optional, as only the project copy uses it: a pull request whose
    /// base can't be read still opens.
    #[serde(default)]
    base_ref_oid: Option<String>,
    head_ref_name: String,
    head_ref_oid: String,
    author_association: String,
    author: Option<User>,
    /// Optional so that a pull request whose commits can't be read still
    /// opens, without a CI status.
    #[serde(default)]
    commits: Option<Commits>,
    /// Null when not in a queue, or when the token can't read it.
    #[serde(default)]
    merge_queue_entry: Option<MergeQueueEntryDto>,
}

#[derive(Deserialize)]
struct ThreadsData {
    repository: Option<ThreadsRepository>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadsRepository {
    pull_request: Option<ThreadsPullRequest>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadsPullRequest {
    review_threads: ThreadPage,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadPage {
    page_info: PageInfo,
    /// Read one by one: an unreadable thread is skipped, not the page.
    nodes: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadDto {
    is_resolved: bool,
    is_outdated: bool,
    /// Null when not resolved, or resolved by a deleted account.
    resolved_by: Option<User>,
    comments: FirstComments,
}

#[derive(Deserialize)]
struct FirstComments {
    nodes: Vec<FirstComment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FirstComment {
    /// The REST id, a `BigInt` GitHub sends as a string; null if it can't
    /// give it.
    full_database_id: Option<String>,
}

#[derive(Deserialize)]
struct MergeQueueEntryDto {
    position: u32,
    state: String,
}

#[derive(Deserialize)]
struct User {
    login: String,
}

#[derive(Deserialize)]
struct FileDto {
    filename: String,
    previous_filename: Option<String>,
    status: String,
    additions: u32,
    deletions: u32,
    /// Missing for binary files and diffs too large for the API.
    patch: Option<String>,
}

#[derive(Deserialize)]
struct ReviewDto {
    user: Option<User>,
    author_association: String,
    state: String,
    body: Option<String>,
    /// Missing for a pending review.
    submitted_at: Option<Timestamp>,
    commit_id: Option<String>,
}

#[derive(Deserialize)]
struct CommentDto {
    user: Option<User>,
    author_association: String,
    body: Option<String>,
    created_at: Timestamp,
}

#[derive(Deserialize)]
struct ReviewCommentDto {
    id: u64,
    in_reply_to_id: Option<u64>,
    user: Option<User>,
    author_association: String,
    body: Option<String>,
    created_at: Timestamp,
    path: String,
    line: Option<u32>,
    side: Option<String>,
    /// `line` or `file`; null on comments from before GitHub said.
    subject_type: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{CiStatus, PullRequestError, ReviewDecision};

    fn id() -> PullRequestRef {
        PullRequestRef::new("o/r".parse().unwrap(), 7).unwrap()
    }

    fn details_node() -> Value {
        json!({
            "title": "Add limits",
            "body": "Why: ...",
            "state": "OPEN",
            "isDraft": true,
            "createdAt": "2026-12-01T09:00:00Z",
            "updatedAt": "2026-12-01T10:00:00Z",
            "reviewDecision": "CHANGES_REQUESTED",
            "baseRefName": "main",
            "baseRefOid": "89abcdef0123456789abcdef0123456789abcdef",
            "headRefName": "--output=x",
            "headRefOid": "0123456789abcdef0123456789abcdef01234567",
            "authorAssociation": "FIRST_TIME_CONTRIBUTOR",
            "author": { "login": "octocat" },
            "commits": { "nodes": [
                { "commit": { "statusCheckRollup": { "state": "FAILURE" } } }
            ] }
        })
    }

    fn details(node: Value) -> Result<PullRequestDetails, PullRequestError> {
        details_from(&id(), serde_json::from_value(node).unwrap())
    }

    #[test]
    fn maps_pull_request_details() {
        let pr = details(details_node()).unwrap();
        assert_eq!(pr.url.as_str(), "https://github.com/o/r/pull/7");
        assert_eq!(
            (pr.title.as_str(), pr.author.as_str()),
            ("Add limits", "octocat")
        );
        assert_eq!(pr.author_association, Association::FirstTimeContributor);
        assert_eq!((pr.state, pr.is_draft), (PullRequestState::Open, true));
        assert_eq!(pr.review_decision, Some(ReviewDecision::ChangesRequested));
        assert_eq!(pr.ci, Some(CiStatus::Failed));
        assert_eq!(
            pr.head_branch, "--output=x",
            "kept as text; never a git argument"
        );
        assert_eq!(
            pr.head_sha.as_str(),
            "0123456789abcdef0123456789abcdef01234567"
        );
        assert_eq!(
            pr.base_sha.as_ref().map(CommitSha::as_str),
            Some("89abcdef0123456789abcdef0123456789abcdef")
        );
        assert_eq!(pr.updated_at.to_string(), "2026-12-01T10:00:00Z");
    }

    #[test]
    fn details_without_readable_ci_still_open() {
        let mut no_checks = details_node();
        no_checks["commits"]["nodes"][0]["commit"]["statusCheckRollup"] = Value::Null;
        let mut unreadable = details_node();
        unreadable["commits"] = Value::Null;
        for node in [no_checks, unreadable] {
            assert_eq!(details(node).unwrap().ci, None);
        }
    }

    #[test]
    fn maps_the_merge_queue_entry() {
        let entry = |state: &str| {
            let mut node = details_node();
            node["mergeQueueEntry"] = json!({ "position": 2, "state": state });
            details(node).unwrap().merge_queue
        };
        for (state, expected) in [
            ("QUEUED", Some(MergeQueueState::Queued)),
            ("AWAITING_CHECKS", Some(MergeQueueState::AwaitingChecks)),
            ("MERGEABLE", Some(MergeQueueState::Mergeable)),
            ("UNMERGEABLE", Some(MergeQueueState::Unmergeable)),
            ("LOCKED", Some(MergeQueueState::Locked)),
            ("SOMETHING_NEW", None),
        ] {
            let expected = MergeQueueEntry {
                position: 2,
                state: expected,
            };
            assert_eq!(entry(state), Some(expected), "{state}");
        }
    }

    #[test]
    fn not_in_a_merge_queue() {
        let absent = details_node();
        let mut null = details_node();
        null["mergeQueueEntry"] = Value::Null;
        for node in [absent, null] {
            assert_eq!(details(node).unwrap().merge_queue, None);
        }
    }

    #[test]
    fn details_edge_cases() {
        let mut node = details_node();
        node["state"] = json!("MERGED");
        node["reviewDecision"] = Value::Null;
        node["author"] = Value::Null;
        let pr = details(node).unwrap();
        assert_eq!(pr.state, PullRequestState::Merged);
        assert_eq!(pr.review_decision, None);
        assert_eq!(pr.author, DELETED_ACCOUNT);

        let mut bad_base = details_node();
        bad_base["baseRefOid"] = json!("--output=x");
        assert_eq!(details(bad_base).unwrap().base_sha, None);
        let mut no_base = details_node();
        no_base.as_object_mut().unwrap().remove("baseRefOid");
        assert_eq!(details(no_base).unwrap().base_sha, None);

        let mut bad_sha = details_node();
        bad_sha["headRefOid"] = json!("../../etc");
        assert!(matches!(
            details(bad_sha),
            Err(PullRequestError::Provider(_))
        ));
        let mut bad_state = details_node();
        bad_state["state"] = json!("SOMETHING_NEW");
        assert!(matches!(
            details(bad_state),
            Err(PullRequestError::Provider(_))
        ));
    }

    /// The mapped items and how many were skipped.
    fn mapped<D: DeserializeOwned, T>(
        values: Value,
        map: impl FnMut(D) -> Option<T>,
    ) -> (Vec<T>, usize) {
        let Value::Array(values) = values else {
            panic!("not a list")
        };
        let mut out = Vec::new();
        let skipped = map_items(values, map, &mut out, "/test");
        (out, skipped)
    }

    fn items<D: DeserializeOwned, T>(values: Value, map: impl FnMut(D) -> Option<T>) -> Vec<T> {
        mapped(values, map).0
    }

    #[test]
    fn maps_files_and_their_diffs() {
        let files = items(
            json!([
                { "filename": "src/a.rs", "status": "modified", "additions": 1, "deletions": 1,
                  "patch": "@@ -1 +1 @@\n-a\n+b" },
                { "filename": "logo.png", "status": "added", "additions": 0, "deletions": 0 },
                { "filename": "new.rs", "previous_filename": "old.rs", "status": "renamed",
                  "additions": 0, "deletions": 0, "patch": "garbage" },
                { "filename": "x", "status": "unchanged", "additions": 0, "deletions": 0 }
            ]),
            |dto| file_from(dto, &mut PatchBudget::default()),
        );
        assert!(matches!(&files[0].diff, FileDiff::Parsed(p) if p.hunks.len() == 1));
        assert_eq!(
            (files[1].status, &files[1].diff),
            (FileStatus::Added, &FileDiff::Unavailable)
        );
        assert_eq!(files[2].previous_path.as_deref(), Some("old.rs"));
        assert!(matches!(files[2].diff, FileDiff::Unreadable(_)));
        assert_eq!(files[3].status, FileStatus::Changed);
    }

    #[test]
    fn maps_reviews_and_skips_unknown_states() {
        let (reviews, skipped) = mapped(
            json!([
                { "user": { "login": "ana" }, "author_association": "MEMBER", "state": "APPROVED",
                  "body": "", "submitted_at": "2026-12-01T10:00:00Z",
                  "commit_id": "0123456789abcdef0123456789abcdef01234567" },
                { "user": null, "author_association": "NONE", "state": "COMMENTED", "body": null,
                  "submitted_at": "2026-12-01T11:00:00Z", "commit_id": "not-a-sha" },
                { "user": { "login": "me" }, "author_association": "OWNER", "state": "PENDING",
                  "body": "draft" },
                { "user": { "login": "x" }, "author_association": "OWNER", "state": "SUPER_APPROVED",
                  "body": "", "submitted_at": "2026-12-01T12:00:00Z" }
            ]),
            review_from,
        );
        assert_eq!(
            reviews.len(),
            3,
            "the unknown state is skipped, not guessed"
        );
        assert_eq!(skipped, 1, "and counted, since it may change the verdicts");
        assert_eq!(
            (reviews[0].state, reviews[0].association),
            (ReviewState::Approved, Association::Member)
        );
        assert!(reviews[0].commit.is_some());
        assert_eq!(reviews[1].author, DELETED_ACCOUNT);
        assert_eq!(reviews[1].association, Association::Unaffiliated);
        assert_eq!(reviews[1].commit, None);
        assert_eq!(
            (reviews[2].state, reviews[2].submitted_at),
            (ReviewState::Pending, None)
        );
    }

    #[test]
    fn maps_conversation_comments() {
        let comments = items(
            json!([{ "user": { "login": "bo" }, "author_association": "CONTRIBUTOR",
                     "body": "LGTM", "created_at": "2026-12-01T10:00:00Z" }]),
            comment_from,
        );
        assert_eq!(
            (comments[0].author.as_str(), comments[0].body.as_str()),
            ("bo", "LGTM")
        );
        assert_eq!(comments[0].association, Association::Contributor);
    }

    #[test]
    fn maps_inline_comments_and_their_anchors() {
        let comment = |line: Value, side: Value| {
            json!({ "id": 2, "in_reply_to_id": 1, "user": { "login": "cy" },
                    "author_association": "COLLABORATOR", "body": "why?",
                    "created_at": "2026-12-01T10:00:00Z", "path": "src/a.rs",
                    "line": line, "side": side })
        };
        let comments = items(
            json!([
                comment(json!(12), json!("RIGHT")),
                comment(json!(3), json!("LEFT")),
                comment(Value::Null, Value::Null),
                comment(json!(0), json!("RIGHT"))
            ]),
            review_comment_from,
        );
        let anchor = |i: usize| comments[i].anchor.as_ref().map(|a| (a.line, a.side));
        assert_eq!(anchor(0), Some((12, DiffSide::Right)));
        assert_eq!(anchor(1), Some((3, DiffSide::Left)));
        assert_eq!(anchor(2), None, "outdated or whole-file");
        assert_eq!(
            comments[2].path, "src/a.rs",
            "the file is kept without a line"
        );
        assert_eq!(anchor(3), None, "line 0 doesn't exist");
        assert_eq!((comments[0].id, comments[0].in_reply_to), (2, Some(1)));

        // GitHub puts a whole-file comment on line 1: it has no line.
        let mut on_file = comment(json!(1), json!("RIGHT"));
        on_file["subject_type"] = json!("file");
        let mut on_line = comment(json!(1), json!("RIGHT"));
        on_line["subject_type"] = json!("line");
        let comments = items(json!([on_file, on_line]), review_comment_from);
        assert_eq!(comments[0].anchor, None, "on the whole file");
        assert!(comments[1].anchor.is_some());
        // Kept, so the thread can say so without GitHub's other API.
        assert_eq!(
            (comments[0].whole_file, comments[1].whole_file),
            (Some(true), Some(false))
        );
        let rest = items(
            json!([comment(json!(1), json!("RIGHT"))]),
            review_comment_from,
        );
        assert_eq!(rest[0].whole_file, None, "no subject_type: not said");
    }

    #[test]
    fn unreadable_items_are_skipped() {
        let (comments, skipped) = mapped(
            json!([
                { "user": null, "author_association": "NONE", "body": "ok",
                  "created_at": "2026-12-01T10:00:00Z" },
                { "body": "no date" },
                "not even an object"
            ]),
            comment_from,
        );
        assert_eq!((comments.len(), skipped), (1, 2));
    }

    #[test]
    fn associations_default_to_the_least_trust() {
        assert_eq!(association("COLLABORATOR"), Association::Collaborator);
        assert_eq!(association("NONE"), Association::Unaffiliated);
        assert_eq!(association("SOMETHING_NEW"), Association::Unaffiliated);
    }

    #[test]
    fn list_paths_are_built_from_the_id() {
        assert_eq!(path(&id(), "pulls", "files"), "/repos/o/r/pulls/7/files");
        assert_eq!(
            path(&id(), "issues", "comments"),
            "/repos/o/r/issues/7/comments"
        );
    }
}

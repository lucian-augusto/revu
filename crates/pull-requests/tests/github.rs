//! The PR list and the pull request screen's data, end to end below the
//! UI: the services, the GitHub adapter and the real client, against a fake
//! GitHub on this machine (`wiremock`). Nothing reaches GitHub.

use std::sync::Arc;
use std::time::{Duration, Instant};

use revu_github::{GithubClient, SecretString};
use revu_kernel::PullRequestRef;
use revu_pull_requests::adapter::GithubPullRequests;
use revu_pull_requests::application::{PullRequestInspector, PullRequestService};
use revu_pull_requests::domain::{
    CiStatus, Favourites, FileDiff, FileStatus, Gap, InboxFilter, PullRequestError,
    PullRequestState, RequiredCi, Resolution,
};
use revu_pull_requests::port::inbound::{BrowsePullRequests, InspectPullRequest};
use revu_pull_requests::port::outbound::PullRequestReader;
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, body_string_contains, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

async fn github() -> (MockServer, Arc<GithubPullRequests>) {
    let server = MockServer::start().await;
    let client =
        GithubClient::for_test_server(&SecretString::from("test-token"), server.uri()).unwrap();
    (server, Arc::new(GithubPullRequests::new(client)))
}

fn browse(adapter: &Arc<GithubPullRequests>) -> PullRequestService {
    PullRequestService::new(adapter.clone(), adapter.clone())
}

fn inspect(adapter: &Arc<GithubPullRequests>) -> PullRequestInspector {
    PullRequestInspector::new(adapter.clone())
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

fn acme(number: u64) -> PullRequestRef {
    PullRequestRef::new("acme/api".parse().unwrap(), number).unwrap()
}

/// A search result, as `PrFields` asks for it.
fn found(repo: &str, number: u64, title: &str, updated: &str) -> Value {
    json!({
        "number": number,
        "title": title,
        "isDraft": false,
        "updatedAt": updated,
        "additions": 10,
        "deletions": 2,
        "reviewDecision": "REVIEW_REQUIRED",
        "author": { "login": "octocat" },
        "repository": { "nameWithOwner": repo },
    })
}

// --- The PR list ---

#[tokio::test]
async fn a_tab_is_one_search_with_its_own_qualifiers() {
    let (server, adapter) = github().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_partial_json(json!({ "variables": {
            "q": "is:pr is:open archived:false review-requested:@me sort:updated-desc",
            "first": 50,
        }})))
        .respond_with(ok(json!({ "data": { "search": {
            "issueCount": 2,
            "nodes": [
                found("acme/api", 1, "Older", "2026-12-01T10:00:00Z"),
                found("acme/web", 2, "Newer", "2026-12-02T10:00:00Z"),
            ],
        }}})))
        .expect(1)
        .mount(&server)
        .await;

    let page = browse(&adapter)
        .inbox(InboxFilter::ReviewRequested)
        .await
        .unwrap();
    assert!(page.is_complete());
    let titles: Vec<&str> = page
        .pull_requests
        .iter()
        .map(|pr| pr.title.as_str())
        .collect();
    assert_eq!(titles, ["Newer", "Older"], "newest first");
    let older = &page.pull_requests[1];
    assert_eq!(older.id, acme(1));
    assert_eq!(older.url.as_str(), "https://github.com/acme/api/pull/1");
    assert_eq!((older.additions, older.deletions), (10, 2));
}

#[tokio::test]
async fn my_repos_merges_my_repositories_and_those_i_collaborate_on() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": {
            "q": "is:pr is:open archived:false user:@me sort:updated-desc",
        }})))
        .respond_with(ok(json!({ "data": { "search": {
            "issueCount": 1,
            "nodes": [found("me/tool", 1, "Mine", "2026-12-01T10:00:00Z")],
        }}})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/graphql"))
        .and(body_string_contains("affiliations: [COLLABORATOR]"))
        .respond_with(ok(json!({ "data": { "viewer": { "repositories": {
            "totalCount": 2,
            "nodes": [
                { "isArchived": false, "pullRequests": {
                    "totalCount": 1,
                    "nodes": [found("acme/api", 5, "Theirs", "2026-12-03T10:00:00Z")],
                }},
                { "isArchived": true, "pullRequests": {
                    "totalCount": 1,
                    "nodes": [found("acme/old", 9, "Archived", "2026-12-04T10:00:00Z")],
                }},
            ],
        }}}})))
        .expect(1)
        .mount(&server)
        .await;

    let page = browse(&adapter).inbox(InboxFilter::MyRepos).await.unwrap();
    let titles: Vec<&str> = page
        .pull_requests
        .iter()
        .map(|pr| pr.title.as_str())
        .collect();
    assert_eq!(
        titles,
        ["Theirs", "Mine"],
        "archived repositories are left out"
    );
}

#[tokio::test]
async fn favourites_say_which_ones_cant_be_seen() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": {
            "q": "is:pr is:open archived:false repo:acme/api repo:acme/gone org:acme-platform sort:updated-desc",
        }})))
        .respond_with(ok(json!({ "data": { "search": {
            "issueCount": 1,
            "nodes": [found("acme/api", 3, "Favourite", "2026-12-01T10:00:00Z")],
        }}})))
        .expect(1)
        .mount(&server)
        .await;
    // The names go in as variables, never as query text.
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": {
            "r0o": "acme", "r0n": "api", "r1o": "acme", "r1n": "gone", "o0": "acme-platform",
        }})))
        .respond_with(ok(json!({ "data": {
            "r0": { "id": "R_1" },
            "r1": null,
            "o0": { "id": "O_1" },
        }})))
        .expect(1)
        .mount(&server)
        .await;

    let favourites = Favourites::new(
        vec!["acme/api".parse().unwrap(), "acme/gone".parse().unwrap()],
        vec!["acme-platform".parse().unwrap()],
    )
    .unwrap();
    let service = browse(&adapter).with_favourites(favourites);
    assert_eq!(service.filters()[0], InboxFilter::Favourites);
    let page = service.inbox(InboxFilter::Favourites).await.unwrap();
    assert_eq!(page.pull_requests.len(), 1);
    assert_eq!(
        page.warnings,
        ["favourite acme/gone: not found, or your token can't see it"]
    );
}

#[tokio::test]
async fn a_rate_limited_search_says_so() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .respond_with(ok(
            json!({ "errors": [{ "type": "RATE_LIMITED", "message": "API rate limit exceeded" }] }),
        ))
        .mount(&server)
        .await;
    let error = browse(&adapter)
        .inbox(InboxFilter::Authored)
        .await
        .unwrap_err();
    assert!(matches!(error, PullRequestError::RateLimited), "{error:?}");
}

#[tokio::test]
async fn bad_credentials_say_so() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let error = browse(&adapter)
        .inbox(InboxFilter::Involved)
        .await
        .unwrap_err();
    assert!(
        matches!(error, PullRequestError::Unauthorized(_)),
        "{error:?}"
    );
}

/// One pull request on `main` whose only check, `build` from GitHub Actions,
/// ended in `state`; `isRequired` is false, so only `main`'s protection can
/// make it required.
fn checks(state: &str) -> Value {
    json!({ "pullRequest": {
        "baseRefName": "main",
        "baseRef": { "rules": { "nodes": [] } },
        "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "contexts": {
            "totalCount": 1,
            "nodes": [{
                "__typename": "CheckRun",
                "name": "build",
                "status": "COMPLETED",
                "conclusion": state,
                "isRequired": false,
                "checkSuite": { "app": { "databaseId": 15368 } },
            }],
        }}}}]},
    }})
}

/// `main` requires `build` from GitHub Actions.
fn main_requires_build() -> ResponseTemplate {
    ok(json!({
        "protected": true,
        "protection": { "required_status_checks": {
            "enforcement_level": "non_admins",
            "checks": [{ "context": "build", "app_id": 15368 }],
        }},
    }))
}

/// The CI column: one query for the list's required checks, then each
/// base branch's classic protection, once per branch.
#[tokio::test]
async fn required_checks_read_the_base_branch_protection_once() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": {
            "o0": "acme", "r0": "api", "n0": 1, "o1": "acme", "r1": "api", "n1": 2,
        }})))
        .respond_with(ok(json!({ "data": {
            "p0": checks("SUCCESS"),
            "p1": checks("FAILURE"),
        }})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/api/branches/main"))
        .respond_with(main_requires_build())
        .expect(1)
        .mount(&server)
        .await;

    let report = browse(&adapter).required_ci(&[acme(1), acme(2)]).await;
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let required: Vec<_> = report.results.iter().map(|(_, r)| r.required).collect();
    assert_eq!(
        required,
        [Some(RequiredCi::Passed), Some(RequiredCi::Failed)]
    );
    assert_eq!(report.results[1].1.all, Some(CiStatus::Failed));
}

/// A full page's checks go out as several smaller queries at once, faster
/// than one big one; every pull request gets its own batch's answer, in the
/// order asked.
#[tokio::test]
async fn a_pages_checks_are_asked_in_parallel_batches() {
    let (server, adapter) = github().await;
    let answer = |count: usize, state: &str| {
        let data: serde_json::Map<String, Value> = (0..count)
            .map(|i| (format!("p{i}"), checks(state)))
            .collect();
        ok(json!({ "data": data }))
    };
    // Each batch is told apart by its first pull request: #1 to #25 passed
    // their checks, #26 to #30 failed them.
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": { "n0": 1 } })))
        .respond_with(answer(25, "SUCCESS"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": { "n0": 26 } })))
        .respond_with(answer(5, "FAILURE"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/api/branches/main"))
        .respond_with(main_requires_build())
        .mount(&server)
        .await;

    let asked: Vec<PullRequestRef> = (1..=30).map(acme).collect();
    let report = browse(&adapter).required_ci(&asked).await;
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let answered: Vec<PullRequestRef> = report.results.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(answered, asked);
    let required: Vec<Option<RequiredCi>> = report
        .results
        .iter()
        .map(|(_, reading)| reading.required)
        .collect();
    assert_eq!(required[..25], [Some(RequiredCi::Passed); 25]);
    assert_eq!(required[25..], [Some(RequiredCi::Failed); 5]);
}

/// The CI column of two tabs, or a tab and its refresh, read a base
/// branch's protection once: it's reused for a few minutes.
#[tokio::test]
async fn tabs_and_refreshes_reuse_a_branchs_protection() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .respond_with(ok(json!({ "data": { "p0": checks("SUCCESS") } })))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/api/branches/main"))
        .respond_with(main_requires_build())
        .expect(1)
        .mount(&server)
        .await;

    for _ in 0..2 {
        let report = browse(&adapter).required_ci(&[acme(1)]).await;
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert_eq!(report.results[0].1.required, Some(RequiredCi::Passed));
    }
}

/// A branch whose protection couldn't be read isn't remembered as such: the
/// next load asks again, and meanwhile the result is unknown, never passed.
#[tokio::test]
async fn an_unreadable_branch_is_asked_again() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .respond_with(ok(json!({ "data": { "p0": checks("SUCCESS") } })))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/api/branches/main"))
        .respond_with(ResponseTemplate::new(404))
        .expect(2)
        .mount(&server)
        .await;

    for _ in 0..2 {
        let report = browse(&adapter).required_ci(&[acme(1)]).await;
        assert_eq!(report.results[0].1.required, None);
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
    }
}

#[tokio::test]
async fn unreadable_required_checks_are_unknown_never_passed() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .respond_with(ResponseTemplate::new(502))
        .mount(&server)
        .await;
    let report = browse(&adapter).required_ci(&[acme(1)]).await;
    assert!(report.results.is_empty());
    assert_eq!(report.warnings.len(), 1);
    assert!(
        report.warnings[0].contains("could not be read"),
        "{:?}",
        report.warnings
    );
}

// --- One pull request ---

fn details(state: &str) -> Value {
    json!({ "data": { "repository": { "pullRequest": {
        "title": "Add rate limiting",
        "body": "Closes #1",
        "state": state,
        "isDraft": false,
        "createdAt": "2026-12-01T10:00:00Z",
        "updatedAt": "2026-12-02T10:00:00Z",
        "reviewDecision": "CHANGES_REQUESTED",
        "baseRefName": "main",
        "headRefName": "feat/limits",
        "headRefOid": HEAD,
        "authorAssociation": "MEMBER",
        "author": { "login": "octocat" },
        "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "PENDING" } } }] },
        "mergeQueueEntry": null,
    }}}})
}

fn file(name: &str) -> Value {
    json!({
        "filename": name,
        "status": "modified",
        "additions": 1,
        "deletions": 1,
        "patch": "@@ -1 +1 @@\n-old\n+new",
    })
}

/// A page of thread statuses: `(first comment, resolved by, outdated)`,
/// then the cursor of the next page, if any.
fn threads(nodes: &[(Option<u64>, Option<&str>, bool)], next: Option<&str>) -> Value {
    let nodes: Vec<Value> = nodes
        .iter()
        .map(|&(first, by, outdated)| {
            json!({
                "isResolved": by.is_some(),
                "isOutdated": outdated,
                "resolvedBy": by.map(|login| json!({ "login": login })),
                // `fullDatabaseId` is a BigInt: GitHub sends it as a string.
                "comments": { "nodes": [{ "fullDatabaseId": first.map(|id| id.to_string()) }] },
            })
        })
        .collect();
    json!({ "data": { "repository": { "pullRequest": { "reviewThreads": {
        "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next },
        "nodes": nodes,
    }}}}})
}

/// Mount the pull request's reads; `files` answers the first page of its
/// files.
async fn mount_pull_request(server: &MockServer, files: ResponseTemplate) {
    // Before the details: the same variables would match them.
    Mock::given(path("/graphql"))
        .and(body_string_contains("reviewThreads"))
        .respond_with(ok(threads(&[(Some(1), Some("mona"), false)], None)))
        .with_priority(1)
        .mount(server)
        .await;
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": {
            "owner": "acme", "name": "api", "number": 42,
        }})))
        .respond_with(ok(details("OPEN")))
        .mount(server)
        .await;
    Mock::given(path("/repos/acme/api/pulls/42/files"))
        .respond_with(files)
        .mount(server)
        .await;
    Mock::given(path("/repos/acme/api/pulls/42/reviews"))
        .respond_with(ok(json!([{
            "user": { "login": "hubot" },
            "author_association": "MEMBER",
            "state": "CHANGES_REQUESTED",
            "body": "Please add a test.",
            "submitted_at": "2026-12-02T09:00:00Z",
            "commit_id": HEAD,
        }])))
        .mount(server)
        .await;
    Mock::given(path("/repos/acme/api/issues/42/comments"))
        .respond_with(ok(json!([{
            "user": null,
            "author_association": "NONE",
            "body": "from a deleted account",
            "created_at": "2026-12-01T11:00:00Z",
        }])))
        .mount(server)
        .await;
    Mock::given(path("/repos/acme/api/pulls/42/comments"))
        .respond_with(ok(json!([
            {
                "id": 1, "in_reply_to_id": null,
                "user": { "login": "hubot" }, "author_association": "MEMBER",
                "body": "Why 100?", "created_at": "2026-12-02T09:00:00Z",
                "path": "src/limits.rs", "line": 1, "side": "RIGHT",
            },
            {
                "id": 2, "in_reply_to_id": 1,
                "user": { "login": "octocat" }, "author_association": "MEMBER",
                "body": "GitHub's own limit.", "created_at": "2026-12-02T09:30:00Z",
                "path": "src/limits.rs", "line": 1, "side": "RIGHT",
            },
        ])))
        .mount(server)
        .await;
}

#[tokio::test]
async fn thread_statuses_follow_the_cursor_and_skip_what_they_cant_place() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .and(body_string_contains("reviewThreads"))
        .and(body_partial_json(json!({ "variables": { "after": null } })))
        .respond_with(ok(threads(
            &[(Some(1), Some("mona"), false), (None, None, true)],
            Some("c1"),
        )))
        .mount(&server)
        .await;
    Mock::given(path("/graphql"))
        .and(body_string_contains("reviewThreads"))
        .and(body_partial_json(json!({ "variables": { "after": "c1" } })))
        .respond_with(ok(threads(&[(Some(5_013_555_725), None, true)], None)))
        .mount(&server)
        .await;

    let loaded = adapter.thread_statuses(&acme(42), LIMIT).await.unwrap();
    let statuses: Vec<(u64, Resolution, bool)> = loaded
        .items
        .iter()
        .map(|s| (s.first_comment, s.resolution.clone(), s.outdated))
        .collect();
    assert_eq!(
        statuses,
        [
            (1, Resolution::Resolved { by: "mona".into() }, false),
            (5_013_555_725, Resolution::Open, true),
        ]
    );
    assert_eq!(
        loaded.gap,
        Gap {
            cut: false,
            skipped: 1
        },
        "the thread without its first comment"
    );
}

#[tokio::test]
async fn a_failed_later_page_of_thread_statuses_keeps_the_first() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": { "after": null } })))
        .respond_with(ok(threads(&[(Some(1), Some("mona"), false)], Some("c1"))))
        .mount(&server)
        .await;
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": { "after": "c1" } })))
        .respond_with(ResponseTemplate::new(502))
        .mount(&server)
        .await;

    let loaded = adapter.thread_statuses(&acme(42), LIMIT).await.unwrap();
    assert_eq!(loaded.items.len(), 1);
    assert_eq!(loaded.items[0].first_comment, 1);
    assert!(loaded.gap.cut, "the rest wasn't read");
}

#[tokio::test]
async fn a_later_page_without_the_pull_request_keeps_the_first() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": { "after": null } })))
        .respond_with(ok(threads(&[(Some(1), Some("mona"), false)], Some("c1"))))
        .mount(&server)
        .await;
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": { "after": "c1" } })))
        .respond_with(ok(
            json!({ "data": { "repository": { "pullRequest": null } } }),
        ))
        .mount(&server)
        .await;

    let loaded = adapter.thread_statuses(&acme(42), LIMIT).await.unwrap();
    assert_eq!(loaded.items.len(), 1);
    assert!(loaded.gap.cut, "the rest wasn't read");
}

/// The time the status read gets in these tests: far more than a local
/// answer takes.
const LIMIT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn a_later_page_that_runs_out_of_time_keeps_the_first() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": { "after": null } })))
        .respond_with(ok(threads(&[(Some(1), Some("mona"), false)], Some("c1"))))
        .mount(&server)
        .await;
    Mock::given(path("/graphql"))
        .and(body_partial_json(json!({ "variables": { "after": "c1" } })))
        .respond_with(ok(threads(&[(Some(7), None, false)], None)).set_delay(LIMIT))
        .mount(&server)
        .await;

    let started = Instant::now();
    let loaded = adapter
        .thread_statuses(&acme(42), Duration::from_millis(300))
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(loaded.items.len(), 1);
    assert_eq!(loaded.items[0].first_comment, 1);
    assert!(loaded.gap.cut, "the rest wasn't read");
}

#[tokio::test]
async fn a_first_page_that_runs_out_of_time_is_an_error() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .respond_with(ok(threads(&[(Some(1), Some("mona"), false)], None)).set_delay(LIMIT))
        .mount(&server)
        .await;

    let started = Instant::now();
    let result = adapter
        .thread_statuses(&acme(42), Duration::from_millis(300))
        .await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    assert!(result.is_err(), "{result:?}");
}

#[tokio::test]
async fn a_pull_request_loads_whole_from_its_five_reads() {
    let (server, adapter) = github().await;
    mount_pull_request(&server, ok(json!([file("src/limits.rs")]))).await;

    let pr = inspect(&adapter).open(&acme(42)).await.unwrap();
    assert_eq!(pr.details.title, "Add rate limiting");
    assert_eq!(pr.details.state, PullRequestState::Open);
    assert_eq!(pr.details.head_sha.as_str(), HEAD);
    assert_eq!(pr.details.ci, Some(CiStatus::Running));
    assert_eq!(pr.files.len(), 1);
    assert_eq!(pr.files[0].status, FileStatus::Modified);
    assert!(matches!(pr.files[0].diff, FileDiff::Parsed(_)));
    assert_eq!(pr.reviews.len(), 1);
    assert_eq!(pr.conversation.len(), 1);
    assert_eq!(pr.threads.len(), 1, "a reply joins its thread");
    assert_eq!(
        pr.threads[0].resolution,
        Resolution::Resolved { by: "mona".into() }
    );
    assert_eq!(pr.threads[0].outdated, Some(false));
    assert!(!pr.incomplete.any());

    // Every read asked for 100 a page.
    for request in server.received_requests().await.unwrap() {
        if request.method == wiremock::http::Method::GET {
            assert!(
                request.url.query().unwrap().contains("per_page=100"),
                "{}",
                request.url
            );
        }
    }
}

#[tokio::test]
async fn a_file_list_cut_at_githubs_cap_says_so() {
    let (server, adapter) = github().await;
    // Every page says there's another: revu stops at GitHub's 3,000 files.
    let next = format!(
        "{}/repos/acme/api/pulls/42/files?per_page=100&page=n",
        server.uri()
    );
    let endless =
        ok(json!([file("a.rs")])).insert_header("link", format!("<{next}>; rel=\"next\"").as_str());
    mount_pull_request(&server, endless).await;

    let pr = inspect(&adapter).open(&acme(42)).await.unwrap();
    assert!(pr.incomplete.files.cut);
    assert_eq!(pr.files.len(), 30);
    let file_pages = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/repos/acme/api/pulls/42/files")
        .count();
    assert_eq!(file_pages, 30);
}

#[tokio::test]
async fn unreadable_items_are_skipped_and_counted() {
    let (server, adapter) = github().await;
    mount_pull_request(
        &server,
        ok(json!([file("ok.rs"), { "filename": 7 }, file("also-ok.rs")])),
    )
    .await;

    let pr = inspect(&adapter).open(&acme(42)).await.unwrap();
    assert_eq!(pr.files.len(), 2);
    assert_eq!(pr.incomplete.files.skipped, 1);
    assert!(!pr.incomplete.files.cut);
}

#[tokio::test]
async fn a_pull_request_that_isnt_there_is_not_found() {
    let (server, adapter) = github().await;
    Mock::given(path("/graphql"))
        .respond_with(ok(json!({
            "data": { "repository": { "pullRequest": null } },
            "errors": [{ "type": "NOT_FOUND", "message": "Could not resolve to a PullRequest" }],
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(query_param("per_page", "100"))
        .respond_with(ok(json!([])))
        .mount(&server)
        .await;

    let error = inspect(&adapter).open(&acme(42)).await.unwrap_err();
    assert!(
        matches!(&error, PullRequestError::NotFound(what) if what == "acme/api#42"),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_list_github_wont_show_fails_the_load() {
    let (server, adapter) = github().await;
    mount_pull_request(&server, ResponseTemplate::new(404)).await;
    let error = inspect(&adapter).open(&acme(42)).await.unwrap_err();
    assert!(matches!(error, PullRequestError::NotFound(_)), "{error:?}");
}

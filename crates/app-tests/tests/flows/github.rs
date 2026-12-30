//! A fake GitHub on this machine, answering what revu asks as GitHub does:
//! the PR list's searches, their checks, pull request #42's five reads, and
//! your login. Posts are mounted by each test, as each expects its own.

use serde_json::{Value, json};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
pub const ME: &str = "reviewer";

/// A title that would drive the terminal or mislead: escape sequences (set
/// the window title, then red), which the terminal acts on, and a bidi
/// override (U+202E), which shows what follows it backwards.
pub const HOSTILE_TITLE: &str = "Fix login \u{1b}]0;pwned\u{7}\u{1b}[31m\u{202e}now";

pub async fn start() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(graphql)
        .mount(&server)
        .await;
    let reads = [
        ("/user", json!({ "login": ME })),
        (
            "/repos/acme/api/pulls/42/files",
            json!([file("src/limits.rs")]),
        ),
        ("/repos/acme/api/pulls/42/reviews", json!([])),
        ("/repos/acme/api/issues/42/comments", json!([])),
        ("/repos/acme/api/pulls/42/comments", json!([])),
    ];
    for (route, body) in reads {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ok(body))
            .mount(&server)
            .await;
    }
    // Every base branch requires `build` from GitHub Actions.
    Mock::given(method("GET"))
        .and(path_regex(r"^/repos/[^/]+/[^/]+/branches/[^/]+$"))
        .respond_with(ok(json!({
            "protected": true,
            "protection": { "required_status_checks": {
                "enforcement_level": "non_admins",
                "checks": [{ "context": "build", "app_id": 15368 }],
            }},
        })))
        .mount(&server)
        .await;
    server
}

pub fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// Every GraphQL query, told apart by what it asks.
fn graphql(request: &Request) -> ResponseTemplate {
    let body: Value = serde_json::from_slice(&request.body).expect("GraphQL is JSON");
    let query = body["query"].as_str().unwrap_or_default();
    let variables = &body["variables"];
    if let Some(q) = variables["q"].as_str() {
        return ok(json!({ "data": { "search": search(q) } }));
    }
    if query.contains("affiliations: [COLLABORATOR]") {
        return ok(json!({ "data": { "viewer": { "repositories": {
            "totalCount": 0, "nodes": [],
        }}}}));
    }
    if variables.get("o0").is_some() {
        // One alias per pull request, p0, p1…: every check passed.
        let data: serde_json::Map<String, Value> = (0..)
            .take_while(|i| variables.get(format!("n{i}")).is_some())
            .map(|i| (format!("p{i}"), checks()))
            .collect();
        return ok(json!({ "data": data }));
    }
    if query.contains("reviewThreads") {
        // #42 has no inline comments, so no threads.
        return ok(
            json!({ "data": { "repository": { "pullRequest": { "reviewThreads": {
                "pageInfo": { "hasNextPage": false, "endCursor": null },
                "nodes": [],
            }}}}}),
        );
    }
    if variables["number"] == 42 {
        return ok(details());
    }
    panic!("the fake GitHub doesn't know this query: {body}");
}

/// Each tab's search: Review requested has #42, Involved the hostile
/// title, Authored and My repos one of mine.
fn search(q: &str) -> Value {
    let nodes = if q.contains("review-requested:@me") {
        vec![found("acme/api", 42, "Add rate limiting")]
    } else if q.contains("involves:@me") {
        vec![found("acme/web", 7, HOSTILE_TITLE)]
    } else if q.contains("author:@me") || q.contains("user:@me") {
        vec![found("reviewer/tool", 1, "Tidy the docs")]
    } else {
        panic!("the fake GitHub doesn't know this search: {q}");
    };
    json!({ "issueCount": nodes.len(), "nodes": nodes })
}

fn found(repo: &str, number: u64, title: &str) -> Value {
    json!({
        "number": number,
        "title": title,
        "isDraft": false,
        "updatedAt": "2026-12-02T10:00:00Z",
        "additions": 10,
        "deletions": 2,
        "reviewDecision": "REVIEW_REQUIRED",
        "author": { "login": "octocat" },
        "repository": { "nameWithOwner": repo },
    })
}

fn checks() -> Value {
    json!({ "pullRequest": {
        "baseRefName": "main",
        "baseRef": { "rules": { "nodes": [] } },
        "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "contexts": {
            "totalCount": 1,
            "nodes": [{
                "__typename": "CheckRun",
                "name": "build",
                "status": "COMPLETED",
                "conclusion": "SUCCESS",
                "isRequired": false,
                "checkSuite": { "app": { "databaseId": 15368 } },
            }],
        }}}}]},
    }})
}

fn details() -> Value {
    json!({ "data": { "repository": { "pullRequest": {
        "title": "Add rate limiting",
        "body": "Limits each client to 100 requests a minute.",
        "state": "OPEN",
        "isDraft": false,
        "createdAt": "2026-12-01T10:00:00Z",
        "updatedAt": "2026-12-02T10:00:00Z",
        "reviewDecision": "REVIEW_REQUIRED",
        "baseRefName": "main",
        "headRefName": "feat/limits",
        "headRefOid": HEAD,
        "authorAssociation": "MEMBER",
        "author": { "login": "octocat" },
        "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] },
        "mergeQueueEntry": null,
    }}}})
}

fn file(name: &str) -> Value {
    json!({
        "filename": name,
        "status": "modified",
        "additions": 1,
        "deletions": 1,
        "patch": "@@ -1,2 +1,2 @@\n const BURST: u32 = 10;\n-const LIMIT: u32 = 50;\n+const LIMIT: u32 = 100;",
    })
}

/// The bodies of the requests that reached `route` with `verb`, in order.
pub async fn sent(server: &MockServer, verb: &str, route: &str) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == verb && r.url.path() == route)
        .map(|r| serde_json::from_slice(&r.body).unwrap_or(Value::Null))
        .collect()
}

/// The PR list's searches, in the order they were asked.
pub async fn searches(server: &MockServer) -> Vec<String> {
    sent(server, "POST", "/graphql")
        .await
        .into_iter()
        .filter_map(|body| body["variables"]["q"].as_str().map(str::to_owned))
        .collect()
}

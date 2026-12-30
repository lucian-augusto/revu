//! Test data shared by the reducer and view tests, and helpers that drive
//! the app the way a user would.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use jiff::{SignedDuration, Timestamp};
use revu_kernel::{CommitSha, DiffSide, LineAnchor, PullRequestRef, WebUrl};
use revu_pull_requests::domain::{
    Association, ChangedFile, CiStatus, Comment, FileDiff, FileStatus, InboxFilter, InboxPage,
    Incomplete, PatchBudget, PullRequest, PullRequestDetails, PullRequestState, PullRequestSummary,
    Resolution, Review, ReviewComment, ReviewDecision, ReviewState, ReviewThread,
};

use super::app::{App, Screen};
use super::msg::{Effect, Msg};
use super::pull_request::PullRequestScreen;
use super::update::update;

pub fn id(number: u64) -> PullRequestRef {
    PullRequestRef::new("acme/api".parse().unwrap(), number).unwrap()
}

pub fn summary(number: u64) -> PullRequestSummary {
    let id = id(number);
    PullRequestSummary {
        url: WebUrl::pull_request("github.com", &id).unwrap(),
        id,
        title: format!("PR {number}"),
        author: "octocat".into(),
        is_draft: false,
        updated_at: Timestamp::now(),
        additions: 1,
        deletions: 1,
        review_decision: None,
        ci: None,
        required_ci: None,
    }
}

pub fn hours_ago(hours: i64) -> Timestamp {
    Timestamp::now() - SignedDuration::from_hours(hours)
}

pub fn review(author: &str, association: Association, state: ReviewState, body: &str) -> Review {
    Review {
        author: author.into(),
        association,
        state,
        body: body.into(),
        submitted_at: Some(hours_ago(2)),
        commit: None,
    }
}

/// Open PR #42 by octocat with two files, an approval and a comment.
pub fn pull_request(number: u64) -> PullRequest {
    let id = id(number);
    PullRequest {
        details: PullRequestDetails {
            url: WebUrl::pull_request("github.com", &id).unwrap(),
            id,
            title: "Add per-token rate limiting".into(),
            body: "Why:\n\tbursts hit the API.".into(),
            author: "octocat".into(),
            author_association: Association::FirstTimeContributor,
            state: PullRequestState::Open,
            is_draft: false,
            base_branch: "main".into(),
            head_branch: "rate-limit".into(),
            base_sha: Some(CommitSha::new("89abcdef0123456789abcdef0123456789abcdef").unwrap()),
            head_sha: CommitSha::new("0123456789abcdef0123456789abcdef01234567").unwrap(),
            review_decision: Some(ReviewDecision::ReviewRequired),
            ci: Some(CiStatus::Passed),
            merge_queue: None,
            created_at: hours_ago(72),
            updated_at: hours_ago(2),
        },
        files: ["src/limits.rs", "src/bucket.rs"]
            .into_iter()
            .map(|path| ChangedFile {
                path: path.into(),
                previous_path: None,
                status: FileStatus::Modified,
                additions: 90,
                deletions: 11,
                diff: FileDiff::Unavailable,
            })
            .collect(),
        reviews: vec![review(
            "mona",
            Association::Member,
            ReviewState::Approved,
            "Ship it",
        )],
        conversation: vec![Comment {
            author: "bo".into(),
            association: Association::Contributor,
            body: "Does this cover webhooks?".into(),
            created_at: hours_ago(5),
        }],
        threads: Vec::new(),
        incomplete: Incomplete::default(),
    }
}

/// Two hunks: a change in `check`, then one in `reset` whose last line has
/// no newline at the end.
pub const PATCH: &str = "@@ -12,3 +12,4 @@ impl Limiter {
     pub fn check(&self) {
-        old();
+        new();
+        more();
     }
@@ -40,2 +41,2 @@ fn reset
-a
+b
 c
\\ No newline at end of file";

pub fn file(path: &str, status: FileStatus, diff: FileDiff) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        previous_path: None,
        status,
        additions: 3,
        deletions: 2,
        diff,
    }
}

pub fn parsed(patch: &str) -> FileDiff {
    let diff = FileDiff::from_patch(Some(patch), &mut PatchBudget::default());
    assert!(matches!(diff, FileDiff::Parsed(_)), "{diff:?}");
    diff
}

/// PR #42 with three files: a parsed diff, a binary file, and a renamed file
/// past the line budget.
pub fn with_files(number: u64) -> PullRequest {
    let mut pr = pull_request(number);
    let mut renamed = file("src/new.rs", FileStatus::Renamed, FileDiff::NotLoaded);
    renamed.previous_path = Some("src/old.rs".into());
    pr.files = vec![
        file("src/limits.rs", FileStatus::Modified, parsed(PATCH)),
        file("logo.png", FileStatus::Added, FileDiff::Unavailable),
        renamed,
    ];
    pr
}

/// An inline comment on `path`, on `line` of `side` (or on no line).
pub fn inline(
    id: u64,
    reply_to: Option<u64>,
    author: &str,
    body: &str,
    path: &str,
    line: Option<(DiffSide, u32)>,
) -> ReviewComment {
    ReviewComment {
        id,
        in_reply_to: reply_to,
        author: author.into(),
        association: Association::Member,
        body: body.into(),
        created_at: hours_ago(2),
        path: path.into(),
        anchor: line.map(|(side, line)| LineAnchor {
            path: path.into(),
            line,
            side,
        }),
    }
}

/// `with_files`, with threads on src/limits.rs: a question and its answer
/// on added line 13, one on removed line 13, and one no longer on a line.
pub fn with_comments(number: u64) -> PullRequest {
    let mut pr = with_files(number);
    let path = "src/limits.rs";
    pr.threads = ReviewThread::group(vec![
        inline(
            1,
            None,
            "mona",
            "Why a new call?",
            path,
            Some((DiffSide::Right, 13)),
        ),
        inline(
            2,
            Some(1),
            "octocat",
            "The old one leaked.",
            path,
            Some((DiffSide::Right, 13)),
        ),
        inline(
            3,
            None,
            "bo",
            "Was this used anywhere?",
            path,
            Some((DiffSide::Left, 13)),
        ),
        inline(4, None, "cy", "Stale remark", path, None),
    ]);
    // As GitHub answers: open, outdated when not on a line, none on the
    // whole file.
    for thread in &mut pr.threads {
        thread.resolution = Resolution::Open;
        thread.outdated = Some(thread.anchor.is_none());
        thread.whole_file = Some(false);
    }
    pr
}

// --- Driving the app, for the reducer tests ---

pub fn press(app: &mut App, code: KeyCode) -> Vec<Effect> {
    update(app, Msg::Key(KeyEvent::new(code, KeyModifiers::NONE)))
}

pub fn pr(number: u64) -> PullRequestSummary {
    let id = PullRequestRef::new("o/r".parse().unwrap(), number).unwrap();
    let url = WebUrl::pull_request("github.com", &id).unwrap();
    PullRequestSummary {
        id,
        url,
        title: format!("PR {number}"),
        author: "octocat".into(),
        is_draft: false,
        // The same for all, so the default order is by number.
        updated_at: "2026-12-01T10:00:00Z".parse().unwrap(),
        additions: 1,
        deletions: 1,
        review_decision: None,
        ci: None,
        required_ci: None,
    }
}

pub fn page(pull_requests: Vec<PullRequestSummary>) -> InboxPage {
    InboxPage {
        total_matches: pull_requests.len(),
        pull_requests,
        warnings: Vec::new(),
    }
}

pub fn loaded_app(numbers: &[u64]) -> App {
    let mut app = App::new();
    app.start();
    let items = numbers.iter().copied().map(pr).collect();
    update(
        &mut app,
        Msg::InboxLoaded {
            filter: InboxFilter::ReviewRequested,
            result: Ok(page(items)),
        },
    );
    app
}

pub fn open_pr(numbers: &[u64]) -> App {
    let mut app = loaded_app(numbers);
    press(&mut app, KeyCode::Enter);
    app
}

pub fn pr_screen(app: &mut App) -> &mut PullRequestScreen {
    match &mut app.screen {
        Screen::PullRequest(screen) => screen,
        Screen::Inbox => panic!("no pull request open"),
    }
}

pub fn loaded(app: &mut App, number: u64, result: Result<u64, &str>) {
    update(
        app,
        Msg::PullRequestLoaded {
            id: id(number),
            result: result
                .map(|n| Box::new(pull_request(n)))
                .map_err(str::to_owned),
        },
    );
}

/// The inbox with one row whose id matches `id(number)`.
pub fn loaded_inbox_with(number: u64) -> App {
    let mut app = App::new();
    app.start();
    update(
        &mut app,
        Msg::InboxLoaded {
            filter: InboxFilter::ReviewRequested,
            result: Ok(page(vec![summary(number)])),
        },
    );
    app
}

/// PR #42 open on its Files tab, loaded with three files.
pub fn files_app() -> App {
    let mut app = loaded_inbox_with(42);
    press(&mut app, KeyCode::Enter);
    update(
        &mut app,
        Msg::PullRequestLoaded {
            id: id(42),
            result: Ok(Box::new(with_files(42))),
        },
    );
    press(&mut app, KeyCode::Char('2'));
    app
}

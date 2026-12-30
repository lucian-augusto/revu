//! One pull request, everything the PR screen shows.

use jiff::Timestamp;
use revu_kernel::{CommitSha, PullRequestRef, WebUrl};

use super::discussion::{
    Association, Comment, Review, ReviewState, ReviewThread, ReviewerVerdict, verdicts,
};
use super::model::{CiStatus, ReviewDecision};
use super::patch::{Patch, PatchError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestState {
    Open,
    Closed,
    Merged,
}

/// What GitHub says about a pull request itself, without its lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestDetails {
    pub id: PullRequestRef,
    pub url: WebUrl,
    pub title: String,
    /// The description; empty when there is none.
    pub body: String,
    pub author: String,
    pub author_association: Association,
    pub state: PullRequestState,
    pub is_draft: bool,
    /// The branch it merges into.
    pub base_branch: String,
    /// That branch's commit, as GitHub gives it: `None` if it can't be
    /// read.
    pub base_sha: Option<CommitSha>,
    /// The branch it comes from. Named by the PR's author (it can be called
    /// `--output=x`): never pass it to git; use [`Self::head_sha`].
    pub head_branch: String,
    /// The commit reviews and inline comments are written against.
    pub head_sha: CommitSha,
    /// GitHub's overall review status, which counts only approvals from
    /// people with write access. `None` when unknown or not required.
    pub review_decision: Option<ReviewDecision>,
    /// `None` when the head commit has no checks or statuses, or they can't
    /// be read. Every check, not just required ones: see [`CiStatus`].
    pub ci: Option<CiStatus>,
    /// `None` when it isn't in a merge queue, or that can't be read.
    pub merge_queue: Option<MergeQueueEntry>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A pull request's place in its base branch's merge queue. GitHub still
/// counts the pull request as open while it waits there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeQueueEntry {
    /// As GitHub counts it, from 1: the next to merge is 1, as on GitHub's
    /// own page (checked live). Shown as it is, with nothing added.
    pub position: u32,
    /// `None` when GitHub reports a state revu doesn't know.
    pub state: Option<MergeQueueState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeQueueState {
    Queued,
    /// The queue's own checks are running. They run on a temporary merge
    /// commit, so [`PullRequestDetails::ci`] doesn't include them.
    AwaitingChecks,
    Mergeable,
    Unmergeable,
    Locked,
}

/// One entry of the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remark<'a> {
    Comment(&'a Comment),
    Review(&'a Review),
}

impl Remark<'_> {
    pub fn author(&self) -> &str {
        match self {
            Self::Comment(c) => &c.author,
            Self::Review(r) => &r.author,
        }
    }
}

/// What revu doesn't have of one list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Gap {
    /// The list stopped at its limit: GitHub has more.
    pub cut: bool,
    /// Items revu couldn't read, or with values it doesn't know.
    pub skipped: usize,
}

impl Gap {
    pub fn any(self) -> bool {
        self.cut || self.skipped > 0
    }
}

/// What is missing from each list, so the screen can say so ("more on
/// GitHub") instead of showing a partial list as the whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Incomplete {
    pub files: Gap,
    pub reviews: Gap,
    pub conversation: Gap,
    pub inline_comments: Gap,
}

impl Incomplete {
    pub fn any(self) -> bool {
        self.files.any()
            || self.reviews.any()
            || self.conversation.any()
            || self.inline_comments.any()
    }

    /// Reviews come oldest first, so a cut list misses the newest ones, and
    /// a skipped review may have been someone's verdict. GitHub's
    /// `review_decision` is still right.
    pub fn verdicts_may_be_wrong(self) -> bool {
        self.reviews.any()
    }
}

/// A pull request with its files and discussion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub details: PullRequestDetails,
    pub files: Vec<ChangedFile>,
    pub reviews: Vec<Review>,
    pub conversation: Vec<Comment>,
    pub threads: Vec<ReviewThread>,
    pub incomplete: Incomplete,
}

impl PullRequest {
    /// Each reviewer's current verdict, newest first. Includes reviews that
    /// don't count; see [`ReviewerVerdict::association`] and
    /// [`PullRequestDetails::review_decision`].
    pub fn verdicts(&self) -> Vec<ReviewerVerdict> {
        verdicts(&self.reviews, &self.details.author)
    }

    pub fn additions(&self) -> u64 {
        self.files.iter().map(|f| u64::from(f.additions)).sum()
    }

    pub fn deletions(&self) -> u64 {
        self.files.iter().map(|f| u64::from(f.deletions)).sum()
    }

    /// The conversation as GitHub shows it, oldest first: comments, and
    /// reviews that say something (a body, or a verdict). Pending reviews
    /// are drafts and left out; an empty "commented" review only holds
    /// inline comments, which are in [`Self::threads`].
    pub fn timeline(&self) -> Vec<Remark<'_>> {
        let comments = self
            .conversation
            .iter()
            .map(|c| (c.created_at, Remark::Comment(c)));
        let reviews = self.reviews.iter().filter_map(|r| {
            let says_something = !r.body.trim().is_empty()
                || matches!(
                    r.state,
                    ReviewState::Approved | ReviewState::ChangesRequested | ReviewState::Dismissed
                );
            let at = r.submitted_at?;
            (r.state != ReviewState::Pending && says_something).then_some((at, Remark::Review(r)))
        });
        let mut timeline: Vec<_> = comments.chain(reviews).collect();
        timeline.sort_by_key(|(at, _)| *at);
        timeline.into_iter().map(|(_, remark)| remark).collect()
    }

    /// One file's threads: those on its lines in line order, then those not
    /// on a line (outdated, or about the whole file).
    pub fn threads_in<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a ReviewThread> {
        self.threads.iter().filter(move |t| t.path == path)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Added,
    Modified,
    Removed,
    Renamed,
    Copied,
    /// Only the mode or type changed.
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    /// Chosen by the PR's author, like `previous_path`: never use it as a
    /// git argument or a filesystem path without checking it first
    /// (ARCHITECTURE §7.1).
    pub path: String,
    /// The old path of a renamed or copied file.
    pub previous_path: Option<String>,
    pub status: FileStatus,
    pub additions: u32,
    pub deletions: u32,
    pub diff: FileDiff,
}

/// Diff lines revu keeps for one pull request, across all its files. A PR
/// can list 3,000 files of up to [`MAX_PATCH_LINES`](super::MAX_PATCH_LINES) lines each; past this
/// budget a file's diff isn't loaded and the screen offers the browser.
pub const MAX_PULL_REQUEST_PATCH_LINES: usize = 200_000;

/// Diff text revu keeps for one pull request, across all its files: the
/// line budget alone lets a few very long lines (minified files) hold far
/// more. 200,000 lines of 80 characters are about 16 MB.
pub const MAX_PULL_REQUEST_PATCH_BYTES: usize = 64 * 1024 * 1024;

/// What is left of the line and byte budgets while a pull request's files
/// are read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchBudget {
    lines_left: usize,
    bytes_left: usize,
}

impl PatchBudget {
    pub fn new(lines: usize, bytes: usize) -> Self {
        Self {
            lines_left: lines,
            bytes_left: bytes,
        }
    }

    pub fn lines_left(&self) -> usize {
        self.lines_left
    }

    pub fn bytes_left(&self) -> usize {
        self.bytes_left
    }
}

impl Default for PatchBudget {
    fn default() -> Self {
        Self::new(MAX_PULL_REQUEST_PATCH_LINES, MAX_PULL_REQUEST_PATCH_BYTES)
    }
}

/// A file's diff, or why there is none to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDiff {
    Parsed(Patch),
    /// GitHub sent no diff: a binary file, or one too large for the API.
    Unavailable,
    /// Not loaded: the pull request's diffs together passed
    /// [`MAX_PULL_REQUEST_PATCH_LINES`] or [`MAX_PULL_REQUEST_PATCH_BYTES`].
    NotLoaded,
    /// GitHub sent a diff we can't show: malformed, or over the line limit.
    Unreadable(PatchError),
}

impl FileDiff {
    /// Parse GitHub's `patch` field, if it fits in what is left of the
    /// budget; only a diff that is kept is charged. A file's diff that can't
    /// be read is kept as such, so one bad file doesn't hide the rest of the PR.
    pub fn from_patch(patch: Option<&str>, budget: &mut PatchBudget) -> Self {
        let Some(text) = patch else {
            return Self::Unavailable;
        };
        // Counted before parsing, so a diff past the budget costs nothing.
        let (lines, bytes) = (text.lines().count(), text.len());
        if lines > budget.lines_left || bytes > budget.bytes_left {
            return Self::NotLoaded;
        }
        match Patch::parse(text) {
            Ok(patch) => {
                budget.lines_left -= lines;
                budget.bytes_left -= bytes;
                Self::Parsed(patch)
            }
            Err(error) => Self::Unreadable(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use revu_kernel::{DiffSide, LineAnchor};

    use super::*;
    use crate::domain::discussion::{ReviewComment, Verdict};
    use crate::domain::patch::Problem;

    fn file(path: &str, additions: u32, deletions: u32) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            previous_path: None,
            status: FileStatus::Modified,
            additions,
            deletions,
            diff: FileDiff::Unavailable,
        }
    }

    fn pull_request() -> PullRequest {
        let id = PullRequestRef::new("o/r".parse().unwrap(), 7).unwrap();
        let at: Timestamp = "2026-12-01T10:00:00Z".parse().unwrap();
        let comment = |id: u64, path: &str| ReviewComment {
            id,
            in_reply_to: None,
            author: "ana".into(),
            association: Association::Member,
            body: "hm".into(),
            created_at: at,
            path: path.into(),
            anchor: Some(LineAnchor {
                path: path.into(),
                line: 3,
                side: DiffSide::Right,
            }),
            whole_file: Some(false),
        };
        PullRequest {
            details: PullRequestDetails {
                url: WebUrl::pull_request("github.com", &id).unwrap(),
                id,
                title: "Add limits".into(),
                body: String::new(),
                author: "octocat".into(),
                author_association: Association::Owner,
                state: PullRequestState::Open,
                is_draft: false,
                base_branch: "main".into(),
                head_branch: "limits".into(),
                base_sha: None,
                head_sha: CommitSha::new("abc1234").unwrap(),
                review_decision: Some(ReviewDecision::Approved),
                ci: None,
                merge_queue: None,
                created_at: at,
                updated_at: at,
            },
            files: vec![file("a.rs", 10, 2), file("b.rs", u32::MAX, 1)],
            reviews: vec![
                Review {
                    author: "octocat".into(),
                    association: Association::Owner,
                    state: ReviewState::Commented,
                    body: String::new(),
                    submitted_at: Some(at),
                    commit: None,
                },
                Review {
                    author: "ana".into(),
                    association: Association::Member,
                    state: ReviewState::Approved,
                    body: String::new(),
                    submitted_at: Some(at),
                    commit: None,
                },
            ],
            conversation: Vec::new(),
            threads: ReviewThread::group(vec![comment(1, "a.rs"), comment(2, "b.rs")]),
            incomplete: Incomplete::default(),
        }
    }

    #[test]
    fn totals_add_up_without_overflowing() {
        let pr = pull_request();
        assert_eq!(pr.additions(), u64::from(u32::MAX) + 10);
        assert_eq!(pr.deletions(), 3);
    }

    #[test]
    fn timeline_merges_comments_and_reviews_that_say_something() {
        let at = |h: i64| -> Timestamp {
            "2026-12-01T00:00:00Z".parse::<Timestamp>().unwrap()
                + jiff::SignedDuration::from_hours(h)
        };
        let review = |author: &str, state, body: &str, hour: Option<i64>| Review {
            author: author.into(),
            association: Association::Member,
            state,
            body: body.into(),
            submitted_at: hour.map(at),
            commit: None,
        };
        let mut pr = pull_request();
        pr.reviews = vec![
            review("ana", ReviewState::Approved, "", Some(3)),
            review("bo", ReviewState::Commented, "  ", Some(1)),
            review("cy", ReviewState::Commented, "Looks odd", Some(4)),
            review("me", ReviewState::Pending, "draft", None),
        ];
        pr.conversation = vec![Comment {
            author: "dee".into(),
            association: Association::Contributor,
            body: "first".into(),
            created_at: at(2),
        }];
        let authors: Vec<_> = pr
            .timeline()
            .iter()
            .map(|r| r.author().to_owned())
            .collect();
        assert_eq!(authors, ["dee", "ana", "cy"]);
    }

    #[test]
    fn verdicts_leave_out_the_author() {
        let verdicts = pull_request().verdicts();
        assert_eq!(verdicts.len(), 1);
        assert_eq!(
            (verdicts[0].reviewer.as_str(), verdicts[0].verdict),
            ("ana", Verdict::Approved)
        );
    }

    #[test]
    fn threads_in_a_file() {
        let pr = pull_request();
        let on_b: Vec<_> = pr.threads_in("b.rs").map(|t| t.comments[0].id).collect();
        assert_eq!(on_b, [2]);
        assert_eq!(pr.threads_in("c.rs").count(), 0);
    }

    #[test]
    fn file_diffs_from_github_patches() {
        assert_eq!(
            FileDiff::from_patch(None, &mut PatchBudget::default()),
            FileDiff::Unavailable
        );
        assert!(matches!(
            FileDiff::from_patch(Some("@@ -1 +1 @@\n-a\n+b"), &mut PatchBudget::default()),
            FileDiff::Parsed(p) if p.hunks.len() == 1
        ));
        assert!(matches!(
            FileDiff::from_patch(Some("garbage"), &mut PatchBudget::default()),
            FileDiff::Unreadable(e) if e.problem == Problem::MissingHunkHeader
        ));
    }

    #[test]
    fn diffs_past_the_pull_request_budget_are_not_loaded() {
        let three = "@@ -1 +1 @@\n-a\n+b"; // three lines
        let mut budget = PatchBudget::new(5, usize::MAX);
        assert!(matches!(
            FileDiff::from_patch(Some(three), &mut budget),
            FileDiff::Parsed(_)
        ));
        assert_eq!(budget.lines_left(), 2);
        assert_eq!(
            FileDiff::from_patch(Some(three), &mut budget),
            FileDiff::NotLoaded
        );
        assert_eq!(budget.lines_left(), 2, "a diff not loaded costs nothing");
        assert!(matches!(
            FileDiff::from_patch(Some("garbage"), &mut budget),
            FileDiff::Unreadable(_)
        ));
        assert_eq!(
            budget.lines_left(),
            2,
            "an unreadable diff isn't kept or charged"
        );
        let two = "@@ -0,0 +1 @@\n+b";
        assert!(matches!(
            FileDiff::from_patch(Some(two), &mut budget),
            FileDiff::Parsed(_)
        ));
        assert_eq!(budget.lines_left(), 0, "exactly the budget fits");
        assert_eq!(
            PatchBudget::default().lines_left(),
            MAX_PULL_REQUEST_PATCH_LINES
        );
    }

    #[test]
    fn diffs_past_the_byte_budget_are_not_loaded() {
        // One long line, as in a minified file: 3 lines, 30 bytes.
        let long = format!("@@ -1 +1 @@\n-a\n+{}", "x".repeat(14));
        assert_eq!(long.len(), 30);
        let mut budget = PatchBudget::new(usize::MAX, 50);
        assert!(matches!(
            FileDiff::from_patch(Some(&long), &mut budget),
            FileDiff::Parsed(_)
        ));
        assert_eq!(budget.bytes_left(), 20);
        assert_eq!(
            FileDiff::from_patch(Some(&long), &mut budget),
            FileDiff::NotLoaded,
            "one byte over is not loaded"
        );
        assert_eq!(budget.bytes_left(), 20, "a diff not loaded costs nothing");
        assert!(matches!(
            FileDiff::from_patch(Some("garbage"), &mut budget),
            FileDiff::Unreadable(_)
        ));
        assert_eq!(budget.bytes_left(), 20, "an unreadable diff isn't charged");
        // A later, smaller file still fits, exactly.
        let small = format!("@@ -0,0 +1 @@\n+{}", "y".repeat(5));
        assert_eq!(small.len(), 20);
        assert!(matches!(
            FileDiff::from_patch(Some(&small), &mut budget),
            FileDiff::Parsed(_)
        ));
        assert_eq!(budget.bytes_left(), 0, "exactly the budget fits");
        assert_eq!(
            PatchBudget::default().bytes_left(),
            MAX_PULL_REQUEST_PATCH_BYTES
        );
    }

    #[test]
    fn the_line_budget_still_applies_under_the_byte_budget() {
        let mut budget = PatchBudget::new(2, usize::MAX);
        assert_eq!(
            FileDiff::from_patch(Some("@@ -1 +1 @@\n-a\n+b"), &mut budget),
            FileDiff::NotLoaded
        );
        assert_eq!(budget.bytes_left(), usize::MAX);
    }
}

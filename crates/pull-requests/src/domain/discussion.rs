//! What people said on a pull request: reviews, inline comment threads and
//! the conversation.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use revu_kernel::{CommitSha, DiffSide, LineAnchor};

/// The state GitHub gives a submitted (or draft) review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewState {
    Approved,
    ChangesRequested,
    Commented,
    /// Was approve or request-changes, until a maintainer dismissed it.
    Dismissed,
    /// The viewer's own unsubmitted draft.
    Pending,
}

/// How someone is related to the repository, as GitHub reports it
/// (`author_association`). Anyone can review or comment on a public pull
/// request, but GitHub only counts approvals from people with write access,
/// so the screen shows who is who.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Association {
    Owner,
    Member,
    Collaborator,
    /// Has had a pull request merged before.
    Contributor,
    FirstTimeContributor,
    /// First contribution to GitHub at all.
    FirstTimer,
    /// A placeholder account from an import.
    Mannequin,
    /// No relation to the repository. Also used for values GitHub adds later.
    Unaffiliated,
}

impl Association {
    /// Owner, organization member or collaborator: someone who may have write
    /// access, so their approval can count. Everyone else's never does. Not a
    /// guarantee: an organization member can have read access only.
    pub fn may_have_write_access(self) -> bool {
        matches!(self, Self::Owner | Self::Member | Self::Collaborator)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub author: String,
    pub association: Association,
    pub state: ReviewState,
    pub body: String,
    /// Missing for a pending review.
    pub submitted_at: Option<Timestamp>,
    /// The commit the review was written against.
    pub commit: Option<CommitSha>,
}

/// Where a reviewer stands now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Approved,
    ChangesRequested,
    /// Their approve or request-changes was dismissed.
    Dismissed,
    /// They only commented.
    Commented,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewerVerdict {
    pub reviewer: String,
    /// From their latest review.
    pub association: Association,
    pub verdict: Verdict,
    /// When their latest review was submitted.
    pub at: Timestamp,
}

/// The login GitHub shows for every deleted account.
pub const DELETED_ACCOUNT: &str = "ghost";

/// Each reviewer's current verdict, as GitHub counts it: their latest
/// approve, request-changes or dismissed review wins, and a later comment
/// doesn't undo it. Someone who only commented is listed as such. Left out:
/// the PR's author, pending drafts, and deleted accounts, which all share
/// one login and can't be told apart. Newest first.
pub(crate) fn verdicts(reviews: &[Review], pr_author: &str) -> Vec<ReviewerVerdict> {
    let mut current: Vec<ReviewerVerdict> = Vec::new();
    let mut submitted: Vec<(&Review, Timestamp)> = reviews
        .iter()
        .filter(|r| r.author != pr_author && r.author != DELETED_ACCOUNT)
        .filter_map(|r| Some((r, r.submitted_at?)))
        .collect();
    // Stable: reviews with the same time keep GitHub's order.
    submitted.sort_by_key(|(_, at)| *at);

    for (review, at) in submitted {
        let verdict = match review.state {
            ReviewState::Approved => Verdict::Approved,
            ReviewState::ChangesRequested => Verdict::ChangesRequested,
            ReviewState::Dismissed => Verdict::Dismissed,
            ReviewState::Commented => Verdict::Commented,
            ReviewState::Pending => continue,
        };
        match current.iter_mut().find(|v| v.reviewer == review.author) {
            Some(existing) => {
                existing.at = at;
                existing.association = review.association;
                if verdict != Verdict::Commented {
                    existing.verdict = verdict;
                }
            }
            None => current.push(ReviewerVerdict {
                reviewer: review.author.clone(),
                association: review.association,
                verdict,
                at,
            }),
        }
    }
    current.sort_by_key(|v| std::cmp::Reverse(v.at));
    current
}

/// A comment in the conversation (not attached to a line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub author: String,
    pub association: Association,
    pub body: String,
    pub created_at: Timestamp,
}

/// An inline comment on the diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewComment {
    pub id: u64,
    /// The first comment of the thread this one answers.
    pub in_reply_to: Option<u64>,
    pub author: String,
    pub association: Association,
    pub body: String,
    pub created_at: Timestamp,
    /// The file it is on, even when it is not on a line. Named by the PR's
    /// author.
    pub path: String,
    /// `None` when the comment is not on a line: its line no longer exists
    /// in the latest diff (outdated), or it is about the whole file.
    pub anchor: Option<LineAnchor>,
    /// It is about the whole file, not a line; `None` when the host didn't
    /// say (comments from before it said so).
    pub whole_file: Option<bool>,
}

/// Whether a thread was resolved, as the host says. Anyone who can push
/// to the pull request, its author included, can resolve a thread, so a
/// resolved thread is no verdict: it's shown with who resolved it, never
/// hidden.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Resolution {
    /// The host didn't say: its list of threads couldn't be read, was cut
    /// short, or doesn't have this one.
    #[default]
    Unknown,
    Open,
    /// Resolved by this login ([`DELETED_ACCOUNT`] for a deleted account).
    /// Named by the host, written by its owner.
    Resolved {
        by: String,
    },
}

/// What the host says about one inline thread, beyond its comments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadStatus {
    /// The id of the thread's first comment, as the inline comments carry
    /// it: how a status finds its thread.
    pub first_comment: u64,
    /// [`Resolution::Open`] or [`Resolution::Resolved`].
    pub resolution: Resolution,
    /// The thread's line no longer exists in the latest diff.
    pub outdated: bool,
}

/// A first inline comment and its replies, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewThread {
    /// The file of the thread's first comment.
    pub path: String,
    /// Where the thread's first comment sits; `None` if not on a line.
    pub anchor: Option<LineAnchor>,
    pub comments: Vec<ReviewComment>,
    /// Resolved or not; [`Resolution::Unknown`] until [`ReviewThread::mark`]
    /// finds the host's word on it.
    pub resolution: Resolution,
    /// Its line no longer exists in the latest diff; `None` when the host
    /// didn't say.
    pub outdated: Option<bool>,
    /// It's on the whole file, not on a line, as its first comment says;
    /// `None` when the host didn't say. With `outdated`, why a thread isn't
    /// on a line: neither is guessed from the other.
    pub whole_file: Option<bool>,
}

impl ReviewThread {
    /// `false` for outdated threads and comments on a whole file.
    pub fn is_on_a_line(&self) -> bool {
        self.anchor.is_some()
    }

    /// Group inline comments into threads. GitHub points every reply at the
    /// thread's first comment, so this is one lookup per comment: no chains are
    /// followed, and a reply whose first comment is missing (deleted, or past
    /// the last page) starts a thread of its own. Threads are ordered by file,
    /// then line; in each file, threads not on a line (outdated, whole file)
    /// come last, oldest first.
    pub fn group(comments: Vec<ReviewComment>) -> Vec<Self> {
        let roots: HashSet<u64> = comments
            .iter()
            .filter(|c| c.in_reply_to.is_none())
            .map(|c| c.id)
            .collect();
        let mut threads: Vec<Self> = Vec::new();
        let mut index: HashMap<u64, usize> = HashMap::new();

        let (replies, firsts): (Vec<_>, Vec<_>) = comments
            .into_iter()
            .partition(|c| c.in_reply_to.is_some_and(|root| roots.contains(&root)));
        for comment in firsts {
            index.insert(comment.id, threads.len());
            threads.push(ReviewThread {
                path: comment.path.clone(),
                anchor: comment.anchor.clone(),
                whole_file: comment.whole_file,
                comments: vec![comment],
                resolution: Resolution::Unknown,
                outdated: None,
            });
        }
        for reply in replies {
            let slot = reply.in_reply_to.and_then(|root| index.get(&root).copied());
            match slot {
                Some(slot) => threads[slot].comments.push(reply),
                None => threads.push(ReviewThread {
                    path: reply.path.clone(),
                    anchor: reply.anchor.clone(),
                    whole_file: reply.whole_file,
                    comments: vec![reply],
                    resolution: Resolution::Unknown,
                    outdated: None,
                }),
            }
        }

        for thread in &mut threads {
            thread.comments.sort_by_key(|c| (c.created_at, c.id));
        }
        threads.sort_by(|a, b| {
            // Per file: lines in order, then `None` (not on a line) by age.
            let key = |t: &ReviewThread| {
                (
                    t.path.clone(),
                    t.anchor.is_none(),
                    t.anchor
                        .as_ref()
                        .map(|a| (a.line, a.side == DiffSide::Right)),
                    t.comments[0].created_at,
                )
            };
            key(a).cmp(&key(b))
        });
        threads
    }

    /// Each thread with what `statuses` say about it, found by its first
    /// comment's id; a thread no status names stays [`Resolution::Unknown`].
    /// When a thread's first comment is missing here (deleted, or past the
    /// last page), each reply starts a thread of its own: one the host names
    /// by its surviving first comment gets the status, the rest don't.
    pub fn mark(threads: &mut [ReviewThread], statuses: &[ThreadStatus]) {
        let by_first: HashMap<u64, &ThreadStatus> = statuses
            .iter()
            .map(|status| (status.first_comment, status))
            .collect();
        for thread in threads {
            let found = thread.comments.first().and_then(|c| by_first.get(&c.id));
            if let Some(status) = found {
                thread.resolution = status.resolution.clone();
                thread.outdated = Some(status.outdated);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: u32) -> Timestamp {
        format!("2026-12-01T10:{minute:02}:00Z").parse().unwrap()
    }

    fn review(author: &str, state: ReviewState, minute: u32) -> Review {
        Review {
            author: author.into(),
            association: Association::Collaborator,
            state,
            body: String::new(),
            submitted_at: (state != ReviewState::Pending).then(|| at(minute)),
            commit: None,
        }
    }

    fn summary(verdicts: &[ReviewerVerdict]) -> Vec<(&str, Verdict)> {
        verdicts
            .iter()
            .map(|v| (v.reviewer.as_str(), v.verdict))
            .collect()
    }

    #[test]
    fn the_latest_deciding_review_wins_and_comments_dont_undo_it() {
        use ReviewState::*;
        let reviews = [
            review("ana", Approved, 1),
            review("ana", ChangesRequested, 2),
            review("bo", ChangesRequested, 3),
            review("bo", Commented, 4),
            review("cy", Commented, 5),
            review("di", ChangesRequested, 6),
            review("di", Approved, 7),
        ];
        assert_eq!(
            summary(&verdicts(&reviews, "author")),
            [
                ("di", Verdict::Approved),
                ("cy", Verdict::Commented),
                ("bo", Verdict::ChangesRequested),
                ("ana", Verdict::ChangesRequested),
            ]
        );
        // `at` is the reviewer's latest review, comments included.
        assert_eq!(verdicts(&reviews, "author")[2].at, at(4));
    }

    #[test]
    fn dismissed_reviews_pending_drafts_and_the_author_are_handled() {
        use ReviewState::*;
        let reviews = [
            review("ana", Approved, 1),
            review("ana", Dismissed, 2),
            review("bo", Pending, 0),
            review("author", Commented, 3),
            review("cy", Commented, 4),
            review("cy", Pending, 0),
        ];
        assert_eq!(
            summary(&verdicts(&reviews, "author")),
            [("cy", Verdict::Commented), ("ana", Verdict::Dismissed)]
        );
    }

    #[test]
    fn deleted_accounts_are_left_out_not_merged() {
        use ReviewState::*;
        // Two different deleted reviewers would otherwise become one "ghost".
        let reviews = [
            review(DELETED_ACCOUNT, Approved, 1),
            review(DELETED_ACCOUNT, ChangesRequested, 2),
            review("ana", Approved, 3),
        ];
        assert_eq!(
            summary(&verdicts(&reviews, "author")),
            [("ana", Verdict::Approved)]
        );
    }

    #[test]
    fn verdicts_say_who_the_reviewer_is() {
        use ReviewState::*;
        let outsider = Review {
            association: Association::Unaffiliated,
            ..review("mallory", Approved, 1)
        };
        let joined = Review {
            association: Association::Member,
            ..review("ana", Commented, 3)
        };
        let reviews = [outsider, review("ana", Approved, 2), joined];
        let verdicts = verdicts(&reviews, "author");
        let who: Vec<_> = verdicts
            .iter()
            .map(|v| {
                (
                    v.reviewer.as_str(),
                    v.verdict,
                    v.association.may_have_write_access(),
                )
            })
            .collect();
        // Both "approved", but only ana's can count. Her latest review says
        // she is now a member.
        assert_eq!(
            who,
            [
                ("ana", Verdict::Approved, true),
                ("mallory", Verdict::Approved, false)
            ]
        );
        assert_eq!(verdicts[0].association, Association::Member);
    }

    #[test]
    fn reviews_out_of_order_are_sorted_by_time() {
        use ReviewState::*;
        let reviews = [
            review("ana", Approved, 9),
            review("ana", ChangesRequested, 1),
        ];
        assert_eq!(
            summary(&verdicts(&reviews, "author")),
            [("ana", Verdict::Approved)]
        );
    }

    fn comment(id: u64, reply_to: Option<u64>, line: Option<u32>, minute: u32) -> ReviewComment {
        ReviewComment {
            id,
            in_reply_to: reply_to,
            author: format!("user{id}"),
            association: Association::Unaffiliated,
            body: format!("comment {id}"),
            created_at: at(minute),
            path: "src/a.rs".into(),
            anchor: line.map(|line| LineAnchor {
                path: "src/a.rs".into(),
                line,
                side: DiffSide::Right,
            }),
            whole_file: None,
        }
    }

    #[test]
    fn a_thread_is_on_the_whole_file_as_its_first_comment_says() {
        let on_file = |id, reply_to, whole_file| ReviewComment {
            whole_file,
            ..comment(id, reply_to, None, id as u32)
        };
        let threads = ReviewThread::group(vec![
            on_file(1, None, Some(true)),
            on_file(2, Some(1), Some(false)),
            on_file(3, None, None),
        ]);
        let whole: Vec<(Vec<u64>, Option<bool>)> = threads
            .iter()
            .map(|t| (t.comments.iter().map(|c| c.id).collect(), t.whole_file))
            .collect();
        assert_eq!(whole, [(vec![1, 2], Some(true)), (vec![3], None)]);
    }

    fn ids(threads: &[ReviewThread]) -> Vec<Vec<u64>> {
        threads
            .iter()
            .map(|t| t.comments.iter().map(|c| c.id).collect())
            .collect()
    }

    #[test]
    fn replies_join_their_thread_in_time_order() {
        let comments = vec![
            comment(3, Some(1), Some(20), 5),
            comment(1, None, Some(20), 1),
            comment(2, None, Some(7), 2),
            comment(4, Some(1), Some(20), 3),
        ];
        let threads = ReviewThread::group(comments);
        assert_eq!(ids(&threads), [vec![2], vec![1, 4, 3]]);
        assert_eq!(threads[1].anchor.as_ref().unwrap().line, 20);
    }

    #[test]
    fn threads_not_on_a_line_come_last_in_their_file() {
        let in_file = |id: u64, path: &str, line: Option<u32>, minute: u32| ReviewComment {
            path: path.into(),
            anchor: line.map(|line| LineAnchor {
                path: path.into(),
                line,
                side: DiffSide::Right,
            }),
            ..comment(id, None, None, minute)
        };
        let threads = ReviewThread::group(vec![
            in_file(1, "b.rs", None, 1),
            in_file(2, "a.rs", None, 5),
            in_file(3, "b.rs", Some(9), 2),
            in_file(4, "a.rs", Some(3), 3),
            in_file(5, "a.rs", None, 4),
        ]);
        assert_eq!(ids(&threads), [vec![4], vec![5], vec![2], vec![3], vec![1]]);
        assert_eq!(threads[1].path, "a.rs", "kept without a line");
    }

    #[test]
    fn outdated_threads_come_last() {
        let threads = ReviewThread::group(vec![
            comment(1, None, None, 1),
            comment(2, None, Some(3), 2),
        ]);
        assert_eq!(ids(&threads), [vec![2], vec![1]]);
        assert!(!threads[1].is_on_a_line());
    }

    #[test]
    fn orphans_and_reply_loops_become_threads_of_their_own() {
        // 5 answers a missing comment; 6 and 7 point at each other.
        let comments = vec![
            comment(5, Some(99), Some(1), 1),
            comment(6, Some(7), Some(2), 2),
            comment(7, Some(6), Some(3), 3),
        ];
        assert_eq!(
            ids(&ReviewThread::group(comments)),
            [vec![5], vec![6], vec![7]]
        );
    }

    fn status(first_comment: u64, resolution: Resolution, outdated: bool) -> ThreadStatus {
        ThreadStatus {
            first_comment,
            resolution,
            outdated,
        }
    }

    #[test]
    fn threads_get_the_hosts_word_on_them() {
        let mut threads = ReviewThread::group(vec![
            comment(1, None, Some(1), 1),
            comment(2, Some(1), Some(1), 2),
            comment(3, None, None, 3),
            comment(4, None, Some(9), 4),
            // 6 answers a missing comment: a thread of its own.
            comment(6, Some(5), Some(2), 5),
        ]);
        let resolved = Resolution::Resolved { by: "mona".into() };
        ReviewThread::mark(
            &mut threads,
            &[
                status(1, resolved.clone(), false),
                status(3, Resolution::Open, true),
                status(5, Resolution::Open, false),
                status(99, Resolution::Open, false),
            ],
        );
        let marks: Vec<(Vec<u64>, Resolution, Option<bool>)> = threads
            .iter()
            .map(|t| {
                let ids = t.comments.iter().map(|c| c.id).collect();
                (ids, t.resolution.clone(), t.outdated)
            })
            .collect();
        assert_eq!(
            marks,
            [
                (vec![1, 2], resolved, Some(false)),
                (vec![6], Resolution::Unknown, None),
                (vec![4], Resolution::Unknown, None),
                (vec![3], Resolution::Open, Some(true)),
            ]
        );
    }

    #[test]
    fn a_reply_to_a_reply_is_not_followed() {
        // GitHub always points at the first comment; anything else stands alone.
        let comments = vec![
            comment(1, None, Some(1), 1),
            comment(2, Some(1), Some(1), 2),
            comment(3, Some(2), Some(1), 3),
        ];
        assert_eq!(ids(&ReviewThread::group(comments)), [vec![1, 2], vec![3]]);
    }
}

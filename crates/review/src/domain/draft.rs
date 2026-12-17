//! A review being written: inline comments that haven't been sent.

use revu_kernel::{CommitSha, LineAnchor, PullRequestRef};

use super::submission::{ReviewError, ReviewSubmission, Verdict};
use super::text::CommentText;

/// Identifies a draft comment within its draft, to edit or delete it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DraftId(u64);

/// An inline comment not sent yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftComment {
    pub id: DraftId,
    /// The line it's on, as the diff of [`ReviewDraft::commit`] shows it.
    pub anchor: LineAnchor,
    pub body: CommentText,
}

/// One pull request's review while it's written: its inline comments, in
/// the order they were added, and the commit they were written against.
///
/// Comments are placed by line on that commit's diff, so the review is
/// sent for that commit even if newer ones arrive meanwhile (see
/// [`Self::is_behind`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewDraft {
    pull_request: PullRequestRef,
    commit: CommitSha,
    comments: Vec<DraftComment>,
    next_id: u64,
}

impl ReviewDraft {
    /// An empty draft for `pull_request`, written against `commit` (its
    /// head when the review starts).
    pub fn new(pull_request: PullRequestRef, commit: CommitSha) -> Self {
        Self {
            pull_request,
            commit,
            comments: Vec::new(),
            next_id: 0,
        }
    }

    pub fn pull_request(&self) -> &PullRequestRef {
        &self.pull_request
    }

    pub fn commit(&self) -> &CommitSha {
        &self.commit
    }

    /// Whether the pull request has moved on since the draft was started:
    /// its head is no longer the commit the comments were written against.
    pub fn is_behind(&self, head: &CommitSha) -> bool {
        &self.commit != head
    }

    pub fn comments(&self) -> &[DraftComment] {
        &self.comments
    }

    /// The comments on one file, in the order they were added.
    pub fn comments_in<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a DraftComment> {
        self.comments.iter().filter(move |c| c.anchor.path == path)
    }

    pub fn is_empty(&self) -> bool {
        self.comments.is_empty()
    }

    /// Add a comment on `anchor`. A line can have several.
    pub fn add(&mut self, anchor: LineAnchor, body: CommentText) -> DraftId {
        let id = DraftId(self.next_id);
        self.next_id += 1;
        self.comments.push(DraftComment { id, anchor, body });
        id
    }

    /// Replace a comment's text, keeping its place. `false` if there is no
    /// such comment.
    pub fn edit(&mut self, id: DraftId, body: CommentText) -> bool {
        match self.comments.iter_mut().find(|c| c.id == id) {
            Some(comment) => {
                comment.body = body;
                true
            }
            None => false,
        }
    }

    /// Delete a comment. `false` if there is no such comment.
    pub fn remove(&mut self, id: DraftId) -> bool {
        let before = self.comments.len();
        self.comments.retain(|c| c.id != id);
        self.comments.len() < before
    }

    /// The review to send, if it meets GitHub's rules:
    /// - requesting changes needs a body that says which;
    /// - a comment-only review needs a body or at least one inline comment;
    /// - an approval may be bare.
    ///
    /// The draft is kept as it is: if sending fails, nothing is lost.
    pub fn prepare(
        &self,
        verdict: Verdict,
        body: Option<CommentText>,
    ) -> Result<ReviewSubmission, ReviewError> {
        match (verdict, &body) {
            (Verdict::RequestChanges, None) => return Err(ReviewError::ChangesNeedAnExplanation),
            (Verdict::Comment, None) if self.is_empty() => return Err(ReviewError::NothingToSay),
            _ => {}
        }
        Ok(ReviewSubmission::new(
            self.pull_request.clone(),
            self.commit.clone(),
            verdict,
            body,
            self.comments
                .iter()
                .map(|c| (c.anchor.clone(), c.body.clone()))
                .collect(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use revu_kernel::DiffSide;

    use super::*;

    fn draft() -> ReviewDraft {
        ReviewDraft::new(
            PullRequestRef::new("acme/api".parse().unwrap(), 7).unwrap(),
            CommitSha::new("abc1234").unwrap(),
        )
    }

    fn on(path: &str, line: u32) -> LineAnchor {
        LineAnchor {
            path: path.into(),
            line,
            side: DiffSide::Right,
        }
    }

    fn text(s: &str) -> CommentText {
        CommentText::parse(s).unwrap()
    }

    #[test]
    fn comments_keep_their_order_and_files() {
        let mut draft = draft();
        draft.add(on("src/a.rs", 3), text("first"));
        draft.add(on("src/b.rs", 1), text("second"));
        draft.add(on("src/a.rs", 3), text("third, same line"));
        let in_a: Vec<&str> = draft
            .comments_in("src/a.rs")
            .map(|c| c.body.as_str())
            .collect();
        assert_eq!(in_a, ["first", "third, same line"]);
        assert_eq!(draft.comments().len(), 3);
    }

    #[test]
    fn comments_can_be_edited_and_removed_by_id() {
        let mut draft = draft();
        let first = draft.add(on("a.rs", 1), text("tpyo"));
        let second = draft.add(on("a.rs", 2), text("keep"));
        assert!(draft.edit(first, text("typo")));
        assert_eq!(draft.comments()[0].body.as_str(), "typo");
        assert!(draft.remove(first));
        assert!(!draft.remove(first), "already gone");
        assert!(!draft.edit(first, text("x")));
        assert_eq!(draft.comments()[0].id, second);
        // Ids aren't reused after a removal.
        let third = draft.add(on("a.rs", 3), text("new"));
        assert_ne!(third, first);
    }

    #[test]
    fn a_draft_knows_when_the_pull_request_moved_on() {
        let draft = draft();
        assert!(!draft.is_behind(&CommitSha::new("abc1234").unwrap()));
        assert!(draft.is_behind(&CommitSha::new("def5678").unwrap()));
    }

    #[test]
    fn requesting_changes_needs_an_explanation() {
        let mut draft = draft();
        draft.add(on("a.rs", 1), text("this breaks"));
        assert_eq!(
            draft.prepare(Verdict::RequestChanges, None),
            Err(ReviewError::ChangesNeedAnExplanation)
        );
        assert!(
            draft
                .prepare(Verdict::RequestChanges, Some(text("see inline")))
                .is_ok()
        );
    }

    #[test]
    fn a_comment_review_needs_something_to_say() {
        let mut draft = draft();
        assert_eq!(
            draft.prepare(Verdict::Comment, None),
            Err(ReviewError::NothingToSay)
        );
        assert!(
            draft
                .prepare(Verdict::Comment, Some(text("overall fine")))
                .is_ok()
        );
        draft.add(on("a.rs", 1), text("nit"));
        assert!(draft.prepare(Verdict::Comment, None).is_ok());
    }

    #[test]
    fn an_approval_may_be_bare() {
        assert!(draft().prepare(Verdict::Approve, None).is_ok());
    }

    #[test]
    fn the_submission_carries_the_draft_and_the_draft_stays() {
        let mut draft = draft();
        draft.add(on("src/a.rs", 3), text("one"));
        draft.add(on("src/b.rs", 9), text("two"));
        let review = draft.prepare(Verdict::Comment, Some(text("body"))).unwrap();
        assert_eq!(review.pull_request(), draft.pull_request());
        assert_eq!(review.commit().as_str(), "abc1234");
        assert_eq!(review.verdict(), Verdict::Comment);
        assert_eq!(review.body().map(CommentText::as_str), Some("body"));
        let sent: Vec<(String, u32, &str)> = review
            .comments()
            .iter()
            .map(|(anchor, body)| (anchor.path.clone(), anchor.line, body.as_str()))
            .collect();
        assert_eq!(
            sent,
            [("src/a.rs".into(), 3, "one"), ("src/b.rs".into(), 9, "two")]
        );
        assert_eq!(draft.comments().len(), 2, "kept in case sending fails");
    }
}

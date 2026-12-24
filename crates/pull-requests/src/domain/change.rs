//! Changing a pull request's draft state: who may, and what is sent.

use revu_kernel::PullRequestRef;

use super::PullRequestState;

/// Where a pull request was picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picked {
    /// On the *My repos* tab.
    MyRepos,
    Elsewhere,
}

/// What GitHub says about a pull request, read before a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeOptions {
    pub id: PullRequestRef,
    /// GitHub's own id for it: what a change names.
    pub node_id: String,
    pub title: String,
    pub state: PullRequestState,
    pub is_draft: bool,
    pub authored_by_me: bool,
}

/// Why revu won't change a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("it is already merged")]
    Merged,
    #[error("it is already closed")]
    Closed,
    #[error("it isn't yours, and it wasn't picked on the My repos tab")]
    NotYours,
}

/// A draft-state change revu agreed to send. Built only by
/// [`ChangeOptions::toggle_draft`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftChange {
    id: PullRequestRef,
    node_id: String,
    to_draft: bool,
}

impl DraftChange {
    /// The pull request to change.
    pub fn pull_request(&self) -> &PullRequestRef {
        &self.id
    }

    /// GitHub's id of the pull request.
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    /// Whether it becomes a draft; `false` marks it ready for review.
    pub fn to_draft(&self) -> bool {
        self.to_draft
    }
}

impl ChangeOptions {
    /// The change to the other draft state, if I may make it.
    pub fn toggle_draft(&self, picked: Picked) -> Result<DraftChange, Refusal> {
        match self.state {
            PullRequestState::Merged => return Err(Refusal::Merged),
            PullRequestState::Closed => return Err(Refusal::Closed),
            PullRequestState::Open => {}
        }
        if !self.authored_by_me && picked != Picked::MyRepos {
            return Err(Refusal::NotYours);
        }
        Ok(DraftChange {
            id: self.id.clone(),
            node_id: self.node_id.clone(),
            to_draft: !self.is_draft,
        })
    }
}

/// Why a change didn't go through.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChangeError {
    #[error("not authorized: {0}")]
    Unauthorized(String),
    #[error("not found, or your token can't change it: {0}")]
    NotFound(String),
    #[error("GitHub refused: {0}")]
    Refused(String),
    #[error("rate limited; nothing was changed, try again in a few minutes")]
    RateLimited,
    #[error(
        "no clear answer from GitHub ({0}); it may have gone through, so look before trying again"
    )]
    Unknown(String),
    #[error("{0}")]
    Failed(String),
}

impl ChangeError {
    /// Whether it may have gone through after all.
    pub fn may_have_changed(&self) -> bool {
        matches!(self, Self::Unknown(_))
    }
}

#[cfg(test)]
mod tests {
    use revu_kernel::PullRequestRef;

    use super::*;

    fn options() -> ChangeOptions {
        ChangeOptions {
            id: PullRequestRef::new("o/r".parse().unwrap(), 7).unwrap(),
            node_id: "PR_kwDO7".into(),
            title: "PR 7".into(),
            state: PullRequestState::Open,
            is_draft: true,
            authored_by_me: true,
        }
    }

    #[test]
    fn a_merged_or_closed_pull_request_is_refused_first() {
        let mut merged = options();
        merged.state = PullRequestState::Merged;
        merged.authored_by_me = false;
        assert_eq!(merged.toggle_draft(Picked::Elsewhere), Err(Refusal::Merged));
        let mut closed = options();
        closed.state = PullRequestState::Closed;
        assert_eq!(closed.toggle_draft(Picked::Elsewhere), Err(Refusal::Closed));
    }

    #[test]
    fn someone_elses_pull_request_is_refused_unless_picked_on_my_repos() {
        let mut theirs = options();
        theirs.authored_by_me = false;
        assert_eq!(
            theirs.toggle_draft(Picked::Elsewhere),
            Err(Refusal::NotYours)
        );
        assert!(theirs.toggle_draft(Picked::MyRepos).is_ok());
    }

    #[test]
    fn my_own_pull_request_is_allowed_from_anywhere() {
        assert!(options().toggle_draft(Picked::Elsewhere).is_ok());
    }

    #[test]
    fn toggling_asks_for_the_other_draft_state() {
        let mut draft = options();
        let change = draft.toggle_draft(Picked::Elsewhere).unwrap();
        assert!(!change.to_draft(), "a draft becomes ready for review");
        assert_eq!(change.node_id(), "PR_kwDO7");
        assert_eq!(change.pull_request(), &draft.id);

        draft.is_draft = false;
        assert!(draft.toggle_draft(Picked::Elsewhere).unwrap().to_draft());
    }

    #[test]
    fn only_a_change_without_a_clear_answer_may_have_changed() {
        assert!(ChangeError::Unknown("timeout".into()).may_have_changed());
        assert!(!ChangeError::Refused("no".into()).may_have_changed());
        assert!(!ChangeError::RateLimited.may_have_changed());
    }
}

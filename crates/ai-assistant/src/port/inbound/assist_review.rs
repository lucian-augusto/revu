use tokio::sync::mpsc;

use crate::domain::{AgentEvent, Ask, AssistError, ReviewContext, SessionId};

/// Ask the assistant about a pull request.
pub trait AssistReview: Send + Sync {
    /// Start a turn. Its events arrive on the receiver, in order, the last
    /// being `Finished` or `Failed`; dropping the receiver stops the turn.
    /// With `resume`, a question or [`Ask::Continue`] continues that
    /// session, which already has the pull request; a full review brings it
    /// again.
    fn ask(
        &self,
        context: &ReviewContext,
        ask: &Ask,
        resume: Option<SessionId>,
    ) -> Result<mpsc::Receiver<AgentEvent>, AssistError>;

    /// Close a session the reviewer is done with: what was kept of it, on
    /// disk included, goes once no turn in it runs.
    fn close(&self, session: &SessionId);
}

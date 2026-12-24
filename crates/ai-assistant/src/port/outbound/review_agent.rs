use tokio::sync::mpsc;

use crate::domain::{AgentEvent, AgentTurn, AssistError, SessionId};

/// An AI agent that runs one turn. The adapter, not the prompt, is what
/// keeps it from doing harm (ARCHITECTURE §7.1): no commands, no network
/// tools, nothing read outside its working directory, no credentials in
/// its environment, and limits on time, tool uses and spending.
pub trait ReviewAgent: Send + Sync {
    /// Start the agent and return its events. A new session gets a fresh
    /// working directory; a turn that resumes one runs in that session's.
    /// The turn's files are written there first (see [`Prompt::files`]).
    /// Dropping the receiver stops it.
    ///
    /// [`Prompt::files`]: crate::domain::Prompt::files
    fn run(&self, turn: AgentTurn) -> Result<mpsc::Receiver<AgentEvent>, AssistError>;

    /// Forget a session: its working directory and anything the agent kept
    /// of the conversation go, once no turn in it runs. Unknown sessions
    /// are ignored.
    fn close(&self, session: &SessionId);
}

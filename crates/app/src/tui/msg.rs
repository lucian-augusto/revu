use crossterm::event::KeyEvent;
use revu_ai_assistant::domain::{AgentEvent, Ask, ReviewContext, SessionId};
use revu_kernel::{LineAnchor, PullRequestRef, WebUrl};
use revu_pull_requests::domain::{
    InboxFilter, InboxPage, InboxSort, PullRequest, RequiredCiReport,
};
use revu_review::domain::{CommentText, PostError, ReviewSubmission, Seen, Verdict};

/// Something that happened: input, time passing, or the result of an effect.
#[derive(Debug)]
pub enum Msg {
    Key(KeyEvent),
    /// Text pasted into the terminal (bracketed paste): text, never keys.
    Paste(String),
    Tick,
    InboxLoaded {
        filter: InboxFilter,
        result: Result<InboxPage, String>,
    },
    /// The required checks of a tab's pull requests, read after the list.
    RequiredCiLoaded {
        filter: InboxFilter,
        report: RequiredCiReport,
    },
    PullRequestLoaded {
        id: PullRequestRef,
        result: Result<Box<PullRequest>, String>,
    },
    CommentPosted {
        id: PullRequestRef,
        result: Result<(), PostError>,
    },
    ReplyPosted {
        id: PullRequestRef,
        result: Result<(), PostError>,
    },
    ReviewSubmitted {
        id: PullRequestRef,
        verdict: Verdict,
        /// The inline comments it carried.
        comments: Vec<(LineAnchor, CommentText)>,
        result: Result<(), PostError>,
    },
    /// The PR list's sort was saved as the default: the file written, or
    /// why it wasn't.
    SortSaved(Result<String, String>),
    EffectFailed(String),
    /// The reminder [`Effect::CatchUpList`] asked for.
    CatchUpList {
        round: u64,
    },
    /// An event of the assistant's `turn` on a pull request, in order. A
    /// turn that can't start says so as a `Failed` event.
    Assistant {
        id: PullRequestRef,
        turn: u64,
        event: AgentEvent,
    },
    /// The turn's events stopped: after its last event, or without one.
    AssistantEnded {
        id: PullRequestRef,
        turn: u64,
    },
}

/// Something `update` wants done. Performed by the effect runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    LoadInbox(InboxFilter),
    /// After a post: send [`Msg::CatchUpList`] back once GitHub's search
    /// has had time to catch up (`inbox::CATCH_UP`).
    CatchUpList {
        round: u64,
    },
    /// Read the required checks of a tab's pull requests, once it's shown.
    LoadRequiredCi {
        filter: InboxFilter,
        pull_requests: Vec<PullRequestRef>,
    },
    LoadPullRequest(PullRequestRef),
    OpenUrl(WebUrl),
    /// Save the PR list's sort as the default, in the config file.
    SaveSort(InboxSort),
    /// Post a comment on the pull request's conversation, once.
    PostComment {
        id: PullRequestRef,
        body: CommentText,
        /// After a look found nothing: look again before posting.
        recheck: Option<Seen>,
    },
    /// Post a reply in an inline thread, once.
    PostReply {
        id: PullRequestRef,
        /// The thread's first comment.
        thread: u64,
        body: CommentText,
        /// After a look found nothing: look again before posting.
        recheck: Option<Seen>,
    },
    /// Start a turn of the assistant on a pull request, numbered `turn`
    /// for its events.
    Ask {
        id: PullRequestRef,
        turn: u64,
        context: Box<ReviewContext>,
        ask: Ask,
        resume: Option<SessionId>,
    },
    /// Stop the pull request's running turn: `claude` is killed.
    StopAsk {
        id: PullRequestRef,
    },
    /// The reviewer is done with a conversation: what was kept of it goes.
    CloseConversation(SessionId),
    /// Send a review, once.
    SubmitReview {
        review: ReviewSubmission,
        /// After a look found nothing: look again before sending.
        recheck: Option<Seen>,
    },
}

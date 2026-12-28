//! The state every screen shares, and which screen is shown.

use std::collections::HashMap;

use revu_kernel::{PullRequestRef, WebUrl};
use revu_pull_requests::domain::{InboxFilter, InboxSort};
use revu_review::domain::ReviewDraft;

use super::assistant::Conversation;
use super::inbox::Inbox;
use super::msg::Effect;
use super::pull_request::PullRequestScreen;
use super::view::markdown;
use crate::config::CostCap;

/// The whole UI state.
#[derive(Debug)]
pub struct App {
    pub screen: Screen,
    /// Kept while a pull request is open, so going back is instant.
    pub inbox: Inbox,
    pub show_help: bool,
    pub status: Option<Status>,
    pub spinner: usize,
    pub should_quit: bool,
    /// Draft comments, per pull request: kept while revu runs, so leaving a
    /// pull request keeps them. Never empty: a draft goes with its last
    /// comment.
    pub drafts: HashMap<PullRequestRef, ReviewDraft>,
    /// The AI assistant's conversations, per pull request: kept while revu
    /// runs, so leaving a pull request keeps its conversation, and a turn
    /// goes on while another pull request is shown.
    pub conversations: HashMap<PullRequestRef, Conversation>,
    /// A question before losing or stopping something: the same key
    /// again goes ahead, any other key takes it back.
    pub armed: Option<Confirm>,
    /// The assistant's spending cap per turn, as the config sets it.
    pub cost_cap: CostCap,
    /// Other people's Markdown, rendered or as written (`M`): one switch
    /// for the Summary and the Files tab, kept while revu runs.
    pub markdown: markdown::View,
}

/// What a key asked to confirm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    /// Ctrl+C: quit.
    Quit,
    /// q or Esc on the list: quit.
    QuitFromList,
    /// q or Esc: leave the pull request.
    Leave,
    /// Esc on the *Assistant* tab while it works: stop the turn.
    StopTurn,
    /// N on the *Assistant* tab: start a new conversation.
    NewConversation,
    /// d: delete the draft on the cursor's line.
    DeleteDraft,
    /// D: delete every draft of the pull request.
    DeleteAllDrafts,
}

impl App {
    /// The app with the filters everyone has.
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_filters(InboxFilter::ALL.to_vec())
    }

    /// The app with one inbox tab per filter, in this order; it opens on
    /// the first.
    pub fn with_filters(filters: Vec<InboxFilter>) -> Self {
        Self {
            screen: Screen::Inbox,
            inbox: Inbox::new(filters),
            show_help: false,
            status: None,
            spinner: 0,
            should_quit: false,
            drafts: HashMap::new(),
            conversations: HashMap::new(),
            armed: None,
            cost_cap: CostCap::DEFAULT,
            markdown: markdown::View::Rendered,
        }
    }

    /// The PR list sorted by `sort` until the user picks another.
    pub fn with_sort(mut self, sort: InboxSort) -> Self {
        self.inbox.sort = sort;
        self
    }

    /// The assistant's cap per turn, to say it on screen.
    pub fn with_cost_cap(mut self, cost_cap: CostCap) -> Self {
        self.cost_cap = cost_cap;
        self
    }

    /// Effects to run at startup.
    pub fn start(&mut self) -> Vec<Effect> {
        self.inbox.activate(0)
    }

    /// Whether leaving the pull request would lose a comment being
    /// written, shown or kept. Drafts stay: they belong to the app.
    pub fn has_kept_comment(&self) -> bool {
        matches!(&self.screen, Screen::PullRequest(screen)
            if [&screen.compose, &screen.draft_window, &screen.review, &screen.reply]
                .into_iter()
                .flatten()
                .any(super::compose::Compose::keeps))
    }

    /// Draft comments on every pull request.
    pub fn draft_count(&self) -> usize {
        self.drafts.values().map(|d| d.comments().len()).sum()
    }

    /// What quitting now would lose, as the start of a sentence; `None`
    /// when nothing would be.
    pub fn unsent(&self) -> Option<String> {
        let comment = self.has_kept_comment();
        let unsent = match (comment, self.draft_count()) {
            (false, 0) => None,
            (true, 0) => Some("Your comment isn't posted".to_owned()),
            (false, 1) => Some("Your draft comment isn't sent".to_owned()),
            (false, n) => Some(format!("Your {n} draft comments aren't sent")),
            (true, 1) => Some("Your comment and 1 draft comment aren't sent".to_owned()),
            (true, n) => Some(format!("Your comment and {n} draft comments aren't sent")),
        };
        // A turn stopped now is lost, and what it cost with it.
        match (unsent, super::assistant::working(self)) {
            (unsent, 0) => unsent,
            (None, 1) => Some("The assistant is still working".to_owned()),
            (None, n) => Some(format!(
                "The assistant is still working on {n} pull requests"
            )),
            (Some(unsent), _) => Some(format!("{unsent}, and the assistant is still working")),
        }
    }

    /// Show a pull request that was named rather than picked from the
    /// inbox. Its title is unknown until it loads.
    pub fn open(&mut self, id: PullRequestRef, url: WebUrl) -> Vec<Effect> {
        let (screen, effect) = PullRequestScreen::new(id, url, String::new());
        self.screen = Screen::PullRequest(Box::new(screen));
        vec![effect]
    }
}

/// What fills the screen.
#[derive(Debug)]
pub enum Screen {
    Inbox,
    PullRequest(Box<PullRequestScreen>),
}

/// A one-line message in the status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub text: String,
    pub is_error: bool,
}

impl Status {
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadState {
    NotLoaded,
    Loading,
    Loaded,
    Failed(String),
}

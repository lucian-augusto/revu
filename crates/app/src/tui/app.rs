//! The state every screen shares, and which screen is shown.

use std::collections::HashMap;

use revu_kernel::{PullRequestRef, WebUrl};
use revu_pull_requests::domain::{InboxFilter, InboxSort, Picked};
use revu_review::domain::ReviewDraft;

use super::change::ChangeBox;
use super::inbox::Inbox;
use super::msg::Effect;
use super::pull_request::PullRequestScreen;

/// The whole UI state.
#[derive(Debug)]
pub struct App {
    pub screen: Screen,
    /// Kept while a pull request is open, so going back is instant.
    pub inbox: Inbox,
    pub show_help: bool,
    /// The box to mark a pull request ready or a draft, while it's open. It
    /// takes every key.
    pub change: Option<ChangeBox>,
    pub status: Option<Status>,
    pub spinner: usize,
    pub should_quit: bool,
    /// Draft comments, per pull request: kept while revu runs, so leaving a
    /// pull request keeps them. Never empty: a draft goes with its last
    /// comment.
    pub drafts: HashMap<PullRequestRef, ReviewDraft>,
    /// A question about losing an unsent comment or a draft: the same key
    /// again goes ahead, any other key takes it back.
    pub armed: Option<Confirm>,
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
            change: None,
            status: None,
            spinner: 0,
            should_quit: false,
            drafts: HashMap::new(),
            armed: None,
        }
    }

    /// The PR list sorted by `sort` until the user picks another.
    pub fn with_sort(mut self, sort: InboxSort) -> Self {
        self.inbox.sort = sort;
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
        Some(match (comment, self.draft_count()) {
            (false, 0) => return None,
            (true, 0) => "Your comment isn't posted".to_owned(),
            (false, 1) => "Your draft comment isn't sent".to_owned(),
            (false, n) => format!("Your {n} draft comments aren't sent"),
            (true, 1) => "Your comment and 1 draft comment aren't sent".to_owned(),
            (true, n) => format!("Your comment and {n} draft comments aren't sent"),
        })
    }

    /// Show a pull request that was named rather than picked from the
    /// inbox. Its title is unknown until it loads.
    pub fn open(&mut self, id: PullRequestRef, url: WebUrl) -> Vec<Effect> {
        let (screen, effect) = PullRequestScreen::new(id, url, String::new(), Picked::Elsewhere);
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

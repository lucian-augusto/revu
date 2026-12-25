//! An opened pull request: its header, tabs, and what each tab shows.

pub mod drafts;
mod files;
pub mod reply;
pub mod review;
mod summary;
mod summary_search;
mod update;
mod view;

use std::cell::{Cell, RefCell};

use revu_kernel::{PullRequestRef, WebUrl};
use revu_pull_requests::domain::{ChangedFile, PullRequest, PullRequestSummary};

use super::app::LoadState;
use super::assistant::AssistantTab;
use super::compose::Compose;
use super::msg::Effect;
use files::FilesTab;
use summary::SummaryCache;
use summary_search::SummarySearch;

pub(crate) use files::on_search_key as on_files_search_key;
pub(crate) use summary_search::on_key as on_summary_search_key;
pub(crate) use update::on_key;
pub use view::{
    ASSISTANT_HELP, ASSISTANT_HINTS, ASSISTANT_LINE_TYPING_HINTS, ASSISTANT_TYPING_HINTS,
    FILES_HELP, FILES_HINTS, SEARCH_TYPING_HINTS, SUMMARY_HELP, SUMMARY_HINTS, draw,
};

/// One pull request, opened from the inbox or the command line.
#[derive(Debug)]
pub struct PullRequestScreen {
    pub id: PullRequestRef,
    pub url: WebUrl,
    /// The title from the inbox, shown until the pull request loads; empty
    /// when it wasn't opened from there.
    pub title: String,
    /// The last load; kept while a reload is in flight.
    pub pull_request: Option<Box<PullRequest>>,
    pub load: LoadState,
    pub tab: PullRequestTab,
    pub files: FilesTab,
    /// First row shown.
    pub scroll: usize,
    /// How far the content can scroll, set by the view each time it draws:
    /// only the view knows how lines wrap at the current width.
    pub max_scroll: Cell<usize>,
    /// Rows the Summary has on screen, set by the view each time it draws.
    pub summary_height: Cell<usize>,
    /// The view's laid-out Summary, kept between draws; cleared when a new
    /// load arrives.
    pub summary: RefCell<Option<SummaryCache>>,
    /// `/` on the Summary: text to find in it, until it's cleared.
    pub summary_search: Option<SummarySearch>,
    /// The comment on the conversation being written, open or kept (see
    /// [`Compose::open`]). Open, it takes every key until it closes.
    pub compose: Option<Compose>,
    /// The window writing a draft on a line, while it's open. It takes
    /// every key until it closes.
    pub draft_window: Option<Compose>,
    /// The review's summary being written, open or kept, like `compose`.
    pub review: Option<Compose>,
    /// A reply in an inline thread, open or kept, like `compose`.
    pub reply: Option<Compose>,
    /// The *Assistant* tab's question line and scroll. The conversation
    /// itself is the app's, so it outlives the screen.
    pub assistant: AssistantTab,
}

impl PullRequestScreen {
    /// Open the pull request behind an inbox row and start loading it.
    pub fn open(summary: &PullRequestSummary) -> (Self, Effect) {
        Self::new(
            summary.id.clone(),
            summary.url.clone(),
            summary.title.clone(),
        )
    }

    pub(crate) fn new(id: PullRequestRef, url: WebUrl, title: String) -> (Self, Effect) {
        let screen = Self {
            id,
            url,
            title,
            pull_request: None,
            load: LoadState::Loading,
            tab: PullRequestTab::Summary,
            files: FilesTab::default(),
            scroll: 0,
            max_scroll: Cell::new(0),
            summary_height: Cell::new(0),
            summary: RefCell::new(None),
            summary_search: None,
            compose: None,
            draft_window: None,
            review: None,
            reply: None,
            assistant: AssistantTab::default(),
        };
        let effect = Effect::LoadPullRequest(screen.id.clone());
        (screen, effect)
    }

    /// The window that takes the keys, if one is open.
    pub fn open_window(&self) -> Option<&Compose> {
        self.draft_window
            .as_ref()
            .or(self.compose.as_ref().filter(|c| c.open))
            .or(self.review.as_ref().filter(|c| c.open))
            .or(self.reply.as_ref().filter(|c| c.open))
    }

    pub fn open_window_mut(&mut self) -> Option<&mut Compose> {
        if self.draft_window.is_some() {
            return self.draft_window.as_mut();
        }
        if self.compose.as_ref().is_some_and(|c| c.open) {
            return self.compose.as_mut();
        }
        if self.review.as_ref().is_some_and(|c| c.open) {
            return self.review.as_mut();
        }
        self.reply.as_mut().filter(|c| c.open)
    }

    pub fn reload(&mut self) -> Vec<Effect> {
        if self.load == LoadState::Loading {
            return Vec::new();
        }
        self.load = LoadState::Loading;
        vec![Effect::LoadPullRequest(self.id.clone())]
    }

    /// Take a load's result. A failed reload keeps what is shown and
    /// returns the error, for the status bar.
    pub fn receive(&mut self, result: Result<Box<PullRequest>, String>) -> Option<String> {
        match result {
            Ok(pull_request) => {
                let shown = self.selected_file().map(|f| f.path.clone());
                self.pull_request = Some(pull_request);
                *self.summary.get_mut() = None;
                self.forget_summary_row();
                *self.files.layout.get_mut() = None;
                // A refresh can change the files: stay on the same file if
                // it is still there, otherwise within the list, at its top.
                let files = self.changed_files();
                match shown.and_then(|path| files.iter().position(|f| f.path == path)) {
                    Some(index) => self.files.selected = index,
                    None => {
                        self.files.selected =
                            self.files.selected.min(files.len().saturating_sub(1));
                        self.files.cursor = 0;
                    }
                }
                self.files.cursor = self.files.cursor.min(self.diff_rows().saturating_sub(1));
                // A search finds what the new diff has.
                self.forget_searched_lines();
                self.find_again();
                self.load = LoadState::Loaded;
                None
            }
            Err(error) => {
                self.load = LoadState::Failed(error.clone());
                self.pull_request.is_some().then_some(error)
            }
        }
    }

    pub fn scroll_by(&mut self, delta: isize) {
        self.scroll = self
            .scroll
            .saturating_add_signed(delta)
            .min(self.max_scroll.get());
    }

    pub fn scroll_to_end(&mut self) {
        self.scroll = self.max_scroll.get();
    }

    pub fn changed_files(&self) -> &[ChangedFile] {
        self.pull_request.as_ref().map_or(&[], |pr| &pr.files)
    }

    pub fn selected_file(&self) -> Option<&ChangedFile> {
        self.changed_files().get(self.files.selected)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestTab {
    Summary,
    Files,
    Assistant,
}

//! The Files tab: its state, and how the cursor and the view move.

mod search;
mod update;
mod view;

use std::cell::{Cell, RefCell};

use revu_kernel::{DiffSide, LineAnchor};
use revu_pull_requests::domain::{DiffLine, FileDiff, LineKind, Patch};

use super::PullRequestScreen;

pub use search::DiffSearch;
pub(crate) use search::on_key as on_search_key;
pub(super) use update::on_key;
use view::DiffLayout;
pub(super) use view::diff_lines;
pub(super) use view::draw;

/// The Files tab: a file list and the selected file's diff.
#[derive(Debug)]
pub struct FilesTab {
    pub selected: usize,
    /// The diff row under the cursor.
    pub cursor: usize,
    pub show_list: bool,
    pub show_comments: bool,
    /// The view's laid-out diff, kept between draws.
    pub layout: RefCell<Option<DiffLayout>>,
    /// First diff row shown, moved by the view to keep the cursor in sight.
    pub top: Cell<usize>,
    /// The keys placed the view (a page scroll, or rows the cursor can't
    /// stop on, such as a tall comment): the view stays at `top` instead of
    /// following the cursor, until the cursor moves on its own again.
    pub free: bool,
    /// Rows the diff has on screen, set by the view each time it draws.
    pub height: Cell<usize>,
    /// First file shown in the list, moved by the view to keep the
    /// selection in sight.
    pub list_top: Cell<usize>,
    /// `/`: text to find in the diff, until it's cleared.
    pub search: Option<DiffSearch>,
}

impl Default for FilesTab {
    fn default() -> Self {
        Self {
            selected: 0,
            cursor: 0,
            show_list: true,
            show_comments: true,
            layout: RefCell::new(None),
            top: Cell::new(0),
            free: false,
            height: Cell::new(0),
            list_top: Cell::new(0),
            search: None,
        }
    }
}

impl PullRequestScreen {
    /// Rows in the selected file's diff: each hunk's header, then its lines.
    pub fn diff_rows(&self) -> usize {
        match self.selected_file().map(|f| &f.diff) {
            Some(FileDiff::Parsed(patch)) => patch.hunks.iter().map(|h| 1 + h.lines.len()).sum(),
            _ => 0,
        }
    }

    /// Show file `index`, from its first line.
    pub fn select_file(&mut self, index: usize) {
        let last = self.changed_files().len().saturating_sub(1);
        let index = index.min(last);
        if index != self.files.selected {
            self.files.selected = index;
            self.files.cursor = 0;
            self.files.top.set(0);
        }
    }

    pub fn next_file(&mut self) {
        self.select_file(self.files.selected.saturating_add(1));
    }

    pub fn previous_file(&mut self) {
        self.select_file(self.files.selected.saturating_sub(1));
    }

    pub fn move_cursor(&mut self, delta: isize) {
        let last = self.diff_rows().saturating_sub(1);
        self.files.cursor = self.files.cursor.saturating_add_signed(delta).min(last);
    }

    /// One line down (`j`). If a block taller than the screen (a long
    /// comment) sits before the next line, scroll through it first, a page
    /// at a time, so every row of it is drawn on the way.
    pub fn line_down(&mut self) {
        let Some((rows, next)) =
            self.with_layout(|layout, cursor| (layout.rows(), layout.row_of(cursor + 1)))
        else {
            return self.move_cursor(1);
        };
        let (top, height) = (self.files.top.get(), self.files.height.get());
        // Following the cursor to the next line would put the view at
        // `next + 1 - height`; rows between the screen and there would be
        // jumped over. Past the last line, what is left are its comments.
        let skipped = match next {
            Some(next) => (next + 1)
                .saturating_sub(height)
                .saturating_sub(top + height),
            None => rows.saturating_sub(top + height),
        };
        if skipped > 0 {
            self.files.top.set(top + skipped.min(self.page_rows()));
            self.files.free = true;
        } else {
            self.move_cursor(1);
            self.files.free = false;
        }
    }

    /// One line up (`k`), the same way.
    pub fn line_up(&mut self) {
        let Some(previous) =
            self.with_layout(|layout, cursor| cursor.checked_sub(1).map(|p| layout.row_of(p)))
        else {
            return self.move_cursor(-1);
        };
        let (top, height) = (self.files.top.get(), self.files.height.get());
        let skipped = match previous {
            Some(Some(previous)) => top.saturating_sub(previous + height),
            // On the first line: whatever is above it.
            _ => top,
        };
        if skipped > 0 {
            self.files.top.set(top - skipped.min(self.page_rows()));
            self.files.free = true;
        } else {
            self.move_cursor(-1);
            self.files.free = false;
        }
    }

    /// Scroll the view `rows` down (negative: up), then keep the cursor on
    /// screen: on the first line in view going down, the last going up. In
    /// a comment taller than the screen no line is in view, and the cursor
    /// stays. Paging by rows, not lines, so comments between lines are
    /// drawn rather than jumped over.
    pub fn scroll(&mut self, rows: isize) {
        let height = self.files.height.get();
        let moved = self.with_layout(|layout, cursor| {
            let last_top = layout.rows().saturating_sub(height);
            let top = self
                .files
                .top
                .get()
                .saturating_add_signed(rows)
                .min(last_top);
            let row = layout.row_of(cursor).unwrap_or(0);
            let cursor = if row < top {
                layout
                    .first_line_from(top)
                    .filter(|&l| layout.row_of(l) < Some(top + height))
            } else if row >= top + height {
                layout
                    .last_line_before(top + height)
                    .filter(|&l| layout.row_of(l) >= Some(top))
            } else {
                None
            };
            (top, cursor)
        });
        match moved {
            Some((top, cursor)) => {
                self.files.top.set(top);
                if let Some(cursor) = cursor {
                    self.files.cursor = cursor;
                }
                self.files.free = true;
            }
            None => self.move_cursor(rows),
        }
    }

    /// Ask the view's layout of the selected file, if it has one for it:
    /// where each line was drawn. `None` before the first draw.
    fn with_layout<T>(&self, ask: impl FnOnce(&DiffLayout, usize) -> T) -> Option<T> {
        let layout = self.files.layout.borrow();
        let layout = layout
            .as_ref()
            .filter(|l| l.file() == self.files.selected)?;
        Some(ask(layout, self.files.cursor))
    }

    /// A screen less one row: what a page scroll moves, so each page
    /// overlaps the last by a row.
    pub fn page_rows(&self) -> usize {
        self.files.height.get().saturating_sub(1).max(1)
    }

    pub fn cursor_to_end(&mut self) {
        self.files.cursor = self.diff_rows().saturating_sub(1);
    }

    /// The line under the cursor, as GitHub places a comment on it: an
    /// added or unchanged line on the new side, a removed one on the old.
    /// `Err` says why there is none to comment on.
    pub fn cursor_anchor(&self) -> Result<LineAnchor, &'static str> {
        match self.cursor_line() {
            Ok((path, lines, at)) => Ok(anchor(path, &lines[at])),
            Err(NoLine::File) => Err("There is no file to comment on."),
            Err(NoLine::Diff) => {
                Err("This file has no diff to comment on here: o opens it on GitHub.")
            }
            Err(NoLine::Header) => Err("Move to a line to comment on it: this is a hunk's header."),
        }
    }

    /// The line under the cursor and the diff around it, for a question
    /// about it: where it is, the hunk's lines before it, the line, and
    /// the hunk's lines after it, each with its sign (`+`, `-`, ` `). `Err`
    /// says why there is none to ask about.
    pub fn cursor_excerpt(&self) -> Result<Excerpt, &'static str> {
        match self.cursor_line() {
            Ok((path, lines, at)) => Ok(Excerpt {
                anchor: anchor(path, &lines[at]),
                before: lines[..at].iter().map(signed).collect(),
                line: signed(&lines[at]),
                after: lines[at + 1..].iter().map(signed).collect(),
            }),
            Err(NoLine::File) => Err("There is no file to ask about."),
            Err(NoLine::Diff) => {
                Err("This file has no diff to ask about here: o opens it on GitHub.")
            }
            Err(NoLine::Header) => Err("Move to a line to ask about it: this is a hunk's header."),
        }
    }

    /// The selected file's path, the lines of the hunk under the cursor,
    /// and which of them the cursor is on.
    fn cursor_line(&self) -> Result<(&str, &[DiffLine], usize), NoLine> {
        let file = self.selected_file().ok_or(NoLine::File)?;
        let FileDiff::Parsed(patch) = &file.diff else {
            return Err(NoLine::Diff);
        };
        let mut index = self.files.cursor;
        for hunk in &patch.hunks {
            if index == 0 {
                return Err(NoLine::Header);
            }
            index -= 1;
            if index < hunk.lines.len() {
                return Ok((&file.path, &hunk.lines, index));
            }
            index -= hunk.lines.len();
        }
        Err(NoLine::Header)
    }

    /// Half the diff's height, at least one row, for Ctrl+d / Ctrl+u.
    pub fn half_page(&self) -> isize {
        isize::try_from(self.files.height.get() / 2)
            .unwrap_or(1)
            .max(1)
    }
}

/// The line under the cursor and the diff around it: see
/// [`PullRequestScreen::cursor_excerpt`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Excerpt {
    pub anchor: LineAnchor,
    pub before: Vec<String>,
    pub line: String,
    pub after: Vec<String>,
}

/// Why there is no line under the cursor.
enum NoLine {
    File,
    Diff,
    Header,
}

/// Where `line` of `path` is, as GitHub places a comment on it: an added
/// or unchanged line on the new side, a removed one on the old.
fn anchor(path: &str, line: &DiffLine) -> LineAnchor {
    let (side, line) = match line.kind {
        LineKind::Added { new } | LineKind::Context { new, .. } => (DiffSide::Right, new),
        LineKind::Removed { old } => (DiffSide::Left, old),
    };
    LineAnchor {
        path: path.to_owned(),
        line,
        side,
    }
}

/// A diff line as the diff shows it, its sign first.
fn signed(line: &DiffLine) -> String {
    let sign = match line.kind {
        LineKind::Added { .. } => '+',
        LineKind::Removed { .. } => '-',
        LineKind::Context { .. } => ' ',
    };
    format!("{sign}{}", line.text)
}

/// The line at cursor `index`, which counts each hunk's header and lines
/// as [`PullRequestScreen::diff_rows`] does; `None` on a header.
pub(super) fn line_at(patch: &Patch, index: usize) -> Option<&DiffLine> {
    let mut index = index;
    for hunk in &patch.hunks {
        if index == 0 {
            return None;
        }
        index -= 1;
        if let Some(line) = hunk.lines.get(index) {
            return Some(line);
        }
        index -= hunk.lines.len();
    }
    None
}

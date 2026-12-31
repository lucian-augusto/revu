//! The Files tab: the changed files on the left, the selected file's diff on
//! the right. Paths, hunk headers and diff lines are written by the PR's
//! author, so all of it goes through `plain`. Diff lines are cut at the edge,
//! never wrapped: every row starts with revu's own line numbers.
//!
//! A PR can list 3,000 files and a diff can have 20,000 lines, so each draw
//! builds only the rows that fit.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use revu_pull_requests::domain::{
    ChangedFile, DiffLine, FileDiff, FileStatus, Gap, Hunk, LineKind, MAX_PULL_REQUEST_PATCH_BYTES,
    MAX_PULL_REQUEST_PATCH_LINES, Patch, PullRequest, Resolution, ReviewThread,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use revu_kernel::{CommitSha, DiffSide, LineAnchor};
use revu_review::domain::{DraftComment, ReviewDraft};

use super::{FilesTab, line_at};
use crate::tui::pull_request::PullRequestScreen;
use crate::tui::pull_request::summary::association;
use crate::tui::search::{self, Needle, marked};
use crate::tui::view::format::{self, plain, plain_start, quote, thousands, wrap};
use crate::tui::view::{ACCENT, markdown};

const CURSOR: Style = Style::new().bg(Color::DarkGray);

/// Notes for the outermost panel: the list, or the diff when the list is
/// hidden.
#[derive(Debug, Default)]
struct Notes {
    /// "⠋ refreshing" while a reload is in flight.
    refreshing: Option<String>,
    /// Files GitHub has that this list doesn't.
    gap: Option<String>,
}

pub fn draw(
    frame: &mut Frame,
    area: Rect,
    screen: &PullRequestScreen,
    pr: &PullRequest,
    refreshing: Option<String>,
    draft: Option<&ReviewDraft>,
    view: markdown::View,
) {
    let files = &screen.files;
    // The search line, under the tab while a search is on.
    let area = match &files.search {
        Some(diff_search) => {
            let [area, line] =
                Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(area);
            let note = diff_search.note((files.selected, files.cursor));
            search::draw_line(
                frame,
                line,
                &diff_search.search,
                "find in the diff, every file",
                &note,
            );
            area
        }
        None => area,
    };
    let notes = Notes {
        refreshing,
        gap: files_gap(pr.incomplete.files),
    };
    let Some(file) = pr.files.get(files.selected) else {
        let mut block = Block::bordered().border_style(Style::new().dark_gray());
        if let Some(refreshing) = &notes.refreshing {
            block = block.title(format!(" {refreshing} "));
        }
        let mut lines = vec![Line::from(" No files changed.").dark_gray()];
        if let Some(draft) = draft {
            let orphans: Vec<_> = draft.comments().iter().collect();
            let width = usize::from(area.width.saturating_sub(2));
            lines.push(Line::default());
            lines.extend(orphan_rows(&orphans, draft.commit(), width));
        }
        let empty = Paragraph::new(lines).block(with_notes(block, &notes));
        frame.render_widget(empty, area);
        return;
    };
    if files.show_list {
        let width = (area.width * 3 / 10).clamp(24, 48).min(area.width / 2);
        let [list, diff] =
            Layout::horizontal([Constraint::Length(width), Constraint::Min(1)]).areas(area);
        draw_list(frame, list, files, pr, &notes);
        let reader = Reader { draft, view };
        draw_diff(frame, diff, files, file, pr, reader, &Notes::default());
    } else {
        draw_diff(frame, area, files, file, pr, Reader { draft, view }, &notes);
    }
}

/// Short enough for the list's border: a cut or skipped file must not go
/// unnoticed on the tab where people read code.
fn files_gap(gap: Gap) -> Option<String> {
    match (gap.cut, gap.skipped) {
        (false, 0) => None,
        (true, 0) => Some(" ⚠ more files on GitHub ".to_owned()),
        (false, n) => Some(format!(" ⚠ {n} unreadable, see GitHub ")),
        (true, n) => Some(format!(" ⚠ more on GitHub, {n} unreadable ")),
    }
}

fn with_notes(block: Block<'static>, notes: &Notes) -> Block<'static> {
    match &notes.gap {
        Some(gap) => block.title_bottom(Line::from(gap.clone()).yellow()),
        None => block,
    }
}

fn draw_list(frame: &mut Frame, area: Rect, files: &FilesTab, pr: &PullRequest, notes: &Notes) {
    let mut title = format!(" Files {} ", pr.files.len());
    if let Some(refreshing) = &notes.refreshing {
        title.push_str(&format!("{refreshing} "));
    }
    let block = with_notes(
        Block::bordered()
            .title(title)
            .border_style(Style::new().dark_gray()),
        notes,
    );
    let inner = block.inner(area);
    let height = usize::from(inner.height);
    let top = follow(files.list_top.get(), files.selected, height);
    files.list_top.set(top);

    let width = usize::from(inner.width);
    let rows: Vec<Line> = pr
        .files
        .iter()
        .enumerate()
        .skip(top)
        .take(height)
        .map(|(index, file)| {
            let line = list_row(file, width);
            if index == files.selected {
                line.patch_style(CURSOR.add_modifier(Modifier::BOLD))
            } else {
                line
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(rows).block(block), area);
}

/// `M src/limits.rs   +96 −4`. A long path loses its start, not its name.
fn list_row(file: &ChangedFile, width: usize) -> Line<'static> {
    let (letter, color) = status(file.status);
    let mut counts = vec![];
    if file.additions > 0 {
        counts.push(Span::raw(format!("+{}", file.additions)).green());
    }
    if file.deletions > 0 {
        if !counts.is_empty() {
            counts.push(Span::raw(" "));
        }
        counts.push(Span::raw(format!("−{}", file.deletions)).red());
    }
    let counts_width: usize = counts.iter().map(|s| s.width()).sum();
    let room = width.saturating_sub(3 + counts_width + 1);
    let path = keep_end(&plain(&file.path), room);
    let pad = room.saturating_sub(path.width());
    let mut spans = vec![
        Span::raw(" "),
        Span::raw(letter).fg(color).bold(),
        Span::raw(" "),
        Span::raw(path),
        Span::raw(" ".repeat(pad + 1)),
    ];
    spans.extend(counts);
    Line::from(spans)
}

fn status(status: FileStatus) -> (&'static str, Color) {
    match status {
        FileStatus::Added => ("A", Color::Green),
        FileStatus::Modified => ("M", Color::Yellow),
        FileStatus::Removed => ("D", Color::Red),
        FileStatus::Renamed => ("R", Color::Cyan),
        FileStatus::Copied => ("C", Color::Cyan),
        // Only the mode or type changed, as in git's `T`.
        FileStatus::Changed => ("T", Color::DarkGray),
    }
}

/// The end of `text` in at most `room` columns, with `…` for what was cut.
fn keep_end(text: &str, room: usize) -> String {
    if text.width() <= room {
        return text.to_owned();
    }
    let mut kept = Vec::new();
    let mut used = 1; // the ellipsis
    for c in text.chars().rev() {
        let w = c.width().unwrap_or(0);
        if used + w > room {
            break;
        }
        used += w;
        kept.push(c);
    }
    let tail: String = kept.into_iter().rev().collect();
    if room == 0 {
        String::new()
    } else {
        format!("…{tail}")
    }
}

/// What's the reader's own: their draft, and how they view other people's
/// Markdown.
#[derive(Debug, Clone, Copy)]
struct Reader<'a> {
    draft: Option<&'a ReviewDraft>,
    view: markdown::View,
}

fn draw_diff(
    frame: &mut Frame,
    area: Rect,
    files: &FilesTab,
    file: &ChangedFile,
    pr: &PullRequest,
    reader: Reader<'_>,
    notes: &Notes,
) {
    let Reader { draft, view } = reader;
    let files_count = pr.files.len();
    let mut title = vec![Span::raw(" "), Span::raw(plain(&file.path)).bold()];
    if let Some(previous) = &file.previous_path {
        title.push(Span::raw(format!(" (was {})", plain(previous))).dark_gray());
    }
    title.push(Span::raw(" "));
    let mut position = match &notes.refreshing {
        Some(refreshing) => format!(" {refreshing} · file {}/{files_count}", files.selected + 1),
        None => format!(" file {}/{files_count}", files.selected + 1),
    };
    let block = with_notes(
        Block::bordered().border_style(Style::new().dark_gray()),
        notes,
    );
    let inner = block.inner(area);
    let height = usize::from(inner.height);
    files.height.set(height);

    let mut cache = files.layout.borrow_mut();
    let key = (files.selected, inner.width, files.show_comments, view);
    if cache.as_ref().is_none_or(|layout| layout.key != key) {
        let threads: Vec<&ReviewThread> = pr.threads_in(&file.path).collect();
        let listed: HashSet<&str> = pr.files.iter().map(|f| f.path.as_str()).collect();
        let drafts = Drafts {
            comments: draft.map_or(Vec::new(), |d| d.comments_in(&file.path).collect()),
            orphans: draft.map_or(Vec::new(), |d| {
                d.comments()
                    .iter()
                    .filter(|c| !listed.contains(c.anchor.path.as_str()))
                    .collect()
            }),
            commit: draft.map(ReviewDraft::commit),
            behind: draft
                .filter(|d| d.is_behind(&pr.details.head_sha))
                .map(ReviewDraft::commit),
        };
        *cache = Some(DiffLayout::new(
            key,
            file,
            &threads,
            &drafts,
            Timestamp::now(),
        ));
    }
    let Some(layout) = cache.as_ref() else {
        return;
    };

    let total = layout.rows.len();
    let cursor_row = layout.selectable.get(files.cursor).copied();
    let top = match cursor_row {
        // Scrolled through a tall comment: stay where the keys put it.
        Some(_) if files.free => files.top.get().min(total.saturating_sub(height)),
        // The first line shows what comes before it too, if it fits.
        Some(row) if files.cursor == 0 && row < height => 0,
        Some(row) => {
            let top = follow(files.top.get(), row, height);
            if files.cursor + 1 == layout.selectable.len() {
                // On the last line, show the comments under it as well.
                top.max(row.min(total.saturating_sub(height)))
            } else {
                top
            }
        }
        None => 0,
    };
    files.top.set(top);
    if let FileDiff::Parsed(patch) = &file.diff
        && let Some(line) = line_at(patch, files.cursor)
    {
        match (line.new_line(), line.old_line()) {
            (Some(new), _) => position.push_str(&format!(" · line {new}")),
            (None, Some(old)) => position.push_str(&format!(" · old line {old}")),
            (None, None) => {}
        }
    }
    if !files.show_comments && layout.threads > 0 {
        position.push_str(&format!(
            " · {} hidden (h)",
            count(layout.threads, "thread", "threads")
        ));
    }
    if view == markdown::View::Raw && files.show_comments && layout.threads > 0 {
        position.push_str(" · raw Markdown (M)");
    }
    let block = block
        .title(Line::from(title))
        .title(Line::from(format!("{position} ").dark_gray()).right_aligned());

    let needle = files.search.as_ref().and_then(|s| s.search.needle());
    let rows: Vec<Line> = layout.rows[top..total.min(top + height)]
        .iter()
        .enumerate()
        .map(|(offset, row)| {
            let line = layout.line(row, file, needle.as_ref());
            if Some(top + offset) == cursor_row {
                line.patch_style(CURSOR)
            } else {
                line
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(rows).block(block), area);
}

/// One row of the diff panel.
#[derive(Debug)]
enum DiffRow {
    /// A hunk's header, by index, with the start of its section cleaned.
    Header(usize, Box<str>),
    /// A line, by hunk and line index, with the start of its text cleaned:
    /// once here, as far as the screen reaches, not on every draw.
    Line(usize, usize, Box<str>),
    /// Anything else: a message, or a comment's header or text.
    Text(Line<'static>),
}

/// Your drafts on the selected file.
struct Drafts<'a> {
    comments: Vec<&'a DraftComment>,
    /// Drafts on files no longer in the list (deleted, renamed, or past
    /// GitHub's cap, after newer commits): shown on every file, so none is
    /// out of sight.
    orphans: Vec<&'a DraftComment>,
    /// The commit every draft of the pull request is on.
    commit: Option<&'a CommitSha>,
    /// The commit they were written on, when the pull request has moved on
    /// since: their lines may have moved, so they're listed, not placed.
    behind: Option<&'a CommitSha>,
}

/// The selected file's diff with its comments, laid out for one width.
/// Kept between draws, built again when the file, the width, the comment
/// toggle or the Markdown view change, a draft is saved, or a refresh
/// arrives.
#[derive(Debug)]
pub struct DiffLayout {
    key: (usize, u16, bool, markdown::View),
    rows: Vec<DiffRow>,
    /// The row of each hunk header and line, in order: where the cursor can be.
    selectable: Vec<usize>,
    /// Threads on this file, shown or not.
    threads: usize,
    digits: usize,
}

impl DiffLayout {
    fn new(
        key: (usize, u16, bool, markdown::View),
        file: &ChangedFile,
        threads: &[&ReviewThread],
        drafts: &Drafts<'_>,
        now: Timestamp,
    ) -> Self {
        let (_, width, show_comments, _) = key;
        let width = usize::from(width);
        let patch = match &file.diff {
            FileDiff::Parsed(patch) => Some(patch),
            _ => None,
        };
        let digits = patch.map_or(3, number_width);
        let mut layout = Self {
            key,
            rows: Vec::new(),
            selectable: Vec::new(),
            threads: threads.len(),
            digits,
        };

        // Threads under the line they are on; the rest at the top.
        let mut placed: HashMap<(DiffSide, u32), Vec<&ReviewThread>> = HashMap::new();
        let lines = diff_lines(file);
        // Your drafts under their line too, shown even when others'
        // comments are hidden; on an older commit, listed first.
        let mut drafts_placed: HashMap<(DiffSide, u32), Vec<&DraftComment>> = HashMap::new();
        let mut drafts_elsewhere = Vec::new();
        for &draft in &drafts.comments {
            let key = (draft.anchor.side, draft.anchor.line);
            if drafts.behind.is_none() && lines.contains(&key) {
                drafts_placed.entry(key).or_default().push(draft);
            } else {
                drafts_elsewhere.push(draft);
            }
        }
        if let Some(commit) = drafts.commit
            && !drafts.orphans.is_empty()
        {
            let rows = orphan_rows(&drafts.orphans, commit, width);
            layout.rows.extend(rows.into_iter().map(DiffRow::Text));
            layout.rows.push(DiffRow::Text(Line::default()));
        }
        let mut elsewhere = Vec::new();
        for &thread in threads {
            match &thread.anchor {
                Some(a) if lines.contains(&(a.side, a.line)) => {
                    placed.entry((a.side, a.line)).or_default().push(thread);
                }
                _ => elsewhere.push(thread),
            }
        }

        let Some(patch) = patch else {
            for row in wrap(&no_diff(&file.diff), width.saturating_sub(1).max(1)) {
                layout
                    .rows
                    .push(DiffRow::Text(Line::from(format!(" {row}")).yellow()));
            }
            layout.rows.push(DiffRow::Text(
                Line::from(" Press o to see it on GitHub.").dark_gray(),
            ));
            layout.drafts_elsewhere(&drafts_elsewhere, drafts.behind, width);
            if show_comments && !elsewhere.is_empty() {
                layout.rows.push(DiffRow::Text(Line::default()));
                layout.comments(&elsewhere, "  ", width, now);
            }
            return layout;
        };

        layout.drafts_elsewhere(&drafts_elsewhere, drafts.behind, width);
        if show_comments && !elsewhere.is_empty() {
            layout.rows.push(DiffRow::Text(
                Line::from(format!(
                    " {} not on a line (outdated, or on the whole file); R replies:",
                    count(elsewhere.len(), "thread", "threads")
                ))
                .fg(ACCENT),
            ));
            layout.comments(&elsewhere, "  ", width, now);
            layout.rows.push(DiffRow::Text(Line::default()));
        }
        let indent = " ".repeat(2 * digits + 4);
        // No text can show past the panel's width.
        let columns = usize::from(key.1);
        for (h, hunk) in patch.hunks.iter().enumerate() {
            layout.selectable.push(layout.rows.len());
            layout.rows.push(DiffRow::Header(
                h,
                plain_start(&hunk.section, columns).into(),
            ));
            for (l, line) in hunk.lines.iter().enumerate() {
                layout.selectable.push(layout.rows.len());
                layout
                    .rows
                    .push(DiffRow::Line(h, l, plain_start(&line.text, columns).into()));
                for key in sides(line) {
                    if show_comments && let Some(threads) = placed.remove(&key) {
                        layout.comments(&threads, &indent, width, now);
                    }
                    if let Some(drafts) = drafts_placed.remove(&key) {
                        layout.drafts(&drafts, &indent, width, false);
                    }
                }
            }
        }
        if layout.rows.is_empty() {
            layout.rows.push(DiffRow::Text(
                Line::from(" No changes to show in this diff.").dark_gray(),
            ));
        }
        layout
    }

    /// Each comment: a header of revu's (author, relation, age), cut at the
    /// edge, then its text, rendered or as written, with the gutter on every
    /// row.
    fn comments(&mut self, threads: &[&ReviewThread], indent: &str, width: usize, now: Timestamp) {
        for thread in threads {
            for (i, comment) in thread.comments.iter().enumerate() {
                let reply = if i == 0 { "" } else { "↳ " };
                let mut header = vec![
                    Span::raw(format!("{indent}{reply}")).dark_gray(),
                    Span::raw(plain(&comment.author)).bold(),
                    Span::raw(format!(" ({})", association(comment.association))).dark_gray(),
                    Span::raw(format!(" · {} ago", format::age(comment.created_at, now)))
                        .dark_gray(),
                ];
                let marks = if i == 0 {
                    thread_marks(thread)
                } else {
                    Vec::new()
                };
                let fits = Line::from(header.clone()).width()
                    + marks.iter().map(|m| 3 + m.width()).sum::<usize>()
                    <= width;
                if fits {
                    for mark in marks {
                        header.push(Span::raw(" · ").dark_gray());
                        header.push(mark);
                    }
                    self.rows.push(DiffRow::Text(Line::from(header)));
                } else {
                    self.rows.push(DiffRow::Text(Line::from(header)));
                    self.rows
                        .extend(mark_rows(marks, indent, width).map(DiffRow::Text));
                }
                for block in markdown::blocks(&comment.body, self.key.3) {
                    self.rows.extend(
                        markdown::rows(indent, &block, width)
                            .into_iter()
                            .map(DiffRow::Text),
                    );
                }
            }
        }
    }

    /// Drafts that can't sit under their line, before the diff.
    fn drafts_elsewhere(
        &mut self,
        drafts: &[&DraftComment],
        behind: Option<&CommitSha>,
        width: usize,
    ) {
        if drafts.is_empty() {
            return;
        }
        let what = count(drafts.len(), "draft", "drafts");
        let note = match behind {
            Some(commit) => format!(
                " Your {what}, written on commit {}: newer commits came since, so they \
                 aren't placed on this diff. They're kept, and go with your review on that \
                 commit; D deletes them.",
                commit.short()
            ),
            None => format!(" Your {what}, not on a line of this diff:"),
        };
        for row in wrap(&note, width.saturating_sub(1).max(1)) {
            self.rows.push(DiffRow::Text(Line::from(row).yellow()));
        }
        self.drafts(drafts, "  ", width, true);
        self.rows.push(DiffRow::Text(Line::default()));
    }

    fn drafts(&mut self, drafts: &[&DraftComment], indent: &str, width: usize, with_line: bool) {
        for draft in drafts {
            let label = if with_line {
                line_label(&draft.anchor)
            } else {
                String::new()
            };
            let rows = draft_rows(draft, &label, indent, width);
            self.rows.extend(rows.into_iter().map(DiffRow::Text));
        }
    }

    /// The file this layout is for, by index.
    pub fn file(&self) -> usize {
        self.key.0
    }

    /// Rows in the layout, comments included.
    pub fn rows(&self) -> usize {
        self.rows.len()
    }

    /// The row cursor position `line` was drawn on.
    pub fn row_of(&self, line: usize) -> Option<usize> {
        self.selectable.get(line).copied()
    }

    /// The first cursor position on `row` or below.
    pub fn first_line_from(&self, row: usize) -> Option<usize> {
        let index = self.selectable.partition_point(|&r| r < row);
        (index < self.selectable.len()).then_some(index)
    }

    /// The last cursor position above `row`.
    pub fn last_line_before(&self, row: usize) -> Option<usize> {
        self.selectable.partition_point(|&r| r < row).checked_sub(1)
    }

    fn line(&self, row: &DiffRow, file: &ChangedFile, needle: Option<&Needle>) -> Line<'static> {
        let FileDiff::Parsed(patch) = &file.diff else {
            return match row {
                DiffRow::Text(line) => line.clone(),
                _ => Line::default(),
            };
        };
        match row {
            DiffRow::Header(h, section) => header_row(&patch.hunks[*h], section, self.digits),
            DiffRow::Line(h, l, text) => {
                line_row(&patch.hunks[*h].lines[*l], text, self.digits, needle)
            }
            DiffRow::Text(line) => line.clone(),
        }
    }
}

/// Every line the file's diff shows, by side: the threads and drafts on
/// one are drawn under it, the rest listed at the top. Empty without a diff.
pub(in crate::tui::pull_request) fn diff_lines(file: &ChangedFile) -> HashSet<(DiffSide, u32)> {
    match &file.diff {
        FileDiff::Parsed(patch) => patch
            .hunks
            .iter()
            .flat_map(|h| &h.lines)
            .flat_map(sides)
            .collect(),
        _ => HashSet::new(),
    }
}

/// Where comments on a line can sit: removed lines on the old side, added
/// on the new, unchanged lines on either.
fn sides(line: &DiffLine) -> Vec<(DiffSide, u32)> {
    match line.kind {
        LineKind::Context { old, new } => vec![(DiffSide::Right, new), (DiffSide::Left, old)],
        LineKind::Added { new } => vec![(DiffSide::Right, new)],
        LineKind::Removed { old } => vec![(DiffSide::Left, old)],
    }
}

/// A draft: a header of revu's, naming `place` if not empty, then its text
/// as it will be sent, hidden characters drawn as `⟨U+XXXX⟩`, as the editor
/// showed them.
fn draft_rows(draft: &DraftComment, place: &str, indent: &str, width: usize) -> Vec<Line<'static>> {
    let label = if place.is_empty() {
        "your draft · not sent yet".to_owned()
    } else {
        format!("your draft on {place} · not sent yet")
    };
    let mut rows = vec![Line::from(vec![
        Span::raw(indent.to_owned()),
        Span::raw(label).yellow().bold(),
    ])];
    let text = revu_editor::reveal(draft.body.as_str(), revu_kernel::text::is_hidden);
    for line in text.lines() {
        rows.extend(quote(indent, &line.replace('\t', "    "), width));
    }
    rows
}

/// Drafts on files the list no longer has, each with its path (cleaned:
/// it came from the pull request).
fn orphan_rows(drafts: &[&DraftComment], commit: &CommitSha, width: usize) -> Vec<Line<'static>> {
    let note = format!(
        " Your {} on files no longer in this list (deleted, renamed, or past GitHub's list), \
         written on commit {}. They're kept, and go with your review on that commit; D deletes \
         them.",
        count(drafts.len(), "draft", "drafts"),
        commit.short()
    );
    let mut rows: Vec<Line> = wrap(&note, width.saturating_sub(1).max(1))
        .into_iter()
        .map(|row| Line::from(row).yellow())
        .collect();
    for draft in drafts {
        let place = format!(
            "{} {}",
            plain(&draft.anchor.path),
            line_label(&draft.anchor)
        );
        rows.extend(draft_rows(draft, &place, "  ", width));
    }
    rows
}

/// What the host says about a thread, for its first comment's header:
/// off the diff's lines, whether it's outdated or on the whole file, each
/// only when the host says so (never guessed from the other); then
/// who resolved it (anyone who can push, the pull request's author too, so
/// it's shown, never hidden), or that it couldn't say. The resolver comes
/// last, so on a narrow pane only their name is cut.
fn thread_marks(thread: &ReviewThread) -> Vec<Span<'static>> {
    let mut marks = Vec::new();
    if thread.anchor.is_none() {
        if thread.outdated == Some(true) {
            marks.push(Span::raw("outdated").dark_gray());
        }
        if thread.whole_file == Some(true) {
            marks.push(Span::raw("on the whole file").dark_gray());
        }
    }
    match &thread.resolution {
        Resolution::Resolved { by } => {
            marks.push(Span::raw(format!("✓ resolved by {}", plain(by))).green());
        }
        Resolution::Unknown => marks.push(Span::raw("resolution unknown").dark_gray()),
        Resolution::Open => {}
    }
    marks
}

/// Marks that don't fit after their header, on rows of their own: a row
/// is cut at the edge, so a mark that doesn't fit on one starts the next,
/// and only a mark too wide for a row of its own (a long login) is cut.
fn mark_rows(
    marks: Vec<Span<'static>>,
    indent: &str,
    width: usize,
) -> impl Iterator<Item = Line<'static>> {
    let start = || vec![Span::raw(format!("{indent}  ")).dark_gray()];
    let mut rows = Vec::new();
    let mut row = start();
    for mark in marks {
        let used = Line::from(row.clone()).width();
        if row.len() > 1 && used + 3 + mark.width() > width {
            rows.push(Line::from(std::mem::replace(&mut row, start())));
        }
        if row.len() > 1 {
            row.push(Span::raw(" · ").dark_gray());
        }
        row.push(mark);
    }
    if row.len() > 1 {
        rows.push(Line::from(row));
    }
    rows.into_iter()
}

/// "line 12", or "old line 12" for a removed line.
fn line_label(anchor: &LineAnchor) -> String {
    match anchor.side {
        DiffSide::Right => format!("line {}", anchor.line),
        DiffSide::Left => format!("old line {}", anchor.line),
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Why there is no diff.
fn no_diff(diff: &FileDiff) -> String {
    match diff {
        FileDiff::Unavailable => {
            "GitHub sent no diff for this file: it is binary, or too large for the API.".to_owned()
        }
        FileDiff::NotLoaded => format!(
            "Not loaded: this pull request's diffs together pass revu's limit of {} lines or {} MiB.",
            thousands(MAX_PULL_REQUEST_PATCH_LINES),
            MAX_PULL_REQUEST_PATCH_BYTES / (1024 * 1024)
        ),
        // Our own message: the line number and the problem, no patch text.
        FileDiff::Unreadable(error) => format!("revu could not read this diff ({error})."),
        FileDiff::Parsed(_) => String::new(),
    }
}

/// The first row to show so that `cursor` is in sight, moving as little as
/// possible from `top`.
fn follow(top: usize, cursor: usize, height: usize) -> usize {
    if height == 0 || cursor < top {
        cursor
    } else if cursor >= top + height {
        cursor + 1 - height
    } else {
        top
    }
}

/// Columns for line numbers: enough for the largest one in the patch.
fn number_width(patch: &Patch) -> usize {
    let largest = patch
        .hunks
        .iter()
        .map(|h| {
            h.old_start
                .saturating_add(h.old_lines)
                .max(h.new_start.saturating_add(h.new_lines))
        })
        .max()
        .unwrap_or(0);
    largest.to_string().len().max(3)
}

// The rows below are drawn on every frame, from text the layout cleaned once.

fn header_row(hunk: &Hunk, section: &str, digits: usize) -> Line<'static> {
    let range = format!(
        "@@ -{},{} +{},{} @@",
        hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
    );
    Line::from(vec![
        Span::raw(" ".repeat(2 * digits + 4)),
        Span::raw(range).fg(ACCENT),
        Span::raw(format!(" {section}")).dark_gray(),
    ])
}

/// A diff line, with what a search found in it marked. The cursor's style
/// is the line's, under its spans' own, so marks show on the cursor's line
/// too.
fn line_row(line: &DiffLine, text: &str, digits: usize, needle: Option<&Needle>) -> Line<'static> {
    let number = |n: Option<u32>| n.map_or(" ".repeat(digits), |n| format!("{n:>digits$}"));
    let (sign, color) = match line.kind {
        LineKind::Context { .. } => (" ", Color::Reset),
        LineKind::Added { .. } => ("+", Color::Green),
        LineKind::Removed { .. } => ("-", Color::Red),
    };
    let mut spans = vec![
        Span::raw(format!(
            "{} {} ",
            number(line.old_line()),
            number(line.new_line())
        ))
        .dark_gray(),
        Span::raw(format!("{sign} ")).fg(color),
    ];
    spans.extend(marked(text.to_owned(), needle, Style::new().fg(color)).spans);
    if line.no_newline_at_end {
        spans.push(Span::raw(" ⊘ no newline at end of file").dark_gray());
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    use crate::tui::app::{App, Screen};
    use crate::tui::fixtures;
    use crate::tui::msg::Msg;
    use crate::tui::pull_request::{PullRequestScreen, PullRequestTab};
    use crate::tui::update::update;
    use crate::tui::view::draw;

    /// The app on PR #42's Files tab, loaded with `pr`.
    fn app_with(pr: revu_pull_requests::domain::PullRequest) -> App {
        let mut app = App::new();
        let (screen, _) = PullRequestScreen::open(&fixtures::summary(42));
        app.screen = Screen::PullRequest(Box::new(screen));
        update(
            &mut app,
            Msg::PullRequestLoaded {
                id: fixtures::id(42),
                result: Ok(Box::new(pr)),
            },
        );
        screen_mut(&mut app).tab = PullRequestTab::Files;
        app
    }

    fn screen_mut(app: &mut App) -> &mut PullRequestScreen {
        match &mut app.screen {
            Screen::PullRequest(screen) => screen,
            Screen::Inbox => unreachable!(),
        }
    }

    fn buffer(app: &App, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        terminal.backend().buffer().clone()
    }

    fn text(app: &App) -> String {
        let buffer = buffer(app, 110, 20);
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn assert_shows(app: &App, expected: &[&str]) {
        let shown = text(app);
        for text in expected {
            assert!(shown.contains(text), "missing {text:?} in:\n{shown}");
        }
    }

    #[test]
    fn shows_the_file_list_and_the_selected_diff() {
        let mut app = app_with(fixtures::with_files(42));
        screen_mut(&mut app).files.cursor = 2;
        assert_shows(
            &app,
            &[
                "1 Summary · 2 Files (3)",
                "┌ Files 3 ─",
                "│ M src/limits.rs          +3 −2│",
                "│ A logo.png ",
                "│ R src/new.rs ",
                "┌ src/limits.rs ─",
                "file 1/3 · old line 13 ┐",
                "@@ -12,3 +12,4 @@ impl Limiter {",
                "│ 12  12       pub fn check(&self) {",
                "│ 13     -         old();",
                "│     13 +         new();",
                "│ 41  42   c ⊘ no newline at end of file",
                "j/k line  n/p file  c draft",
            ],
        );
    }

    #[test]
    fn files_without_a_diff_say_why() {
        let mut app = app_with(fixtures::with_files(42));
        screen_mut(&mut app).select_file(1);
        assert_shows(
            &app,
            &["GitHub sent no diff for this file: it is binary, or too large for the API."],
        );
        screen_mut(&mut app).select_file(2);
        assert_shows(
            &app,
            &[
                "src/new.rs (was src/old.rs)",
                "file 3/3",
                "revu's limit of",
                "200,000 lines or 64 MiB.",
                "Press o to see it on GitHub.",
            ],
        );
    }

    #[test]
    fn f_gives_the_diff_the_whole_width() {
        let mut app = app_with(fixtures::with_files(42));
        screen_mut(&mut app).files.show_list = false;
        let shown = text(&app);
        assert!(!shown.contains("Files 3"), "{shown}");
        assert!(shown.contains("┌ src/limits.rs"), "{shown}");
    }

    #[test]
    fn the_view_follows_the_cursor_and_the_selection() {
        let mut pr = fixtures::with_files(42);
        let added: String = (1..=500).map(|n| format!("+line {n}\n")).collect();
        pr.files = (0..3_000)
            .map(|n| {
                fixtures::file(
                    &format!("dir/file{n}.rs"),
                    revu_pull_requests::domain::FileStatus::Added,
                    fixtures::parsed(&format!("@@ -0,0 +1,500 @@\n{added}")),
                )
            })
            .collect();
        let mut app = app_with(pr);
        let screen = screen_mut(&mut app);
        screen.select_file(2_999);
        screen.cursor_to_end();
        assert_shows(
            &app,
            &["dir/file2999.rs", "file 3000/3000 · line 500", "line 500"],
        );
    }

    #[test]
    fn long_paths_keep_their_end() {
        let mut pr = fixtures::with_files(42);
        pr.files[0].path = "a/very/deep/directory/tree/that/goes/on/src/limits.rs".into();
        assert_shows(&app_with(pr), &["│ M …goes/on/src/limits.rs +3 −2│"]);
    }

    #[test]
    fn missing_files_are_flagged_where_people_read_code() {
        let mut pr = fixtures::with_files(42);
        pr.incomplete.files = revu_pull_requests::domain::Gap {
            cut: true,
            skipped: 2,
        };
        let mut app = app_with(pr);
        assert_shows(&app, &["2 Files (3+)", "⚠ more on GitHub, 2 unreadable"]);
        // With the list hidden, the diff's border carries it.
        screen_mut(&mut app).files.show_list = false;
        assert_shows(&app, &["⚠ more on GitHub, 2 unreadable"]);
    }

    #[test]
    fn a_refresh_shows_on_the_files_tab() {
        let mut app = app_with(fixtures::with_files(42));
        update(
            &mut app,
            Msg::Key(crossterm::event::KeyEvent::from(
                crossterm::event::KeyCode::Char('r'),
            )),
        );
        assert_shows(&app, &["Files 3 ⠋ refreshing"]);
        screen_mut(&mut app).files.show_list = false;
        assert_shows(&app, &["⠋ refreshing · file 1/3"]);
    }

    #[test]
    fn keep_end_cuts_the_start() {
        assert_eq!(super::keep_end("src/limits.rs", 20), "src/limits.rs");
        assert_eq!(super::keep_end("src/limits.rs", 7), "…its.rs");
        assert_eq!(super::keep_end("src/limits.rs", 0), "");
        assert_eq!(super::keep_end("日本語.rs", 6), "…語.rs");
    }

    /// Every piece of the PR author's text on the Files tab.
    #[test]
    fn untrusted_text_cannot_inject_terminal_sequences() {
        use revu_pull_requests::domain::FileStatus;

        use crate::tui::view::hostile;

        // A patch line can't hold a line feed; everything else stays,
        // carriage return included.
        let line = |marker: &str| hostile::text(marker).replace('\n', "");
        let patch = format!(
            "@@ -1,2 +1,2 @@ {}\n {}\n-{}\n+{}",
            line("«se»"),
            line("«cx»"),
            line("«rm»"),
            line("«ad»"),
        );
        let mut first = fixtures::file(
            &hostile::text("«pa»"),
            FileStatus::Renamed,
            fixtures::parsed(&patch),
        );
        first.previous_path = Some(hostile::text("«pp»"));
        let mut pr = fixtures::with_files(42);
        pr.files = vec![
            first,
            fixtures::file(
                &hostile::text("«p2»"),
                FileStatus::Added,
                revu_pull_requests::domain::FileDiff::Unavailable,
            ),
        ];
        let app = app_with(pr);
        hostile::assert_safe(
            &buffer(&app, 160, 20),
            &["«pa»", "«pp»", "«se»", "«cx»", "«rm»", "«ad»", "«p2»"],
        );
    }

    /// The screen's rows, trimmed of the borders' right side.
    fn rows(app: &App) -> Vec<String> {
        text(app).lines().map(str::to_owned).collect()
    }

    fn row_after(rows: &[String], containing: &str) -> String {
        let index = rows
            .iter()
            .position(|r| r.contains(containing))
            .unwrap_or_else(|| panic!("no row with {containing:?}:\n{}", rows.join("\n")));
        rows[index + 1].clone()
    }

    #[test]
    fn comments_sit_under_their_line() {
        let app = app_with(fixtures::with_comments(42));
        let rows = rows(&app);
        assert!(row_after(&rows, "-         old();").contains("bo (member) · 2h ago"));
        assert!(row_after(&rows, "bo (member)").contains("│ Was this used anywhere?"));
        assert!(row_after(&rows, "+         new();").contains("mona (member)"));
        assert!(row_after(&rows, "│ Why a new call?").contains("↳ octocat (member)"));
        assert!(row_after(&rows, "↳ octocat").contains("│ The old one leaked."));
        assert!(row_after(&rows, "│ The old one leaked.").contains("+         more();"));
    }

    #[test]
    fn threads_not_on_a_line_come_first() {
        let app = app_with(fixtures::with_comments(42));
        let rows = rows(&app);
        assert!(
            rows[3].contains("1 thread not on a line (outdated, or on the whole file)")
                && rows[3].contains("R replies"),
            "{rows:#?}"
        );
        assert!(row_after(&rows, "not on a line").contains("cy (member)"));
        assert!(row_after(&rows, "cy (member)").contains("│ Stale remark"));
    }

    /// bo's thread is first (the removed line), then mona's, then cy's.
    #[test]
    fn threads_say_whether_they_are_resolved() {
        use revu_pull_requests::domain::Resolution;

        let mut pr = fixtures::with_comments(42);
        pr.threads[0].resolution = Resolution::Unknown;
        pr.threads[1].resolution = Resolution::Resolved { by: "hubot".into() };
        let rows = rows(&app_with(pr));
        let row = |who: &str| {
            rows.iter()
                .find(|r| r.contains(who))
                .unwrap_or_else(|| panic!("no {who}:\n{}", rows.join("\n")))
                .clone()
        };
        assert!(
            row("mona (member)").contains("· ✓ resolved by hubot"),
            "{rows:#?}"
        );
        assert!(
            !row("↳ octocat").contains("resolved"),
            "only on the first: {rows:#?}"
        );
        assert!(
            row("bo (member)").contains("· resolution unknown"),
            "{rows:#?}"
        );
        assert!(!row("cy (member)").contains("resolved"), "open: {rows:#?}");
    }

    /// A text row is cut at the edge: marks that don't fit after the header
    /// get a row of their own, so "unknown" never looks open.
    #[test]
    fn marks_that_dont_fit_get_their_own_row() {
        use revu_pull_requests::domain::Resolution;

        let long = "a-login-thirty-nine-characters-long-xyz";
        let mut pr = fixtures::with_comments(42);
        for thread in &mut pr.threads {
            thread.comments[0].author = long.into();
        }
        pr.threads[0].resolution = Resolution::Unknown;
        pr.threads[1].resolution = Resolution::Resolved { by: long.into() };
        // Resolved too, and on the whole file: the reason it's off the diff
        // and that it's resolved must both still show.
        pr.threads[2].resolution = Resolution::Resolved { by: long.into() };
        pr.threads[2].whole_file = Some(true);
        let buffer = buffer(&app_with(pr), 80, 40);
        let shown: Vec<String> = (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect()
            })
            .collect();
        assert!(
            shown.iter().any(|r| r.contains("resolution unknown")),
            "{shown:#?}"
        );
        // The state shows; at this width the login itself is cut.
        assert!(
            shown.iter().any(|r| r.contains("✓ resolved by a-login")),
            "{shown:#?}"
        );
        assert!(
            shown
                .iter()
                .any(|r| r.contains("│    outdated · on the whole file")),
            "on its own row: {shown:#?}"
        );
        // Marks that don't fit on that row either start the next one.
        let resolved_rows = shown
            .iter()
            .filter(|r| {
                r.split('│')
                    .any(|cell| cell.trim_start().starts_with("✓ resolved by a-login"))
            })
            .count();
        assert_eq!(resolved_rows, 2, "{shown:#?}");
    }

    #[test]
    fn threads_not_on_a_line_say_why() {
        let mut pr = fixtures::with_comments(42);
        assert!(row_after(&rows(&app_with(pr.clone())), "not on a line").contains("· outdated"));
        // A line thread whose line REST no longer has, though GraphQL, read
        // a moment apart, still says it isn't outdated: no reason is made up.
        pr.threads[2].outdated = Some(false);
        let cy = row_after(&rows(&app_with(pr.clone())), "not on a line");
        assert!(
            !cy.contains("whole file") && !cy.contains("outdated"),
            "{cy}"
        );
        pr.threads[2].whole_file = Some(true);
        let shown = rows(&app_with(pr.clone()));
        assert!(
            row_after(&shown, "not on a line").contains("· on the whole file"),
            "{shown:#?}"
        );
        // The status read failed: REST still says it's on the whole file.
        pr.threads[2].outdated = None;
        pr.threads[2].resolution = revu_pull_requests::domain::Resolution::Unknown;
        let cy = row_after(&rows(&app_with(pr.clone())), "not on a line");
        assert!(
            cy.contains("· on the whole file") && cy.contains("· resolution unknown"),
            "{cy}"
        );
        // GitHub didn't say: neither.
        pr.threads[2].whole_file = None;
        let cy = row_after(&rows(&app_with(pr)), "not on a line");
        assert!(
            !cy.contains("outdated") && !cy.contains("whole file"),
            "{cy}"
        );
    }

    /// `r` brings a new resolution in, though nothing else changed.
    #[test]
    fn a_reload_shows_a_new_resolution() {
        use revu_pull_requests::domain::Resolution;

        let mut pr = fixtures::with_comments(42);
        let mut app = app_with(pr.clone());
        assert!(!text(&app).contains("resolved by"));
        pr.threads[1].resolution = Resolution::Resolved { by: "hubot".into() };
        update(
            &mut app,
            Msg::PullRequestLoaded {
                id: fixtures::id(42),
                result: Ok(Box::new(pr)),
            },
        );
        assert!(text(&app).contains("✓ resolved by hubot"), "{}", text(&app));
    }

    #[test]
    fn c_hides_comments_and_says_how_many() {
        let mut app = app_with(fixtures::with_comments(42));
        screen_mut(&mut app).files.show_comments = false;
        let shown = text(&app);
        assert!(shown.contains("file 1/3 · 3 threads hidden (h)"), "{shown}");
        assert!(!shown.contains("mona"), "{shown}");
        assert!(!shown.contains("not on a line"), "{shown}");
    }

    #[test]
    fn the_cursor_moves_over_code_not_comments() {
        let mut app = app_with(fixtures::with_comments(42));
        screen_mut(&mut app).files.cursor = 2;
        assert_shows(&app, &["file 1/3 · old line 13"]);
        update(
            &mut app,
            Msg::Key(crossterm::event::KeyEvent::from(
                crossterm::event::KeyCode::Char('j'),
            )),
        );
        // From the removed line to the added one, past bo's comment.
        assert_shows(&app, &["file 1/3 · line 13"]);
    }

    #[test]
    fn the_last_line_shows_the_comments_under_it() {
        let mut pr = fixtures::with_comments(42);
        let body: String = (1..=30).map(|n| format!("point {n}\n")).collect();
        pr.threads = revu_pull_requests::domain::ReviewThread::group(vec![fixtures::inline(
            9,
            None,
            "mona",
            &body,
            "src/limits.rs",
            Some((revu_kernel::DiffSide::Right, 42)),
        )]);
        let mut app = app_with(pr);
        screen_mut(&mut app).cursor_to_end();
        // 13 rows fit; the line and the start of the comment show.
        assert_shows(&app, &["41  42   c", "mona (member)", "│ point 1"]);
    }

    #[test]
    fn comments_render_their_markdown() {
        let mut pr = fixtures::with_comments(42);
        pr.threads[0].comments[0].body =
            "**Bold** and [docs](https://x.example/d)\n\n- one\n\n<!-- hidden -->".into();
        let app = app_with(pr);
        let rows = rows(&app);
        let shown = rows.join("\n");
        assert!(
            shown.contains("│ Bold and docs (https://x.example/d)"),
            "{shown}"
        );
        assert!(shown.contains("│ • one"), "{shown}");
        assert!(shown.contains("│ <!-- hidden -->"), "{shown}");
        assert!(!shown.contains("**"), "{shown}");
    }

    #[test]
    fn a_comment_cannot_pass_for_a_diff_line() {
        let mut pr = fixtures::with_comments(42);
        pr.threads[0].comments[0].body = " 99  99 +         fake();".into();
        let app = app_with(pr);
        let rows = rows(&app);
        let fake: Vec<&String> = rows.iter().filter(|r| r.contains("fake();")).collect();
        assert_eq!(fake.len(), 1);
        assert!(
            fake[0].contains("││          │ 99  99 +         fake();"),
            "no gutter: {:?}",
            fake[0]
        );
    }

    #[test]
    fn a_refresh_brings_new_comments() {
        let mut app = app_with(fixtures::with_files(42));
        assert!(!text(&app).contains("mona"));
        update(
            &mut app,
            Msg::PullRequestLoaded {
                id: fixtures::id(42),
                result: Ok(Box::new(fixtures::with_comments(42))),
            },
        );
        assert!(text(&app).contains("mona"));
    }

    #[test]
    fn m_on_either_tab_shows_comments_as_written_for_every_pull_request() {
        let mut pr = fixtures::with_comments(42);
        pr.threads[0].comments[0].body = "**Bold** \\*\n  - [docs](u)".into();
        let mut app = app_with(pr.clone());
        assert!(rows(&app).join("\n").contains("│ Bold *"));
        // Pressed on the Summary, it holds on the Files tab too, and the
        // view goes back to the cursor's line, which both views share.
        screen_mut(&mut app).files.free = true;
        screen_mut(&mut app).tab = PullRequestTab::Summary;
        update(
            &mut app,
            Msg::Key(crossterm::event::KeyEvent::from(
                crossterm::event::KeyCode::Char('M'),
            )),
        );
        screen_mut(&mut app).tab = PullRequestTab::Files;
        assert!(!screen_mut(&mut app).files.free);
        let shown = rows(&app).join("\n");
        assert!(shown.contains("│ **Bold** \\*"), "{shown}");
        assert!(shown.contains("│   - [docs](u)"), "{shown}");
        assert!(text(&app).contains("raw Markdown (M)"), "{}", text(&app));
        // And for the next pull request opened.
        let (screen, _) = PullRequestScreen::open(&fixtures::summary(42));
        app.screen = Screen::PullRequest(Box::new(screen));
        update(
            &mut app,
            Msg::PullRequestLoaded {
                id: fixtures::id(42),
                result: Ok(Box::new(pr)),
            },
        );
        screen_mut(&mut app).tab = PullRequestTab::Files;
        assert!(rows(&app).join("\n").contains("│ **Bold** \\*"));
    }

    /// Each piece of Markdown a comment can hold, drawn on the diff, both
    /// rendered and as written.
    #[test]
    fn rendered_markdown_cannot_inject_terminal_sequences() {
        use crate::tui::view::hostile;

        let h = hostile::text;
        let shown = |body: String, markers: &[&str]| {
            let mut pr = fixtures::with_comments(42);
            pr.threads = revu_pull_requests::domain::ReviewThread::group(vec![fixtures::inline(
                1,
                None,
                "mona",
                &body,
                "src/limits.rs",
                Some((revu_kernel::DiffSide::Right, 13)),
            )]);
            let mut app = app_with(pr);
            hostile::assert_safe(&buffer(&app, 160, 40), markers);
            app.markdown = crate::tui::view::markdown::View::Raw;
            hostile::assert_safe(&buffer(&app, 160, 40), markers);
        };
        shown(
            format!(
                "# {}\n\n*{}* `{}`\n\n[{}](https://x.example/ \"{}\")\n\n![{}](https://x.example/i.png)",
                h("«m1»"),
                h("«m2»"),
                h("«m3»"),
                h("«m4»"),
                h("«m5»"),
                h("«m6»"),
            ),
            &["«m1»", "«m2»", "«m3»", "«m4»", "«m5»", "«m6»"],
        );
        shown(
            format!(
                "<!-- {} -->\n\n```{}\ncode\n```\n\n> {}\n\n- {}\n\n[d]: https://x.example/ \"{}\"",
                h("«m7»"),
                h("«m8»"),
                h("«m9»"),
                h("«mA»"),
                h("«mB»"),
            ),
            &["«m7»", "«m8»", "«m9»", "«mA»", "«mB»"],
        );
    }

    #[test]
    fn comment_text_cannot_inject_terminal_sequences() {
        use crate::tui::view::hostile;

        let mut pr = fixtures::with_comments(42);
        let path = "src/limits.rs";
        pr.threads = revu_pull_requests::domain::ReviewThread::group(vec![
            fixtures::inline(
                1,
                None,
                &hostile::text("«ia»"),
                &hostile::text("«ib»"),
                path,
                Some((revu_kernel::DiffSide::Right, 13)),
            ),
            fixtures::inline(
                2,
                None,
                &hostile::text("«oa»"),
                &hostile::text("«ob»"),
                path,
                None,
            ),
        ]);
        pr.threads[0].resolution = revu_pull_requests::domain::Resolution::Resolved {
            by: hostile::text("«rb»"),
        };
        let app = app_with(pr);
        hostile::assert_safe(
            &buffer(&app, 160, 30),
            &["«ia»", "«ib»", "«oa»", "«ob»", "«rb»"],
        );
    }

    fn key(app: &mut App, code: crossterm::event::KeyCode, control: bool) {
        let modifiers = if control {
            crossterm::event::KeyModifiers::CONTROL
        } else {
            crossterm::event::KeyModifiers::NONE
        };
        update(
            app,
            Msg::Key(crossterm::event::KeyEvent::new(code, modifiers)),
        );
    }

    /// A 60-row comment under added line 13, more than two screens at 110x20.
    fn tall_comment() -> App {
        let mut pr = fixtures::with_files(42);
        let body: String = (1..=60).map(|n| format!("point {n}\n")).collect();
        pr.threads = revu_pull_requests::domain::ReviewThread::group(vec![fixtures::inline(
            1,
            None,
            "mona",
            &body,
            "src/limits.rs",
            Some((revu_kernel::DiffSide::Right, 13)),
        )]);
        app_with(pr)
    }

    fn missing_points(drawn: &str) -> Vec<usize> {
        (1..=60)
            .filter(|n| !drawn.contains(&format!("│ point {n} ")))
            .collect()
    }

    #[test]
    fn every_row_of_a_tall_comment_can_be_read() {
        use crossterm::event::KeyCode::{Char, PageDown, PageUp};

        for (down, up, control) in [
            (Char('j'), Char('k'), false),
            (PageDown, PageUp, false),
            (Char('d'), Char('u'), true),
        ] {
            let mut app = tall_comment();
            let mut going_down = text(&app);
            for _ in 0..40 {
                key(&mut app, down, control);
                going_down.push_str(&text(&app));
            }
            assert_eq!(
                missing_points(&going_down),
                [] as [usize; 0],
                "{down:?} down"
            );
            assert!(
                going_down.contains("41  42   c"),
                "{down:?} reached the end"
            );

            // From the screen at the end, back up.
            let mut going_up = text(&app);
            for _ in 0..40 {
                key(&mut app, up, control);
                going_up.push_str(&text(&app));
            }
            assert_eq!(missing_points(&going_up), [] as [usize; 0], "{up:?} up");
            assert!(
                text(&app).contains("pub fn check"),
                "{up:?} back at the top"
            );
        }
    }

    #[test]
    fn j_still_moves_the_cursor_every_press_in_a_plain_diff() {
        let mut pr = fixtures::with_files(42);
        let added: String = (1..=100).map(|n| format!("+line {n}\n")).collect();
        pr.files[0].diff = fixtures::parsed(&format!("@@ -0,0 +1,100 @@\n{added}"));
        let mut app = app_with(pr);
        for _ in 0..30 {
            key(&mut app, crossterm::event::KeyCode::Char('j'), false);
            text(&app);
        }
        assert_eq!(screen_mut(&mut app).files.cursor, 30);
        assert_shows(&app, &["file 1/3 · line 30"]);
    }

    #[test]
    fn paging_draws_short_comments_between_lines_too() {
        use crossterm::event::KeyCode::{Char, PageDown};

        let mut pr = fixtures::with_files(42);
        let added: String = (1..=40).map(|n| format!("+line {n}\n")).collect();
        pr.files[0].diff = fixtures::parsed(&format!("@@ -0,0 +1,40 @@\n{added}"));
        pr.threads = revu_pull_requests::domain::ReviewThread::group(
            (1..=40)
                .map(|n| {
                    fixtures::inline(
                        u64::from(n),
                        None,
                        "mona",
                        &format!("note {n}\nmore"),
                        "src/limits.rs",
                        Some((revu_kernel::DiffSide::Right, n)),
                    )
                })
                .collect(),
        );
        for (code, control) in [(PageDown, false), (Char('d'), true)] {
            let mut app = app_with(pr.clone());
            let mut drawn = text(&app);
            for _ in 0..40 {
                key(&mut app, code, control);
                drawn.push_str(&text(&app));
            }
            let missing: Vec<u32> = (1..=40)
                .filter(|n| !drawn.contains(&format!("│ note {n} ")))
                .collect();
            assert_eq!(missing, [] as [u32; 0], "{code:?}");
        }
    }

    #[test]
    fn a_very_long_line_is_cut_at_the_edge() {
        let mut pr = fixtures::with_files(42);
        let long = format!("+\tlet\x1b[31m = \"{}\";\n", "x".repeat(1 << 20));
        pr.files[0].diff = fixtures::parsed(&format!("@@ -0,0 +1 @@\n{long}"));
        let app = app_with(pr);
        let rows = rows(&app);
        let row = rows
            .iter()
            .find(|r| r.contains("let[31m"))
            .unwrap_or_else(|| panic!("{rows:#?}"));
        assert!(row.contains("  1 +     let[31m = \"xxxx"), "{row:?}");
        // Cut at the diff's right border, which still shows.
        assert!(row.trim_end().ends_with("x│"), "{row:?}");
    }

    #[test]
    fn invisible_padding_cannot_hide_code() {
        let padding = "\u{200b}".repeat(500);
        let marks = "\u{301}".repeat(500);
        let mut pr = fixtures::with_files(42);
        pr.files[0].diff = fixtures::parsed(&format!(
            "@@ -0,0 +1,2 @@ fn a(){padding}hidden_section\n+safe();{padding}evil();\n+ok();{marks}worse();\n"
        ));
        // The reviewer's case: 110 columns, padding of over 4x the width.
        let shown = text(&app_with(pr));
        assert!(shown.contains("safe();evil();"), "{shown}");
        assert!(shown.contains("worse();"), "{shown}");
        assert!(shown.contains("fn a()hidden_section"), "{shown}");
    }

    /// `app` with your draft on `side` `line` of src/limits.rs, written on
    /// `commit`.
    fn with_draft(app: &mut App, commit: &str, side: revu_kernel::DiffSide, line: u32, body: &str) {
        use revu_review::domain::{CommentText, ReviewDraft};

        let id = fixtures::id(42);
        let draft = app.drafts.entry(id.clone()).or_insert_with(|| {
            ReviewDraft::new(id, revu_kernel::CommitSha::new(commit).unwrap()).unwrap()
        });
        let anchor = revu_kernel::LineAnchor {
            path: "src/limits.rs".into(),
            line,
            side,
        };
        draft.add(anchor, CommentText::parse(body).unwrap());
    }

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    /// Rows of a screen tall enough for a draft under its line.
    fn tall_rows(app: &App) -> Vec<String> {
        let buffer = buffer(app, 110, 40);
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn drafts_sit_under_their_line_after_the_threads() {
        use revu_kernel::DiffSide::{Left, Right};

        let mut app = app_with(fixtures::with_comments(42));
        with_draft(&mut app, HEAD, Right, 13, "Use a const?");
        with_draft(&mut app, HEAD, Left, 13, "Gone, good.");
        let rows = tall_rows(&app);
        assert!(rows[1].contains("2 Files (3, 2 drafts)"), "{}", rows[1]);
        assert!(
            row_after(&rows, "│ Was this used anywhere?").contains("your draft · not sent yet")
        );
        let draft = row_after(&rows, "│ Was this used anywhere?");
        assert!(row_after(&rows, &draft).contains("│ Gone, good."));
        assert!(row_after(&rows, "│ Gone, good.").contains("+         new();"));
        let draft = row_after(&rows, "│ The old one leaked.");
        assert!(draft.contains("your draft · not sent yet"), "{draft}");
        let next = rows
            .iter()
            .position(|r| r.contains("│ The old one leaked."))
            .unwrap()
            + 2;
        assert!(rows[next].contains("│ Use a const?"), "{}", rows[next]);
        assert!(row_after(&rows, "│ Use a const?").contains("+         more();"));

        // Hiding others' comments keeps yours.
        screen_mut(&mut app).files.show_comments = false;
        let rows = tall_rows(&app);
        assert!(row_after(&rows, "+         new();").contains("your draft · not sent yet"));
    }

    #[test]
    fn drafts_on_an_older_commit_are_listed_not_placed() {
        let mut app = app_with(fixtures::with_files(42));
        with_draft(
            &mut app,
            "fedcba9876543210fedcba9876543210fedcba98",
            revu_kernel::DiffSide::Right,
            13,
            "Use a const?",
        );
        let rows = tall_rows(&app);
        let shown = rows.join("\n");
        assert!(
            shown.contains("Your 1 draft, written on commit fedcba9"),
            "{shown}"
        );
        assert!(row_after(&rows, "your draft on line 13").contains("│ Use a const?"));
        assert!(row_after(&rows, "+         new();").contains("+         more();"));
    }

    #[test]
    fn a_draft_shows_its_hidden_characters() {
        use crate::tui::view::hostile;

        let mut app = app_with(fixtures::with_files(42));
        with_draft(
            &mut app,
            HEAD,
            revu_kernel::DiffSide::Right,
            13,
            &hostile::text("«dr»"),
        );
        let buffer = buffer(&app, 160, 30);
        hostile::assert_safe(&buffer, &["«dr»", "⟨U+202E⟩", "⟨U+001B⟩]52"]);
    }

    #[test]
    fn drafts_on_files_no_longer_listed_show_on_every_file() {
        use crate::tui::view::hostile;
        use revu_review::domain::{CommentText, ReviewDraft};

        // Written on an older commit, on a file the new list doesn't have.
        let id = fixtures::id(42);
        let older = revu_kernel::CommitSha::new("fedcba9876543210fedcba9876543210fedcba98");
        let mut draft = ReviewDraft::new(id.clone(), older.unwrap()).unwrap();
        let anchor = revu_kernel::LineAnchor {
            path: format!("src/gone{}.rs", hostile::text("«gp»")),
            line: 7,
            side: revu_kernel::DiffSide::Right,
        };
        draft.add(anchor, CommentText::parse("Still needed?").unwrap());

        let mut app = app_with(fixtures::with_files(42));
        app.drafts.insert(id.clone(), draft.clone());
        for file in 0..3 {
            screen_mut(&mut app).select_file(file);
            let rows = tall_rows(&app);
            let shown = rows.join("\n");
            assert!(
                shown.contains("Your 1 draft on files no longer in this list"),
                "{shown}"
            );
            assert!(shown.contains(".rs line 7 · not sent yet"), "{shown}");
            assert!(
                row_after(&rows, ".rs line 7").contains("│ Still needed?"),
                "{shown}"
            );
        }
        hostile::assert_safe(&buffer(&app, 160, 40), &["«gp»"]);

        // And when the list is empty.
        let mut empty = fixtures::with_files(42);
        empty.files.clear();
        let mut app = app_with(empty);
        app.drafts.insert(id, draft);
        let shown = tall_rows(&app).join("\n");
        assert!(shown.contains("No files changed."), "{shown}");
        assert!(shown.contains("│ Still needed?"), "{shown}");
    }
}

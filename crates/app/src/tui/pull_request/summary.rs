//! The Summary tab: status, reviewers, description and conversation.

use std::ops::Range;

use jiff::Timestamp;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use revu_pull_requests::domain::{
    Association, CiStatus, Gap, MergeQueueEntry, MergeQueueState, PullRequest, PullRequestState,
    Remark, ReviewDecision, ReviewState, ReviewerVerdict, Verdict,
};

use super::PullRequestScreen;
use crate::tui::search::{self, Needle, mark_line, row_text};
use crate::tui::view::ACCENT;
use crate::tui::view::format::{self, plain};
use crate::tui::view::markdown;

pub(super) fn draw_summary(
    frame: &mut Frame,
    body: Rect,
    mut block: Block<'static>,
    screen: &PullRequestScreen,
    pr: &PullRequest,
    view: markdown::View,
) {
    // The search line, under the tab while a search is on.
    let (body, line) = match &screen.summary_search {
        Some(_) => {
            let [body, line] =
                Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(body);
            (body, Some(line))
        }
        None => (body, None),
    };
    let inner = block.inner(body);
    let height = usize::from(inner.height);
    if let Some(note) = more_on_github(pr) {
        block = block.title_bottom(Line::from(note).yellow());
    }
    if view == markdown::View::Raw {
        block = block.title(Line::from(" raw Markdown (M) ").dark_gray().right_aligned());
    }

    // Built once per load and view, wrapped again only when the width
    // changes; each draw copies only the rows that fit.
    let mut cache = screen.summary.borrow_mut();
    if cache.as_ref().is_some_and(|cache| cache.view != view) {
        *cache = None;
    }
    let cache =
        cache.get_or_insert_with(|| SummaryCache::new(summary(pr, Timestamp::now(), view), view));
    let rows = cache.rows(inner.width);
    let max = rows.len().saturating_sub(height);
    screen.max_scroll.set(max);
    screen.summary_height.set(height);
    let start = screen.scroll.min(max);
    let needle = screen
        .summary_search
        .as_ref()
        .and_then(|s| s.search.needle());
    let visible: Vec<Line> = rows[start..rows.len().min(start + height)]
        .iter()
        .map(|row| match &needle {
            Some(needle) => mark_line(row, needle),
            None => row.clone(),
        })
        .collect();
    frame.render_widget(Paragraph::new(visible).block(block), body);

    if let (Some(summary_search), Some(line)) = (&screen.summary_search, line) {
        let found = needle.as_ref().map_or(&[][..], |n| cache.rows_with(n));
        let note = summary_search.note(found, start..start + height, inner.width);
        search::draw_line(
            frame,
            line,
            &summary_search.search,
            "find in the Summary",
            &note,
        );
    }
}

/// One line of the Summary, before wrapping.
#[derive(Debug, Clone)]
pub enum Piece {
    /// revu's own line. Cut at the edge, never wrapped, so the other
    /// people's words inside it (a login, a branch) can't start a row.
    Own(Line<'static>),
    /// One line of other people's Markdown, rendered or as written, and
    /// cleaned. Every
    /// row it wraps to starts with the gutter, which their text can't
    /// produce or remove, so it can't pass for one of revu's own lines.
    Quoted {
        indent: &'static str,
        block: markdown::Block,
    },
}

/// The Summary of a loaded pull request, kept between draws.
#[derive(Debug)]
pub struct SummaryCache {
    pieces: Vec<Piece>,
    /// How other people's Markdown is shown in `pieces`.
    view: markdown::View,
    width: u16,
    rows: Vec<Line<'static>>,
    /// The row each piece starts on, as last laid out.
    starts: Vec<usize>,
    /// The rows a search found, with what it looked for and the width:
    /// searched again only when either changes, not on every draw.
    found: Option<(Needle, u16, Vec<usize>)>,
}

impl SummaryCache {
    fn new(pieces: Vec<Piece>, view: markdown::View) -> Self {
        Self {
            pieces,
            view,
            width: 0,
            rows: Vec::new(),
            starts: Vec::new(),
            found: None,
        }
    }

    /// The width the rows were last laid out for.
    pub(super) fn width(&self) -> u16 {
        self.width
    }

    /// The rows, as last laid out, with what `needle` finds.
    pub(super) fn rows_with(&mut self, needle: &Needle) -> &[usize] {
        let fresh = self
            .found
            .as_ref()
            .is_some_and(|(n, width, _)| n == needle && *width == self.width);
        if !fresh {
            let rows = self
                .rows
                .iter()
                .enumerate()
                .filter(|(_, row)| needle.is_in(&row_text(row)))
                .map(|(i, _)| i)
                .collect();
            self.found = Some((needle.clone(), self.width, rows));
        }
        self.found.as_ref().map_or(&[], |(_, _, rows)| rows)
    }

    /// The screen rows at `width`, wrapped again only if it changed.
    fn rows(&mut self, width: u16) -> &[Line<'static>] {
        if width != self.width || self.rows.is_empty() {
            self.width = width;
            self.rows.clear();
            self.starts.clear();
            for piece in &self.pieces {
                self.starts.push(self.rows.len());
                self.rows.extend(piece_rows(piece, usize::from(width)));
            }
        }
        &self.rows
    }

    /// Section `n`'s rows: from the n-th of revu's own lines (the first
    /// row, for 0) to the next one. Both views have the same sections.
    pub(super) fn section(&self, n: usize) -> Range<usize> {
        let mut own = self.own_rows();
        let start = match n {
            0 => 0,
            n => own.nth(n - 1).unwrap_or(self.rows.len()),
        };
        let end = own.next().unwrap_or(self.rows.len());
        start..end.max(start)
    }

    /// The section `row` is in, and how many rows into it.
    pub(super) fn place_of(&self, row: usize) -> (usize, usize) {
        let n = self.own_rows().take_while(|&own| own <= row).count();
        (n, row - self.section(n).start)
    }

    /// The rows revu's own lines start on. Both views have the same ones,
    /// so the n-th is the same place in either.
    fn own_rows(&self) -> impl Iterator<Item = usize> {
        self.pieces
            .iter()
            .zip(&self.starts)
            .filter(|(piece, _)| matches!(piece, Piece::Own(_)))
            .map(|(_, &start)| start)
    }
}

impl PullRequestScreen {
    /// `M`: the Summary laid out again for `view`, keeping the reader's
    /// place. Both views have the same lines of revu's own (headers), so
    /// the top row keeps its section and how far into it it was, scaled to
    /// the section's new length; a kept search shows the same match of
    /// that section again. Not laid out yet, it's built at the next draw.
    pub(crate) fn switch_markdown(&mut self, view: markdown::View) {
        // The Files tab follows the cursor's line, which both views share.
        self.files.free = false;
        let old = self.summary.get_mut().take();
        let laid_out = self.pull_request.is_some();
        let Some(mut old) = old.filter(|old| laid_out && old.width > 0) else {
            // Nothing to place a kept match in: dropped, so no row of the
            // other view can pass for it.
            self.forget_summary_row();
            return;
        };
        if old.view == view {
            *self.summary.get_mut() = Some(old);
            return;
        }
        let top = self.scroll.min(self.max_scroll.get());
        let (section, into) = old.place_of(top);
        let was = old.section(section).len().max(1);
        let found = self.match_place(&mut old);
        let Some(pr) = self.pull_request.as_deref() else {
            return;
        };
        let mut new = SummaryCache::new(summary(pr, Timestamp::now(), view), view);
        let total = new.rows(old.width).len();
        let now = new.section(section);
        let row = now.start + (into * now.len() + was / 2) / was;
        *self.summary.get_mut() = Some(new);
        self.max_scroll
            .set(total.saturating_sub(self.summary_height.get()));
        self.scroll = row.min(self.max_scroll.get());
        self.show_match_again(found);
    }
}

fn piece_rows(piece: &Piece, width: usize) -> Vec<Line<'static>> {
    match piece {
        Piece::Own(line) => vec![line.clone()],
        Piece::Quoted { indent, block } => markdown::rows(indent, block, width),
    }
}

fn summary(pr: &PullRequest, now: Timestamp, view: markdown::View) -> Vec<Piece> {
    let details = &pr.details;
    let mut lines = vec![
        status_line(pr),
        Line::from(vec![
            Span::raw(" "),
            Span::raw(plain(&details.author)).bold(),
            Span::raw(format!(" ({})", association(details.author_association))).dark_gray(),
            Span::raw(" · "),
            Span::raw(plain(&details.head_branch)).fg(ACCENT),
            Span::raw(" → "),
            Span::raw(plain(&details.base_branch)).fg(ACCENT),
            Span::raw(format!(" · head {}", details.head_sha.short())).dark_gray(),
        ]),
        Line::from(vec![
            Span::raw(format!(
                " opened {} ago · updated {} ago · {} · ",
                format::age(details.created_at, now),
                format::age(details.updated_at, now),
                count(pr.files.len(), "file", "files"),
            ))
            .dark_gray(),
            Span::raw(format!("+{}", pr.additions())).green(),
            Span::raw(" "),
            Span::raw(format!("−{}", pr.deletions())).red(),
            Span::raw(format!(
                " · {}",
                count(pr.threads.len(), "inline thread", "inline threads")
            ))
            .dark_gray(),
        ]),
        Line::default(),
        heading("Reviewers"),
    ];

    let verdicts = pr.verdicts();
    if verdicts.is_empty() {
        lines.push(Line::from("   No reviews yet.").dark_gray());
    }
    lines.extend(verdicts.iter().map(|v| verdict_line(v, now)));
    if pr.incomplete.verdicts_may_be_wrong() {
        lines.push(Line::from("   ⚠ Not every review loaded: these may be out of date").yellow());
    }

    lines.push(Line::default());
    lines.push(heading("Description"));
    if details.body.trim().is_empty() {
        lines.push(Line::from("   No description.").dark_gray());
    }
    let mut pieces: Vec<Piece> = lines.into_iter().map(Piece::Own).collect();
    pieces.extend(quoted(&details.body, "   ", view));

    let timeline = pr.timeline();
    pieces.push(Piece::Own(Line::default()));
    pieces.push(Piece::Own(heading(&format!(
        "Conversation ({})",
        timeline.len()
    ))));
    if timeline.is_empty() {
        pieces.push(Piece::Own(Line::from("   No comments.").dark_gray()));
    }
    for remark in timeline {
        pieces.push(Piece::Own(remark_header(remark, now)));
        let body = match remark {
            Remark::Comment(c) => &c.body,
            Remark::Review(r) => &r.body,
        };
        pieces.extend(quoted(body, "     ", view));
    }
    pieces
}

fn status_line(pr: &PullRequest) -> Line<'static> {
    let state = match (pr.details.state, pr.details.is_draft) {
        (PullRequestState::Open, true) => Span::raw("Draft").dark_gray().bold(),
        (PullRequestState::Open, false) => Span::raw("Open").green().bold(),
        (PullRequestState::Merged, _) => Span::raw("Merged").magenta().bold(),
        (PullRequestState::Closed, _) => Span::raw("Closed").red().bold(),
    };
    let decision = match pr.details.review_decision {
        Some(ReviewDecision::Approved) => Span::raw("✓ approved").green(),
        Some(ReviewDecision::ChangesRequested) => Span::raw("✗ changes requested").red(),
        Some(ReviewDecision::ReviewRequired) => Span::raw("● review required").yellow(),
        None => Span::raw("no review required").dark_gray(),
    };
    // Every check, not only the required ones, so it never says "ready".
    let ci = match pr.details.ci {
        Some(CiStatus::Passed) => Span::raw("✓ CI passed").green(),
        Some(CiStatus::Failed) => Span::raw("✗ CI failed").red(),
        Some(CiStatus::Running) => Span::raw("● CI running").yellow(),
        None => Span::raw("no CI status").dark_gray(),
    };
    let mut spans = vec![Span::raw(" "), state];
    if let Some(entry) = pr.details.merge_queue {
        spans.extend([Span::raw(" · "), merge_queue(entry)]);
    }
    spans.extend([Span::raw(" · "), decision, Span::raw(" · "), ci]);
    Line::from(spans)
}

fn merge_queue(entry: MergeQueueEntry) -> Span<'static> {
    let (label, color) = match entry.state {
        Some(MergeQueueState::Queued) => (": waiting", Color::Yellow),
        Some(MergeQueueState::AwaitingChecks) => (": checks running", Color::Yellow),
        Some(MergeQueueState::Mergeable) => (": ready to merge", Color::Green),
        Some(MergeQueueState::Unmergeable) => (": can't merge", Color::Red),
        Some(MergeQueueState::Locked) => (": locked", Color::Yellow),
        None => ("", Color::Yellow),
    };
    Span::raw(format!("in merge queue #{}{label}", entry.position)).fg(color)
}

fn verdict_line(verdict: &ReviewerVerdict, now: Timestamp) -> Line<'static> {
    let (symbol, label, color) = match verdict.verdict {
        Verdict::Approved => ("✓", "approved", Color::Green),
        Verdict::ChangesRequested => ("✗", "requested changes", Color::Red),
        Verdict::Dismissed => ("–", "dismissed", Color::DarkGray),
        Verdict::Commented => ("·", "commented", Color::DarkGray),
    };
    let mut spans = vec![
        Span::raw(format!("   {symbol} {label:<18}")).fg(color),
        Span::raw(plain(&verdict.reviewer)).bold(),
        Span::raw(format!(" ({})", association(verdict.association))).dark_gray(),
        Span::raw(format!(" · {} ago", format::age(verdict.at, now))).dark_gray(),
    ];
    // GitHub's decision only counts reviewers with write access.
    let decides = matches!(
        verdict.verdict,
        Verdict::Approved | Verdict::ChangesRequested
    );
    if decides && !verdict.association.may_have_write_access() {
        spans.push(Span::raw(" · may not count").yellow());
    }
    Line::from(spans)
}

fn remark_header(remark: Remark<'_>, now: Timestamp) -> Line<'static> {
    let (assoc, at, action) = match remark {
        Remark::Comment(c) => (c.association, Some(c.created_at), None),
        Remark::Review(r) => {
            let action = match r.state {
                ReviewState::Approved => Span::raw(" approved").green(),
                ReviewState::ChangesRequested => Span::raw(" requested changes").red(),
                ReviewState::Dismissed => Span::raw(" reviewed (dismissed)").dark_gray(),
                ReviewState::Commented | ReviewState::Pending => Span::raw(" reviewed"),
            };
            (r.association, r.submitted_at, Some(action))
        }
    };
    let mut spans = vec![
        Span::raw("   "),
        Span::raw(plain(remark.author())).bold(),
        Span::raw(format!(" ({})", association(assoc))).dark_gray(),
    ];
    spans.extend(action);
    if let Some(at) = at {
        spans.push(Span::raw(format!(" · {} ago", format::age(at, now))).dark_gray());
    }
    Line::from(spans)
}

fn heading(text: &str) -> Line<'static> {
    Line::from(format!(" {text}")).fg(ACCENT).bold()
}

/// Other people's text, rendered as Markdown or as written: one piece per
/// line of it.
fn quoted(text: &str, indent: &'static str, view: markdown::View) -> impl Iterator<Item = Piece> {
    markdown::blocks(text, view)
        .into_iter()
        .map(move |block| Piece::Quoted { indent, block })
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub(super) fn association(association: Association) -> &'static str {
    match association {
        Association::Owner => "owner",
        Association::Member => "member",
        Association::Collaborator => "collaborator",
        Association::Contributor => "contributor",
        Association::FirstTimeContributor => "first-time contributor",
        Association::FirstTimer => "new to GitHub",
        Association::Mannequin => "placeholder account",
        Association::Unaffiliated => "no affiliation",
    }
}

/// What revu didn't load, for the border: GitHub has the rest.
fn more_on_github(pr: &PullRequest) -> Option<String> {
    let incomplete = pr.incomplete;
    let gaps: Vec<String> = [
        ("files", incomplete.files),
        ("reviews", incomplete.reviews),
        ("comments", incomplete.conversation),
        ("inline comments", incomplete.inline_comments),
    ]
    .into_iter()
    .filter_map(|(what, gap)| describe(what, gap))
    .collect();
    (!gaps.is_empty()).then(|| {
        format!(
            " ⚠ {}; press o to see everything on GitHub ",
            gaps.join(", ")
        )
    })
}

fn describe(what: &str, gap: Gap) -> Option<String> {
    match (gap.cut, gap.skipped) {
        (false, 0) => None,
        (true, 0) => Some(format!("not all {what} loaded")),
        (false, n) => Some(format!("{n} {what} unreadable")),
        (true, n) => Some(format!("not all {what} loaded, {n} unreadable")),
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use revu_pull_requests::domain::Comment;

    use super::*;
    use crate::tui::app::{App, Screen, Status};
    use crate::tui::fixtures::{self, review};
    use crate::tui::msg::{Effect, Msg};
    use crate::tui::pull_request::PullRequestScreen;
    use crate::tui::update::update;
    use crate::tui::view::{draw as draw_app, hostile};

    /// The app with PR #42 open, loaded with `pr` (or still loading).
    fn app_with(pr: Option<PullRequest>) -> App {
        let mut app = App::new();
        let (screen, effect) = PullRequestScreen::open(&fixtures::summary(42));
        assert_eq!(effect, Effect::LoadPullRequest(fixtures::id(42)));
        app.screen = Screen::PullRequest(Box::new(screen));
        if let Some(pr) = pr {
            update(
                &mut app,
                Msg::PullRequestLoaded {
                    id: fixtures::id(42),
                    result: Ok(Box::new(pr)),
                },
            );
        }
        app
    }

    fn buffer(app: &App) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        terminal.draw(|frame| draw_app(frame, app)).unwrap();
        terminal.backend().buffer().clone()
    }

    fn screen(app: &App) -> String {
        let buffer = buffer(app);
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
        let screen = screen(app);
        for text in expected {
            assert!(screen.contains(text), "missing {text:?} in:\n{screen}");
        }
    }

    #[test]
    fn summary_shows_status_people_and_conversation() {
        let app = app_with(Some(fixtures::pull_request(42)));
        assert_shows(
            &app,
            &[
                "› acme/api#42  Add per-token rate limiting",
                " Summary ",
                "Open · ● review required · ✓ CI passed",
                "octocat (first-time contributor) · rate-limit → main · head 0123456",
                "opened 3d ago · updated 2h ago · 2 files · +180 −22 · 0 inline threads",
                "✓ approved",
                "mona (member) · 2h ago",
                "Why:",
                "   │ bursts hit the API.",
                "Conversation (2)",
                "bo (contributor) · 5h ago",
                "Does this cover webhooks?",
                "mona (member) approved · 2h ago",
                "Ship it",
                "j/k scroll",
                "q back",
            ],
        );
        assert!(!screen(&app).contains("may not count"));
        assert!(!screen(&app).contains("merge queue"));
    }

    #[test]
    fn approvals_that_may_not_count_are_marked() {
        let mut pr = fixtures::pull_request(42);
        pr.reviews.push(review(
            "drive-by",
            Association::Unaffiliated,
            ReviewState::Approved,
            "",
        ));
        assert_shows(
            &app_with(Some(pr)),
            &["drive-by (no affiliation) · 2h ago · may not count"],
        );
    }

    #[test]
    fn missing_reviews_and_lists_are_flagged() {
        let mut pr = fixtures::pull_request(42);
        pr.incomplete.reviews = Gap {
            cut: false,
            skipped: 1,
        };
        pr.incomplete.files = Gap {
            cut: true,
            skipped: 0,
        };
        assert_shows(
            &app_with(Some(pr)),
            &[
                "⚠ Not every review loaded: these may be out of date",
                "⚠ not all files loaded, 1 reviews unreadable; press o to see everything on GitHub",
            ],
        );
    }

    #[test]
    fn summary_shows_failed_and_running_ci() {
        for (ci, text) in [
            (CiStatus::Failed, "· ✗ CI failed"),
            (CiStatus::Running, "· ● CI running"),
        ] {
            let mut pr = fixtures::pull_request(42);
            pr.details.ci = Some(ci);
            assert_shows(&app_with(Some(pr)), &[text]);
        }
    }

    #[test]
    fn summary_shows_the_merge_queue() {
        for (state, text) in [
            (Some(MergeQueueState::Queued), "#2: waiting"),
            (Some(MergeQueueState::AwaitingChecks), "#2: checks running"),
            (Some(MergeQueueState::Mergeable), "#2: ready to merge"),
            (Some(MergeQueueState::Unmergeable), "#2: can't merge"),
            (Some(MergeQueueState::Locked), "#2: locked"),
            (None, "#2"),
        ] {
            let mut pr = fixtures::pull_request(42);
            pr.details.merge_queue = Some(MergeQueueEntry { position: 2, state });
            let line = format!("Open · in merge queue {text} · ● review required · ✓ CI passed");
            assert_shows(&app_with(Some(pr)), &[&line]);
        }
    }

    #[test]
    fn the_next_to_merge_is_number_one() {
        // GitHub counts the queue from 1, as its own page does (checked
        // live): the position is shown as it comes, never shifted.
        let mut pr = fixtures::pull_request(42);
        pr.details.merge_queue = Some(MergeQueueEntry {
            position: 1,
            state: Some(MergeQueueState::Mergeable),
        });
        let line = "Open · in merge queue #1: ready to merge · ● review required · ✓ CI passed";
        assert_shows(&app_with(Some(pr)), &[line]);
    }

    #[test]
    fn empty_pull_request_says_so() {
        let mut pr = fixtures::pull_request(42);
        pr.details.body = " \n".into();
        pr.reviews.clear();
        pr.conversation.clear();
        pr.details.is_draft = true;
        pr.details.review_decision = None;
        pr.details.ci = None;
        assert_shows(
            &app_with(Some(pr)),
            &[
                "Draft · no review required · no CI status",
                "No reviews yet.",
                "No description.",
                "Conversation (0)",
                "No comments.",
            ],
        );
    }

    #[test]
    fn loading_and_failure_have_their_own_message() {
        let mut app = app_with(None);
        assert_shows(&app, &["› acme/api#42  PR 42", "Loading the pull request…"]);
        update(
            &mut app,
            Msg::PullRequestLoaded {
                id: fixtures::id(42),
                result: Err("not found, or no access".into()),
            },
        );
        assert_shows(
            &app,
            &[
                "Could not load the pull request: not found, or no access. Press r to retry, q to go back.",
            ],
        );
    }

    fn scroll_to_end(app: &mut App) {
        screen(app); // a draw tells the screen how far it can scroll
        let Screen::PullRequest(pr_screen) = &mut app.screen else {
            unreachable!()
        };
        pr_screen.scroll_to_end();
    }

    #[test]
    fn the_end_of_a_huge_conversation_can_be_reached() {
        // 1,000 comments of 70 lines: more rows than ratatui's own scroll
        // offset (u16) can reach.
        let mut pr = fixtures::pull_request(42);
        pr.conversation = (0..1_000)
            .map(|n| Comment {
                author: format!("user{n}"),
                association: Association::Unaffiliated,
                body: "spam\n".repeat(70),
                created_at: fixtures::hours_ago(1),
            })
            .collect();
        pr.conversation[999].body.push_str("the very end");
        let mut app = app_with(Some(pr));
        scroll_to_end(&mut app);
        let Screen::PullRequest(pr_screen) = &app.screen else {
            unreachable!()
        };
        assert!(pr_screen.max_scroll.get() > usize::from(u16::MAX));
        assert_shows(&app, &["the very end"]);
    }

    #[test]
    fn layout_is_kept_until_the_width_or_the_pull_request_changes() {
        let mut app = app_with(Some(fixtures::pull_request(42)));
        screen(&app);
        let Screen::PullRequest(pr_screen) = &mut app.screen else {
            unreachable!()
        };
        assert!(pr_screen.summary.borrow().is_some());
        // A refresh brings a new pull request: the layout is built again.
        pr_screen.receive(Ok(Box::new(fixtures::pull_request(42))));
        assert!(pr_screen.summary.borrow().is_none());
    }

    /// A description can't pass for revu's own Reviewers section: each row
    /// of it carries the gutter, however it wraps.
    #[test]
    fn other_peoples_text_cannot_pass_for_revus_own_lines() {
        let mut pr = fixtures::pull_request(42);
        pr.details.body = format!(
            "Fine.\n Reviewers\n   ✓ approved          torvalds (owner) · 1h ago {}",
            "padding ".repeat(30)
        );
        let app = app_with(Some(pr));
        let shown = screen(&app);
        let rows: Vec<&str> = shown
            .lines()
            .filter(|row| row.contains("torvalds") || row.contains("padding"))
            .collect();
        assert!(rows.len() > 1, "the line should wrap:\n{shown}");
        for row in rows {
            assert!(row.starts_with("│   │ "), "row without the gutter: {row:?}");
        }
        // revu's heading, then the imitation inside the description.
        let reviewers: Vec<&str> = shown
            .lines()
            .filter(|row| row.contains("Reviewers"))
            .collect();
        assert_eq!(reviewers.len(), 2, "{shown}");
        assert!(reviewers[0].starts_with("│ Reviewers "));
        assert!(reviewers[1].starts_with("│   │ Reviewers "));
    }

    #[test]
    fn m_shows_markdown_as_written_and_back() {
        let mut pr = fixtures::pull_request(42);
        pr.details.body = "Uses **gRPC** now".into();
        let mut app = app_with(Some(pr));
        assert_shows(&app, &["│ Uses gRPC now"]);
        let m = || {
            Msg::Key(crossterm::event::KeyEvent::from(
                crossterm::event::KeyCode::Char('M'),
            ))
        };
        update(&mut app, m());
        assert_eq!(app.markdown, markdown::View::Raw);
        assert_shows(&app, &["│ Uses **gRPC** now", "raw Markdown (M)"]);
        update(&mut app, m());
        assert_shows(&app, &["│ Uses gRPC now"]);
        assert!(!screen(&app).contains("raw Markdown"), "{}", screen(&app));
    }

    /// Hostile text in every part of Markdown the Summary renders, both rendered and
    /// as written, over two descriptions so each fits on the screen.
    #[test]
    fn rendered_markdown_cannot_inject_terminal_sequences() {
        let h = hostile::text;
        let shown = |body: String, markers: &[&str]| {
            let mut pr = fixtures::pull_request(42);
            pr.details.body = body;
            pr.conversation.clear();
            pr.reviews.clear();
            let mut app = app_with(Some(pr));
            hostile::assert_safe(&buffer(&app), markers);
            app.markdown = markdown::View::Raw;
            hostile::assert_safe(&buffer(&app), markers);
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

    /// Every piece of other people's text on the Summary.
    #[test]
    fn untrusted_text_cannot_inject_terminal_sequences() {
        let mut pr = fixtures::pull_request(42);
        pr.details.title = hostile::text("«ti»");
        pr.details.body = format!("{}\n{}", hostile::text("«b1»"), hostile::text("«b2»"));
        pr.details.author = hostile::text("«au»");
        pr.details.head_branch = hostile::text("«he»");
        pr.details.base_branch = hostile::text("«ba»");
        pr.reviews = vec![review(
            &hostile::text("«rv»"),
            Association::Member,
            ReviewState::ChangesRequested,
            &hostile::text("«rb»"),
        )];
        pr.conversation = vec![Comment {
            author: hostile::text("«ca»"),
            association: Association::Contributor,
            body: hostile::text("«cb»"),
            created_at: fixtures::hours_ago(1),
        }];
        let mut app = app_with(Some(pr));
        app.status = Some(Status::error(hostile::text("«st»")));
        hostile::assert_safe(
            &buffer(&app),
            &[
                "«ti»", "«b1»", "«b2»", "«au»", "«he»", "«ba»", "«rv»", "«rb»", "«ca»", "«cb»",
                "«st»",
            ],
        );

        // Before loading: the inbox's title; after a failure: the error.
        let mut summary = fixtures::summary(42);
        summary.title = hostile::text("«it»");
        let mut app = App::new();
        app.screen = Screen::PullRequest(Box::new(PullRequestScreen::open(&summary).0));
        hostile::assert_safe(&buffer(&app), &["«it»"]);
        update(
            &mut app,
            Msg::PullRequestLoaded {
                id: fixtures::id(42),
                result: Err(hostile::text("«er»")),
            },
        );
        hostile::assert_safe(&buffer(&app), &["«er»"]);
    }
}

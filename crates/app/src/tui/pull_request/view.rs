//! The pull request screen's frame: its header, the tabs, and the message
//! shown until it loads. Each tab draws itself (`summary`, `files`).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Tabs, Wrap};

use super::{PullRequestScreen, PullRequestTab, files, summary};
use crate::tui::app::{App, LoadState};
use crate::tui::view::format::{plain, thousands};
use crate::tui::view::{ACCENT, spinner};

pub fn draw(frame: &mut Frame, area: Rect, app: &App, screen: &PullRequestScreen) {
    let [header, tabs, body] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(area);
    draw_header(frame, header, screen);
    let draft = app.drafts.get(&screen.id);
    draw_tabs(frame, tabs, screen, draft.map_or(0, |d| d.comments().len()));

    let name = match screen.tab {
        PullRequestTab::Summary => "Summary",
        PullRequestTab::Files => "Files",
    };
    let refreshing = match (&screen.load, &screen.pull_request) {
        (LoadState::Loading, Some(_)) => Some(format!("{} refreshing", spinner(app))),
        _ => None,
    };
    let title = match &refreshing {
        Some(refreshing) => format!(" {name} {refreshing} "),
        None => format!(" {name} "),
    };
    let block = Block::bordered()
        .title(title)
        .border_style(Style::new().dark_gray());
    let Some(pr) = &screen.pull_request else {
        screen.max_scroll.set(0);
        let paragraph = Paragraph::new(waiting(screen, app)).wrap(Wrap { trim: false });
        frame.render_widget(paragraph.block(block), body);
        return;
    };
    match screen.tab {
        PullRequestTab::Summary => summary::draw_summary(frame, body, block, screen, pr),
        PullRequestTab::Files => files::draw(frame, body, screen, pr, refreshing, draft),
    }
}

fn draw_tabs(frame: &mut Frame, area: Rect, screen: &PullRequestScreen, drafts: usize) {
    let selected = match screen.tab {
        PullRequestTab::Summary => 0,
        PullRequestTab::Files => 1,
    };
    let files = screen.pull_request.as_ref().map_or(String::new(), |pr| {
        // "+" when GitHub has files this list doesn't.
        let more = if pr.incomplete.files.any() { "+" } else { "" };
        let drafts = match drafts {
            0 => String::new(),
            1 => ", 1 draft".to_owned(),
            n => format!(", {n} drafts"),
        };
        format!(" ({}{more}{drafts})", thousands(pr.files.len()))
    });
    let tabs = Tabs::new(["1 Summary".to_owned(), format!("2 Files{files}")])
        .select(selected)
        .style(Style::new().dark_gray())
        .highlight_style(Style::new().fg(ACCENT).bold().underlined())
        .divider("·");
    frame.render_widget(tabs, area);
}

fn draw_header(frame: &mut Frame, area: Rect, screen: &PullRequestScreen) {
    let [brand, rest] = Layout::horizontal([Constraint::Length(7), Constraint::Min(1)]).areas(area);
    frame.render_widget(
        Paragraph::new(" revu ").style(Style::new().fg(Color::Black).bg(ACCENT).bold()),
        brand,
    );
    let title = screen
        .pull_request
        .as_ref()
        .map_or(screen.title.as_str(), |pr| pr.details.title.as_str());
    let line = Line::from(vec![
        Span::raw(" › ").dark_gray(),
        Span::raw(screen.id.to_string()).fg(ACCENT),
        Span::raw("  "),
        Span::raw(plain(title)).bold(),
    ]);
    frame.render_widget(Paragraph::new(line), rest);
}

fn waiting(screen: &PullRequestScreen, app: &App) -> Line<'static> {
    match &screen.load {
        LoadState::Failed(error) => Line::from(vec![
            Span::raw(format!(
                " Could not load the pull request: {}. ",
                plain(error)
            ))
            .red(),
            Span::raw("Press r to retry, q to go back.").dark_gray(),
        ]),
        _ => Line::from(format!(" {} Loading the pull request…", spinner(app))),
    }
}

/// The Summary's keys in the status bar.
pub const SUMMARY_HINTS: &[(&str, &str)] = &[
    ("j/k", "scroll"),
    ("Tab", "files"),
    ("C", "comment"),
    ("a/x/s", "review"),
    ("/", "search"),
    ("O", "open in browser"),
    ("r", "refresh"),
    ("?", "help"),
    ("q", "back"),
];

/// The Files tab's keys in the status bar: all of them fit in 110 columns,
/// with the version. `O` is in the help, and in the Summary tab's hints;
/// `f` (the file list) is in the help.
pub const FILES_HINTS: &[(&str, &str)] = &[
    ("j/k", "line"),
    ("n/p", "file"),
    ("c", "draft"),
    ("R", "reply"),
    ("h", "comments"),
    ("/", "search"),
    ("Tab", "summary"),
    ("?", "help"),
    ("q", "back"),
];

/// Every key of the Summary, for the help popup.
pub const SUMMARY_HELP: &[(&str, &str)] = &[
    ("j / k, ↓ / ↑", "scroll"),
    ("PgDn / PgUp, Space", "scroll a page"),
    ("g / G", "top / bottom"),
    ("/", "find in the Summary; Enter keeps it"),
    ("n / N", "next / previous match, once kept"),
    ("Tab, 1 2", "switch tabs"),
    ("C", "comment (or reopen the kept one)"),
    ("a", "review: approve"),
    ("x", "review: request changes"),
    ("s", "review: comment"),
    ("O", "open the pull request on GitHub"),
    ("W", "ready for review, or a draft again"),
    ("r", "refresh"),
    ("?", "this help"),
    ("q, Esc", "back (Esc clears a search first)"),
    ("Ctrl+C", "quit"),
];

/// Every key of the Files tab, for the help popup.
pub const FILES_HELP: &[(&str, &str)] = &[
    ("j / k, ↓ / ↑", "move the line cursor"),
    ("Ctrl+d / Ctrl+u", "half a page down / up"),
    ("PgDn / PgUp, Space", "a page down / up"),
    ("g / G", "first / last line"),
    ("n / p, ] / [", "next / previous file"),
    ("/", "find in the diff; Enter keeps it"),
    ("n / N", "next / previous match, once kept"),
    ("f", "show or hide the file list"),
    ("c", "write or edit a draft on this line"),
    ("d", "delete your draft on this line"),
    ("D", "delete all your drafts here"),
    ("R", "reply to a thread on this line"),
    ("h", "show or hide others' comments"),
    ("Tab, 1 2", "switch tabs"),
    ("C", "comment (or reopen the kept one)"),
    ("a", "review: approve"),
    ("x", "review: request changes"),
    ("s", "review: comment"),
    ("O", "open the pull request on GitHub"),
    ("W", "ready for review, or a draft again"),
    ("r", "refresh"),
    ("?", "this help"),
    ("q, Esc", "back (Esc clears a search first)"),
    ("Ctrl+C", "quit"),
];

/// The keys in the status bar while typing a search, on either tab.
pub const SEARCH_TYPING_HINTS: &[(&str, &str)] = &[("Enter", "keep"), ("Esc", "cancel")];

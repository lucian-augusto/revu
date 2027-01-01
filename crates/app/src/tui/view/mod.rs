//! What every screen shares when it draws: the status bar, the help popup,
//! the spinner, and the filters for other people's text (`format`). Each
//! screen draws itself (`inbox`, `pull_request`).

pub mod format;
#[cfg(test)]
pub mod hostile;
pub mod markdown;

use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use super::app::{App, Screen};
use super::compose;
use super::inbox;
use super::pull_request::{self, PullRequestTab};

pub const ACCENT: Color = Color::Cyan;
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn spinner(app: &App) -> &'static str {
    SPINNER[app.spinner % SPINNER.len()]
}

pub fn draw(frame: &mut Frame, app: &App) {
    let [body, status] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(frame.area());
    match &app.screen {
        Screen::Inbox => inbox::draw(frame, body, app),
        Screen::PullRequest(screen) => pull_request::draw(frame, body, app, screen),
    }
    if let Screen::PullRequest(screen) = &app.screen
        && let Some(window) = screen.open_window()
    {
        compose::draw(frame, body, app, window);
    }
    draw_status(frame, status, app);
    if let Screen::PullRequest(screen) = &app.screen
        && screen.tab == crate::tui::pull_request::PullRequestTab::Assistant
        && let (Some(menu), Some(pr)) = (&screen.assistant.findings, &screen.pull_request)
    {
        crate::tui::assistant::findings::draw(frame, menu, pr);
    }
    if let (Screen::Inbox, Some(menu)) = (&app.screen, app.inbox.sort_menu) {
        inbox::draw_sort_menu(frame, menu, app.inbox.sort);
    }
    if let (Screen::Inbox, Some(open_box)) = (&app.screen, &app.inbox.open_box) {
        inbox::draw_open_box(frame, open_box);
    }
    if app.show_help {
        draw_help(frame, help(app));
    }
}

fn draw_status(frame: &mut Frame, area: Rect, app: &App) {
    let version = concat!("revu v", env!("CARGO_PKG_VERSION"), " ");
    let [left, right] =
        Layout::horizontal([Constraint::Min(1), Constraint::Length(version.len() as u16)])
            .areas(area);

    let line = match &app.status {
        Some(status) if status.is_error => {
            Line::from(format!(" {}", format::plain(&status.text))).red()
        }
        Some(status) => Line::from(format!(" {}", format::plain(&status.text))),
        None => hints(match app.screen {
            Screen::Inbox if app.inbox.is_typing_search() => inbox::SEARCH_HINTS,
            Screen::Inbox => inbox::HINTS,
            Screen::PullRequest(ref screen) => match screen.tab {
                PullRequestTab::Summary if screen.is_typing_summary_search() => {
                    pull_request::SEARCH_TYPING_HINTS
                }
                PullRequestTab::Summary => pull_request::SUMMARY_HINTS,
                PullRequestTab::Files if screen.is_typing_diff_search() => {
                    pull_request::SEARCH_TYPING_HINTS
                }
                PullRequestTab::Files => pull_request::FILES_HINTS,
                PullRequestTab::Assistant if screen.assistant.typing => {
                    if screen.assistant.about.is_some() {
                        pull_request::ASSISTANT_LINE_TYPING_HINTS
                    } else {
                        pull_request::ASSISTANT_TYPING_HINTS
                    }
                }
                PullRequestTab::Assistant => pull_request::ASSISTANT_HINTS,
            },
        }),
    };
    frame.render_widget(Paragraph::new(line), left);
    frame.render_widget(Paragraph::new(version).dark_gray().right_aligned(), right);
}

fn hints(pairs: &[(&str, &str)]) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (i, (key, action)) in pairs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  ").dark_gray());
        }
        spans.push(Span::styled(
            key.to_string(),
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(format!(" {action}")).dark_gray());
    }
    Line::from(spans)
}

fn help(app: &App) -> &'static [(&'static str, &'static str)] {
    match app.screen {
        Screen::Inbox => inbox::HELP,
        Screen::PullRequest(ref screen) => match screen.tab {
            PullRequestTab::Summary => pull_request::SUMMARY_HELP,
            PullRequestTab::Files => pull_request::FILES_HELP,
            PullRequestTab::Assistant => pull_request::ASSISTANT_HELP,
        },
    }
}

/// The help popup's width, and its key column's.
const HELP_WIDTH: u16 = 58;
const HELP_KEYS: usize = 20;

fn draw_help(frame: &mut Frame, help: &[(&str, &str)]) {
    let width = HELP_WIDTH;
    let height = help.len() as u16 + 4;
    let area = centered(frame.area(), width, height);
    let lines: Vec<Line> = help
        .iter()
        .map(|(keys, action)| {
            Line::from(vec![
                Span::styled(
                    format!(" {keys:<HELP_KEYS$}"),
                    Style::new().fg(ACCENT).bold(),
                ),
                Span::raw(*action),
            ])
        })
        .collect();
    let block = Block::bordered()
        .title(" Keys ")
        .title_bottom(Line::from(" any key to close ").right_aligned())
        .border_style(Style::new().fg(ACCENT));
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

pub(crate) fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let [area] = Layout::horizontal([Constraint::Length(width)])
        .flex(Flex::Center)
        .areas(area);
    let [area] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(area);
    area
}

#[cfg(test)]
mod tests {
    use unicode_width::UnicodeWidthStr;

    use super::{HELP_KEYS, HELP_WIDTH};
    use crate::tui::inbox;
    use crate::tui::pull_request::{ASSISTANT_HELP, FILES_HELP, SUMMARY_HELP};

    /// A line too long for the popup is cut mid-word, without a sign.
    #[test]
    fn every_help_line_fits_the_popup() {
        let room = usize::from(HELP_WIDTH) - 2;
        for help in [inbox::HELP, SUMMARY_HELP, FILES_HELP, ASSISTANT_HELP] {
            for (keys, action) in help {
                assert!(keys.width() <= HELP_KEYS, "{keys:?}");
                assert!(1 + HELP_KEYS + action.width() <= room, "{action:?} is cut");
            }
        }
    }
}

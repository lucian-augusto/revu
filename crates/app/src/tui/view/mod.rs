mod format;
mod inbox;

use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use super::state::App;

pub const ACCENT: Color = Color::Cyan;
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn spinner(app: &App) -> &'static str {
    SPINNER[app.spinner % SPINNER.len()]
}

pub fn draw(frame: &mut Frame, app: &App) {
    let [body, status] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(frame.area());
    inbox::draw(frame, body, app);
    draw_status(frame, status, app);
    if app.show_help {
        draw_help(frame);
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
        None => hints(&[
            ("j/k", "move"),
            ("Tab", "filter"),
            ("o", "open in browser"),
            ("r", "refresh"),
            ("?", "help"),
            ("q", "quit"),
        ]),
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

const HELP: &[(&str, &str)] = &[
    ("j / k, ↓ / ↑", "move the selection"),
    ("PgDn / PgUp", "move a page"),
    ("g / G", "first / last"),
    ("Tab / Shift+Tab", "next / previous filter"),
    ("1 2 3", "jump to a filter"),
    ("o", "open the pull request in the browser"),
    ("r", "refresh this filter"),
    ("?", "this help"),
    ("q, Esc, Ctrl+C", "quit"),
];

fn draw_help(frame: &mut Frame) {
    let width = 56;
    let height = HELP.len() as u16 + 4;
    let area = centered(frame.area(), width, height);
    let lines: Vec<Line> = HELP
        .iter()
        .map(|(keys, action)| {
            Line::from(vec![
                Span::styled(format!(" {keys:<18}"), Style::new().fg(ACCENT).bold()),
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

fn centered(area: Rect, width: u16, height: u16) -> Rect {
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
    use chrono::{TimeDelta, Utc};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use revu_kernel::{PullRequestRef, WebUrl};
    use revu_pull_requests::domain::{InboxFilter, InboxPage, PullRequestSummary, ReviewDecision};

    use super::*;
    use crate::tui::msg::Msg;
    use crate::tui::update::update;

    fn render(app: &App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(110, 12)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn pr(
        number: u64,
        title: &str,
        decision: Option<ReviewDecision>,
        is_draft: bool,
    ) -> PullRequestSummary {
        PullRequestSummary {
            id: PullRequestRef::new("acme/api".parse().unwrap(), number).unwrap(),
            title: title.into(),
            author: "octocat".into(),
            url: WebUrl::parse("https://github.com/acme/api", "github.com").unwrap(),
            is_draft,
            updated_at: Utc::now() - TimeDelta::hours(3),
            additions: 120,
            deletions: 7,
            review_decision: decision,
        }
    }

    #[test]
    fn inbox_shows_tabs_rows_and_hints() {
        let mut app = App::new();
        app.start();
        let items = vec![
            pr(
                42,
                "Add rate limiting",
                Some(ReviewDecision::ChangesRequested),
                false,
            ),
            pr(7, "Spike: new cache", None, true),
        ];
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(InboxPage {
                    total_matches: items.len(),
                    pull_requests: items,
                    warnings: vec![],
                }),
            },
        );

        let screen = render(&app);
        for expected in [
            " revu ",
            "1 Review requested (2)",
            "2 Involved",
            "acme/api#42",
            "Add rate limiting",
            "octocat",
            "+120 −7",
            "✗ changes",
            "3h",
            "[draft] Spike: new cache",
            "j/k move",
            "revu v0.1.0",
        ] {
            assert!(
                screen.contains(expected),
                "missing {expected:?} in:\n{screen}"
            );
        }
    }

    fn load(app: &mut App, page: InboxPage) {
        update(
            app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(page),
            },
        );
    }

    #[test]
    fn incomplete_lists_say_so() {
        let mut app = App::new();
        app.start();
        load(
            &mut app,
            InboxPage {
                pull_requests: vec![pr(1, "One", None, false)],
                total_matches: 120,
                warnings: vec![],
            },
        );
        let screen = render(&app);
        assert!(screen.contains("1 Review requested (1+)"), "{screen}");
        assert!(screen.contains("Showing 1 of 120 matches"), "{screen}");
    }

    #[test]
    fn hidden_results_are_explained() {
        let mut app = App::new();
        app.start();
        load(
            &mut app,
            InboxPage {
                pull_requests: vec![],
                total_matches: 2,
                warnings: vec!["Resource protected by SAML".into(), "other".into()],
            },
        );
        let screen = render(&app);
        assert!(
            screen.contains("⚠ Some results are hidden: Resource protected by SAML (+1 more)"),
            "{screen}"
        );
    }

    /// PR titles and logins are untrusted: control characters (ANSI/OSC
    /// escapes, CR/LF) and bidi overrides must never reach the terminal.
    #[test]
    fn untrusted_text_cannot_inject_terminal_sequences() {
        let mut app = App::new();
        app.start();
        let title = "ok\x1b]52;c;ZXZpbA==\x07\x1b[2J\u{202e}gnp.exe\r\nX\u{9b}31m\
                     \u{200B}\u{200D}\u{2060}\u{FEFF}\u{00AD}\u{206A}\u{FFF9}\u{E0001}\u{E0069}\u{E007F}\u{FE0F}";
        load(
            &mut app,
            InboxPage {
                pull_requests: vec![pr(1, title, None, false)],
                total_matches: 1,
                warnings: vec!["warn\x1b[31m".into()],
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 12)).unwrap();
        terminal.draw(|frame| draw(frame, &app)).unwrap();
        let buffer = terminal.backend().buffer();
        // Checked independently of format::plain's own list.
        let dangerous = |c: char| {
            c.is_control()
                || "\u{202e}\u{200B}\u{200D}\u{2060}\u{FEFF}\u{00AD}\u{206A}\u{FFF9}\u{FE0F}"
                    .contains(c)
                || ('\u{E0000}'..='\u{E007F}').contains(&c)
        };
        for cell in buffer.content() {
            assert!(
                !cell.symbol().chars().any(dangerous),
                "unsafe cell {:?}",
                cell.symbol()
            );
        }
    }

    #[test]
    fn failed_tab_explains_and_offers_retry() {
        let mut app = App::new();
        app.start();
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Err("rate limited".into()),
            },
        );
        let screen = render(&app);
        assert!(
            screen.contains("Could not load pull requests: rate limited"),
            "{screen}"
        );
        assert!(screen.contains("Press r to retry"), "{screen}");
    }
}

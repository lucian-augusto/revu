//! `f` on the *Assistant* tab: the findings of the assistant's latest
//! answer, to turn one into a draft comment on a line it names.
//!
//! The finding's whole text fills the draft window, where the reviewer
//! edits it; nothing is saved before `Ctrl+S` there, and nothing is sent
//! before the review is. A line is taken only if the diff on screen shows
//! it, on the commit the assistant reviewed: what the agent wrote is a
//! claim, and the pull request's author can steer it.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use revu_ai_assistant::domain::{Entry, Finding, Place, findings};
use revu_kernel::LineAnchor;
use revu_pull_requests::domain::{FileDiff, PullRequest};

use super::Conversation;
use crate::tui::app::{App, Screen, Status};
use crate::tui::compose::{Compose, DraftLine};
use crate::tui::view::format::plain_start;
use crate::tui::view::{ACCENT, centered};

/// The findings list, and the lines of the finding picked from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingsMenu {
    pub findings: Vec<Finding>,
    /// The finding Enter picks.
    pub cursor: usize,
    /// The picked finding's lines are listed, and the line Enter picks.
    pub place: Option<usize>,
}

impl FindingsMenu {
    fn finding(&self) -> &Finding {
        &self.findings[self.cursor]
    }

    fn move_cursor(&mut self, delta: isize) {
        let (at, len) = match self.place {
            Some(place) => (place, self.finding().places.len()),
            None => (self.cursor, self.findings.len()),
        };
        let moved = at.saturating_add_signed(delta).min(len.saturating_sub(1));
        match &mut self.place {
            Some(place) => *place = moved,
            None => self.cursor = moved,
        }
    }
}

/// The findings of the latest answer that has any, since the assistant
/// last saw the pull request.
fn latest(conversation: &Conversation) -> Vec<Finding> {
    let transcript = conversation.session.transcript();
    transcript
        .get(conversation.seen_from..)
        .unwrap_or_default()
        .iter()
        .rev()
        .find_map(|entry| match entry {
            Entry::Agent(text) => Some(findings(text)).filter(|found| !found.is_empty()),
            _ => None,
        })
        .unwrap_or_default()
}

/// `f`: open the list. `Err` says why there's none, for the status bar.
pub fn open(app: &mut App) -> Result<(), String> {
    let Screen::PullRequest(screen) = &mut app.screen else {
        return Ok(());
    };
    let found = app
        .conversations
        .get(&screen.id)
        .map(latest)
        .unwrap_or_default();
    if found.is_empty() {
        return Err(
            "No findings yet: Enter with nothing typed asks the assistant for a review.".into(),
        );
    }
    screen.assistant.findings = Some(FindingsMenu {
        findings: found,
        cursor: 0,
        place: None,
    });
    Ok(())
}

/// Where a comment on `place` attaches, if the diff shows that line of the
/// new file; why not otherwise.
pub fn on_diff(pull_request: &PullRequest, place: &Place) -> Result<LineAnchor, &'static str> {
    let Some(file) = pull_request.files.iter().find(|f| f.path == place.path) else {
        return Err("not a file this pull request changes");
    };
    let FileDiff::Parsed(patch) = &file.diff else {
        return Err("its diff isn't shown here");
    };
    patch
        .hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .find(|line| line.new_line() == Some(place.line))
        .map(|line| line.anchor(&file.path))
        .ok_or("not on the diff: GitHub takes comments only on the lines it shows")
}

/// A key while the list is open.
pub fn on_key(app: &mut App, key: KeyEvent) {
    let Screen::PullRequest(screen) = &mut app.screen else {
        return;
    };
    let Some(menu) = &mut screen.assistant.findings else {
        return;
    };
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return;
    }
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => menu.move_cursor(1),
        KeyCode::Char('k') | KeyCode::Up => menu.move_cursor(-1),
        KeyCode::Esc | KeyCode::Char('q' | 'f') if menu.place.is_some() => menu.place = None,
        KeyCode::Esc | KeyCode::Char('q' | 'f') => screen.assistant.findings = None,
        KeyCode::Enter => {
            if let Err(why) = pick(app) {
                app.status = Some(Status::error(why));
            }
        }
        _ => {}
    }
}

/// Enter: on a finding, list its lines, or open the draft on its only one;
/// on a line, open the draft there.
fn pick(app: &mut App) -> Result<(), String> {
    let Screen::PullRequest(screen) = &mut app.screen else {
        return Ok(());
    };
    let (Some(menu), Some(pull_request)) = (&mut screen.assistant.findings, &screen.pull_request)
    else {
        return Ok(());
    };
    let finding = menu.finding();
    let place = match (menu.place, finding.places.as_slice()) {
        (Some(at), places) => &places[at],
        (None, []) => {
            return Err(format!(
                "Finding {} names no line as path:line: write a draft on the Files tab (c).",
                finding.number
            ));
        }
        (None, [only]) if on_diff(pull_request, only).is_ok() => only,
        (None, _) => {
            menu.place = Some(0);
            return Ok(());
        }
    };
    let shown = plain_start(&format!("{}:{}", place.path, place.line), 200);
    let anchor = on_diff(pull_request, place).map_err(|why| format!("{shown}: {why}."))?;
    let head = &pull_request.details.head_sha;
    let seen = app
        .conversations
        .get(&screen.id)
        .and_then(|c| c.seen_head.as_ref());
    if seen != Some(head) {
        return Err(
            "The pull request changed since the assistant reviewed it, so its lines may have \
             moved: Enter with nothing typed reviews it as it is now."
                .into(),
        );
    }
    if let Some(draft) = app.drafts.get(&screen.id) {
        if draft.is_behind(head) {
            return Err(format!(
                "Your drafts are on commit {}, older than this diff: a review comments on one \
                 commit. D deletes them.",
                draft.commit().short()
            ));
        }
        if draft.comments().iter().any(|c| c.anchor == anchor) {
            return Err(format!(
                "{shown} has your draft already: c on that line, on the Files tab, edits it."
            ));
        }
    }
    let text = finding.text.clone();
    let line = DraftLine {
        commit: head.clone(),
        anchor,
        editing: None,
    };
    screen.assistant.findings = None;
    screen.draft_window = Some(Compose::draft(screen.id.clone(), line, &text));
    Ok(())
}

/// The list over the tab.
pub fn draw(frame: &mut Frame, menu: &FindingsMenu, pull_request: &PullRequest) {
    let area = frame.area();
    let width = area.width.saturating_sub(4).min(100);
    let columns = usize::from(width.saturating_sub(2));
    let selected = Style::new().bg(Color::DarkGray).bold();
    let (title, hint, rows, at): (String, &str, Vec<Line>, usize) = match menu.place {
        None => {
            let rows = menu
                .findings
                .iter()
                .map(|finding| {
                    let head = format!(" {:>2} {:<8} ", finding.number, finding.severity);
                    let room = columns.saturating_sub(head.chars().count());
                    Line::from(vec![
                        Span::styled(head, Style::new().fg(ACCENT).bold()),
                        Span::raw(plain_start(&finding.title, room)),
                    ])
                })
                .collect();
            (
                " The assistant's findings ".into(),
                " Enter: a draft from it · j/k · Esc ",
                rows,
                menu.cursor,
            )
        }
        Some(at) => {
            let finding = menu.finding();
            let rows = finding
                .places
                .iter()
                .map(|place| {
                    let shown = format!(" {}:{} ", place.path, place.line);
                    match on_diff(pull_request, place) {
                        Ok(_) => Line::from(plain_start(&shown, columns)),
                        Err(why) => {
                            let text = format!("{shown} {why}");
                            Line::from(plain_start(&text, columns)).dark_gray()
                        }
                    }
                })
                .collect();
            (
                format!(" Finding {}: the lines it names ", finding.number),
                " Enter: a draft on it · j/k · Esc: back ",
                rows,
                at,
            )
        }
    };
    let height = (rows.len() as u16 + 2)
        .min(area.height.saturating_sub(2))
        .max(3);
    let shown = usize::from(height - 2);
    let first = at.saturating_sub(shown.saturating_sub(1));
    let lines: Vec<Line> = rows
        .into_iter()
        .enumerate()
        .skip(first)
        .take(shown)
        .map(|(i, line)| if i == at { line.style(selected) } else { line })
        .collect();
    let block = Block::bordered()
        .title(title)
        .title_bottom(Line::from(hint).right_aligned())
        .border_style(Style::new().fg(ACCENT));
    let area = centered(area, width, height);
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use revu_ai_assistant::domain::{AgentEvent, Ask};
    use revu_kernel::{CommitSha, DiffSide, LineAnchor};

    use super::*;
    use crate::tui::assistant::ask;
    use crate::tui::compose::Purpose;
    use crate::tui::fixtures::{files_app, id, pr_screen, press};
    use crate::tui::msg::{Effect, Msg};
    use crate::tui::update::update;
    use crate::tui::view::draw as draw_app;

    const ANSWER: &str = "\
**Approve with one change.** See `src/limits.rs:13`.

**Finding 1, LOW, certain from the code (here): `more` runs twice.**
- **What happens:** `src/limits.rs:14` calls it after `new` (`src/limits.rs:13`).
- **Fix:** drop one.

**Finding 2, MEDIUM, depends on callers (`src/limits.rs:99`): off the diff.**
- **What happens:** see `src/other.rs:3` and `lib/limits.rs:13`.

**Finding 3, LOW, a style point: names no line.**
- **Fix:** rename it.

**Finding 4, LOW, here (`src/limits.rs:42`): one line, on the diff.**
- **Fix:** keep `c`.
";

    /// PR #42 on its *Assistant* tab, after a review that answered `text`.
    fn reviewed(text: &str) -> App {
        let mut app = files_app();
        press(&mut app, KeyCode::Char('3'));
        let Effect::Ask { turn, .. } = ask(&mut app, Ask::FullReview).unwrap() else {
            panic!("not a turn");
        };
        for event in [
            AgentEvent::Started(revu_ai_assistant::domain::SessionId::parse("s-1").unwrap()),
            AgentEvent::Text(text.into()),
            AgentEvent::Finished {
                turns: Some(1),
                total_usd: Some(0.01),
            },
        ] {
            update(
                &mut app,
                Msg::Assistant {
                    id: id(42),
                    turn,
                    event,
                },
            );
        }
        app
    }

    fn status(app: &App) -> String {
        app.status
            .as_ref()
            .map_or(String::new(), |s| s.text.clone())
    }

    fn draft_on(app: &mut App) -> Option<(LineAnchor, String)> {
        let window = pr_screen(app).draft_window.as_ref()?;
        let Purpose::Draft(line) = &window.purpose else {
            panic!("not a draft");
        };
        Some((line.anchor.clone(), window.editor.text().to_owned()))
    }

    fn anchor(line: u32) -> LineAnchor {
        LineAnchor {
            path: "src/limits.rs".into(),
            line,
            side: DiffSide::Right,
        }
    }

    fn screen_text(app: &App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
        terminal.draw(|frame| draw_app(frame, app)).unwrap();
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

    #[test]
    fn a_finding_becomes_a_draft_on_a_line_it_names_and_nothing_is_sent() {
        let mut app = reviewed(ANSWER);
        assert_eq!(press(&mut app, KeyCode::Char('f')), []);
        let shown = screen_text(&app);
        assert!(shown.contains("The assistant's findings"), "{shown}");
        assert!(shown.contains(" 1 LOW      `more` runs twice"), "{shown}");

        // Two lines on the diff: the list of lines, then a pick.
        assert_eq!(press(&mut app, KeyCode::Enter), []);
        let shown = screen_text(&app);
        assert!(shown.contains("Finding 1: the lines it names"), "{shown}");
        assert!(shown.contains("src/limits.rs:14"), "{shown}");
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(press(&mut app, KeyCode::Enter), []);
        let (on, text) = draft_on(&mut app).expect("the draft window");
        assert_eq!(on, anchor(13));
        assert!(text.starts_with("**Finding 1, LOW,"), "{text}");
        assert!(text.ends_with("- **Fix:** drop one."), "{text}");
        assert!(pr_screen(&mut app).assistant.findings.is_none());

        // Saved as any draft: kept, not sent.
        let saved = update(
            &mut app,
            Msg::Key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)),
        );
        assert_eq!(saved, []);
        let draft = &app.drafts[&id(42)];
        assert_eq!(draft.comments()[0].anchor, anchor(13));
        assert!(
            draft.comments()[0]
                .body
                .as_str()
                .contains("`more` runs twice")
        );
    }

    #[test]
    fn a_finding_with_one_line_on_the_diff_opens_the_draft_there() {
        let mut app = reviewed(ANSWER);
        press(&mut app, KeyCode::Char('f'));
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(draft_on(&mut app).unwrap().0, anchor(42));
    }

    #[test]
    fn lines_off_the_diff_and_findings_without_lines_are_refused_with_the_reason() {
        let mut app = reviewed(ANSWER);
        press(&mut app, KeyCode::Char('f'));
        press(&mut app, KeyCode::Char('j'));
        // Finding 2: neither line is on the diff, so they're listed with why.
        press(&mut app, KeyCode::Enter);
        let shown = screen_text(&app);
        assert!(
            shown.contains("src/limits.rs:99  not on the diff"),
            "{shown}"
        );
        assert!(
            shown.contains("src/other.rs:3  not a file this pull"),
            "{shown}"
        );
        // The same name in another folder is another file.
        assert!(shown.contains("lib/limits.rs:13  not a file"), "{shown}");
        press(&mut app, KeyCode::Enter);
        assert!(draft_on(&mut app).is_none());
        assert!(status(&app).starts_with("src/limits.rs:99: not on the diff"));

        // Esc goes back to the findings; finding 3 names no line.
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Enter);
        assert!(draft_on(&mut app).is_none());
        assert!(
            status(&app).starts_with("Finding 3 names no line"),
            "{}",
            status(&app)
        );
        press(&mut app, KeyCode::Esc);
        assert!(pr_screen(&mut app).assistant.findings.is_none());
    }

    #[test]
    fn findings_of_an_older_head_or_beside_older_drafts_are_refused() {
        let mut app = reviewed(ANSWER);
        app.conversations.get_mut(&id(42)).unwrap().seen_head =
            Some(CommitSha::new("1111111111111111111111111111111111111111").unwrap());
        press(&mut app, KeyCode::Char('f'));
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Enter);
        assert!(draft_on(&mut app).is_none());
        assert!(status(&app).starts_with("The pull request changed since"));

        let mut app = reviewed(ANSWER);
        let older = CommitSha::new("2222222222222222222222222222222222222222").unwrap();
        let mut draft = revu_review::domain::ReviewDraft::new(id(42), older).unwrap();
        draft.add(
            anchor(13),
            revu_review::domain::CommentText::parse("x").unwrap(),
        );
        app.drafts.insert(id(42), draft);
        press(&mut app, KeyCode::Char('f'));
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Enter);
        assert!(draft_on(&mut app).is_none());
        assert!(status(&app).starts_with("Your drafts are on commit 2222222"));
    }

    #[test]
    fn a_line_with_a_draft_already_is_refused() {
        let mut app = reviewed(ANSWER);
        let head = pr_screen(&mut app)
            .pull_request
            .as_ref()
            .unwrap()
            .details
            .head_sha
            .clone();
        let mut draft = revu_review::domain::ReviewDraft::new(id(42), head).unwrap();
        draft.add(
            anchor(42),
            revu_review::domain::CommentText::parse("x").unwrap(),
        );
        app.drafts.insert(id(42), draft);
        press(&mut app, KeyCode::Char('f'));
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Enter);
        assert!(draft_on(&mut app).is_none());
        assert!(status(&app).starts_with("src/limits.rs:42 has your draft already"));
    }

    #[test]
    fn the_latest_answer_with_findings_is_listed() {
        let mut app = reviewed(ANSWER);
        let question = revu_ai_assistant::domain::Question::parse("and?").unwrap();
        let Effect::Ask { turn, .. } = ask(&mut app, Ask::Question(question)).unwrap() else {
            panic!("not a turn");
        };
        update(
            &mut app,
            Msg::Assistant {
                id: id(42),
                turn,
                event: AgentEvent::Text("**Finding 1, HIGH, here: a later one.**".into()),
            },
        );
        press(&mut app, KeyCode::Char('f'));
        let menu = pr_screen(&mut app).assistant.findings.clone().unwrap();
        let titles: Vec<_> = menu.findings.iter().map(|f| f.title.as_str()).collect();
        assert_eq!(titles, ["a later one"]);
    }

    #[test]
    fn only_findings_since_the_assistant_last_saw_the_pull_request_are_listed() {
        let mut app = reviewed("No findings here.");
        press(&mut app, KeyCode::Char('f'));
        assert!(pr_screen(&mut app).assistant.findings.is_none());
        assert!(status(&app).starts_with("No findings yet"));

        // A review's findings, then a new review that found none: the old
        // ones are about lines that may have moved.
        let mut app = reviewed(ANSWER);
        let Effect::Ask { turn, .. } = ask(&mut app, Ask::FullReview).unwrap() else {
            panic!("not a turn");
        };
        update(
            &mut app,
            Msg::Assistant {
                id: id(42),
                turn,
                event: AgentEvent::Text("All fine now.".into()),
            },
        );
        press(&mut app, KeyCode::Char('f'));
        assert!(pr_screen(&mut app).assistant.findings.is_none());
    }
}

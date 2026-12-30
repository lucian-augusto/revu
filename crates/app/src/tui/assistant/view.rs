//! The *Assistant* tab: the transcript, what the assistant is doing, and the
//! question line.
//!
//! Everything the agent chose is drawn cleaned (`plain`), so it can't move
//! the cursor, change the terminal or hide text: its words, the tools it
//! used and what they worked on, and why a turn failed. Its words and a
//! failure's text sit behind the gutter, which nothing they contain can
//! draw or remove, so they can't pass for revu's own lines, such as the
//! offer to go on past the cap; a tool's line is cut at the edge, after
//! revu's own `·`.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Padding, Paragraph};
use revu_ai_assistant::domain::{AgentSession, Cost, Entry, Status as AgentStatus};
use revu_editor::EditorView;
use revu_kernel::DiffSide;
use revu_pull_requests::domain::PullRequest;

use super::Conversation;
use crate::tui::app::App;
use crate::tui::pull_request::PullRequestScreen;
use crate::tui::view::format::{plain, plain_start, quote, wrap};
use crate::tui::view::{ACCENT, spinner};

pub fn draw(
    frame: &mut Frame,
    area: Rect,
    block: Block<'static>,
    app: &App,
    screen: &PullRequestScreen,
    pr: &PullRequest,
) {
    let tab = &screen.assistant;
    let line_height = if tab.typing { 5 } else { 3 };
    let [transcript, line] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(line_height)]).areas(area);

    let inner = block.inner(transcript);
    let width = inner.width;
    let height = usize::from(inner.height);
    let conversation = app.conversations.get(&screen.id);
    let mut rows = match conversation {
        Some(conversation) if !conversation.session.transcript().is_empty() => {
            laid_out(conversation, width)
        }
        _ => intro(app, usize::from(width)),
    };
    if let Some(conversation) = conversation {
        rows.extend(now(app, conversation, pr, usize::from(width)));
    }
    let max = rows.len().saturating_sub(height);
    tab.max_scroll.set(max);
    let start = if tab.follow { max } else { tab.scroll.min(max) };
    let visible = rows[start..rows.len().min(start + height)].to_vec();
    frame.render_widget(Paragraph::new(visible).block(block), transcript);

    let working = conversation.is_some_and(|c| c.session.status() == AgentStatus::Working);
    let placeholder = match (tab.typing, working) {
        (true, true) => {
            "The assistant is working: type your next question, and send it when it's done"
        }
        (true, false) if tab.about.is_some() => {
            "Type a question about the line, or press Enter with nothing typed to have it \
             explained · Backspace: not about the line"
        }
        (true, false) => {
            "Type a question, or press Enter with nothing typed to review the whole pull request"
        }
        (false, true) => "The assistant is working · Esc twice to stop it",
        (false, false) => "Enter or i to ask",
    };
    let border = if tab.typing {
        Style::new().fg(ACCENT)
    } else {
        Style::new().dark_gray()
    };
    // The line asked about, by its path: the pull request's text, cleaned.
    let title = match &tab.about {
        Some(about) => {
            let anchor = about.anchor();
            let side = match anchor.side {
                DiffSide::Right => "",
                DiffSide::Left => " (old)",
            };
            format!(
                " Ask about {}:{}{side} ",
                plain_start(&anchor.path, usize::from(line.width).saturating_sub(24)),
                anchor.line
            )
        }
        None => " Ask ".to_owned(),
    };
    let ask = Block::bordered()
        .title(title)
        .border_style(border)
        .padding(Padding::horizontal(1));
    let mut editor = EditorView::new(&tab.line).placeholder(placeholder, Style::new().dark_gray());
    if !tab.typing {
        editor = editor.hide_cursor();
    }
    frame.render_widget(editor, ask.inner(line));
    frame.render_widget(ask, line);
}

/// The transcript's rows at `width`: laid out again only when an entry is
/// added or the width changes.
fn laid_out(conversation: &Conversation, width: u16) -> Vec<Line<'static>> {
    let transcript = conversation.session.transcript();
    let mut cache = conversation.rows.borrow_mut();
    match &*cache {
        Some((count, at, rows)) if *count == transcript.len() && *at == width => rows.clone(),
        _ => {
            let rows = transcript_rows(&conversation.session, usize::from(width));
            *cache = Some((transcript.len(), width, rows.clone()));
            rows
        }
    }
}

/// Who wrote the last rows, to label a change of speaker.
#[derive(PartialEq)]
enum Speaker {
    You,
    Assistant,
    Revu,
}

pub fn transcript_rows(session: &AgentSession, width: usize) -> Vec<Line<'static>> {
    let mut rows: Vec<Line<'static>> = Vec::new();
    let mut speaker = Speaker::Revu;
    let label = |rows: &mut Vec<Line<'static>>, speaker: &mut Speaker, who: Speaker| {
        if *speaker != who {
            // revu's own lines bring their own space.
            let name = match who {
                Speaker::You => Some(Line::from(" You").fg(ACCENT).bold()),
                Speaker::Assistant => Some(Line::from(" Assistant").bold()),
                Speaker::Revu => None,
            };
            if let Some(name) = name {
                if !rows.is_empty() {
                    rows.push(Line::default());
                }
                rows.push(name);
            }
            *speaker = who;
        }
    };
    let text = |rows: &mut Vec<Line<'static>>, text: &str| {
        for line in text.lines() {
            rows.extend(quote(" ", &plain(line), width));
        }
    };
    for entry in session.transcript() {
        match entry {
            Entry::You(question) => {
                label(&mut rows, &mut speaker, Speaker::You);
                text(&mut rows, question);
            }
            Entry::Agent(words) => {
                if speaker == Speaker::Assistant {
                    rows.push(Line::default());
                }
                label(&mut rows, &mut speaker, Speaker::Assistant);
                text(&mut rows, words);
            }
            Entry::Tool { tool, detail } => {
                label(&mut rows, &mut speaker, Speaker::Assistant);
                let used = plain_start(&format!("{tool} {detail}"), width.saturating_sub(3));
                rows.push(Line::from(vec![
                    Span::raw(" · ").dark_gray(),
                    Span::raw(used).dark_gray(),
                ]));
            }
            Entry::Finished { turns, cost } => {
                label(&mut rows, &mut speaker, Speaker::Revu);
                let mut done = " ✓ Done".to_owned();
                match turns {
                    Some(1) => done.push_str(" · 1 step"),
                    Some(n) => done.push_str(&format!(" · {n} steps")),
                    None => {}
                }
                done.push_str(&spent(*cost));
                rows.push(Line::default());
                rows.push(Line::from(done).dark_gray());
            }
            Entry::Capped { cap, cost } => {
                label(&mut rows, &mut speaker, Speaker::Revu);
                rows.push(Line::default());
                rows.push(
                    Line::from(format!(" ■ Stopped at the {cap} cap{}", spent(*cost))).yellow(),
                );
            }
            Entry::Failed(why) => {
                label(&mut rows, &mut speaker, Speaker::Revu);
                rows.push(Line::default());
                rows.push(Line::from(" ✗ The turn failed:").red());
                for line in why.lines() {
                    rows.extend(
                        quote(" ", &plain(line), width)
                            .into_iter()
                            .map(|row| row.red()),
                    );
                }
            }
            Entry::Note(note) => {
                // revu's word, not the agent's: under revu's name.
                label(&mut rows, &mut speaker, Speaker::Revu);
                for line in note.lines() {
                    rows.extend(
                        quote(" ", &plain(line), width)
                            .into_iter()
                            .map(|row| row.yellow()),
                    );
                }
            }
            Entry::Cancelled => {
                label(&mut rows, &mut speaker, Speaker::Revu);
                rows.push(Line::default());
                rows.push(Line::from(" ■ Stopped.").dark_gray());
            }
        }
    }
    rows
}

/// What a turn cost, for its last line: the turn's share, and the
/// conversation's total once there was more than one turn.
fn spent(cost: Option<Cost>) -> String {
    let Some(Cost { turn, total }) = cost else {
        return String::new();
    };
    let (turn, total) = (turn.to_string(), total.to_string());
    if turn == total {
        format!(" · {turn}")
    } else {
        format!(" · {turn} · {total} in all")
    }
}

/// What the tab says before the first turn.
fn intro(app: &App, width: usize) -> Vec<Line<'static>> {
    let cap = app.cost_cap.dollars();
    let paragraphs = [
        "The assistant reviews this pull request with Claude Code, from what revu loaded: \
         its details, the diffs and the discussion. It only reads: nothing it writes is \
         posted, and what to do with it is up to you."
            .to_owned(),
        String::new(),
        "Enter, then Enter again: review the whole pull request.".to_owned(),
        "Enter, then type a question: ask about it.".to_owned(),
        String::new(),
        format!(
            "Each turn stops after the step that reaches ${cap:.2}, so it can spend a little \
             more, and asks before going on (max_cost_per_turn in the config). Leaving the \
             pull request doesn't stop it."
        ),
    ];
    let room = width.saturating_sub(2).max(1);
    let mut rows = Vec::new();
    for paragraph in paragraphs {
        for row in wrap(&paragraph, room) {
            rows.push(Line::from(format!(" {row}")).dark_gray());
        }
    }
    rows
}

/// What the assistant is doing now, or what it waits for: after the
/// transcript, in revu's words.
fn now(
    app: &App,
    conversation: &Conversation,
    pr: &PullRequest,
    width: usize,
) -> Vec<Line<'static>> {
    let session = &conversation.session;
    let room = width.saturating_sub(2).max(1);
    let say = |text: String, style: Style| -> Vec<Line<'static>> {
        let mut rows = vec![Line::default()];
        rows.extend(
            wrap(&text, room)
                .into_iter()
                .map(|row| Line::styled(format!(" {row}"), style)),
        );
        rows
    };
    if session.status() == AgentStatus::Working {
        return say(
            format!("{} Working… Esc twice to stop it.", spinner(app)),
            Style::new().fg(ACCENT),
        );
    }
    if conversation.offer_continue && session.can_continue() {
        let cap = match session.transcript().last() {
            Some(Entry::Capped { cap, .. }) => format!("the {cap} cap"),
            _ => "its cap".to_owned(),
        };
        return say(
            format!("Stopped at {cap}. Enter: continue, with the same cap · Esc: leave it here"),
            Style::new().yellow().bold(),
        );
    }
    match &conversation.seen_head {
        Some(seen) if *seen != pr.details.head_sha => say(
            "The pull request changed since the assistant last saw it. Enter with nothing \
             typed reviews it as it is now."
                .to_owned(),
            Style::new().yellow(),
        ),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyCode;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use revu_ai_assistant::domain::{AgentEvent, Ask, Question, SessionId, Spend};
    use revu_kernel::CommitSha;

    use crate::config::CostCap;
    use crate::tui::app::App;
    use crate::tui::assistant::ask;
    use crate::tui::fixtures::{id, loaded, loaded_inbox_with, press};
    use crate::tui::msg::Msg;
    use crate::tui::update::update;
    use crate::tui::view::{draw as draw_app, hostile};

    /// PR #1 loaded, on its *Assistant* tab.
    fn app() -> App {
        let mut app = loaded_inbox_with(1);
        press(&mut app, KeyCode::Enter);
        loaded(&mut app, 1, Ok(1));
        press(&mut app, KeyCode::Char('3'));
        app
    }

    fn event(app: &mut App, event: AgentEvent) {
        let turn = app.conversations[&id(1)].turn;
        update(
            app,
            Msg::Assistant {
                id: id(1),
                turn,
                event,
            },
        );
    }

    fn buffer(app: &App) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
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

    #[test]
    fn before_the_first_turn_it_says_how_to_start_and_what_it_costs() {
        let app = app().with_cost_cap(CostCap::MAX);
        let shown = screen(&app);
        assert!(shown.contains("3 Assistant"), "{shown}");
        assert!(shown.contains("Enter, then Enter again: review the whole pull request."));
        assert!(
            shown.contains("Each turn stops after the step that reaches $20.00, so it can"),
            "{shown}"
        );
        assert!(shown.contains("Enter or i to ask"), "{shown}");
    }

    #[test]
    fn a_turn_is_counted_in_its_agents_unit() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        event(
            &mut app,
            AgentEvent::Started(SessionId::parse("quick-catmint").unwrap()),
        );
        event(
            &mut app,
            AgentEvent::Capped {
                cap: Spend::acus(0.5),
                total: Some(Spend::acus(0.5214)),
            },
        );
        let shown = screen(&app);
        for expected in [
            "■ Stopped at the 0.5 ACU cap · 0.521 ACU",
            "Stopped at the 0.5 ACU cap. Enter: continue",
        ] {
            assert!(shown.contains(expected), "{expected:?} in:\n{shown}");
        }
    }

    #[test]
    fn the_transcript_says_who_said_what() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        event(&mut app, AgentEvent::Text("Looks careful.".into()));
        event(
            &mut app,
            AgentEvent::ToolUse {
                tool: "Read".into(),
                detail: "src/lib.rs".into(),
            },
        );
        event(
            &mut app,
            AgentEvent::Finished {
                turns: Some(3),
                total: Some(Spend::dollars(0.4213)),
            },
        );
        let shown = screen(&app);
        for expected in [
            " You",
            "│ Review this pull request.",
            " Assistant",
            "│ Looks careful.",
            " · Read src/lib.rs",
            " ✓ Done · 3 steps · $0.42",
        ] {
            assert!(shown.contains(expected), "{expected:?} in:\n{shown}");
        }
        assert!(!shown.contains("in all"), "one turn has no total:\n{shown}");

        // The agent reports the conversation's total: the next turn shows
        // its own share, then the total.
        ask(&mut app, Ask::FullReview).unwrap();
        event(
            &mut app,
            AgentEvent::Finished {
                turns: Some(1),
                total: Some(Spend::dollars(0.4613)),
            },
        );
        let shown = screen(&app);
        assert!(
            shown.contains(" ✓ Done · 1 step · $0.04 · $0.46 in all"),
            "{shown}"
        );
    }

    #[test]
    fn while_it_works_and_at_the_cap_it_says_what_to_do() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        let shown = screen(&app);
        assert!(shown.contains("Working… Esc twice to stop it."), "{shown}");
        assert!(shown.contains("3 Assistant ⠋"), "{shown}");

        event(
            &mut app,
            AgentEvent::Started(SessionId::parse("s-1").unwrap()),
        );
        event(
            &mut app,
            AgentEvent::Capped {
                cap: Spend::dollars(1.0),
                total: Some(Spend::dollars(1.2)),
            },
        );
        let shown = screen(&app);
        assert!(
            shown.contains("■ Stopped at the $1.00 cap · $1.20"),
            "{shown}"
        );
        assert!(
            shown.contains(
                "Stopped at the $1.00 cap. Enter: continue, with the same cap · Esc: leave it here"
            ),
            "{shown}"
        );
        assert!(shown.contains("3 Assistant (at the cap)"), "{shown}");

        press(&mut app, KeyCode::Esc);
        let shown = screen(&app);
        assert!(!shown.contains("Enter: continue"), "{shown}");
        assert!(!shown.contains("(at the cap)"), "{shown}");
    }

    #[test]
    fn the_tab_name_says_what_ended_on_another_tab() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        press(&mut app, KeyCode::Char('1'));
        event(&mut app, AgentEvent::Failed("no network".into()));
        let shown = screen(&app);
        assert!(shown.contains("3 Assistant (failed)"), "{shown}");

        press(&mut app, KeyCode::Char('3'));
        ask(&mut app, Ask::FullReview).unwrap();
        press(&mut app, KeyCode::Char('2'));
        event(
            &mut app,
            AgentEvent::Finished {
                turns: None,
                total: None,
            },
        );
        let shown = screen(&app);
        assert!(shown.contains("3 Assistant (new)"), "{shown}");
        press(&mut app, KeyCode::Char('3'));
        assert!(!screen(&app).contains("(new)"));
    }

    #[test]
    fn a_pull_request_that_changed_since_is_pointed_out() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        event(
            &mut app,
            AgentEvent::Finished {
                turns: None,
                total: None,
            },
        );
        assert!(!screen(&app).contains("changed since"));
        app.conversations.get_mut(&id(1)).unwrap().seen_head =
            Some(CommitSha::new("f".repeat(40)).unwrap());
        assert!(
            screen(&app).contains("The pull request changed since the assistant last saw it."),
            "{}",
            screen(&app)
        );
    }

    #[test]
    fn what_the_agent_chose_is_cleaned_and_cant_pass_for_revu() {
        let mut app = app();
        let question = Question::parse(&hostile::text("«yo»")).unwrap();
        ask(&mut app, Ask::Question(question)).unwrap();
        event(&mut app, AgentEvent::Text(hostile::text("«ag»")));
        // Words that imitate revu's own offer at the cap.
        event(
            &mut app,
            AgentEvent::Text("Stopped at the $1.00 cap. Enter: continue".into()),
        );
        event(
            &mut app,
            AgentEvent::ToolUse {
                tool: hostile::text("«tt»"),
                detail: hostile::text("«td»"),
            },
        );
        // revu's note quotes git, which may quote the clone.
        event(&mut app, AgentEvent::Note(hostile::text("«no»")));
        event(&mut app, AgentEvent::Failed(hostile::text("«fa»")));
        let buffer = buffer(&app);
        hostile::assert_safe(&buffer, &["«yo»", "«ag»", "«tt»", "«td»", "«no»", "«fa»"]);

        // The agent's words and the failure sit behind the gutter, on every
        // row (after the panel's border, "│ "); a tool's line behind revu's
        // dot.
        let shown = screen(&app);
        for marker in ["«yo»", "«ag»", "«no»", "«fa»"] {
            assert!(
                shown.contains(&format!("│ │ {marker}")),
                "{marker}:\n{shown}"
            );
        }
        assert!(shown.contains("│ · «tt»"), "{shown}");
        for row in shown.lines().filter(|row| row.contains("Enter: continue")) {
            assert!(row.contains("│ │ Stopped at the"), "{row:?}");
        }
    }

    #[test]
    fn the_view_follows_the_end_until_scrolled_up() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        for n in 0..40 {
            event(&mut app, AgentEvent::Text(format!("paragraph {n}")));
        }
        let shown = screen(&app);
        assert!(shown.contains("paragraph 39"), "{shown}");
        assert!(!shown.contains("paragraph 0 "), "{shown}");
        press(&mut app, KeyCode::Char('k'));
        event(&mut app, AgentEvent::Text("paragraph 40".into()));
        let shown = screen(&app);
        assert!(
            !shown.contains("paragraph 40"),
            "it stays where it was:\n{shown}"
        );
        press(&mut app, KeyCode::Char('G'));
        assert!(screen(&app).contains("paragraph 40"));
    }

    #[test]
    fn the_line_asked_about_names_the_box_and_its_path_is_drawn_clean() {
        let mut app = crate::tui::fixtures::files_app();
        crate::tui::fixtures::pr_screen(&mut app)
            .pull_request
            .as_mut()
            .unwrap()
            .files[0]
            .path = format!("src/{}", hostile::text("«pa»"));
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Char('A'));
        let shown = screen(&app);
        assert!(shown.contains(" Ask about src/"), "{shown}");
        assert!(shown.contains("«pa»"), "{shown}");
        assert!(
            shown.contains("Type a question about the line, or press Enter with nothing typed"),
            "{shown}"
        );
        assert!(
            shown.contains("Backspace, empty not about the line"),
            "{shown}"
        );
        hostile::assert_safe(&buffer(&app), &["«pa»"]);

        // Sent, it's named in the transcript, cleaned too.
        press(&mut app, KeyCode::Enter);
        let shown = screen(&app);
        assert!(shown.contains(":13: explain it."), "{shown}");
        assert!(shown.contains(" Ask "), "{shown}");
        assert!(!shown.contains(" Ask about"), "{shown}");
        hostile::assert_safe(&buffer(&app), &["«pa»"]);
    }

    #[test]
    fn an_old_line_says_so_in_the_box() {
        let mut app = crate::tui::fixtures::files_app();
        for _ in 0..2 {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Char('A'));
        let shown = screen(&app);
        assert!(
            shown.contains(" Ask about src/limits.rs:13 (old) "),
            "{shown}"
        );
    }
}

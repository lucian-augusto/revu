//! The *Assistant* tab's keys: the question line, scrolling, stopping a
//! turn, going on past the cap, and starting over.
//!
//! The agent starts only when asked: Enter on the question line, with a
//! question or with nothing typed for a full review, or Enter at the cap.
//! Stopping a turn and deleting a conversation ask first.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use revu_ai_assistant::domain::{
    Ask, LineAsk, MAX_QUESTION_CHARS, Question, Status as AgentStatus,
};

use super::{ask, close, question_line, stop};
use crate::tui::app::{App, Confirm, Screen, Status};
use crate::tui::msg::Effect;
use crate::tui::pull_request::PullRequestTab;
use crate::tui::update::PAGE;
use crate::tui::view::format::thousands;

/// Whether the question line on screen takes the keys.
pub fn is_typing(app: &App) -> bool {
    matches!(&app.screen, Screen::PullRequest(screen)
        if screen.tab == crate::tui::pull_request::PullRequestTab::Assistant
            && screen.assistant.typing)
}

/// Text pasted into the question line. Its line breaks stay: a question
/// may have several lines. What doesn't fit is said, so a question cut
/// off at the limit isn't sent without knowing.
pub fn paste(app: &mut App, text: &str) {
    if let Screen::PullRequest(screen) = &mut app.screen {
        let dropped = screen.assistant.line.insert_str(text);
        if dropped > 0 {
            app.status = Some(Status::error(format!(
                "{dropped} characters were left out: a question holds at most {}.",
                thousands(MAX_QUESTION_CHARS)
            )));
        }
    }
}

/// `A` on the Files tab: the line under the cursor goes with the next
/// question, and the question line opens on the *Assistant* tab. The line
/// and its commit are the diff on screen, as the reviewer sees it.
pub fn ask_about_line(app: &mut App) {
    let Screen::PullRequest(screen) = &mut app.screen else {
        return;
    };
    let Some(pull_request) = &screen.pull_request else {
        app.status = Some(Status::error("Wait for the pull request to load."));
        return;
    };
    match screen.cursor_excerpt() {
        Ok(excerpt) => {
            let about = LineAsk::new(
                excerpt.anchor,
                pull_request.details.head_sha.clone(),
                &excerpt.before,
                &excerpt.line,
                &excerpt.after,
                None,
            );
            screen.assistant.about = Some(about);
            screen.assistant.dropped = false;
            screen.assistant.typing = true;
            screen.assistant.follow = true;
            screen.tab = PullRequestTab::Assistant;
        }
        Err(why) => app.status = Some(Status::error(why)),
    }
}

/// A key while the question line takes them: Enter sends, Esc leaves it
/// (keeping the text), the rest edit it.
pub fn on_typing_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    let Screen::PullRequest(screen) = &mut app.screen else {
        return Vec::new();
    };
    let tab = &mut screen.assistant;
    if key.code != KeyCode::Backspace {
        tab.dropped = false;
    }
    match key.code {
        KeyCode::Esc => tab.typing = false,
        // Backspace with nothing typed lets the line asked about go. Said
        // in the status bar, as a held Backspace can get here unawares,
        // and Enter then starts a full review; said again while Backspace
        // goes on, since every key clears the status bar.
        KeyCode::Backspace
            if tab.line.text().is_empty() && (tab.about.is_some() || tab.dropped) =>
        {
            tab.about = None;
            tab.dropped = true;
            app.status = Some(Status::info(
                "No longer about the line: Enter with nothing typed reviews the whole pull \
                 request. A on a line attaches one again.",
            ));
        }
        KeyCode::Enter if key.modifiers == KeyModifiers::NONE => {
            // Nothing typed is a full review, or with a line, "explain
            // it"; something typed must be a question, which hidden
            // characters alone aren't.
            let typed = tab.line.text();
            let question = if typed.is_empty() {
                None
            } else {
                match Question::parse(typed) {
                    Ok(question) => Some(question),
                    Err(why) => {
                        app.status = Some(Status::error(why.to_string()));
                        return Vec::new();
                    }
                }
            };
            let question = match (&tab.about, question) {
                (Some(about), question) => Ask::AboutLine(LineAsk::new(
                    about.anchor().clone(),
                    about.commit().clone(),
                    about.before(),
                    about.line(),
                    about.after(),
                    question,
                )),
                (None, Some(question)) => Ask::Question(question),
                (None, None) => Ask::FullReview,
            };
            return match ask(app, question) {
                Ok(effect) => {
                    if let Screen::PullRequest(screen) = &mut app.screen {
                        screen.assistant.line = question_line();
                        screen.assistant.about = None;
                        screen.assistant.typing = false;
                        screen.assistant.follow = true;
                    }
                    vec![effect]
                }
                Err(why) => {
                    app.status = Some(Status::error(why));
                    Vec::new()
                }
            };
        }
        _ => {
            tab.line.handle_key(key);
        }
    }
    Vec::new()
}

/// A key on the *Assistant* tab outside the question line; `None` for one
/// the pull request screen handles (tabs, reviews, leaving).
pub fn on_key(app: &mut App, key: KeyEvent, armed: Option<Confirm>) -> Option<Vec<Effect>> {
    let Screen::PullRequest(screen) = &mut app.screen else {
        return None;
    };
    let id = screen.id.clone();
    let conversation = app.conversations.get_mut(&id);
    let working = conversation
        .as_ref()
        .is_some_and(|c| c.session.status() == AgentStatus::Working);
    let offered = conversation
        .as_ref()
        .is_some_and(|c| c.offer_continue && c.session.can_continue());
    let tab = &mut screen.assistant;
    match key.code {
        KeyCode::Enter if offered => {
            return Some(match ask(app, Ask::Continue) {
                Ok(effect) => {
                    if let Screen::PullRequest(screen) = &mut app.screen {
                        screen.assistant.follow = true;
                    }
                    vec![effect]
                }
                Err(why) => {
                    app.status = Some(Status::error(why));
                    Vec::new()
                }
            });
        }
        KeyCode::Enter | KeyCode::Char('i') => tab.typing = true,
        KeyCode::Esc if working => {
            if armed == Some(Confirm::StopTurn) {
                let effects = stop(app, &id);
                app.status = Some(Status::info(
                    "Stopped. What it wrote so far stays here; what it spent is spent.",
                ));
                return Some(effects);
            }
            app.armed = Some(Confirm::StopTurn);
            app.status = Some(Status::error("Esc again to stop the assistant."));
        }
        KeyCode::Esc if offered => {
            if let Some(conversation) = conversation {
                conversation.offer_continue = false;
            }
            app.status = Some(Status::info(
                "Left at the cap. Ask a question, or Enter with nothing typed to review again.",
            ));
        }
        KeyCode::Char('N') => {
            let started = conversation.is_some_and(|c| !c.session.transcript().is_empty());
            if !started {
                app.status = Some(Status::error("This conversation hasn't started yet."));
            } else if armed == Some(Confirm::NewConversation) {
                let effects = close(app, &id);
                if let Screen::PullRequest(screen) = &mut app.screen {
                    screen.assistant.scroll = 0;
                    screen.assistant.follow = true;
                }
                app.status = Some(Status::info(
                    "New conversation. The last one is deleted, here and on disk.",
                ));
                return Some(effects);
            } else {
                app.armed = Some(Confirm::NewConversation);
                let stops = if working { ", its turn stops," } else { "" };
                app.status = Some(Status::error(format!(
                    "N again to start a new conversation: this one{stops} is deleted, and \
                     the assistant forgets it."
                )));
            }
        }
        KeyCode::Char('f') => {
            if let Err(why) = super::findings::open(app) {
                app.status = Some(Status::error(why));
            }
        }
        KeyCode::Char('j') | KeyCode::Down => tab.scroll_by(1),
        KeyCode::Char('k') | KeyCode::Up => tab.scroll_by(-1),
        KeyCode::PageDown | KeyCode::Char(' ') => tab.scroll_by(PAGE),
        KeyCode::PageUp => tab.scroll_by(-PAGE),
        KeyCode::Char('g') | KeyCode::Home => tab.scroll_to_top(),
        KeyCode::Char('G') | KeyCode::End => tab.scroll_to_end(),
        _ => return None,
    }
    Some(Vec::new())
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use revu_ai_assistant::domain::{AgentEvent, Entry, SessionId, Spend};

    use super::*;
    use crate::tui::fixtures::{id, loaded, loaded_inbox_with, pr_screen, press};
    use crate::tui::msg::Msg;
    use crate::tui::update::update;

    /// PR #1 loaded, on its *Assistant* tab.
    fn app() -> App {
        let mut app = loaded_inbox_with(1);
        press(&mut app, KeyCode::Enter);
        loaded(&mut app, 1, Ok(1));
        press(&mut app, KeyCode::Char('3'));
        app
    }

    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, KeyCode::Char(c));
        }
    }

    fn event(app: &mut App, turn: u64, event: AgentEvent) {
        update(
            app,
            Msg::Assistant {
                id: id(1),
                turn,
                event,
            },
        );
    }

    fn asked(effects: &[Effect]) -> &Ask {
        match effects {
            [Effect::Ask { ask, .. }] => ask,
            other => panic!("not one turn: {other:?}"),
        }
    }

    fn status(app: &App) -> String {
        app.status
            .as_ref()
            .map(|s| s.text.clone())
            .unwrap_or_default()
    }

    fn transcript(app: &App) -> &[Entry] {
        app.conversations[&id(1)].session.transcript()
    }

    fn session(s: &str) -> SessionId {
        SessionId::parse(s).unwrap()
    }

    /// A first turn that started a session and stopped at the cap.
    fn capped() -> App {
        let mut app = app();
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        event(&mut app, 1, AgentEvent::Started(session("s-1")));
        event(
            &mut app,
            1,
            AgentEvent::Capped {
                cap: Spend::dollars(1.0),
                total: None,
            },
        );
        app
    }

    #[test]
    fn enter_twice_reviews_the_whole_pull_request() {
        let mut app = app();
        assert_eq!(press(&mut app, KeyCode::Enter), []);
        assert!(is_typing(&app));
        let effects = press(&mut app, KeyCode::Enter);
        assert_eq!(asked(&effects), &Ask::FullReview);
        assert!(!is_typing(&app));
    }

    #[test]
    fn a_question_is_sent_and_the_line_emptied() {
        let mut app = app();
        press(&mut app, KeyCode::Char('i'));
        // On the line, q and ? are text, not leaving or help.
        typed(&mut app, "q? ok");
        assert!(matches!(app.screen, Screen::PullRequest(_)));
        assert!(!app.show_help);
        let effects = press(&mut app, KeyCode::Enter);
        assert_eq!(
            asked(&effects),
            &Ask::Question(Question::parse("q? ok").unwrap())
        );
        assert_eq!(pr_screen(&mut app).assistant.line.text(), "");
    }

    #[test]
    fn esc_leaves_the_line_and_keeps_the_text() {
        let mut app = app();
        press(&mut app, KeyCode::Enter);
        typed(&mut app, "why");
        assert_eq!(press(&mut app, KeyCode::Esc), []);
        assert!(!is_typing(&app));
        assert!(matches!(app.screen, Screen::PullRequest(_)), "still here");
        assert!(app.conversations.is_empty(), "nothing asked");
        press(&mut app, KeyCode::Char('i'));
        assert_eq!(pr_screen(&mut app).assistant.line.text(), "why");
    }

    #[test]
    fn a_question_of_hidden_characters_isnt_one() {
        let mut app = app();
        press(&mut app, KeyCode::Enter);
        update(&mut app, Msg::Paste("\u{200B}\u{202E}".into()));
        assert_eq!(press(&mut app, KeyCode::Enter), []);
        assert_eq!(status(&app), "Type a question first.");
        assert!(is_typing(&app));
    }

    #[test]
    fn a_pasted_question_keeps_its_lines_but_only_on_the_line() {
        let mut app = app();
        update(&mut app, Msg::Paste("not typing".into()));
        assert_eq!(pr_screen(&mut app).assistant.line.text(), "");
        press(&mut app, KeyCode::Enter);
        update(&mut app, Msg::Paste("one\ntwo".into()));
        let effects = press(&mut app, KeyCode::Enter);
        assert_eq!(
            asked(&effects),
            &Ask::Question(Question::parse("one\ntwo").unwrap())
        );
    }

    #[test]
    fn a_paste_past_the_limit_says_what_was_left_out() {
        let mut app = app();
        press(&mut app, KeyCode::Enter);
        update(&mut app, Msg::Paste("x".repeat(MAX_QUESTION_CHARS + 20)));
        assert_eq!(
            pr_screen(&mut app).assistant.line.text().chars().count(),
            MAX_QUESTION_CHARS
        );
        assert_eq!(
            status(&app),
            "20 characters were left out: a question holds at most 4,000."
        );
    }

    #[test]
    fn the_next_question_waits_for_the_turn_and_keeps_its_text() {
        let mut app = app();
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        typed(&mut app, "next");
        assert_eq!(press(&mut app, KeyCode::Enter), []);
        assert_eq!(
            status(&app),
            "The assistant is still working: wait, or press Esc twice to stop it."
        );
        assert_eq!(pr_screen(&mut app).assistant.line.text(), "next");
    }

    #[test]
    fn esc_twice_stops_the_turn_and_then_esc_leaves() {
        let mut app = app();
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        assert_eq!(press(&mut app, KeyCode::Esc), []);
        assert_eq!(status(&app), "Esc again to stop the assistant.");
        assert!(matches!(app.screen, Screen::PullRequest(_)));
        // Another key takes it back.
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(press(&mut app, KeyCode::Esc), []);
        assert_eq!(
            press(&mut app, KeyCode::Esc),
            [Effect::StopAsk { id: id(1) }]
        );
        assert_eq!(transcript(&app).last(), Some(&Entry::Cancelled));
        assert!(matches!(app.screen, Screen::PullRequest(_)));
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.screen, Screen::Inbox));
    }

    #[test]
    fn at_the_cap_enter_goes_on_in_the_same_session() {
        let mut app = capped();
        let effects = press(&mut app, KeyCode::Enter);
        let [Effect::Ask { ask, resume, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        assert_eq!((ask, resume), (&Ask::Continue, &Some(session("s-1"))));
    }

    #[test]
    fn at_the_cap_esc_leaves_it_there() {
        let mut app = capped();
        assert_eq!(press(&mut app, KeyCode::Esc), []);
        assert!(matches!(app.screen, Screen::PullRequest(_)), "still here");
        assert!(!app.conversations[&id(1)].offer_continue);
        // Enter asks again, as before the cap.
        assert_eq!(press(&mut app, KeyCode::Enter), []);
        assert!(is_typing(&app));
    }

    #[test]
    fn n_asks_then_deletes_the_conversation() {
        let mut app = app();
        press(&mut app, KeyCode::Char('N'));
        assert_eq!(status(&app), "This conversation hasn't started yet.");

        let mut app = capped();
        assert_eq!(press(&mut app, KeyCode::Char('N')), []);
        assert_eq!(
            status(&app),
            "N again to start a new conversation: this one is deleted, and the assistant \
             forgets it."
        );
        assert_eq!(
            press(&mut app, KeyCode::Char('N')),
            [Effect::CloseConversation(session("s-1"))]
        );
        assert!(app.conversations.is_empty());
    }

    #[test]
    fn n_while_it_works_says_the_turn_stops() {
        let mut app = app();
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        event(&mut app, 1, AgentEvent::Started(session("s-1")));
        press(&mut app, KeyCode::Char('N'));
        assert!(status(&app).contains("this one, its turn stops, is deleted"));
        assert_eq!(
            press(&mut app, KeyCode::Char('N')),
            [
                Effect::StopAsk { id: id(1) },
                Effect::CloseConversation(session("s-1"))
            ]
        );
    }

    #[test]
    fn scrolling_follows_the_end_until_moved_up() {
        let mut app = app();
        pr_screen(&mut app).assistant.max_scroll.set(10);
        press(&mut app, KeyCode::Char('k'));
        let tab = &pr_screen(&mut app).assistant;
        assert_eq!((tab.scroll, tab.follow), (9, false));
        press(&mut app, KeyCode::Char('g'));
        assert_eq!(pr_screen(&mut app).assistant.scroll, 0);
        press(&mut app, KeyCode::PageDown);
        press(&mut app, KeyCode::PageDown);
        let tab = &pr_screen(&mut app).assistant;
        assert_eq!((tab.scroll, tab.follow), (10, true));
        press(&mut app, KeyCode::Char('g'));
        press(&mut app, KeyCode::Char('G'));
        assert!(pr_screen(&mut app).assistant.follow);
    }

    #[test]
    fn its_keys_are_only_its_tabs() {
        let mut app = app();
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Enter);
        assert!(!is_typing(&app));
        press(&mut app, KeyCode::Char('N'));
        assert_eq!(status(&app), "");
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        update(&mut app, Msg::Key(ctrl_c));
        assert!(app.should_quit);
    }

    /// PR #42 on its Files tab, the cursor on `+        new();`.
    fn on_new() -> App {
        let mut app = crate::tui::fixtures::files_app();
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        app
    }

    fn attached(app: &mut App) -> Option<LineAsk> {
        pr_screen(app).assistant.about.clone()
    }

    #[test]
    fn a_takes_the_line_and_its_diff_to_the_question_line() {
        let mut app = on_new();
        let head = pr_screen(&mut app)
            .pull_request
            .as_ref()
            .unwrap()
            .details
            .head_sha
            .clone();
        press(&mut app, KeyCode::Char('A'));
        let screen = pr_screen(&mut app);
        assert_eq!(screen.tab, PullRequestTab::Assistant);
        assert!(screen.assistant.typing);
        let about = attached(&mut app).unwrap();
        assert_eq!(about.anchor().to_string(), "src/limits.rs:13");
        assert_eq!(about.commit(), &head, "the commit on screen");
        assert_eq!(
            about.before(),
            ["12      pub fn check(&self) {", "13 -        old();"]
        );
        assert_eq!(about.line(), "13 +        new();");
        assert_eq!(about.after(), ["14 +        more();", "15      }"]);

        // Enter with nothing typed: explain it.
        let effects = press(&mut app, KeyCode::Enter);
        match asked(&effects) {
            Ask::AboutLine(line) => {
                assert_eq!(line.question(), None);
                assert_eq!(line.line(), "13 +        new();");
            }
            other => panic!("not about the line: {other:?}"),
        }
        assert_eq!(attached(&mut app), None, "sent with it");
    }

    #[test]
    fn a_question_typed_goes_with_the_line() {
        let mut app = on_new();
        press(&mut app, KeyCode::Char('A'));
        typed(&mut app, "Why?");
        let effects = press(&mut app, KeyCode::Enter);
        match asked(&effects) {
            Ask::AboutLine(line) => {
                assert_eq!(line.question().map(Question::as_str), Some("Why?"));
                assert_eq!(line.anchor().to_string(), "src/limits.rs:13");
            }
            other => panic!("not about the line: {other:?}"),
        }
    }

    #[test]
    fn backspace_on_an_empty_line_lets_the_line_go() {
        let mut app = on_new();
        press(&mut app, KeyCode::Char('A'));
        typed(&mut app, "x");
        press(&mut app, KeyCode::Backspace);
        assert!(attached(&mut app).is_some(), "it erased the x");
        assert_eq!(status(&app), "");
        press(&mut app, KeyCode::Backspace);
        assert_eq!(attached(&mut app), None);
        let note = "No longer about the line: Enter with nothing typed reviews the whole pull \
                    request. A on a line attaches one again.";
        assert_eq!(status(&app), note);
        // A held Backspace keeps it; any other key lets it go.
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Backspace);
        assert_eq!(status(&app), note);
        press(&mut app, KeyCode::Left);
        press(&mut app, KeyCode::Backspace);
        assert_eq!(status(&app), "");
        let effects = press(&mut app, KeyCode::Enter);
        assert_eq!(asked(&effects), &Ask::FullReview);
    }

    #[test]
    fn a_line_waits_with_its_text_when_the_assistant_is_busy() {
        let mut app = on_new();
        press(&mut app, KeyCode::Char('A'));
        press(&mut app, KeyCode::Enter);
        // Back on the diff, another line, while the first turn runs.
        press(&mut app, KeyCode::Char('2'));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('A'));
        typed(&mut app, "And this?");
        assert_eq!(press(&mut app, KeyCode::Enter), []);
        assert!(status(&app).starts_with("The assistant is still working"));
        assert_eq!(
            attached(&mut app).map(|a| a.anchor().to_string()),
            Some("src/limits.rs:14".into())
        );
        assert_eq!(pr_screen(&mut app).assistant.line.text(), "And this?");
    }

    #[test]
    fn a_has_to_be_on_a_line() {
        let mut app = crate::tui::fixtures::files_app();
        press(&mut app, KeyCode::Char('A'));
        assert_eq!(
            status(&app),
            "Move to a line to ask about it: this is a hunk's header."
        );
        assert_eq!(pr_screen(&mut app).tab, PullRequestTab::Files);
        assert_eq!(attached(&mut app), None);
        // The binary file has no diff.
        press(&mut app, KeyCode::Char('n'));
        press(&mut app, KeyCode::Char('A'));
        assert_eq!(
            status(&app),
            "This file has no diff to ask about here: o opens it on GitHub."
        );
    }
}

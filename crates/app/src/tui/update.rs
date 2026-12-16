//! The reducer: decides what a message changes and which effects follow.
//! No I/O happens here, so every key binding can be unit-tested.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::msg::{Effect, Msg};
use super::state::{App, Status};

const PAGE: isize = 10;

pub fn update(app: &mut App, msg: Msg) -> Vec<Effect> {
    match msg {
        Msg::Tick => {
            app.spinner = app.spinner.wrapping_add(1);
            Vec::new()
        }
        Msg::Key(key) => on_key(app, key),
        Msg::InboxLoaded { filter, result } => {
            app.inbox.receive(filter, result);
            Vec::new()
        }
        Msg::EffectFailed(error) => {
            app.status = Some(Status::error(error));
            Vec::new()
        }
    }
}

fn on_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.should_quit = true;
        return Vec::new();
    }
    if app.show_help {
        app.show_help = false;
        return Vec::new();
    }
    app.status = None;

    let inbox = &mut app.inbox;
    match key.code {
        KeyCode::Char('q') | KeyCode::Esc => app.should_quit = true,
        KeyCode::Char('?') => app.show_help = true,
        KeyCode::Char('j') | KeyCode::Down => inbox.active_mut().move_selection(1),
        KeyCode::Char('k') | KeyCode::Up => inbox.active_mut().move_selection(-1),
        KeyCode::PageDown => inbox.active_mut().move_selection(PAGE),
        KeyCode::PageUp => inbox.active_mut().move_selection(-PAGE),
        KeyCode::Char('g') | KeyCode::Home => inbox.active_mut().select_first(),
        KeyCode::Char('G') | KeyCode::End => inbox.active_mut().select_last(),
        KeyCode::Tab | KeyCode::Char('l') | KeyCode::Right => return inbox.next(),
        KeyCode::BackTab | KeyCode::Char('h') | KeyCode::Left => return inbox.previous(),
        KeyCode::Char(c @ '1'..='9') => return inbox.activate(c as usize - '1' as usize),
        KeyCode::Char('r') => return inbox.reload(),
        KeyCode::Char('o') => {
            // `WebUrl` was checked where it entered: https on github.com only.
            return match inbox.active().selected_item() {
                Some(pr) => vec![Effect::OpenUrl(pr.url.clone())],
                None => Vec::new(),
            };
        }
        KeyCode::Enter if inbox.active().selected_item().is_some() => {
            app.status = Some(Status::info(
                "The pull request view arrives in the next phase; press o to open it in the browser",
            ));
        }
        _ => {}
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use crossterm::event::KeyEvent;
    use revu_kernel::{PullRequestRef, WebUrl};
    use revu_pull_requests::domain::{InboxFilter, InboxPage, PullRequestSummary};

    use super::*;
    use crate::tui::state::LoadState;

    fn press(app: &mut App, code: KeyCode) -> Vec<Effect> {
        update(app, Msg::Key(KeyEvent::new(code, KeyModifiers::NONE)))
    }

    fn pr(number: u64) -> PullRequestSummary {
        PullRequestSummary {
            id: PullRequestRef::new("o/r".parse().unwrap(), number).unwrap(),
            title: format!("PR {number}"),
            author: "octocat".into(),
            url: WebUrl::parse(
                &format!("https://github.com/o/r/pull/{number}"),
                "github.com",
            )
            .unwrap(),
            is_draft: false,
            updated_at: Utc::now(),
            additions: 1,
            deletions: 1,
            review_decision: None,
        }
    }

    fn page(pull_requests: Vec<PullRequestSummary>) -> InboxPage {
        InboxPage {
            total_matches: pull_requests.len(),
            pull_requests,
            warnings: Vec::new(),
        }
    }

    fn loaded_app(numbers: &[u64]) -> App {
        let mut app = App::new();
        app.start();
        let items = numbers.iter().copied().map(pr).collect();
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(page(items)),
            },
        );
        app
    }

    #[test]
    fn startup_loads_only_the_first_tab() {
        let mut app = App::new();
        assert_eq!(
            app.start(),
            [Effect::LoadInbox(InboxFilter::ReviewRequested)]
        );
        assert_eq!(app.inbox.active().load, LoadState::Loading);
        assert_eq!(app.inbox.tabs[1].load, LoadState::NotLoaded);
    }

    #[test]
    fn switching_tabs_loads_each_tab_once() {
        let mut app = loaded_app(&[1]);
        assert_eq!(
            press(&mut app, KeyCode::Tab),
            [Effect::LoadInbox(InboxFilter::Involved)]
        );
        assert_eq!(app.inbox.active, 1);
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::Involved,
                result: Ok(page(vec![])),
            },
        );

        assert_eq!(press(&mut app, KeyCode::BackTab), []);
        assert_eq!(press(&mut app, KeyCode::Tab), []);
        assert_eq!(
            press(&mut app, KeyCode::Char('3')),
            [Effect::LoadInbox(InboxFilter::Authored)]
        );
        assert_eq!(press(&mut app, KeyCode::Char('9')), []);
        assert_eq!(app.inbox.active, 2);
    }

    #[test]
    fn selection_stays_within_the_list() {
        let mut app = loaded_app(&[1, 2, 3]);
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(app.inbox.active().selected, 0);
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::PageDown);
        assert_eq!(app.inbox.active().selected, 2);
        press(&mut app, KeyCode::Char('g'));
        assert_eq!(app.inbox.active().selected, 0);
        press(&mut app, KeyCode::Char('G'));
        assert_eq!(app.inbox.active().selected, 2);
    }

    #[test]
    fn reloading_keeps_items_and_clamps_the_selection() {
        let mut app = loaded_app(&[1, 2, 3]);
        press(&mut app, KeyCode::Char('G'));
        assert_eq!(
            press(&mut app, KeyCode::Char('r')),
            [Effect::LoadInbox(InboxFilter::ReviewRequested)]
        );
        assert_eq!(
            app.inbox.active().items.len(),
            3,
            "items stay visible while reloading"
        );
        assert_eq!(
            press(&mut app, KeyCode::Char('r')),
            [],
            "no duplicate request while loading"
        );

        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(page(vec![pr(1)])),
            },
        );
        assert_eq!(app.inbox.active().selected, 0);
    }

    #[test]
    fn load_errors_are_kept_on_the_tab() {
        let mut app = App::new();
        app.start();
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Err("boom".into()),
            },
        );
        assert_eq!(app.inbox.active().load, LoadState::Failed("boom".into()));
    }

    #[test]
    fn o_opens_the_selected_pull_request() {
        let mut app = loaded_app(&[7, 8]);
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(
            press(&mut app, KeyCode::Char('o')),
            [Effect::OpenUrl(
                WebUrl::parse("https://github.com/o/r/pull/8", "github.com").unwrap()
            )]
        );
    }

    #[test]
    fn help_closes_on_any_key_without_acting() {
        let mut app = loaded_app(&[1, 2]);
        press(&mut app, KeyCode::Char('?'));
        assert!(app.show_help);
        press(&mut app, KeyCode::Char('j'));
        assert!(!app.show_help);
        assert_eq!(app.inbox.active().selected, 0);
    }

    #[test]
    fn q_and_ctrl_c_quit() {
        let mut app = App::new();
        press(&mut app, KeyCode::Char('q'));
        assert!(app.should_quit);

        let mut app = App::new();
        app.show_help = true;
        update(
            &mut app,
            Msg::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        );
        assert!(app.should_quit);
    }
}

//! The PR list's keys.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use revu_pull_requests::domain::SortColumn;

use crate::tui::app::{App, Screen};
use crate::tui::change;
use crate::tui::msg::Effect;
use crate::tui::pull_request::PullRequestScreen;
use crate::tui::search::Outcome;
use crate::tui::update::PAGE;

use super::OpenBox;

pub(crate) fn on_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    let inbox = &mut app.inbox;
    match key.code {
        // A search is cleared before Esc quits.
        KeyCode::Esc if inbox.search.is_some() => inbox.clear_search(),
        KeyCode::Char('q') | KeyCode::Esc => app.should_quit = true,
        KeyCode::Char('/') => inbox.start_search(),
        // Every row shown is a match: n and N step through them, around
        // the ends, as in a search elsewhere.
        KeyCode::Char('n') if inbox.needle().is_some() => inbox.active_mut().step_match(1),
        KeyCode::Char('N') if inbox.needle().is_some() => inbox.active_mut().step_match(-1),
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
        KeyCode::Char('s') => inbox.open_sort_menu(),
        KeyCode::Char('o') => inbox.open_box = Some(OpenBox::new()),
        KeyCode::Char('O') => {
            // `WebUrl` was checked where it entered: https on github.com only.
            return match inbox.active().selected_item() {
                Some(pr) => vec![Effect::OpenUrl(pr.url.clone())],
                None => Vec::new(),
            };
        }
        KeyCode::Enter => {
            let picked = change::picked_on(inbox.active().filter);
            if let Some(summary) = inbox.active().selected_item() {
                let (screen, effect) = PullRequestScreen::open(summary, picked);
                app.screen = Screen::PullRequest(Box::new(screen));
                return vec![effect];
            }
        }
        KeyCode::Char('W') => return start_change(app),
        _ => {}
    }
    Vec::new()
}

/// Open the draft box on the selected row, if there is one.
fn start_change(app: &mut App) -> Vec<Effect> {
    let tab = app.inbox.active();
    let Some(id) = tab.selected_item().map(|pr| pr.id.clone()) else {
        return Vec::new();
    };
    let picked = change::picked_on(tab.filter);
    change::start(app, id, picked)
}

/// The search box takes every key while it's open, but those that move
/// through the list or between filters: the search applies to all of them.
pub(crate) fn on_search_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    let inbox = &mut app.inbox;
    let Some(search) = &mut inbox.search else {
        return Vec::new();
    };
    match search.on_key(key) {
        Outcome::Typed => inbox.refilter(),
        // Nothing to search for: Enter closes the box as Esc does.
        Outcome::Keep if search.needle().is_none() => inbox.clear_search(),
        Outcome::Keep => search.editing = false,
        Outcome::Clear => inbox.clear_search(),
        Outcome::Pass => match key.code {
            KeyCode::Down => inbox.active_mut().move_selection(1),
            KeyCode::Up => inbox.active_mut().move_selection(-1),
            KeyCode::PageDown => inbox.active_mut().move_selection(PAGE),
            KeyCode::PageUp => inbox.active_mut().move_selection(-PAGE),
            KeyCode::Tab => return inbox.next(),
            KeyCode::BackTab => return inbox.previous(),
            _ => {}
        },
    }
    Vec::new()
}

/// The sort menu takes every key while it's open.
pub(crate) fn on_sort_menu_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    let inbox = &mut app.inbox;
    let Some(menu) = &mut inbox.sort_menu else {
        return Vec::new();
    };
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        if key.code == KeyCode::Char('s') {
            inbox.sort_menu = None;
            return vec![Effect::SaveSort(inbox.sort)];
        }
        return Vec::new();
    }
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => menu.move_cursor(1),
        KeyCode::Char('k') | KeyCode::Up => menu.move_cursor(-1),
        KeyCode::Enter => {
            let column = menu.column();
            inbox.sort_by(column);
        }
        KeyCode::Char(c @ '1'..='9') => {
            if let Some(&column) = SortColumn::ALL.get(c as usize - '1' as usize) {
                inbox.sort_by(column);
            }
        }
        KeyCode::Char('s' | 'q') | KeyCode::Esc => inbox.sort_menu = None,
        _ => {}
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use revu_kernel::{PullRequestRef, WebUrl};
    use revu_pull_requests::domain::{
        CiReading, CiStatus, InboxFilter, InboxSort, RequiredCi, RequiredCiReport,
    };

    use crate::tui::app::{App, LoadState, Screen};
    use crate::tui::fixtures::{loaded_app, page, pr, pr_screen, press};
    use crate::tui::msg::{Effect, Msg};
    use crate::tui::update::update;

    use super::*;

    #[test]
    fn switching_tabs_loads_each_tab_once() {
        let mut app = App::new();
        app.start();
        // Before the first results: the tab switched to loads at once.
        assert_eq!(
            press(&mut app, KeyCode::Tab),
            [Effect::LoadInbox(InboxFilter::Involved)]
        );
        assert_eq!(app.inbox.active, 1);
        // The first results ask for their required checks, and load the
        // tabs not loading yet, once.
        assert_eq!(
            update(
                &mut app,
                Msg::InboxLoaded {
                    filter: InboxFilter::ReviewRequested,
                    result: Ok(page(vec![pr(1)])),
                },
            ),
            [
                Effect::LoadRequiredCi {
                    filter: InboxFilter::ReviewRequested,
                    pull_requests: vec![pr(1).id],
                },
                Effect::LoadInbox(InboxFilter::Authored),
                Effect::LoadInbox(InboxFilter::MyRepos),
            ]
        );
        // From then on, switching loads nothing.
        assert_eq!(press(&mut app, KeyCode::BackTab), []);
        assert_eq!(press(&mut app, KeyCode::Tab), []);
        assert_eq!(press(&mut app, KeyCode::Char('3')), []);
        assert_eq!(press(&mut app, KeyCode::Char('9')), []);
        assert_eq!(app.inbox.active, 2);
    }

    fn required(filter: InboxFilter, results: &[(u64, RequiredCi)], warnings: &[&str]) -> Msg {
        Msg::RequiredCiLoaded {
            filter,
            report: RequiredCiReport {
                results: results
                    .iter()
                    .map(|&(n, ci)| {
                        let reading = CiReading {
                            required: Some(ci),
                            all: None,
                        };
                        (pr(n).id, reading)
                    })
                    .collect(),
                warnings: warnings.iter().map(|w| (*w).to_owned()).collect(),
            },
        }
    }

    fn required_ci(app: &App, number: u64) -> Option<RequiredCi> {
        app.inbox
            .active()
            .items()
            .iter()
            .find(|item| item.id.number() == number)
            .and_then(|item| item.required_ci)
    }

    #[test]
    fn a_loaded_list_asks_for_its_required_checks_after() {
        let mut app = App::new();
        app.start();
        let effects = update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(page(vec![pr(2), pr(1)])),
            },
        );
        // The list is shown already; its required checks come next.
        assert_eq!(app.inbox.active().load, LoadState::Loaded);
        assert!(effects.contains(&Effect::LoadRequiredCi {
            filter: InboxFilter::ReviewRequested,
            pull_requests: vec![pr(1).id, pr(2).id],
        }));
        // Nothing to ask about an empty list, or a failed one.
        for result in [Ok(page(vec![])), Err("offline".to_owned())] {
            let effects = update(
                &mut app,
                Msg::InboxLoaded {
                    filter: InboxFilter::Involved,
                    result,
                },
            );
            assert!(
                !effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::LoadRequiredCi { .. }))
            );
        }
    }

    #[test]
    fn required_checks_fill_in_and_sort_again_when_sorted_by_ci() {
        let mut app = loaded_app(&[1, 2, 3]);
        press(&mut app, KeyCode::Char('s'));
        press(&mut app, KeyCode::Char('5'));
        assert_eq!(app.inbox.sort.column, SortColumn::Ci);
        press(&mut app, KeyCode::Char('G'));
        assert_eq!(selected_number(&app), Some(3));

        update(
            &mut app,
            required(
                InboxFilter::ReviewRequested,
                &[
                    (3, RequiredCi::Failed),
                    (2, RequiredCi::Passed),
                    (9, RequiredCi::Failed),
                ],
                &["required checks of 1 pull request(s) could not be read"],
            ),
        );
        // Failed, passed, then unknown; the selection follows #3.
        assert_eq!(numbers(&app, 0), [3, 2, 1]);
        assert_eq!(selected_number(&app), Some(3));
        assert_eq!(required_ci(&app, 1), None);
        assert_eq!(
            app.inbox.active().page.warnings,
            ["required checks of 1 pull request(s) could not be read"]
        );
    }

    #[test]
    fn the_dimmed_status_comes_with_the_checks_and_survives_a_refresh() {
        let reading = |all| Msg::RequiredCiLoaded {
            filter: InboxFilter::ReviewRequested,
            report: RequiredCiReport {
                results: vec![(
                    pr(1).id,
                    CiReading {
                        required: Some(RequiredCi::NoneRequired),
                        all: Some(all),
                    },
                )],
                warnings: vec![],
            },
        };
        let all = |app: &App| app.inbox.active().items()[0].ci;
        let mut app = loaded_app(&[1]);
        // The list itself carries no CI.
        assert_eq!(all(&app), None);
        update(&mut app, reading(CiStatus::Running));
        assert_eq!(all(&app), Some(CiStatus::Running));
        press(&mut app, KeyCode::Char('r'));
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(page(vec![pr(1)])),
            },
        );
        assert_eq!(
            all(&app),
            Some(CiStatus::Running),
            "kept until the new reading"
        );
        update(&mut app, reading(CiStatus::Passed));
        assert_eq!(all(&app), Some(CiStatus::Passed));
    }

    #[test]
    fn a_refresh_keeps_the_last_required_checks_until_new_ones_arrive() {
        let mut app = loaded_app(&[1, 2]);
        update(
            &mut app,
            required(
                InboxFilter::ReviewRequested,
                &[(1, RequiredCi::Passed)],
                &[],
            ),
        );
        press(&mut app, KeyCode::Char('r'));
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(page(vec![pr(1), pr(2)])),
            },
        );
        assert_eq!(required_ci(&app, 1), Some(RequiredCi::Passed));
        update(
            &mut app,
            required(
                InboxFilter::ReviewRequested,
                &[(1, RequiredCi::Failed)],
                &[],
            ),
        );
        assert_eq!(required_ci(&app, 1), Some(RequiredCi::Failed));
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
            app.inbox.active().items().len(),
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
    fn shift_o_opens_the_selected_pull_request_in_the_browser() {
        let mut app = loaded_app(&[7, 8]);
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(
            press(&mut app, KeyCode::Char('O')),
            [Effect::OpenUrl(
                WebUrl::parse("https://github.com/o/r/pull/8", "github.com").unwrap()
            )]
        );
    }

    #[test]
    fn enter_opens_the_selected_pull_request() {
        let mut app = loaded_app(&[7, 8]);
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            [Effect::LoadPullRequest(
                PullRequestRef::new("o/r".parse().unwrap(), 8).unwrap()
            )]
        );
        let screen = pr_screen(&mut app);
        assert_eq!(screen.title, "PR 8", "the inbox title shows while loading");
        assert_eq!(screen.load, LoadState::Loading);
    }

    #[test]
    fn enter_on_an_empty_list_does_nothing() {
        let mut app = loaded_app(&[]);
        assert_eq!(press(&mut app, KeyCode::Enter), []);
        assert!(matches!(app.screen, Screen::Inbox));
    }

    fn numbers(app: &App, tab: usize) -> Vec<u64> {
        app.inbox.tabs[tab]
            .items()
            .iter()
            .map(|pr| pr.id.number())
            .collect()
    }

    fn selected_number(app: &App) -> Option<u64> {
        app.inbox.active().selected_item().map(|pr| pr.id.number())
    }

    #[test]
    fn s_opens_the_sort_menu_on_the_column_sorted_by() {
        let mut app = loaded_app(&[1]);
        assert_eq!(press(&mut app, KeyCode::Char('s')), []);
        let menu = app.inbox.sort_menu.expect("menu open");
        assert_eq!(menu.column(), SortColumn::Age);
    }

    #[test]
    fn a_number_sorts_by_its_column_and_again_reverses() {
        let mut app = loaded_app(&[2, 3, 1]);
        press(&mut app, KeyCode::Char('s'));
        press(&mut app, KeyCode::Char('1'));
        assert!(app.inbox.sort_menu.is_none(), "picking closes the menu");
        assert_eq!(numbers(&app, 0), [1, 2, 3]);

        press(&mut app, KeyCode::Char('s'));
        press(&mut app, KeyCode::Char('1'));
        assert_eq!(numbers(&app, 0), [3, 2, 1]);
    }

    #[test]
    fn enter_sorts_by_the_column_under_the_cursor() {
        let mut app = loaded_app(&[1]);
        press(&mut app, KeyCode::Char('s'));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.inbox.sort_menu.unwrap().column(), SortColumn::Age);
        for _ in 0..SortColumn::ALL.len() - 1 {
            press(&mut app, KeyCode::Char('k'));
        }
        assert_eq!(
            app.inbox.sort_menu.unwrap().column(),
            SortColumn::PullRequest
        );
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.inbox.sort.column, SortColumn::Title);
    }

    #[test]
    fn the_sort_menu_takes_every_key_and_closes_without_sorting() {
        let mut app = loaded_app(&[1, 2]);
        for close in [KeyCode::Esc, KeyCode::Char('q'), KeyCode::Char('s')] {
            press(&mut app, KeyCode::Char('s'));
            assert_eq!(press(&mut app, KeyCode::Char('r')), [], "no reload");
            assert_eq!(press(&mut app, KeyCode::Char('9')), [], "no such column");
            press(&mut app, KeyCode::Char('?'));
            assert!(!app.show_help);
            press(&mut app, close);
            assert!(app.inbox.sort_menu.is_none(), "{close:?} closes");
            assert!(!app.should_quit, "{close:?} doesn't quit");
            assert_eq!(app.inbox.sort, InboxSort::default());
        }
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    #[test]
    fn ctrl_s_in_the_sort_menu_saves_the_sort_shown() {
        let mut app = loaded_app(&[1, 2]);
        press(&mut app, KeyCode::Char('s'));
        press(&mut app, KeyCode::Char('6'));
        press(&mut app, KeyCode::Char('s'));
        // The cursor is on another column: the sort shown is what's saved.
        press(&mut app, KeyCode::Char('k'));
        let review = InboxSort::default().pick(SortColumn::Review);
        assert_eq!(
            update(&mut app, Msg::Key(ctrl('s'))),
            [Effect::SaveSort(review)]
        );
        assert!(app.inbox.sort_menu.is_none());
        assert_eq!(app.inbox.sort, review);
    }

    #[test]
    fn other_ctrl_keys_in_the_sort_menu_do_nothing() {
        let mut app = loaded_app(&[1, 2]);
        press(&mut app, KeyCode::Char('s'));
        for c in ['j', 'q', '1', 'r'] {
            assert_eq!(update(&mut app, Msg::Key(ctrl(c))), []);
        }
        assert!(app.inbox.sort_menu.is_some());
        assert_eq!(app.inbox.sort, InboxSort::default());
    }

    #[test]
    fn a_saved_sort_orders_the_list_from_the_start() {
        let by_number = InboxSort::default()
            .pick(SortColumn::PullRequest)
            .pick(SortColumn::PullRequest);
        let mut app = App::new().with_sort(by_number);
        app.start();
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(page(vec![pr(1), pr(3), pr(2)])),
            },
        );
        assert_eq!(numbers(&app, 0), [3, 2, 1]);
    }

    #[test]
    fn the_selection_follows_its_pull_request_when_the_order_changes() {
        let mut app = loaded_app(&[1, 2, 3]);
        press(&mut app, KeyCode::Char('s'));
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char('g'));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(selected_number(&app), Some(2));

        press(&mut app, KeyCode::Char('G'));
        press(&mut app, KeyCode::Char('s'));
        press(&mut app, KeyCode::Char('1'));
        assert_eq!(numbers(&app, 0), [3, 2, 1]);
        assert_eq!(selected_number(&app), Some(3));

        // A reload comes back in the default order and is sorted again.
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('r'));
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(page(vec![pr(1), pr(4), pr(2), pr(3)])),
            },
        );
        assert_eq!(numbers(&app, 0), [4, 3, 2, 1]);
        assert_eq!(selected_number(&app), Some(2));
    }

    #[test]
    fn every_tab_shares_the_sort() {
        let mut app = loaded_app(&[1, 2]);
        for _ in 0..2 {
            press(&mut app, KeyCode::Char('s'));
            press(&mut app, KeyCode::Char('1'));
        }
        press(&mut app, KeyCode::Tab);
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::Involved,
                result: Ok(page(vec![pr(5), pr(7), pr(6)])),
            },
        );
        assert_eq!(numbers(&app, 1), [7, 6, 5]);
        assert_eq!(numbers(&app, 0), [2, 1]);
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, KeyCode::Char(c));
        }
    }

    fn shown(app: &App) -> Vec<u64> {
        app.inbox
            .active()
            .shown()
            .map(|pr| pr.id.number())
            .collect()
    }

    fn selected(app: &App) -> Option<u64> {
        app.inbox.active().selected_item().map(|pr| pr.id.number())
    }

    /// Ten to twelve, with titles and authors to search: 12 by "ana".
    fn searchable() -> App {
        let mut app = loaded_app(&[]);
        let mut items: Vec<_> = (10..=12).map(pr).collect();
        items[0].title = "Move to gRPC".into();
        items[1].title = "Fix the \u{200B}cache".into();
        items[2].author = "ana".into();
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
    fn slash_narrows_the_list_by_title_name_or_author_as_shown() {
        let mut app = searchable();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "GRPC");
        assert_eq!(shown(&app), [10], "the title, any case");
        assert_eq!(selected(&app), Some(10));

        app.inbox.search.as_mut().unwrap().editor.set_text("o/r#11");
        app.inbox.refilter();
        assert_eq!(shown(&app), [11], "the name");
        app.inbox.search.as_mut().unwrap().editor.set_text("ANA");
        app.inbox.refilter();
        assert_eq!(shown(&app), [12], "the author");
        // As drawn: the hidden character in the title doesn't hide it.
        app.inbox
            .search
            .as_mut()
            .unwrap()
            .editor
            .set_text("the cache");
        app.inbox.refilter();
        assert_eq!(shown(&app), [11]);
        app.inbox
            .search
            .as_mut()
            .unwrap()
            .editor
            .set_text("nothing like it");
        app.inbox.refilter();
        assert_eq!(shown(&app), Vec::<u64>::new());
        assert_eq!(selected(&app), None);
        assert_eq!(press(&mut app, KeyCode::Enter), [], "nothing to open");
    }

    #[test]
    fn in_the_box_every_letter_is_text() {
        let mut app = searchable();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "q?jkgso/r");
        assert!(!app.should_quit);
        assert!(!app.show_help);
        assert!(app.inbox.sort_menu.is_none());
        assert_eq!(
            app.inbox.search.as_ref().unwrap().editor.text(),
            "q?jkgso/r"
        );
    }

    #[test]
    fn arrows_move_and_enter_keeps_the_search_for_the_lists_keys() {
        let mut app = searchable();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "o/r#1");
        press(&mut app, KeyCode::Down);
        assert_eq!(selected(&app), Some(11));
        press(&mut app, KeyCode::Enter);
        assert!(!app.inbox.is_typing_search());
        // The list's keys again, on the narrowed list.
        press(&mut app, KeyCode::Char('G'));
        assert_eq!(selected(&app), Some(12));
        // `/` goes back to the same search.
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "2");
        assert_eq!(shown(&app), [12]);
        press(&mut app, KeyCode::Enter);
        let effects = press(&mut app, KeyCode::Enter);
        assert!(
            matches!(effects[..], [Effect::LoadPullRequest(_)]),
            "{effects:?}"
        );
        assert_eq!(pr_screen(&mut app).id.number(), 12);
    }

    #[test]
    fn esc_clears_the_search_keeping_the_selection_then_quits() {
        let mut app = searchable();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "ana");
        press(&mut app, KeyCode::Esc);
        assert!(app.inbox.search.is_none());
        assert_eq!(shown(&app), [10, 11, 12]);
        assert_eq!(selected(&app), Some(12), "still the one found");
        assert!(!app.should_quit);

        // Kept with Enter, Esc clears it too, and only then quits.
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "grpc");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Esc);
        assert!(app.inbox.search.is_none());
        assert!(!app.should_quit);
        press(&mut app, KeyCode::Esc);
        assert!(app.should_quit);
    }

    #[test]
    fn once_kept_n_and_n_step_through_the_matches_around_the_ends() {
        let mut app = searchable();
        press(&mut app, KeyCode::Char('n'));
        press(&mut app, KeyCode::Char('N'));
        assert_eq!(selected(&app), Some(10), "no search: nothing to step");

        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "o/r#1n");
        assert_eq!(
            app.inbox.search.as_ref().unwrap().editor.text(),
            "o/r#1n",
            "while typing, n is a letter"
        );
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Enter);
        assert_eq!(shown(&app), [10, 11, 12]);
        let mut seen = Vec::new();
        for _ in 0..4 {
            press(&mut app, KeyCode::Char('n'));
            seen.push(selected(&app).unwrap());
        }
        assert_eq!(seen, [11, 12, 10, 11]);
        let mut seen = Vec::new();
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('N'));
            seen.push(selected(&app).unwrap());
        }
        assert_eq!(seen, [10, 12, 11]);

        // A search that finds nothing: n has nowhere to go.
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "zzz");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(selected(&app), None);
    }

    #[test]
    fn enter_on_an_empty_search_closes_it() {
        let mut app = searchable();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "  ");
        assert_eq!(shown(&app), [10, 11, 12], "nothing to search for yet");
        press(&mut app, KeyCode::Enter);
        assert!(app.inbox.search.is_none());
    }

    #[test]
    fn the_search_narrows_every_filter_even_one_loaded_later() {
        let mut app = searchable();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "ana");
        // Tab changes filter while typing. That tab is already loading in
        // the background, since the first tab's results arrived.
        assert_eq!(press(&mut app, KeyCode::Tab), []);
        assert_eq!(app.inbox.active().filter, InboxFilter::Involved);
        assert_eq!(app.inbox.active().load, LoadState::Loading);
        let mut items: Vec<_> = (20..=22).map(pr).collect();
        items[1].author = "Ana".into();
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::Involved,
                result: Ok(page(items)),
            },
        );
        assert_eq!(shown(&app), [21]);
        press(&mut app, KeyCode::BackTab);
        assert_eq!(shown(&app), [12]);
        assert_eq!(app.inbox.search.as_ref().unwrap().editor.text(), "ana");
    }

    #[test]
    fn sorting_and_reloading_keep_the_search() {
        let mut app = searchable();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "the");
        press(&mut app, KeyCode::Enter);
        assert_eq!(shown(&app), [11]);
        app.inbox
            .sort_by(revu_pull_requests::domain::SortColumn::PullRequest);
        assert_eq!(shown(&app), [11], "sorted, still searched");
        assert_eq!(selected(&app), Some(11));

        let mut items: Vec<_> = (10..=13).map(pr).collect();
        items[1].title = "Fix the cache".into();
        items[3].title = "Then more".into();
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(page(items)),
            },
        );
        let mut found = shown(&app);
        found.sort_unstable();
        assert_eq!(found, [11, 13], "reloaded, still searched");
        assert_eq!(selected(&app), Some(11));
    }

    #[test]
    fn the_open_box_takes_keys_and_pastes_over_a_search() {
        let mut app = searchable();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "grpc");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('o'));
        assert!(app.inbox.open_box.is_some());
        // A search kept, the box open on top: the box gets it all.
        app.inbox.search.as_mut().unwrap().editing = true;
        update(&mut app, Msg::Paste("o/r#11".into()));
        press(&mut app, KeyCode::Char('x'));
        let open_box = app.inbox.open_box.as_ref().unwrap();
        assert_eq!(open_box.editor.text(), "o/r#11x");
        assert_eq!(app.inbox.search.as_ref().unwrap().editor.text(), "grpc");
        assert_eq!(shown(&app), [10]);
        // Esc closes the box, and the search is still on.
        press(&mut app, KeyCode::Esc);
        assert!(app.inbox.open_box.is_none());
        assert!(app.inbox.search.is_some());
    }

    #[test]
    fn a_paste_goes_into_the_search_box_on_one_line() {
        let mut app = searchable();
        update(&mut app, Msg::Paste("grpc".into()));
        assert!(app.inbox.search.is_none(), "no box, no paste");
        press(&mut app, KeyCode::Char('/'));
        update(&mut app, Msg::Paste("gR\nPC".into()));
        assert_eq!(shown(&app), [10]);
    }
}

//! Marking a pull request ready for review, or a draft again: a box that
//! reads GitHub's facts first, then sends the one change once.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Block, Clear, Paragraph};
use revu_kernel::PullRequestRef;
use revu_pull_requests::domain::{ChangeError, ChangeOptions, InboxFilter, Picked, Refusal};

use super::app::{App, Screen, Status};
use super::msg::Effect;
use crate::tui::view::format::plain;
use crate::tui::view::{ACCENT, centered, spinner};

/// The box for a draft-state change, open until the change is sent or dropped.
#[derive(Debug)]
pub struct ChangeBox {
    pub id: PullRequestRef,
    pub picked: Picked,
    pub stage: Stage,
}

/// Where the box is: reading GitHub's facts, ready to send, or sending.
#[derive(Debug)]
pub enum Stage {
    Reading,
    Ready { options: Box<ChangeOptions> },
    Sending,
}

/// Where a pull request is picked: on the My repos tab, or any other.
pub fn picked_on(filter: InboxFilter) -> Picked {
    match filter {
        InboxFilter::MyRepos => Picked::MyRepos,
        _ => Picked::Elsewhere,
    }
}

/// Open the box for `id`, and read GitHub's facts about it.
pub fn start(app: &mut App, id: PullRequestRef, picked: Picked) -> Vec<Effect> {
    app.change = Some(ChangeBox {
        id: id.clone(),
        picked,
        stage: Stage::Reading,
    });
    vec![Effect::LoadChangeOptions(id)]
}

/// Keys while the box is open: it takes every key, and only its own keys
/// do anything.
pub fn on_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    let Some(mut change) = app.change.take() else {
        return Vec::new();
    };
    let cancel = matches!(key.code, KeyCode::Esc | KeyCode::Char('q'));
    let mut sent = None;
    match &mut change.stage {
        Stage::Reading if cancel => return Vec::new(),
        Stage::Reading | Stage::Sending => {}
        Stage::Ready { .. } if cancel => return Vec::new(),
        Stage::Ready { options } => {
            if key.code == KeyCode::Char('W') {
                match options.toggle_draft(change.picked) {
                    Ok(draft) => sent = Some(Effect::SetDraft(draft)),
                    Err(why) => {
                        app.status = Some(Status::error(refused(&change.id, why)));
                        return Vec::new();
                    }
                }
            }
        }
    }
    match sent {
        Some(effect) => {
            change.stage = Stage::Sending;
            app.change = Some(change);
            vec![effect]
        }
        None => {
            app.change = Some(change);
            Vec::new()
        }
    }
}

/// GitHub's facts arrived: offer the change, or close the box with the
/// reason not to.
pub fn options_loaded(
    app: &mut App,
    id: PullRequestRef,
    result: Result<Box<ChangeOptions>, String>,
) {
    let Some(change) = app.change.take() else {
        return;
    };
    if change.id != id || !matches!(change.stage, Stage::Reading) {
        app.change = Some(change);
        return;
    }
    let options = match result {
        Ok(options) => options,
        Err(error) => {
            app.status = Some(Status::error(format!("Could not read {id}: {error}")));
            return;
        }
    };
    match options.toggle_draft(change.picked) {
        Ok(_) => {
            app.change = Some(ChangeBox {
                stage: Stage::Ready { options },
                ..change
            });
        }
        Err(why) => app.status = Some(Status::error(refused(&id, why))),
    }
}

/// GitHub's answer to a draft-state change. Done: the list shows it at
/// once. Not done: the list keeps what it showed; a pull request that may
/// have changed is reloaded if its screen is shown.
pub fn draft_set(
    app: &mut App,
    id: PullRequestRef,
    to_draft: bool,
    result: Result<(), ChangeError>,
) -> Vec<Effect> {
    if app.change.as_ref().is_some_and(|change| change.id == id) {
        app.change = None;
    }
    match &result {
        Ok(()) => {
            app.inbox.set_draft(&id, to_draft);
            app.status = Some(Status::info(if to_draft {
                format!("{id} is a draft again.")
            } else {
                format!("{id} is ready for review.")
            }));
        }
        Err(error) => {
            app.status = Some(Status::error(format!("{id} not changed: {error}")));
            if !error.may_have_changed() {
                return Vec::new();
            }
        }
    }
    match &mut app.screen {
        Screen::PullRequest(screen) if screen.id == id => screen.reload(),
        _ => Vec::new(),
    }
}

/// Why a change is refused, in the status bar's words.
fn refused(id: &PullRequestRef, why: Refusal) -> String {
    format!("{id} can't be changed: {why}.")
}

/// The box's width, less on a narrow terminal.
const WIDTH: u16 = 60;

/// The box over the screen: what is changed, and how to confirm it.
pub fn draw(frame: &mut Frame, app: &App, change: &ChangeBox) {
    let (body, keys) = content(app, change);
    let width = WIDTH.min(frame.area().width.saturating_sub(4));
    let area = centered(frame.area(), width, body.len() as u16 + 2);
    let block = Block::bordered()
        .title(format!(" {} ", change.id))
        .title_bottom(Line::from(keys).right_aligned())
        .border_style(Style::new().fg(ACCENT));
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(body).block(block), area);
}

/// The body lines and the bottom hint.
fn content(app: &App, change: &ChangeBox) -> (Vec<Line<'static>>, &'static str) {
    let options = match &change.stage {
        Stage::Reading => {
            let reading = format!(" {} Reading it from GitHub…", spinner(app));
            return (vec![Line::from(reading)], " Esc cancel ");
        }
        Stage::Sending => {
            return (vec![Line::from(format!(" {} Changing…", spinner(app)))], "");
        }
        Stage::Ready { options } => options,
    };
    let sentence = if options.is_draft {
        "Marks it ready for review."
    } else {
        "Converts it back to a draft."
    };
    let body = vec![
        Line::from(format!(" “{}”", plain(&options.title))),
        Line::from(format!(" {sentence}")),
    ];
    (body, " W confirm · Esc cancel ")
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use revu_pull_requests::domain::{ChangeError, Picked, PullRequestState};

    use super::*;
    use crate::tui::app::LoadState;
    use crate::tui::fixtures::{
        self, loaded, loaded_app, loaded_inbox_with, page, pr, pr_screen, press, summary,
    };
    use crate::tui::msg::Msg;
    use crate::tui::update::update;
    use crate::tui::view::{self, hostile};

    /// What GitHub says about PR #42: its node id, mine, and a draft or not.
    fn read(is_draft: bool) -> ChangeOptions {
        ChangeOptions {
            id: fixtures::id(42),
            node_id: "PR_kwDO42".into(),
            title: "PR 42".into(),
            state: PullRequestState::Open,
            is_draft,
            authored_by_me: true,
        }
    }

    fn options(app: &mut App, result: Result<ChangeOptions, &str>) {
        options_loaded(
            app,
            fixtures::id(42),
            result.map(Box::new).map_err(str::to_owned),
        );
    }

    /// PR #42 on the list, with the box read and ready.
    fn ready(is_draft: bool) -> App {
        let mut app = loaded_inbox_with(42);
        press(&mut app, KeyCode::Char('W'));
        options(&mut app, Ok(read(is_draft)));
        app
    }

    fn change_box(app: &App) -> &ChangeBox {
        app.change.as_ref().expect("the box is open")
    }

    fn stage_is(app: &App, want: fn(&Stage) -> bool) -> bool {
        app.change
            .as_ref()
            .is_some_and(|change| want(&change.stage))
    }

    fn status(app: &App) -> String {
        app.status
            .as_ref()
            .map_or(String::new(), |s| s.text.clone())
    }

    #[test]
    fn w_on_the_selected_row_opens_the_box_at_reading() {
        let mut app = loaded_app(&[1, 2]);
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(
            press(&mut app, KeyCode::Char('W')),
            [Effect::LoadChangeOptions(pr(2).id)]
        );
        assert_eq!(change_box(&app).picked, Picked::Elsewhere);
        assert!(stage_is(&app, |s| matches!(s, Stage::Reading)));
    }

    #[test]
    fn the_my_repos_tab_picks_for_my_repos() {
        let mut app = loaded_app(&[1]);
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::MyRepos,
                result: Ok(page(vec![pr(5)])),
            },
        );
        press(&mut app, KeyCode::Char('4'));
        press(&mut app, KeyCode::Char('W'));
        assert_eq!(change_box(&app).picked, Picked::MyRepos);
    }

    #[test]
    fn with_an_empty_list_nothing_happens() {
        let mut app = loaded_app(&[]);
        assert_eq!(press(&mut app, KeyCode::Char('W')), []);
        assert!(app.change.is_none());
    }

    #[test]
    fn a_pull_request_not_mine_is_refused_when_picked_elsewhere() {
        let mut app = loaded_inbox_with(42);
        press(&mut app, KeyCode::Char('W'));
        let mut theirs = read(true);
        theirs.authored_by_me = false;
        options(&mut app, Ok(theirs));
        assert!(app.change.is_none());
        assert_eq!(
            status(&app),
            "acme/api#42 can't be changed: it isn't yours, and it wasn't picked on the My repos tab."
        );
        assert!(app.status.as_ref().unwrap().is_error);
    }

    #[test]
    fn a_pull_request_not_mine_is_ready_when_picked_on_my_repos() {
        let mut app = loaded_inbox_with(42);
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::MyRepos,
                result: Ok(page(vec![summary(42)])),
            },
        );
        press(&mut app, KeyCode::Char('4'));
        press(&mut app, KeyCode::Char('W'));
        let mut theirs = read(true);
        theirs.authored_by_me = false;
        options(&mut app, Ok(theirs));
        assert!(stage_is(&app, |s| matches!(s, Stage::Ready { .. })));
    }

    #[test]
    fn esc_and_q_cancel_while_reading_and_while_ready() {
        for cancel in [KeyCode::Esc, KeyCode::Char('q')] {
            let mut app = loaded_inbox_with(42);
            press(&mut app, KeyCode::Char('W'));
            press(&mut app, cancel);
            assert!(app.change.is_none(), "{cancel:?} while reading");
            options(&mut app, Ok(read(true)));
            assert!(
                app.change.is_none(),
                "an answer after the cancel changes nothing"
            );

            let mut app = ready(true);
            press(&mut app, cancel);
            assert!(app.change.is_none(), "{cancel:?} while ready");
            assert!(!app.should_quit);
        }
    }

    #[test]
    fn options_for_another_pull_request_change_nothing() {
        let mut app = loaded_inbox_with(42);
        press(&mut app, KeyCode::Char('W'));
        let mut other = read(true);
        other.id = fixtures::id(43);
        let answer = Msg::ChangeOptionsLoaded {
            id: fixtures::id(43),
            result: Ok(Box::new(other)),
        };
        assert_eq!(update(&mut app, answer), []);
        assert!(stage_is(&app, |s| matches!(s, Stage::Reading)));
    }

    #[test]
    fn enter_does_nothing_and_the_keys_stay_in_the_box() {
        let mut app = loaded_app(&[1, 2]);
        press(&mut app, KeyCode::Char('W'));
        let mut first = read(true);
        first.id = pr(1).id;
        update(
            &mut app,
            Msg::ChangeOptionsLoaded {
                id: pr(1).id,
                result: Ok(Box::new(first)),
            },
        );
        assert_eq!(press(&mut app, KeyCode::Enter), []);
        assert!(stage_is(&app, |s| matches!(s, Stage::Ready { .. })));
        assert!(matches!(app.screen, Screen::Inbox));

        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.inbox.active().selected, 0, "the list didn't move");
    }

    #[test]
    fn w_sends_the_change_once_and_only_then_is_it_sending() {
        let mut app = ready(true);
        let effects = press(&mut app, KeyCode::Char('W'));
        assert!(
            matches!(effects.as_slice(), [Effect::SetDraft(change)]
                if !change.to_draft() && change.node_id() == "PR_kwDO42"),
            "{effects:?}"
        );
        assert!(stage_is(&app, |s| matches!(s, Stage::Sending)));
        assert_eq!(press(&mut app, KeyCode::Char('W')), [], "sent once");
        assert_eq!(press(&mut app, KeyCode::Esc), [], "no cancel while sending");
        assert!(stage_is(&app, |s| matches!(s, Stage::Sending)));
    }

    #[test]
    fn a_merged_or_closed_pull_request_is_refused_before_the_box_is_ready() {
        let mut app = loaded_inbox_with(42);
        press(&mut app, KeyCode::Char('W'));
        let mut closed = read(false);
        closed.state = PullRequestState::Closed;
        options(&mut app, Ok(closed));
        assert!(app.change.is_none());
        assert_eq!(
            status(&app),
            "acme/api#42 can't be changed: it is already closed."
        );
    }

    #[test]
    fn a_read_that_fails_closes_the_box_and_says_why() {
        let mut app = loaded_inbox_with(42);
        press(&mut app, KeyCode::Char('W'));
        options(&mut app, Err("rate limited"));
        assert!(app.change.is_none());
        assert_eq!(status(&app), "Could not read acme/api#42: rate limited");
    }

    /// A list with PR #42 and #43 in the ReviewRequested tab, and #42 also
    /// in the Involved tab.
    fn two_tabs() -> App {
        let first = summary(42);
        let mut second = summary(43);
        second.updated_at = first.updated_at;
        let mut app = App::new();
        app.start();
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(page(vec![first, second])),
            },
        );
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::Involved,
                result: Ok(page(vec![summary(42)])),
            },
        );
        app
    }

    #[test]
    fn a_done_change_flips_the_row_in_every_tab_and_keeps_the_selection() {
        let mut app = two_tabs();
        press(&mut app, KeyCode::Char('W'));
        options(&mut app, Ok(read(false)));
        press(&mut app, KeyCode::Char('W'));
        let answer = Msg::DraftSet {
            id: fixtures::id(42),
            to_draft: true,
            result: Ok(()),
        };
        assert_eq!(update(&mut app, answer), [], "the list is not reloaded");
        assert!(app.change.is_none());
        assert_eq!(status(&app), "acme/api#42 is a draft again.");

        // Drafts sort last: #43 moves above #42, which stays selected.
        let items = app.inbox.active().items();
        assert_eq!(items[1].id, fixtures::id(42));
        assert!(items[1].is_draft);
        assert_eq!(
            app.inbox.active().selected_item().unwrap().id,
            fixtures::id(42)
        );
        assert!(app.inbox.tabs[1].items()[0].is_draft, "the other tab too");
    }

    #[test]
    fn a_done_change_on_the_screen_reloads_it() {
        let mut app = two_tabs();
        press(&mut app, KeyCode::Enter);
        loaded(&mut app, 42, Ok(42));
        press(&mut app, KeyCode::Char('W'));
        options(&mut app, Ok(read(true)));
        press(&mut app, KeyCode::Char('W'));
        assert_eq!(
            update(
                &mut app,
                Msg::DraftSet {
                    id: fixtures::id(42),
                    to_draft: false,
                    result: Ok(()),
                },
            ),
            [Effect::LoadPullRequest(fixtures::id(42))]
        );
        assert_eq!(status(&app), "acme/api#42 is ready for review.");
    }

    #[test]
    fn a_refused_change_changes_nothing() {
        let mut app = ready(true);
        press(&mut app, KeyCode::Char('W'));
        let refused = ChangeError::Refused("Resource not accessible by integration".into());
        assert_eq!(
            update(
                &mut app,
                Msg::DraftSet {
                    id: fixtures::id(42),
                    to_draft: false,
                    result: Err(refused),
                },
            ),
            []
        );
        assert!(app.change.is_none());
        assert_eq!(
            status(&app),
            "acme/api#42 not changed: GitHub refused: Resource not accessible by integration"
        );
        assert!(!app.inbox.active().items()[0].is_draft, "the list kept it");
    }

    #[test]
    fn an_unclear_change_reloads_the_screen_only() {
        let mut app = two_tabs();
        press(&mut app, KeyCode::Enter);
        loaded(&mut app, 42, Ok(42));
        press(&mut app, KeyCode::Char('W'));
        options(&mut app, Ok(read(true)));
        press(&mut app, KeyCode::Char('W'));
        let unclear = ChangeError::Unknown("timed out".into());
        assert_eq!(
            update(
                &mut app,
                Msg::DraftSet {
                    id: fixtures::id(42),
                    to_draft: false,
                    result: Err(unclear),
                },
            ),
            [Effect::LoadPullRequest(fixtures::id(42))]
        );
        assert!(
            !app.inbox.active().items()[0].is_draft,
            "the list is not touched"
        );
        assert!(
            status(&app).contains("may have gone through"),
            "{}",
            status(&app)
        );
    }

    #[test]
    fn a_pull_request_opened_from_my_repos_picks_for_my_repos() {
        let mut app = loaded_inbox_with(42);
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::MyRepos,
                result: Ok(page(vec![summary(42)])),
            },
        );
        press(&mut app, KeyCode::Char('4'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(pr_screen(&mut app).picked, Picked::MyRepos);
    }

    #[test]
    fn a_pull_request_opened_by_name_picks_elsewhere() {
        let mut app = App::new();
        let url = summary(42).url;
        app.open(fixtures::id(42), url);
        assert_eq!(pr_screen(&mut app).picked, Picked::Elsewhere);
        assert!(matches!(pr_screen(&mut app).load, LoadState::Loading));
    }

    /// The whole screen, as the terminal would draw it.
    fn render(app: &App) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal.draw(|frame| view::draw(frame, app)).unwrap();
        terminal.backend().buffer().clone()
    }

    fn screen_text(app: &App) -> String {
        let buffer = render(app);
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
    fn the_box_says_what_the_change_does() {
        let app = ready(true);
        let screen = screen_text(&app);
        for expected in [
            " acme/api#42 ",
            "“PR 42”",
            "Marks it ready for review.",
            " W confirm · Esc cancel ",
        ] {
            assert!(screen.contains(expected), "missing {expected:?}:\n{screen}");
        }

        let app = ready(false);
        assert!(
            screen_text(&app).contains("Converts it back to a draft."),
            "a ready pull request goes back to a draft"
        );
    }

    #[test]
    fn the_reading_box_says_so() {
        let mut app = loaded_inbox_with(42);
        press(&mut app, KeyCode::Char('W'));
        assert!(screen_text(&app).contains("Reading it from GitHub"));
    }

    #[test]
    fn the_box_draws_hostile_text_as_plain_text() {
        let mut app = loaded_inbox_with(42);
        press(&mut app, KeyCode::Char('W'));
        let mut read = read(true);
        read.title = hostile::text("«ti»");
        options(&mut app, Ok(read));
        hostile::assert_safe(&render(&app), &["«ti»"]);
    }
}

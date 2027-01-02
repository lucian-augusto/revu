//! The reducer: decides what a message changes and which effects follow.
//! No I/O happens here, so every key binding can be unit-tested.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use revu_review::domain::{CommentText, PostError, Verdict};

use super::app::{App, Confirm, Screen, Status};
use super::compose::{Compose, Next, Purpose};
use super::msg::{Effect, Msg};
use super::pull_request::{PullRequestTab, drafts, reply, review};
use super::{assistant, inbox, pull_request};

/// Rows a page key moves in lists and the Summary.
pub(crate) const PAGE: isize = 10;

pub fn update(app: &mut App, msg: Msg) -> Vec<Effect> {
    let effects = step(app, msg);
    assistant::seen(app);
    effects
}

fn step(app: &mut App, msg: Msg) -> Vec<Effect> {
    match msg {
        Msg::Tick => {
            app.spinner = app.spinner.wrapping_add(1);
            Vec::new()
        }
        Msg::Key(key) => on_key(app, key),
        Msg::Paste(text) => {
            // Only a compose window, the open box or the search box takes
            // text, the one that takes the keys; elsewhere a paste does
            // nothing, rather than acting as a run of keys.
            if let Screen::PullRequest(screen) = &mut app.screen
                && let Some(compose) = screen.open_window_mut()
            {
                compose.paste(&text);
            } else if let (Screen::Inbox, Some(open_box)) = (&app.screen, &mut app.inbox.open_box) {
                open_box.paste(&text);
            } else if matches!(app.screen, Screen::Inbox)
                && let Some(search) = app.inbox.search.as_mut().filter(|s| s.editing)
            {
                search.paste(&text);
                app.inbox.refilter();
            } else if let Screen::PullRequest(screen) = &mut app.screen
                && screen.tab == PullRequestTab::Files
                && screen.is_typing_diff_search()
            {
                screen.paste_in_diff_search(&text);
            } else if let Screen::PullRequest(screen) = &mut app.screen
                && screen.tab == PullRequestTab::Summary
                && screen.is_typing_summary_search()
            {
                screen.paste_in_summary_search(&text);
            } else if assistant::keys::is_typing(app) {
                assistant::keys::paste(app, &text);
            }
            Vec::new()
        }
        Msg::CommentPosted { id, result } => {
            let list = list_after_post(app, &result);
            [comment_posted(app, id, result), list].concat()
        }
        Msg::ReplyPosted { id, result } => {
            let list = list_after_post(app, &result);
            [reply_posted(app, id, result), list].concat()
        }
        Msg::ReviewSubmitted {
            id,
            verdict,
            comments,
            result,
        } => {
            let list = list_after_post(app, &result);
            [review_submitted(app, id, verdict, comments, result), list].concat()
        }
        Msg::InboxLoaded { filter, result } => {
            // This tab's required checks, and the tabs not loaded yet.
            let mut effects = app.inbox.receive(filter, result);
            effects.extend(app.inbox.load_the_rest());
            effects
        }
        Msg::RequiredCiLoaded { filter, report } => {
            app.inbox.receive_required_ci(filter, report);
            Vec::new()
        }
        Msg::PullRequestLoaded { id, result } => {
            // A late answer for a pull request no longer on screen is dropped.
            if let Screen::PullRequest(screen) = &mut app.screen
                && screen.id == id
            {
                if let Some(error) = screen.receive(result) {
                    app.status = Some(Status::error(format!("Could not refresh: {error}")));
                }
                review::refresh(screen, app.drafts.get(&id));
            }
            Vec::new()
        }
        Msg::SortSaved(result) => {
            app.status = Some(match result {
                Ok(path) => Status::info(format!("Sort saved to {path}")),
                Err(error) => Status::error(format!("Could not save the sort: {error}")),
            });
            Vec::new()
        }
        Msg::EffectFailed(error) => {
            app.status = Some(Status::error(error));
            Vec::new()
        }
        Msg::CatchUpList { round } => {
            let shown = matches!(app.screen, Screen::Inbox);
            app.inbox.catch_up(round, shown)
        }
        Msg::Assistant { id, turn, event } => {
            assistant::on_event(app, &id, turn, event);
            Vec::new()
        }
        Msg::AssistantEnded { id, turn } => {
            assistant::on_end(app, &id, turn);
            Vec::new()
        }
    }
}

fn on_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    let armed = app.armed.take();
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        match app.unsent() {
            Some(what) if armed != Some(Confirm::Quit) => {
                app.armed = Some(Confirm::Quit);
                app.status = Some(Status::error(format!(
                    "{what}: Ctrl+C again to quit anyway."
                )));
            }
            _ => app.should_quit = true,
        }
        return Vec::new();
    }
    if app.show_help {
        app.show_help = false;
        return Vec::new();
    }
    app.status = None;
    // A compose window takes every key: its own first, then the editor's.
    if let Screen::PullRequest(screen) = &mut app.screen
        && let Some(compose) = screen.open_window_mut()
    {
        let reviewing = matches!(compose.purpose, Purpose::Review(_));
        let replying = matches!(compose.purpose, Purpose::Reply(_));
        return match compose.on_key(key) {
            Next::Stay => Vec::new(),
            Next::OtherThread => {
                reply::next(screen);
                Vec::new()
            }
            Next::Hide => {
                app.status = Some(Status::info(if reviewing {
                    "Review summary kept, not sent: a, x or s to go back to it."
                } else if replying {
                    "Reply kept, not posted: R to go back to it."
                } else {
                    "Comment kept, not posted: C to go back to it."
                }));
                Vec::new()
            }
            Next::Discard if screen.draft_window.is_some() => {
                screen.draft_window = None;
                Vec::new()
            }
            Next::Discard if screen.review.as_ref().is_some_and(|r| r.open) => {
                screen.review = None;
                Vec::new()
            }
            Next::Discard if replying => {
                screen.reply = None;
                Vec::new()
            }
            Next::Submit {
                verdict,
                body,
                recheck,
            } => review::submit(screen, app.drafts.get(&screen.id), verdict, body, recheck),
            Next::Discard => {
                screen.compose = None;
                Vec::new()
            }
            Next::Post(effect) => vec![effect],
            Next::Arrived(carried) => {
                let later = app.inbox.mark_posted();
                let id = screen.id.clone();
                if reviewing {
                    let cleared = drafts::remove_carried(&mut app.drafts, &id, &carried);
                    screen.review = None;
                    *screen.files.layout.get_mut() = None;
                    app.status = Some(Status::info(match cleared {
                        0 => format!("Taken as sent: the review on {id} is closed."),
                        1 => format!(
                            "Taken as sent: the review on {id} is closed, and the draft it \
                             carried is cleared."
                        ),
                        n => format!(
                            "Taken as sent: the review on {id} is closed, and the {n} drafts \
                             it carried are cleared."
                        ),
                    }));
                } else if replying {
                    screen.reply = None;
                    app.status = Some(Status::info(format!(
                        "Taken as posted: the reply on {id} is closed."
                    )));
                } else {
                    screen.compose = None;
                    app.status = Some(Status::info(format!(
                        "Taken as posted: the comment on {id} is closed."
                    )));
                }
                let mut effects = screen.reload();
                effects.push(later);
                effects
            }
            Next::Save { line, body } => {
                match drafts::save(&mut app.drafts, &screen.id, line, body) {
                    Ok(saved) => {
                        screen.draft_window = None;
                        // The diff shows drafts: lay it out again.
                        *screen.files.layout.get_mut() = None;
                        app.status = Some(Status::info(saved));
                    }
                    Err(why) => {
                        if let Some(window) = &mut screen.draft_window {
                            window.refused(why);
                        }
                    }
                }
                Vec::new()
            }
        };
    }
    if matches!(app.screen, Screen::Inbox) && app.inbox.open_box.is_some() {
        return inbox::on_open_box_key(app, key);
    }
    if matches!(app.screen, Screen::Inbox) && app.inbox.sort_menu.is_some() {
        return inbox::on_sort_menu_key(app, key);
    }
    // Before `?` and `q`: in the search box they're text.
    if matches!(app.screen, Screen::Inbox) && app.inbox.is_typing_search() {
        return inbox::on_search_key(app, key);
    }
    if let Screen::PullRequest(screen) = &mut app.screen {
        if screen.tab == PullRequestTab::Files && screen.is_typing_diff_search() {
            pull_request::on_files_search_key(screen, key);
            return Vec::new();
        }
        if screen.tab == PullRequestTab::Summary && screen.is_typing_summary_search() {
            pull_request::on_summary_search_key(screen, key);
            return Vec::new();
        }
    }
    // Before `?` and `q`: the findings list takes every key.
    if let Screen::PullRequest(screen) = &app.screen
        && screen.tab == PullRequestTab::Assistant
        && screen.assistant.findings.is_some()
    {
        assistant::findings::on_key(app, key);
        return Vec::new();
    }
    // Before `?` and `q`: on the question line they're text.
    if assistant::keys::is_typing(app) {
        return assistant::keys::on_typing_key(app, key);
    }
    if key.code == KeyCode::Char('?') {
        app.show_help = true;
        return Vec::new();
    }
    if matches!(&app.screen, Screen::PullRequest(screen) if screen.tab == PullRequestTab::Assistant)
        && let Some(effects) = assistant::keys::on_key(app, key, armed)
    {
        return effects;
    }
    match &mut app.screen {
        Screen::Inbox => match (key.code, app.unsent()) {
            // Esc clears a search before it quits.
            (KeyCode::Esc, _) if app.inbox.search.is_some() => inbox::on_key(app, key),
            (KeyCode::Char('q') | KeyCode::Esc, Some(what))
                if armed != Some(Confirm::QuitFromList) =>
            {
                app.armed = Some(Confirm::QuitFromList);
                app.status = Some(Status::error(format!("{what}: q again to quit anyway.")));
                Vec::new()
            }
            _ => inbox::on_key(app, key),
        },
        Screen::PullRequest(screen) => match key.code {
            KeyCode::Char(c @ ('a' | 'x' | 's'))
                if !key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                let verdict = match c {
                    'a' => Verdict::Approve,
                    'x' => Verdict::RequestChanges,
                    _ => Verdict::Comment,
                };
                if let Err(why) = review::open(screen, app.drafts.get(&screen.id), verdict) {
                    app.status = Some(Status::error(why));
                }
                Vec::new()
            }
            KeyCode::Char('R') => {
                // A kept reply comes back from either tab; a new one starts
                // on a line of the Files tab.
                let result = if screen.reply.is_some() || screen.tab == PullRequestTab::Files {
                    reply::open(screen)
                } else {
                    Err("Replies start on the Files tab: R on a line with a comment thread.".into())
                };
                if let Err(why) = result {
                    app.status = Some(Status::error(why));
                }
                Vec::new()
            }
            KeyCode::Char('A') if screen.tab == PullRequestTab::Files => {
                assistant::keys::ask_about_line(app);
                Vec::new()
            }
            KeyCode::Char('c') if screen.tab == PullRequestTab::Files => {
                if let Err(why) = drafts::start(screen, app.drafts.get(&screen.id)) {
                    app.status = Some(Status::error(why));
                }
                Vec::new()
            }
            KeyCode::Char('d')
                if screen.tab == PullRequestTab::Files
                    && !key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                match drafts::to_delete(screen, app.drafts.get(&screen.id)) {
                    Ok((comment, place)) if armed == Some(Confirm::DeleteDraft) => {
                        drafts::remove(&mut app.drafts, &screen.id, comment);
                        *screen.files.layout.get_mut() = None;
                        app.status = Some(Status::info(format!("Draft on {place} deleted.")));
                    }
                    Ok((_, place)) => {
                        app.armed = Some(Confirm::DeleteDraft);
                        app.status = Some(Status::error(format!(
                            "d again to delete your draft on {place}."
                        )));
                    }
                    Err(why) => app.status = Some(Status::error(why)),
                }
                Vec::new()
            }
            KeyCode::Char('D') if screen.tab == PullRequestTab::Files => {
                let count = app.drafts.get(&screen.id).map_or(0, |d| d.comments().len());
                if count == 0 {
                    app.status = Some(Status::error("No drafts of yours on this pull request."));
                } else if armed == Some(Confirm::DeleteAllDrafts) {
                    app.drafts.remove(&screen.id);
                    *screen.files.layout.get_mut() = None;
                    app.status = Some(Status::info("Drafts deleted."));
                } else {
                    app.armed = Some(Confirm::DeleteAllDrafts);
                    let what = if count == 1 {
                        "your draft".to_owned()
                    } else {
                        format!("all {count} of your drafts")
                    };
                    app.status = Some(Status::error(format!(
                        "D again to delete {what} on this pull request."
                    )));
                }
                Vec::new()
            }
            // Esc clears a search before it leaves.
            KeyCode::Esc
                if screen.tab == PullRequestTab::Files && screen.files.search.is_some() =>
            {
                screen.files.search = None;
                Vec::new()
            }
            KeyCode::Esc
                if screen.tab == PullRequestTab::Summary && screen.summary_search.is_some() =>
            {
                screen.summary_search = None;
                Vec::new()
            }
            KeyCode::Char('q') | KeyCode::Esc => {
                // A kept comment belongs to this pull request: leaving
                // drops it, so that asks first. Drafts stay.
                let keeps = |w: &Option<Compose>| w.as_ref().is_some_and(Compose::keeps);
                let bare = screen.review.as_ref().is_some_and(|w| !w.has_text());
                let kept: Vec<(&str, &str)> = [
                    (keeps(&screen.compose), ("comment", "C")),
                    (keeps(&screen.reply), ("reply", "R")),
                    (keeps(&screen.review), ("review summary", "a, x or s")),
                ]
                .into_iter()
                .filter_map(|(kept, what)| kept.then_some(what))
                .collect();
                if armed == Some(Confirm::Leave) || kept.is_empty() {
                    app.screen = Screen::Inbox;
                    if app.inbox.stale {
                        return app.inbox.refresh_all();
                    }
                } else {
                    app.armed = Some(Confirm::Leave);
                    app.status = Some(Status::error(leave_question(&kept, bare)));
                }
                Vec::new()
            }
            // One switch for both tabs, kept for every pull request.
            KeyCode::Char('M') if screen.tab != PullRequestTab::Assistant => {
                app.markdown = app.markdown.other();
                screen.switch_markdown(app.markdown);
                Vec::new()
            }
            _ => pull_request::on_key(screen, key),
        },
    }
}

/// What leaving would lose, and how to go back: `kept` names each kept
/// text and its key. A review with no summary is kept only for its unclear
/// answer (`bare`).
fn leave_question(kept: &[(&str, &str)], bare: bool) -> String {
    match kept {
        [("review summary", _)] if bare => "Your review got no clear answer from GitHub: q again \
                                            to leave and forget that, or a, x or s to go back \
                                            to it."
            .to_owned(),
        [(what, key)] => {
            let verb = if *what == "review summary" {
                "sent"
            } else {
                "posted"
            };
            format!(
                "Your {what} isn't {verb}: q again to leave and lose it, or {key} to go back to \
                 it."
            )
        }
        _ => {
            let whats: Vec<&str> = kept.iter().map(|(what, _)| *what).collect();
            let keys: Vec<&str> = kept.iter().map(|(_, key)| *key).collect();
            format!(
                "Your {} aren't sent: q again to leave and lose them, or {} to go back to them.",
                whats.join(" and "),
                keys.join("; ")
            )
        }
    }
}

/// GitHub's answer to a reply, like [`comment_posted`] for the reply
/// window.
fn reply_posted(
    app: &mut App,
    id: revu_kernel::PullRequestRef,
    result: Result<(), PostError>,
) -> Vec<Effect> {
    let shown = match &mut app.screen {
        Screen::PullRequest(screen) if screen.id == id && screen.reply.is_some() => Some(screen),
        _ => None,
    };
    let Some(screen) = shown else {
        app.status = Some(match &result {
            Ok(()) => Status::info(format!("Reply posted on {id}.")),
            Err(error) => Status::error(format!("Reply on {id} not posted: {error}")),
        });
        return Vec::new();
    };
    match result {
        Ok(()) => {
            screen.reply = None;
            app.status = Some(Status::info(format!("Reply posted on {id}.")));
            screen.reload()
        }
        Err(error) => {
            let reload = error.may_have_posted();
            if let Some(window) = &mut screen.reply {
                window.failed(&error, Vec::new());
            }
            if reload { screen.reload() } else { Vec::new() }
        }
    }
}

/// GitHub's answer to a posted comment. Posted: the window closes and the
/// pull request reloads, so the comment shows. Not posted: the window keeps
/// the text and says why; if it may have been posted after all, the pull
/// request reloads so it can be checked.
fn comment_posted(
    app: &mut App,
    id: revu_kernel::PullRequestRef,
    result: Result<(), revu_review::domain::PostError>,
) -> Vec<Effect> {
    let Screen::PullRequest(screen) = &mut app.screen else {
        return late_answer(app, &id, &result);
    };
    if screen.id != id || screen.compose.is_none() {
        return late_answer(app, &id, &result);
    }
    match result {
        Ok(()) => {
            screen.compose = None;
            app.status = Some(Status::info(format!("Comment posted on {id}.")));
            screen.reload()
        }
        Err(error) => {
            let reload = error.may_have_posted();
            if let Some(compose) = &mut screen.compose {
                compose.failed(&error, Vec::new());
            }
            if reload { screen.reload() } else { Vec::new() }
        }
    }
}

/// GitHub's answer to a review. Sent: the drafts go (they're on GitHub
/// now), the window closes and the pull request reloads. Not sent: the
/// window keeps everything and says why; if it may have been sent after
/// all, the pull request reloads so it can be checked, and sending again
/// first asks.
fn review_submitted(
    app: &mut App,
    id: revu_kernel::PullRequestRef,
    verdict: Verdict,
    comments: Vec<(revu_kernel::LineAnchor, CommentText)>,
    result: Result<(), PostError>,
) -> Vec<Effect> {
    if result.is_ok() {
        // Whatever is on screen: sending them again would post them twice.
        app.drafts.remove(&id);
    }
    let shown = match &mut app.screen {
        Screen::PullRequest(screen) if screen.id == id && screen.review.is_some() => Some(screen),
        _ => None,
    };
    let Some(screen) = shown else {
        app.status = Some(match &result {
            Ok(()) => Status::info(review::sent(&id, verdict, comments.len())),
            Err(error) => Status::error(format!("Review on {id} not sent: {error}")),
        });
        return Vec::new();
    };
    match result {
        Ok(()) => {
            screen.review = None;
            *screen.files.layout.get_mut() = None;
            app.status = Some(Status::info(review::sent(&id, verdict, comments.len())));
            screen.reload()
        }
        Err(error) => {
            let reload = error.may_have_posted();
            if let Some(window) = &mut screen.review {
                window.failed(&error, comments);
            }
            if reload { screen.reload() } else { Vec::new() }
        }
    }
}

/// After an answer to a post: if it may be on GitHub, the PR list may be
/// out of date. Refreshed now if it's shown (the answer came late), else
/// when it's shown again; and once more when GitHub's search has caught up.
fn list_after_post(app: &mut App, result: &Result<(), PostError>) -> Vec<Effect> {
    let posted = match result {
        Ok(()) => true,
        Err(error) => error.may_have_posted(),
    };
    if !posted {
        return Vec::new();
    }
    let later = app.inbox.mark_posted();
    let mut effects = if matches!(app.screen, Screen::Inbox) {
        app.inbox.refresh_all()
    } else {
        Vec::new()
    };
    effects.push(later);
    effects
}

/// An answer with no window left to show it in: the status bar says it.
fn late_answer(
    app: &mut App,
    id: &revu_kernel::PullRequestRef,
    result: &Result<(), revu_review::domain::PostError>,
) -> Vec<Effect> {
    app.status = Some(match result {
        Ok(()) => Status::info(format!("Comment posted on {id}.")),
        Err(error) => Status::error(format!("Comment on {id} not posted: {error}")),
    });
    Vec::new()
}

#[cfg(test)]
mod tests {
    use revu_pull_requests::domain::InboxFilter;

    use super::*;
    use crate::tui::app::LoadState;
    use crate::tui::fixtures::{
        self, loaded, loaded_app, loaded_inbox_with, page, pr, pr_screen, press,
    };
    use revu_review::domain::{CommentText, PostError};

    #[test]
    fn startup_loads_the_first_tab_then_the_others() {
        let mut app = App::new();
        assert_eq!(
            app.start(),
            [Effect::LoadInbox(InboxFilter::ReviewRequested)]
        );
        assert_eq!(app.inbox.active().load, LoadState::Loading);
        assert_eq!(app.inbox.tabs[1].load, LoadState::NotLoaded);

        // Once the first tab has an answer, even a failure, the others load
        // in the background, while it's shown.
        assert_eq!(
            update(
                &mut app,
                Msg::InboxLoaded {
                    filter: InboxFilter::ReviewRequested,
                    result: Err("offline".into()),
                },
            ),
            [
                Effect::LoadInbox(InboxFilter::Involved),
                Effect::LoadInbox(InboxFilter::Authored),
                Effect::LoadInbox(InboxFilter::MyRepos),
            ]
        );
        assert_eq!(app.inbox.active, 0);
        assert!(
            app.inbox
                .tabs
                .iter()
                .skip(1)
                .all(|tab| tab.load == LoadState::Loading)
        );
        // Only once.
        assert_eq!(
            update(
                &mut app,
                Msg::InboxLoaded {
                    filter: InboxFilter::Involved,
                    result: Ok(page(vec![])),
                },
            ),
            []
        );
    }

    #[test]
    fn starting_on_a_pull_request_loads_the_list_behind_it() {
        let mut app = App::new();
        let (id, url) = (pr(7).id, pr(7).url);
        assert_eq!(
            app.open(id.clone(), url.clone()),
            [Effect::LoadPullRequest(id.clone())]
        );
        assert_eq!(
            app.start(),
            [Effect::LoadInbox(InboxFilter::ReviewRequested)]
        );
        assert!(matches!(&app.screen, Screen::PullRequest(s) if s.id == id));
        assert_eq!(press(&mut app, KeyCode::Char('O')), [Effect::OpenUrl(url)]);

        // The list arriving doesn't take over; `q` goes back to it.
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(page(vec![pr(1)])),
            },
        );
        assert!(matches!(app.screen, Screen::PullRequest(_)));
        press(&mut app, KeyCode::Char('q'));
        assert!(matches!(app.screen, Screen::Inbox) && !app.should_quit);
        assert_eq!(app.inbox.active().load, LoadState::Loaded);
    }

    #[test]
    fn with_favourites_revu_opens_on_them_and_the_numbers_follow() {
        let mut filters = vec![InboxFilter::Favourites];
        filters.extend(InboxFilter::ALL);
        let mut app = App::with_filters(filters);
        assert_eq!(app.start(), [Effect::LoadInbox(InboxFilter::Favourites)]);
        assert_eq!(
            press(&mut app, KeyCode::Char('5')),
            [Effect::LoadInbox(InboxFilter::MyRepos)]
        );
        assert_eq!(
            press(&mut app, KeyCode::Char('2')),
            [Effect::LoadInbox(InboxFilter::ReviewRequested)]
        );
        // No sixth tab.
        assert_eq!(press(&mut app, KeyCode::Char('6')), []);
        assert_eq!(app.inbox.active().filter, InboxFilter::ReviewRequested);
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
    fn saving_the_sort_says_where_or_why_not() {
        let mut app = App::new();
        update(
            &mut app,
            Msg::SortSaved(Ok("/home/me/.config/revu/config.toml".into())),
        );
        assert_eq!(
            app.status,
            Some(Status::info(
                "Sort saved to /home/me/.config/revu/config.toml"
            ))
        );
        update(
            &mut app,
            Msg::SortSaved(Err("config file x: line 2".into())),
        );
        assert_eq!(
            app.status,
            Some(Status::error(
                "Could not save the sort: config file x: line 2"
            ))
        );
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

    #[test]
    fn a_late_result_for_another_pull_request_is_dropped() {
        let mut app = loaded_inbox_with(42);
        press(&mut app, KeyCode::Enter);
        loaded(&mut app, 99, Ok(99));
        assert!(pr_screen(&mut app).pull_request.is_none());

        loaded(&mut app, 42, Ok(42));
        assert_eq!(pr_screen(&mut app).load, LoadState::Loaded);

        press(&mut app, KeyCode::Esc);
        loaded(&mut app, 42, Err("late"));
        assert!(matches!(app.screen, Screen::Inbox));
        assert_eq!(app.status, None);
    }

    #[test]
    fn a_failed_refresh_keeps_the_pull_request_and_says_why() {
        let mut app = loaded_inbox_with(42);
        press(&mut app, KeyCode::Enter);
        loaded(&mut app, 42, Ok(42));
        assert_eq!(
            press(&mut app, KeyCode::Char('r')),
            [Effect::LoadPullRequest(fixtures::id(42))]
        );
        assert_eq!(
            press(&mut app, KeyCode::Char('r')),
            [],
            "one load at a time"
        );

        loaded(&mut app, 42, Err("rate limited"));
        assert!(pr_screen(&mut app).pull_request.is_some());
        assert_eq!(
            app.status,
            Some(Status::error("Could not refresh: rate limited"))
        );
    }

    // --- Writing a comment ---

    /// PR #42 open and loaded, with the compose window open and `text` typed.
    fn composing(text: &str) -> App {
        let mut app = loaded_inbox_with(42);
        press(&mut app, KeyCode::Enter);
        loaded(&mut app, 42, Ok(42));
        press(&mut app, KeyCode::Char('C'));
        for c in text.chars() {
            press(&mut app, KeyCode::Char(c));
        }
        app
    }

    fn ctrl(app: &mut App, c: char) -> Vec<Effect> {
        update(
            app,
            Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)),
        )
    }

    fn answer(app: &mut App, result: Result<(), PostError>) -> Vec<Effect> {
        update(
            app,
            Msg::CommentPosted {
                id: fixtures::id(42),
                result,
            },
        )
    }

    fn text(app: &mut App) -> String {
        pr_screen(app)
            .compose
            .as_ref()
            .expect("the window is open")
            .editor
            .text()
            .into()
    }

    #[test]
    fn c_opens_the_window_and_it_takes_every_key() {
        // `q`, `?` and `r` are text while it's open, not "back", help or refresh.
        let mut app = composing("q?r");
        assert_eq!(text(&mut app), "q?r");
        assert!(matches!(app.screen, Screen::PullRequest(_)) && !app.show_help);
    }

    #[test]
    fn ctrl_s_posts_and_success_closes_and_reloads() {
        let mut app = composing("LGTM");
        assert_eq!(
            ctrl(&mut app, 's'),
            [Effect::PostComment {
                id: fixtures::id(42),
                body: CommentText::parse("LGTM").unwrap(),
                recheck: None,
            }]
        );
        assert_eq!(
            answer(&mut app, Ok(())),
            [
                Effect::LoadPullRequest(fixtures::id(42)),
                Effect::CatchUpList { round: 1 }
            ]
        );
        assert!(pr_screen(&mut app).compose.is_none());
        assert_eq!(
            app.status,
            Some(Status::info("Comment posted on acme/api#42."))
        );
    }

    #[test]
    fn a_refusal_keeps_the_window_and_the_text() {
        let mut app = composing("LGTM");
        ctrl(&mut app, 's');
        assert_eq!(
            answer(&mut app, Err(PostError::Refused("locked".into()))),
            [],
            "nothing was posted: no need to reload"
        );
        assert_eq!(text(&mut app), "LGTM");
        assert!(!pr_screen(&mut app).compose.as_ref().unwrap().posting);
    }

    #[test]
    fn ctrl_y_takes_a_comment_found_after_no_clear_answer_as_posted() {
        let mut app = composing("LGTM");
        ctrl(&mut app, 's');
        answer(
            &mut app,
            Err(PostError::Unclear {
                reason: "timed out".into(),
                arrival: revu_review::domain::Arrival::Found,
            }),
        );
        assert_eq!(text(&mut app), "LGTM", "nothing is decided for you");
        loaded(&mut app, 42, Ok(42));
        assert_eq!(
            ctrl(&mut app, 'y'),
            [
                Effect::LoadPullRequest(fixtures::id(42)),
                Effect::CatchUpList { round: 2 }
            ]
        );
        assert!(pr_screen(&mut app).compose.is_none());
        assert_eq!(
            app.status.as_ref().unwrap().text,
            "Taken as posted: the comment on acme/api#42 is closed."
        );
    }

    #[test]
    fn no_clear_answer_reloads_to_check_and_keeps_the_text() {
        let mut app = composing("LGTM");
        ctrl(&mut app, 's');
        assert_eq!(
            answer(&mut app, Err(PostError::Unknown("timed out".into()))),
            [
                Effect::LoadPullRequest(fixtures::id(42)),
                Effect::CatchUpList { round: 1 }
            ]
        );
        assert_eq!(text(&mut app), "LGTM");

        // Close the window to check the conversation: the keys are the
        // pull request's again, and the comment is kept.
        press(&mut app, KeyCode::Esc);
        loaded(&mut app, 42, Ok(42));
        pr_screen(&mut app).max_scroll.set(10);
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(pr_screen(&mut app).scroll, 1);
        update(&mut app, Msg::Paste("ignored".into()));

        // C brings it back as it was, and sending again still asks first.
        press(&mut app, KeyCode::Char('C'));
        assert_eq!(text(&mut app), "LGTM");
        let compose = pr_screen(&mut app).compose.as_ref().unwrap();
        assert!(compose.open && compose.unclear.is_some());
        assert!(
            compose
                .notice
                .as_ref()
                .unwrap()
                .text
                .contains("No clear answer")
        );
        assert_eq!(ctrl(&mut app, 's'), []);
        assert_eq!(ctrl(&mut app, 's').len(), 1);
    }

    #[test]
    fn leaving_the_pull_request_with_a_kept_comment_asks_first() {
        let mut app = composing("half");
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('q'));
        assert!(matches!(app.screen, Screen::PullRequest(_)));
        assert!(app.status.as_ref().unwrap().text.contains("q again"));
        // Another key takes the question back.
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('q'));
        assert!(matches!(app.screen, Screen::PullRequest(_)));
        press(&mut app, KeyCode::Char('q'));
        assert!(matches!(app.screen, Screen::Inbox));
    }

    #[test]
    fn ctrl_d_discards_and_c_then_starts_afresh() {
        let mut app = composing("half");
        ctrl(&mut app, 'd');
        ctrl(&mut app, 'd');
        assert!(pr_screen(&mut app).compose.is_none());
        press(&mut app, KeyCode::Char('C'));
        assert_eq!(text(&mut app), "");
        // Nothing kept: q leaves at once.
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('q'));
        assert!(matches!(app.screen, Screen::Inbox));
    }

    #[test]
    fn an_answer_with_no_window_goes_to_the_status_bar() {
        let mut app = loaded_app(&[1]);
        answer(&mut app, Err(PostError::Unknown("timed out".into())));
        let status = app.status.clone().unwrap();
        assert!(
            status.is_error && status.text.contains("acme/api#42"),
            "{status:?}"
        );
    }

    #[test]
    fn ctrl_c_asks_before_losing_an_unsent_comment() {
        let mut app = composing("half");
        ctrl(&mut app, 'c');
        assert!(!app.should_quit);
        assert!(app.status.as_ref().unwrap().text.contains("isn't posted"));
        ctrl(&mut app, 'c');
        assert!(app.should_quit);

        // Another key in between takes the question back.
        let mut app = composing("half");
        ctrl(&mut app, 'c');
        press(&mut app, KeyCode::Left);
        ctrl(&mut app, 'c');
        assert!(!app.should_quit);

        // An empty window loses nothing: Ctrl+C quits at once.
        let mut app = composing("");
        ctrl(&mut app, 'c');
        assert!(app.should_quit);
    }

    #[test]
    fn a_paste_goes_to_the_window_as_text() {
        let mut app = composing("a");
        update(&mut app, Msg::Paste("b\nq".into()));
        assert_eq!(text(&mut app), "ab\nq");

        // Elsewhere a paste does nothing: its letters aren't keys.
        let mut app = loaded_app(&[1, 2]);
        update(&mut app, Msg::Paste("jjq".into()));
        assert!(!app.should_quit);
        assert_eq!(app.inbox.active().selected, 0);
    }

    // --- The PR list after posting ---

    /// Every tab's first load, so all of them have loaded.
    fn load_every_tab(app: &mut App) {
        for filter in InboxFilter::ALL {
            update(
                app,
                Msg::InboxLoaded {
                    filter,
                    result: Ok(page(vec![pr(1)])),
                },
            );
        }
    }

    fn list_loads(effects: &[Effect]) -> Vec<InboxFilter> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::LoadInbox(filter) => Some(*filter),
                _ => None,
            })
            .collect()
    }

    /// PR #42 open from the list, every tab loaded, the second one shown.
    fn on_a_pull_request() -> App {
        let mut app = loaded_inbox_with(42);
        load_every_tab(&mut app);
        app.inbox.active = 1;
        app.inbox.tabs[1].page = page(vec![fixtures::summary(42)]);
        press(&mut app, KeyCode::Enter);
        loaded(&mut app, 42, Ok(42));
        app
    }

    /// Every tab, the one shown (the second) first, then the rest in order.
    fn every_tab_from_the_second() -> Vec<InboxFilter> {
        vec![
            InboxFilter::Involved,
            InboxFilter::ReviewRequested,
            InboxFilter::Authored,
            InboxFilter::MyRepos,
        ]
    }

    #[test]
    fn going_back_after_a_post_refreshes_every_loaded_tab_shown_first() {
        let posts: [fn() -> Msg; 3] = [
            || Msg::CommentPosted {
                id: fixtures::id(42),
                result: Ok(()),
            },
            || Msg::ReplyPosted {
                id: fixtures::id(42),
                result: Ok(()),
            },
            || Msg::ReviewSubmitted {
                id: fixtures::id(42),
                verdict: Verdict::Approve,
                comments: Vec::new(),
                result: Ok(()),
            },
        ];
        for post in posts {
            let mut app = on_a_pull_request();
            let effects = update(&mut app, post());
            assert_eq!(list_loads(&effects), [], "not while the PR is shown");
            assert_eq!(
                list_loads(&press(&mut app, KeyCode::Char('q'))),
                every_tab_from_the_second()
            );
            assert!(matches!(app.screen, Screen::Inbox));
            assert!(
                app.inbox
                    .tabs
                    .iter()
                    .all(|tab| tab.load == LoadState::Loading)
            );

            // Once is enough: leaving again after only looking refreshes nothing.
            load_every_tab(&mut app);
            press(&mut app, KeyCode::Enter);
            assert_eq!(list_loads(&press(&mut app, KeyCode::Char('q'))), []);
        }
    }

    #[test]
    fn going_back_without_posting_refreshes_nothing() {
        let mut app = on_a_pull_request();
        assert_eq!(press(&mut app, KeyCode::Char('q')), []);
    }

    #[test]
    fn a_refusal_changed_nothing_on_github() {
        for refusal in [
            PostError::Refused("Can not approve your own pull request".into()),
            PostError::RateLimited,
            PostError::NotFound("acme/api#42".into()),
        ] {
            let mut app = on_a_pull_request();
            update(
                &mut app,
                Msg::CommentPosted {
                    id: fixtures::id(42),
                    result: Err(refusal),
                },
            );
            assert_eq!(list_loads(&press(&mut app, KeyCode::Char('q'))), []);
        }
    }

    #[test]
    fn no_clear_answer_may_have_posted_so_the_list_refreshes() {
        let mut app = on_a_pull_request();
        update(
            &mut app,
            Msg::ReviewSubmitted {
                id: fixtures::id(42),
                verdict: Verdict::Comment,
                comments: Vec::new(),
                result: Err(PostError::Unknown("timed out".into())),
            },
        );
        assert_eq!(
            list_loads(&press(&mut app, KeyCode::Char('q'))),
            every_tab_from_the_second()
        );
    }

    #[test]
    fn ctrl_y_taking_it_as_posted_marks_the_list() {
        let mut app = composing("LGTM");
        ctrl(&mut app, 's');
        answer(
            &mut app,
            Err(PostError::Unclear {
                reason: "timed out".into(),
                arrival: revu_review::domain::Arrival::Found,
            }),
        );
        app.inbox.stale = false;
        ctrl(&mut app, 'y');
        assert!(app.inbox.stale);
    }

    #[test]
    fn an_answer_that_reaches_the_list_refreshes_it_at_once() {
        let mut app = on_a_pull_request();
        press(&mut app, KeyCode::Char('q'));
        let effects = update(
            &mut app,
            Msg::CommentPosted {
                id: fixtures::id(42),
                result: Ok(()),
            },
        );
        assert_eq!(list_loads(&effects), every_tab_from_the_second());
        assert!(!app.inbox.stale);
        assert_eq!(
            app.status.as_ref().unwrap().text,
            "Comment posted on acme/api#42."
        );
    }

    #[test]
    fn a_tab_loading_or_never_loaded_isnt_asked_again() {
        let mut app = on_a_pull_request();
        app.inbox.tabs[2].load = LoadState::Loading;
        app.inbox.tabs[3].load = LoadState::NotLoaded;
        app.inbox.tabs[0].load = LoadState::Failed("offline".into());
        app.inbox.stale = true;
        assert_eq!(
            list_loads(&press(&mut app, KeyCode::Char('q'))),
            [InboxFilter::Involved, InboxFilter::ReviewRequested],
            "the one shown first, then a failed one, tried again"
        );
    }

    fn comment_posted_ok() -> Msg {
        Msg::CommentPosted {
            id: fixtures::id(42),
            result: Ok(()),
        }
    }

    /// GitHub's search lags behind a post: the list refreshes once more
    /// when it has caught up, if you went back before that.
    #[test]
    fn the_list_catches_up_once_githubs_search_has() {
        let mut app = on_a_pull_request();
        let effects = update(&mut app, comment_posted_ok());
        assert!(effects.contains(&Effect::CatchUpList { round: 1 }));

        // Back early: refreshed now, and again on the reminder.
        press(&mut app, KeyCode::Char('q'));
        load_every_tab(&mut app);
        assert_eq!(
            list_loads(&update(&mut app, Msg::CatchUpList { round: 1 })),
            every_tab_from_the_second()
        );
    }

    #[test]
    fn a_reminder_while_on_the_pull_request_waits_for_going_back() {
        let mut app = on_a_pull_request();
        update(&mut app, comment_posted_ok());
        assert_eq!(update(&mut app, Msg::CatchUpList { round: 1 }), []);
        assert_eq!(
            list_loads(&press(&mut app, KeyCode::Char('q'))),
            every_tab_from_the_second(),
            "going back after it is late enough"
        );

        // And on another pull request opened since: marked for going back.
        let mut app = on_a_pull_request();
        update(&mut app, comment_posted_ok());
        press(&mut app, KeyCode::Char('q'));
        load_every_tab(&mut app);
        press(&mut app, KeyCode::Enter);
        assert_eq!(update(&mut app, Msg::CatchUpList { round: 1 }), []);
        assert_eq!(
            list_loads(&press(&mut app, KeyCode::Char('q'))),
            every_tab_from_the_second()
        );
    }

    #[test]
    fn only_the_latest_posts_reminder_counts() {
        let mut app = on_a_pull_request();
        update(&mut app, comment_posted_ok());
        let effects = update(&mut app, comment_posted_ok());
        assert!(effects.contains(&Effect::CatchUpList { round: 2 }));
        press(&mut app, KeyCode::Char('q'));
        load_every_tab(&mut app);
        assert_eq!(update(&mut app, Msg::CatchUpList { round: 1 }), []);
        assert_eq!(
            list_loads(&update(&mut app, Msg::CatchUpList { round: 2 })),
            every_tab_from_the_second()
        );
    }

    #[test]
    fn a_refusal_asks_for_no_reminder() {
        let mut app = on_a_pull_request();
        let effects = update(
            &mut app,
            Msg::CommentPosted {
                id: fixtures::id(42),
                result: Err(PostError::RateLimited),
            },
        );
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::CatchUpList { .. }))
        );
    }

    /// Asked before the post, still loading when you go back: its answer
    /// may show the pull request as it was, so the tab is asked once more.
    #[test]
    fn a_tab_still_loading_from_before_the_post_is_asked_again() {
        let mut app = on_a_pull_request();
        app.inbox.tabs[3].load = LoadState::Loading;
        update(
            &mut app,
            Msg::ReviewSubmitted {
                id: fixtures::id(42),
                verdict: Verdict::Comment,
                comments: Vec::new(),
                result: Ok(()),
            },
        );
        assert_eq!(
            list_loads(&press(&mut app, KeyCode::Char('q'))),
            [
                InboxFilter::Involved,
                InboxFilter::ReviewRequested,
                InboxFilter::Authored
            ],
            "not twice at once"
        );

        let before = || Msg::InboxLoaded {
            filter: InboxFilter::MyRepos,
            result: Ok(page(vec![pr(1), pr(2)])),
        };
        let effects = update(&mut app, before());
        assert_eq!(effects, [Effect::LoadInbox(InboxFilter::MyRepos)]);
        assert_eq!(app.inbox.tabs[3].items().len(), 2, "shown meanwhile");
        assert_eq!(app.inbox.tabs[3].load, LoadState::Loading);

        // The answer to that second request is taken as it is.
        let effects = update(&mut app, before());
        assert_eq!(list_loads(&effects), []);
        assert_eq!(app.inbox.tabs[3].load, LoadState::Loaded);
    }
}

//! `R` on the Files tab: reply in a comment thread on the cursor's line,
//! posted at once (a review can't carry replies to existing threads). On a
//! line without one, `R` reaches the file's threads not on a line of the
//! diff: outdated ones, and comments on the whole file.

use revu_pull_requests::domain::ReviewThread;

use super::PullRequestScreen;
use super::files::diff_lines;
use crate::tui::compose::{Compose, Purpose, ReplyTo};

/// `R`: bring back a kept reply, or open one on the newest thread on the
/// cursor's line (else among the file's threads not on a line), showing the
/// comments if `h` hid them. `Err` says why there is nothing to reply to,
/// for the status bar.
pub fn open(screen: &mut PullRequestScreen) -> Result<(), String> {
    if let Some(window) = &mut screen.reply {
        window.open = true;
        return Ok(());
    }
    let to = reply_to(screen, 0)?;
    if !screen.files.show_comments {
        screen.files.show_comments = true;
        *screen.files.layout.get_mut() = None;
    }
    screen.reply = Some(Compose::reply(screen.id.clone(), to));
    Ok(())
}

/// `R` in an empty reply, among several threads: the next one.
pub fn next(screen: &mut PullRequestScreen) {
    let index = match screen.reply.as_ref().map(|w| &w.purpose) {
        Some(Purpose::Reply(to)) => to.index + 1,
        _ => return,
    };
    if let Ok(to) = reply_to(screen, index)
        && let Some(window) = &mut screen.reply
    {
        window.purpose = Purpose::Reply(to);
    }
}

/// The thread at `index` (wrapping) among those [`threads_here`] offers.
fn reply_to(screen: &PullRequestScreen, index: usize) -> Result<ReplyTo, String> {
    let threads = threads_here(screen)?;
    let index = index % threads.len();
    let thread = threads[index];
    let (first, last) = match (thread.comments.first(), thread.comments.last()) {
        (Some(first), Some(last)) => (first, last),
        _ => return Err("This thread has no comments to reply to.".into()),
    };
    Ok(ReplyTo {
        // GitHub hangs every reply on the thread's first comment. A thread
        // whose first comment wasn't loaded starts with a reply: its
        // `in_reply_to` is the first comment.
        thread: first.in_reply_to.unwrap_or(first.id),
        place: thread.anchor.as_ref().map_or_else(
            || format!("{}, not on a line", thread.path),
            ToString::to_string,
        ),
        author: first.author.clone(),
        last: (
            last.author.clone(),
            last.body.lines().next().unwrap_or_default().to_owned(),
        ),
        comments: thread.comments.len(),
        index,
        of: threads.len(),
    })
}

/// The threads on the cursor's line; on a line without one (or a hunk's
/// header, or a file without a diff), the file's threads that aren't on a
/// line of its diff, as listed at its top. The most recently active first.
fn threads_here(screen: &PullRequestScreen) -> Result<Vec<&ReviewThread>, String> {
    let Some(pr) = &screen.pull_request else {
        return Err("The pull request is still loading.".into());
    };
    let Some(file) = screen.selected_file() else {
        return Err("There is no file to reply on.".into());
    };
    let here = screen.cursor_anchor();
    let with_comments: Vec<&ReviewThread> = pr
        .threads_in(&file.path)
        .filter(|t| !t.comments.is_empty())
        .collect();
    let mut threads: Vec<&ReviewThread> = match &here {
        Ok(anchor) => with_comments
            .iter()
            .copied()
            .filter(|t| t.anchor.as_ref() == Some(anchor))
            .collect(),
        Err(_) => Vec::new(),
    };
    if threads.is_empty() {
        let lines = diff_lines(file);
        threads = with_comments
            .into_iter()
            .filter(|t| {
                t.anchor
                    .as_ref()
                    .is_none_or(|a| !lines.contains(&(a.side, a.line)))
            })
            .collect();
    }
    if threads.is_empty() {
        return Err(match here {
            Ok(_) => "No comment thread on this line to reply to (c writes a draft).".into(),
            Err(why) => why.into(),
        });
    }
    threads.sort_by_key(|t| std::cmp::Reverse(t.comments.last().map(|c| c.created_at)));
    Ok(threads)
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use revu_kernel::DiffSide;
    use revu_pull_requests::domain::{PullRequest, ReviewThread};
    use revu_review::domain::{Arrival, CommentText, PostError};

    use super::*;
    use crate::tui::app::{App, Screen};
    use crate::tui::fixtures::{self, hours_ago, inline, loaded_inbox_with, pr_screen, press};
    use crate::tui::msg::{Effect, Msg};
    use crate::tui::update::update;

    /// PR #42 with `pr`'s threads, on its Files tab, the cursor on `row`.
    fn files_with(pr: PullRequest, row: usize) -> App {
        let mut app = loaded_inbox_with(42);
        press(&mut app, KeyCode::Enter);
        update(
            &mut app,
            Msg::PullRequestLoaded {
                id: fixtures::id(42),
                result: Ok(Box::new(pr)),
            },
        );
        press(&mut app, KeyCode::Char('2'));
        for _ in 0..row {
            press(&mut app, KeyCode::Char('j'));
        }
        app
    }

    /// The fixture's threads: mona's on added line 13 (row 3), bo's on
    /// removed line 13 (row 2), none on row 1.
    fn commented(row: usize) -> App {
        files_with(fixtures::with_comments(42), row)
    }

    /// Two threads on added line 13: mona's (with an answer) and a newer
    /// one by dee.
    fn two_threads() -> App {
        let mut pr = fixtures::with_comments(42);
        let mut comments: Vec<_> = pr.threads.drain(..).flat_map(|t| t.comments).collect();
        let mut dee = inline(
            5,
            None,
            "dee",
            "Rename this?",
            "src/limits.rs",
            Some((DiffSide::Right, 13)),
        );
        dee.created_at = hours_ago(1);
        comments.push(dee);
        pr.threads = ReviewThread::group(comments);
        files_with(pr, 3)
    }

    fn ctrl(app: &mut App, c: char) -> Vec<Effect> {
        update(
            app,
            Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)),
        )
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, KeyCode::Char(c));
        }
    }

    fn replying_to(app: &mut App) -> Option<ReplyTo> {
        match pr_screen(app).reply.as_ref().filter(|w| w.open) {
            Some(window) => match &window.purpose {
                Purpose::Reply(to) => Some(to.clone()),
                _ => None,
            },
            None => None,
        }
    }

    fn status(app: &App) -> String {
        app.status
            .as_ref()
            .map_or(String::new(), |s| s.text.clone())
    }

    fn posted(app: &mut App, result: Result<(), PostError>) -> Vec<Effect> {
        update(
            app,
            Msg::ReplyPosted {
                id: fixtures::id(42),
                result,
            },
        )
    }

    #[test]
    fn r_on_a_thread_replies_to_its_first_comment_at_once() {
        let mut app = commented(3);
        press(&mut app, KeyCode::Char('R'));
        let to = replying_to(&mut app).expect("the reply window");
        assert_eq!((to.thread, to.author.as_str()), (1, "mona"));
        assert_eq!(to.place, "src/limits.rs:13");
        assert_eq!(to.last, ("octocat".into(), "The old one leaked.".into()));
        assert_eq!((to.comments, to.of), (2, 1));

        // q and r are text here, not back and refresh.
        type_text(&mut app, "Thanks, qr");
        assert_eq!(
            ctrl(&mut app, 's'),
            [Effect::PostReply {
                id: fixtures::id(42),
                thread: 1,
                body: CommentText::parse("Thanks, qr").unwrap(),
                recheck: None,
            }]
        );
        assert_eq!(ctrl(&mut app, 's'), [], "posted once");

        assert_eq!(
            posted(&mut app, Ok(())),
            [
                Effect::LoadPullRequest(fixtures::id(42)),
                Effect::CatchUpList { round: 1 }
            ]
        );
        assert!(pr_screen(&mut app).reply.is_none());
        assert_eq!(status(&app), "Reply posted on acme/api#42.");
    }

    #[test]
    fn a_removed_line_has_its_own_thread() {
        let mut app = commented(2);
        press(&mut app, KeyCode::Char('R'));
        let to = replying_to(&mut app).unwrap();
        assert_eq!(
            (to.thread, to.place.as_str()),
            (3, "src/limits.rs:13 (old)")
        );
    }

    /// The fixture without cy's thread: every thread on a line.
    fn only_on_lines(row: usize) -> App {
        let mut pr = fixtures::with_comments(42);
        pr.threads.retain(ReviewThread::is_on_a_line);
        files_with(pr, row)
    }

    #[test]
    fn no_thread_on_the_line_says_so() {
        let mut app = only_on_lines(1);
        press(&mut app, KeyCode::Char('R'));
        assert!(pr_screen(&mut app).reply.is_none());
        assert!(
            status(&app).starts_with("No comment thread on this line"),
            "{}",
            status(&app)
        );
    }

    #[test]
    fn on_a_line_without_one_r_reaches_the_threads_not_on_a_line() {
        let mut app = commented(1);
        press(&mut app, KeyCode::Char('R'));
        let to = replying_to(&mut app).unwrap();
        assert_eq!(
            (to.thread, to.author.as_str(), to.place.as_str()),
            (4, "cy", "src/limits.rs, not on a line")
        );
        assert_eq!((to.index, to.of), (0, 1));
    }

    #[test]
    fn on_a_hunks_header_too() {
        let mut app = commented(0);
        press(&mut app, KeyCode::Char('R'));
        assert_eq!(replying_to(&mut app).unwrap().thread, 4);
    }

    #[test]
    fn a_hunks_header_without_them_says_why() {
        let mut app = only_on_lines(0);
        press(&mut app, KeyCode::Char('R'));
        assert!(pr_screen(&mut app).reply.is_none());
        assert!(
            status(&app).starts_with("Move to a line"),
            "{}",
            status(&app)
        );
    }

    #[test]
    fn threads_not_on_a_line_take_turns_and_stay_in_their_file() {
        let mut pr = fixtures::with_comments(42);
        let mut comments: Vec<_> = pr.threads.drain(..).flat_map(|t| t.comments).collect();
        // On a line this diff doesn't show: listed at the top, as cy's is.
        let mut dee = inline(
            5,
            None,
            "dee",
            "Still needed?",
            "src/limits.rs",
            Some((DiffSide::Right, 999)),
        );
        dee.created_at = hours_ago(1);
        comments.push(dee);
        // Another file's: never offered here.
        comments.push(inline(6, None, "eve", "Huge.", "logo.png", None));
        pr.threads = ReviewThread::group(comments);
        let mut app = files_with(pr, 1);

        press(&mut app, KeyCode::Char('R'));
        let to = replying_to(&mut app).unwrap();
        assert_eq!(
            (to.thread, to.place.as_str(), to.index, to.of),
            (5, "src/limits.rs:999", 0, 2),
            "the newest first"
        );
        press(&mut app, KeyCode::Char('R'));
        assert_eq!(replying_to(&mut app).unwrap().thread, 4);
        press(&mut app, KeyCode::Char('R'));
        assert_eq!(replying_to(&mut app).unwrap().thread, 5, "and round");
    }

    #[test]
    fn a_file_without_a_diff_has_its_threads_reached() {
        let mut pr = fixtures::with_comments(42);
        let mut comments: Vec<_> = pr.threads.drain(..).flat_map(|t| t.comments).collect();
        comments.push(inline(6, None, "eve", "Huge.", "logo.png", None));
        pr.threads = ReviewThread::group(comments);
        let mut app = files_with(pr, 0);
        press(&mut app, KeyCode::Char('n'));
        press(&mut app, KeyCode::Char('R'));
        let to = replying_to(&mut app).unwrap();
        assert_eq!(
            (to.thread, to.place.as_str()),
            (6, "logo.png, not on a line")
        );
    }

    #[test]
    fn a_file_without_a_diff_or_threads_says_why() {
        let mut app = commented(0);
        press(&mut app, KeyCode::Char('n'));
        press(&mut app, KeyCode::Char('R'));
        assert!(pr_screen(&mut app).reply.is_none());
        assert!(
            status(&app).starts_with("This file has no diff"),
            "{}",
            status(&app)
        );
    }

    #[test]
    fn replies_start_on_the_files_tab() {
        let mut app = commented(3);
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char('R'));
        assert!(pr_screen(&mut app).reply.is_none());
        assert!(status(&app).starts_with("Replies start on the Files tab"));
    }

    #[test]
    fn r_shows_hidden_comments_first() {
        let mut app = commented(3);
        press(&mut app, KeyCode::Char('h'));
        assert!(!pr_screen(&mut app).files.show_comments);
        press(&mut app, KeyCode::Char('R'));
        assert!(pr_screen(&mut app).files.show_comments);
    }

    #[test]
    fn r_in_an_empty_reply_moves_to_the_lines_next_thread() {
        let mut app = two_threads();
        press(&mut app, KeyCode::Char('R'));
        let to = replying_to(&mut app).unwrap();
        assert_eq!((to.thread, to.index, to.of), (5, 0, 2), "the newest first");

        press(&mut app, KeyCode::Char('R'));
        let to = replying_to(&mut app).unwrap();
        assert_eq!((to.thread, to.author.as_str(), to.index), (1, "mona", 1));
        press(&mut app, KeyCode::Char('R'));
        assert_eq!(replying_to(&mut app).unwrap().thread, 5, "and round");

        // Once there is text, R is a letter. (A reply that starts with R,
        // on such a line, needs another key first: the price of R.)
        type_text(&mut app, "Ok. Right");
        assert_eq!(replying_to(&mut app).unwrap().thread, 5);
        let text = pr_screen(&mut app)
            .reply
            .as_ref()
            .unwrap()
            .editor
            .text()
            .to_owned();
        assert_eq!(text, "Ok. Right");
    }

    #[test]
    fn with_one_thread_r_is_a_letter() {
        let mut app = commented(3);
        press(&mut app, KeyCode::Char('R'));
        press(&mut app, KeyCode::Char('R'));
        let text = pr_screen(&mut app)
            .reply
            .as_ref()
            .unwrap()
            .editor
            .text()
            .to_owned();
        assert_eq!(text, "R");
    }

    #[test]
    fn esc_keeps_the_reply_r_brings_it_back_and_leaving_asks() {
        let mut app = commented(3);
        press(&mut app, KeyCode::Char('R'));
        type_text(&mut app, "LGTM");
        press(&mut app, KeyCode::Esc);
        assert!(replying_to(&mut app).is_none());
        assert_eq!(status(&app), "Reply kept, not posted: R to go back to it.");

        // Elsewhere, even on a line without a thread: the kept one returns.
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Char('R'));
        assert_eq!(replying_to(&mut app).unwrap().thread, 1);
        press(&mut app, KeyCode::Esc);

        press(&mut app, KeyCode::Char('q'));
        assert!(matches!(app.screen, Screen::PullRequest(_)));
        assert_eq!(
            status(&app),
            "Your reply isn't posted: q again to leave and lose it, or R to go back to it."
        );
        press(&mut app, KeyCode::Char('q'));
        assert!(matches!(app.screen, Screen::Inbox));
    }

    #[test]
    fn found_after_no_clear_answer_ctrl_y_takes_it_as_posted() {
        let mut app = commented(3);
        press(&mut app, KeyCode::Char('R'));
        type_text(&mut app, "LGTM");
        ctrl(&mut app, 's');
        posted(
            &mut app,
            Err(PostError::Unclear {
                reason: "timed out".into(),
                arrival: Arrival::Found,
            }),
        );
        let notice = pr_screen(&mut app)
            .reply
            .as_ref()
            .and_then(|w| w.notice.clone())
            .unwrap()
            .text;
        assert!(
            notice.starts_with("Your reply is in the thread"),
            "{notice}"
        );
        assert_eq!(ctrl(&mut app, 's'), [], "sending again asks first");
        // The reload the unclear answer asked for arrives first.
        update(
            &mut app,
            Msg::PullRequestLoaded {
                id: fixtures::id(42),
                result: Ok(Box::new(fixtures::with_comments(42))),
            },
        );
        assert_eq!(
            ctrl(&mut app, 'y'),
            [
                Effect::LoadPullRequest(fixtures::id(42)),
                Effect::CatchUpList { round: 2 }
            ]
        );
        assert!(pr_screen(&mut app).reply.is_none());
        assert_eq!(
            status(&app),
            "Taken as posted: the reply on acme/api#42 is closed."
        );
    }

    #[test]
    fn every_files_hint_fits_in_110_columns() {
        let app = commented(3);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 30)).unwrap();
        terminal
            .draw(|frame| crate::tui::view::draw(frame, &app))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let last: String = (0..110).map(|x| buffer[(x, 29)].symbol()).collect();
        assert!(last.contains("R reply"), "{last}");
        assert!(last.contains("q back"), "{last}");
    }

    #[test]
    fn a_thread_whose_first_comment_wasnt_loaded_is_answered_on_it() {
        let mut pr = fixtures::with_files(42);
        // Only a reply came back: its thread's first comment is #900.
        pr.threads = ReviewThread::group(vec![inline(
            901,
            Some(900),
            "mona",
            "Still?",
            "src/limits.rs",
            Some((DiffSide::Right, 13)),
        )]);
        let mut app = files_with(pr, 3);
        press(&mut app, KeyCode::Char('R'));
        assert_eq!(replying_to(&mut app).unwrap().thread, 900);
    }
}

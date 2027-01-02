//! The AI assistant's conversations, one per pull request, kept while revu
//! runs: starting a turn, taking its events, stopping it, and closing a
//! conversation. The *Assistant* tab (`keys`, `view`) shows them and calls
//! these.

pub mod findings;
pub mod keys;
pub mod view;

use std::cell::{Cell, RefCell};

use ratatui::text::Line;
use revu_ai_assistant::domain::{
    AgentEvent, AgentSession, Ask, Entry, LineAsk, MAX_QUESTION_CHARS, Status,
};
use revu_editor::Editor;
use revu_kernel::{CommitSha, PullRequestRef};

use super::app::{App, Screen, Status as Notice};
use super::msg::Effect;
use super::pull_request::PullRequestTab;
use crate::context::review_context;

/// One pull request's conversation with the assistant.
#[derive(Debug, Default)]
pub struct Conversation {
    pub session: AgentSession,
    /// Counts the turns started, so a stopped turn's last events can't land
    /// in the next one.
    pub turn: u64,
    /// The head commit the assistant last saw: a later one means the pull
    /// request changed since.
    pub seen_head: Option<CommitSha>,
    /// Where in the transcript the first turn on `seen_head` begins:
    /// findings from before it may be about lines that moved since.
    pub seen_from: usize,
    /// The head the running turn brings, and where it begins: it becomes
    /// `seen_head` once the agent has started, as a turn that fails before
    /// that brought the agent nothing.
    pub bringing: Option<(CommitSha, usize)>,
    /// Where in the transcript each turn of a full review begins, with
    /// where its review began: itself, or the review a `Continue` goes on.
    pub review_turns: Vec<(usize, usize)>,
    /// Where in the transcript the latest turn begins.
    pub last_turn: Option<usize>,
    /// The last turn stopped at the cap, and the reviewer hasn't said yet
    /// whether it goes on: Enter continues it, Esc leaves it there.
    pub offer_continue: bool,
    /// A turn ended while its *Assistant* tab wasn't on screen, and it
    /// hasn't been since.
    pub unread: bool,
    /// The transcript laid out for the screen: how many entries and at
    /// which width, and the rows. Entries are only added, so the count
    /// says whether it's still current.
    pub rows: RefCell<Option<(usize, u16, Vec<Line<'static>>)>>,
}

impl Conversation {
    /// Where the full review that the turn beginning at `turn` belongs to
    /// began; `None` for a turn of no review.
    pub fn review_of(&self, turn: usize) -> Option<usize> {
        self.review_turns
            .iter()
            .find(|(at, _)| *at == turn)
            .map(|(_, review)| *review)
    }
}

/// The *Assistant* tab of one pull request screen: the question line, and
/// where the transcript is scrolled.
#[derive(Debug)]
pub struct AssistantTab {
    /// The question being written; kept when the line is left.
    pub line: Editor,
    /// The diff line the question is about (`A` on the Files tab), with
    /// no question yet: sent with the next one.
    pub about: Option<LineAsk>,
    /// Backspace dropped `about`, and only Backspace has come since: the
    /// note that says so is shown again, so a held Backspace keeps it.
    pub dropped: bool,
    /// The question line takes the keys.
    pub typing: bool,
    /// First row shown, unless `follow`.
    pub scroll: usize,
    /// Show the end, as the transcript grows.
    pub follow: bool,
    /// How far the transcript can scroll, set by the view each time it
    /// draws.
    pub max_scroll: Cell<usize>,
    /// The findings list (`f`), when open.
    pub findings: Option<findings::FindingsMenu>,
}

impl Default for AssistantTab {
    fn default() -> Self {
        Self {
            line: question_line(),
            about: None,
            dropped: false,
            typing: false,
            scroll: 0,
            follow: true,
            max_scroll: Cell::new(0),
            findings: None,
        }
    }
}

impl AssistantTab {
    pub fn scroll_by(&mut self, delta: isize) {
        let max = self.max_scroll.get();
        let from = if self.follow { max } else { self.scroll };
        self.scroll = from.saturating_add_signed(delta).min(max);
        self.follow = self.scroll == max;
    }

    pub fn scroll_to_top(&mut self) {
        self.scroll = 0;
        self.follow = self.max_scroll.get() == 0;
    }

    pub fn scroll_to_end(&mut self) {
        self.follow = true;
    }
}

/// An empty question line: hidden characters shown as tokens, and no
/// longer than a question may be.
fn question_line() -> Editor {
    Editor::new()
        .with_invisible(revu_kernel::text::is_hidden)
        .with_max_chars(MAX_QUESTION_CHARS)
}

/// What the PR list and the tab's name show of a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Working,
    /// Stopped at the cap, waiting to be told whether to go on.
    AtTheCap,
    /// The last turn ended, unread.
    Done,
    /// The last turn failed, unread.
    Failed,
}

/// What to show of the pull request's conversation, if anything.
pub fn mark(app: &App, id: &PullRequestRef) -> Option<Mark> {
    let conversation = app.conversations.get(id)?;
    let session = &conversation.session;
    if session.status() == Status::Working {
        Some(Mark::Working)
    } else if waits_at_the_cap(conversation) {
        Some(Mark::AtTheCap)
    } else if conversation.unread {
        Some(match session.transcript().last() {
            Some(Entry::Failed(_)) => Mark::Failed,
            _ => Mark::Done,
        })
    } else {
        None
    }
}

/// The conversations waiting for the reviewer, whose pull requests
/// `in_view` leaves out: the PR list has no row in view to carry their
/// marks. A running turn
/// isn't waiting. The most pressing first: at the cap, then failed, then
/// new.
pub fn unlisted(
    app: &App,
    in_view: impl Fn(&PullRequestRef) -> bool,
) -> Vec<(&PullRequestRef, Mark)> {
    let mut waiting: Vec<_> = app
        .conversations
        .keys()
        .filter(|id| !in_view(id))
        .filter_map(|id| Some((id, mark(app, id)?)))
        .filter(|&(_, mark)| mark != Mark::Working)
        .collect();
    waiting.sort_by_key(|&(id, mark)| (pressing(mark), id));
    waiting
}

/// How soon a mark wants the reviewer: lower first. A turn at the cap waits
/// for their word; a failed one has nothing to show.
fn pressing(mark: Mark) -> u8 {
    match mark {
        Mark::AtTheCap => 0,
        Mark::Failed => 1,
        Mark::Done => 2,
        Mark::Working => 3,
    }
}

/// Whether the turn stopped at the spending limit and its tab asks whether
/// to go on: only in a session that can be continued.
fn waits_at_the_cap(conversation: &Conversation) -> bool {
    conversation.offer_continue && conversation.session.can_continue()
}

/// Whether the pull request's *Assistant* tab is on screen.
fn looking_at(app: &App, id: &PullRequestRef) -> bool {
    matches!(&app.screen, Screen::PullRequest(screen)
        if screen.id == *id && screen.tab == PullRequestTab::Assistant)
}

/// The conversation on screen has been seen.
pub fn seen(app: &mut App) {
    if let Screen::PullRequest(screen) = &app.screen
        && screen.tab == PullRequestTab::Assistant
        && let Some(conversation) = app.conversations.get_mut(&screen.id)
    {
        conversation.unread = false;
    }
}

/// A turn ended. Out of sight, it's marked unread and the status bar says
/// how it ended, unless a question is waiting there for its answer or an
/// error is still there unread (statuses clear on every key): a late
/// error, such as a comment GitHub refused, may be its only report.
fn ended(app: &mut App, id: &PullRequestRef) {
    if looking_at(app, id) {
        return;
    }
    let Some(conversation) = app.conversations.get_mut(id) else {
        return;
    };
    conversation.unread = true;
    if app.armed.is_some() || app.status.as_ref().is_some_and(|s| s.is_error) {
        return;
    }
    let asks = waits_at_the_cap(conversation);
    app.status = Some(match conversation.session.transcript().last() {
        Some(Entry::Capped { cap, .. }) if asks => Notice::info(format!(
            "The assistant stopped at the {cap} cap on {id}: its Assistant tab asks whether to \
             go on."
        )),
        Some(Entry::Capped { cap, .. }) => {
            Notice::info(format!("The assistant stopped at the {cap} cap on {id}."))
        }
        Some(Entry::Failed(_)) => Notice::error(format!(
            "The assistant's turn on {id} failed: its Assistant tab says why."
        )),
        _ => Notice::info(format!("The assistant finished on {id}.")),
    });
}

/// How many pull requests the assistant is working on.
pub fn working(app: &App) -> usize {
    app.conversations
        .values()
        .filter(|c| c.session.status() == Status::Working)
        .count()
}

/// Start a turn asking `ask` about the pull request on screen; why not, in
/// words, when it can't.
pub fn ask(app: &mut App, ask: Ask) -> Result<Effect, String> {
    let Screen::PullRequest(screen) = &app.screen else {
        return Err("Open a pull request first.".into());
    };
    let Some(pull_request) = &screen.pull_request else {
        return Err("Wait for the pull request to load.".into());
    };
    let id = screen.id.clone();
    let conversation = app.conversations.entry(id.clone()).or_default();
    let resume = conversation
        .session
        .begin(&ask)
        .map_err(|error| error.to_string())?;
    conversation.turn += 1;
    conversation.offer_continue = false;
    // The turn's own words are the transcript's last entry now.
    let at = conversation.session.transcript().len() - 1;
    let review = match ask {
        Ask::FullReview => Some(at),
        Ask::Continue => conversation
            .last_turn
            .and_then(|t| conversation.review_of(t)),
        _ => None,
    };
    if let Some(review) = review {
        conversation.review_turns.push((at, review));
    }
    conversation.last_turn = Some(at);
    // A first turn and a full review bring the pull request as it is now.
    conversation.bringing = (resume.is_none() || ask == Ask::FullReview)
        .then(|| (pull_request.details.head_sha.clone(), at));
    Ok(Effect::Ask {
        id,
        turn: conversation.turn,
        context: Box::new(review_context(pull_request)),
        ask,
        resume,
    })
}

/// Take an event of a turn; one of an earlier turn is dropped.
pub fn on_event(app: &mut App, id: &PullRequestRef, turn: u64, event: AgentEvent) {
    if let Some(conversation) = app.conversations.get_mut(id)
        && conversation.turn == turn
    {
        if matches!(event, AgentEvent::Capped { .. }) {
            conversation.offer_continue = true;
        }
        if matches!(event, AgentEvent::Started(_))
            && let Some((head, at)) = conversation.bringing.take()
            && conversation.seen_head.as_ref() != Some(&head)
        {
            conversation.seen_from = at;
            conversation.seen_head = Some(head);
        }
        let was = conversation.session.status();
        conversation.session.apply(event);
        if was == Status::Working && conversation.session.status() == Status::Idle {
            ended(app, id);
        }
    }
}

/// A turn's events stopped: if it never said how it ended, it failed.
pub fn on_end(app: &mut App, id: &PullRequestRef, turn: u64) {
    if let Some(conversation) = app.conversations.get_mut(id)
        && conversation.turn == turn
    {
        let was = conversation.session.status();
        conversation.session.ended_unexpectedly();
        if was == Status::Working {
            ended(app, id);
        }
    }
}

/// Stop the pull request's running turn, if it has one.
pub fn stop(app: &mut App, id: &PullRequestRef) -> Vec<Effect> {
    match app.conversations.get_mut(id) {
        Some(conversation) if conversation.session.status() == Status::Working => {
            conversation.session.cancel();
            vec![Effect::StopAsk { id: id.clone() }]
        }
        _ => Vec::new(),
    }
}

/// Close the pull request's conversation, stopping its turn: what was kept
/// of it goes, on disk included.
pub fn close(app: &mut App, id: &PullRequestRef) -> Vec<Effect> {
    let Some(conversation) = app.conversations.remove(id) else {
        return Vec::new();
    };
    let mut effects = Vec::new();
    if conversation.session.status() == Status::Working {
        effects.push(Effect::StopAsk { id: id.clone() });
    }
    if let Some(session) = conversation.session.session() {
        effects.push(Effect::CloseConversation(session.clone()));
    }
    effects
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use revu_ai_assistant::domain::{Entry, Question, SessionId, Spend};

    use super::*;
    use crate::tui::fixtures::{id, loaded, loaded_inbox_with, open_pr, pr_screen, press};
    use crate::tui::msg::Msg;
    use crate::tui::update::update;

    fn session(s: &str) -> SessionId {
        SessionId::parse(s).unwrap()
    }

    /// An app on PR #1, loaded.
    fn app() -> App {
        let mut app = loaded_inbox_with(1);
        press(&mut app, KeyCode::Enter);
        loaded(&mut app, 1, Ok(1));
        app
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

    fn transcript(app: &App) -> &[Entry] {
        app.conversations[&id(1)].session.transcript()
    }

    #[test]
    fn a_turn_needs_the_pull_request_loaded() {
        let mut app = open_pr(&[1]);
        assert_eq!(
            ask(&mut app, Ask::FullReview),
            Err("Wait for the pull request to load.".into())
        );
        assert!(app.conversations.is_empty());
        let mut list = crate::tui::fixtures::loaded_app(&[1]);
        assert!(ask(&mut list, Ask::FullReview).is_err());
    }

    #[test]
    fn a_first_turn_brings_the_pull_request() {
        let mut app = app();
        let effect = ask(&mut app, Ask::FullReview).unwrap();
        let pr = pr_screen(&mut app).pull_request.clone().unwrap();
        assert_eq!(
            effect,
            Effect::Ask {
                id: id(1),
                turn: 1,
                context: Box::new(review_context(&pr)),
                ask: Ask::FullReview,
                resume: None,
            }
        );
        assert_eq!(working(&app), 1);
        // Seen once the agent has started with it.
        assert_eq!(app.conversations[&id(1)].seen_head, None);
        event(&mut app, 1, AgentEvent::Started(session("s-1")));
        assert_eq!(
            app.conversations[&id(1)].seen_head,
            Some(pr.details.head_sha.clone())
        );
        // One turn at a time.
        assert_eq!(
            ask(&mut app, Ask::FullReview),
            Err("The assistant is still working: wait, or press Esc twice to stop it.".into())
        );
    }

    #[test]
    fn a_follow_up_resumes_the_session_it_started() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        event(&mut app, 1, AgentEvent::Started(session("s-1")));
        event(&mut app, 1, AgentEvent::Text("Looks fine.".into()));
        event(
            &mut app,
            1,
            AgentEvent::Finished {
                turns: None,
                total: None,
            },
        );
        assert_eq!(working(&app), 0);
        let question = Ask::Question(Question::parse("Why?").unwrap());
        let Effect::Ask { turn, resume, .. } = ask(&mut app, question).unwrap() else {
            panic!("not a turn");
        };
        assert_eq!((turn, resume), (2, Some(session("s-1"))));
    }

    #[test]
    fn a_stopped_turns_last_events_dont_reach_the_next() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        assert_eq!(stop(&mut app, &id(1)), [Effect::StopAsk { id: id(1) }]);
        assert_eq!(transcript(&app).last(), Some(&Entry::Cancelled));
        assert_eq!(stop(&mut app, &id(1)), [], "nothing left to stop");

        ask(&mut app, Ask::FullReview).unwrap();
        event(&mut app, 1, AgentEvent::Text("late, from turn 1".into()));
        update(&mut app, Msg::AssistantEnded { id: id(1), turn: 1 });
        assert_eq!(working(&app), 1, "turn 2 still runs");
        event(&mut app, 2, AgentEvent::Text("turn 2".into()));
        assert_eq!(
            transcript(&app).last(),
            Some(&Entry::Agent("turn 2".into()))
        );
        assert!(
            !transcript(&app).contains(&Entry::Agent("late, from turn 1".into())),
            "{:?}",
            transcript(&app)
        );
        // Its events stopped without an end: it failed.
        update(&mut app, Msg::AssistantEnded { id: id(1), turn: 2 });
        assert_eq!(working(&app), 0);
        assert!(matches!(transcript(&app).last(), Some(Entry::Failed(_))));
    }

    #[test]
    fn closing_stops_the_turn_and_lets_the_session_go() {
        let mut app = app();
        assert_eq!(close(&mut app, &id(1)), []);
        ask(&mut app, Ask::FullReview).unwrap();
        event(&mut app, 1, AgentEvent::Started(session("s-1")));
        assert_eq!(
            close(&mut app, &id(1)),
            [
                Effect::StopAsk { id: id(1) },
                Effect::CloseConversation(session("s-1"))
            ]
        );
        assert!(app.conversations.is_empty());
        // Its last events go nowhere.
        event(&mut app, 1, AgentEvent::Text("late".into()));
        assert!(app.conversations.is_empty());
    }

    fn finished(app: &mut App, turn: u64) {
        event(
            app,
            turn,
            AgentEvent::Finished {
                turns: None,
                total: None,
            },
        );
    }

    fn status(app: &App) -> Option<(&str, bool)> {
        app.status.as_ref().map(|s| (s.text.as_str(), s.is_error))
    }

    #[test]
    fn a_turn_that_ends_out_of_sight_is_new_until_its_tab_is_shown() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        assert_eq!(mark(&app, &id(1)), Some(Mark::Working));
        press(&mut app, KeyCode::Char('q'));
        finished(&mut app, 1);
        assert_eq!(mark(&app, &id(1)), Some(Mark::Done));
        assert_eq!(
            status(&app),
            Some(("The assistant finished on acme/api#1.", false))
        );
        // Back on the pull request, its Summary isn't the conversation.
        press(&mut app, KeyCode::Enter);
        assert_eq!(mark(&app, &id(1)), Some(Mark::Done));
        press(&mut app, KeyCode::Char('3'));
        assert_eq!(mark(&app, &id(1)), None);
    }

    #[test]
    fn a_turn_that_ends_in_sight_is_read() {
        let mut app = app();
        press(&mut app, KeyCode::Char('3'));
        ask(&mut app, Ask::FullReview).unwrap();
        finished(&mut app, 1);
        assert_eq!(mark(&app, &id(1)), None);
        assert_eq!(status(&app), None);
    }

    #[test]
    fn another_pull_requests_assistant_tab_isnt_this_one() {
        let mut app = app();
        press(&mut app, KeyCode::Char('3'));
        ask(&mut app, Ask::FullReview).unwrap();
        // Another pull request's conversation on screen.
        pr_screen(&mut app).id = id(2);
        finished(&mut app, 1);
        assert_eq!(mark(&app, &id(1)), Some(Mark::Done));
        assert_eq!(
            status(&app),
            Some(("The assistant finished on acme/api#1.", false))
        );
    }

    #[test]
    fn the_cap_and_a_failure_say_where_to_look() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        event(&mut app, 1, AgentEvent::Started(session("s-1")));
        event(
            &mut app,
            1,
            AgentEvent::Capped {
                cap: Spend::dollars(1.0),
                total: None,
            },
        );
        assert_eq!(mark(&app, &id(1)), Some(Mark::AtTheCap));
        assert_eq!(
            status(&app),
            Some((
                "The assistant stopped at the $1.00 cap on acme/api#1: its Assistant tab \
                 asks whether to go on.",
                false
            ))
        );
        // Seen, it still waits at the cap.
        press(&mut app, KeyCode::Char('3'));
        assert_eq!(mark(&app, &id(1)), Some(Mark::AtTheCap));

        press(&mut app, KeyCode::Char('1'));
        ask(&mut app, Ask::FullReview).unwrap();
        update(&mut app, Msg::AssistantEnded { id: id(1), turn: 2 });
        assert_eq!(mark(&app, &id(1)), Some(Mark::Failed));
        assert_eq!(
            status(&app),
            Some((
                "The assistant's turn on acme/api#1 failed: its Assistant tab says why.",
                true
            ))
        );
    }

    #[test]
    fn a_cap_with_no_session_to_continue_isnt_at_the_cap() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        press(&mut app, KeyCode::Char('q'));
        // It stopped before it said which session it ran in.
        event(
            &mut app,
            1,
            AgentEvent::Capped {
                cap: Spend::dollars(1.0),
                total: None,
            },
        );
        assert_eq!(mark(&app, &id(1)), Some(Mark::Done));
        // Nor does the status bar promise a question the tab won't ask.
        assert_eq!(
            status(&app),
            Some((
                "The assistant stopped at the $1.00 cap on acme/api#1.",
                false
            ))
        );
    }

    #[test]
    fn a_question_on_the_status_bar_keeps_its_place() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        press(&mut app, KeyCode::Char('q'));
        press(&mut app, KeyCode::Char('q'));
        let asking = app.status.clone();
        assert!(app.armed.is_some(), "quitting asks while it works");
        finished(&mut app, 1);
        assert_eq!(app.status, asking);
        assert_eq!(mark(&app, &id(1)), Some(Mark::Done));
    }

    #[test]
    fn an_unread_error_on_the_status_bar_keeps_its_place() {
        use revu_review::domain::PostError;

        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        press(&mut app, KeyCode::Char('q'));
        update(
            &mut app,
            Msg::CommentPosted {
                id: id(1),
                result: Err(PostError::Refused("locked".into())),
            },
        );
        let error = app.status.clone();
        assert!(error.as_ref().is_some_and(|s| s.is_error), "{error:?}");
        finished(&mut app, 1);
        assert_eq!(app.status, error);
        assert_eq!(mark(&app, &id(1)), Some(Mark::Done));
    }

    #[test]
    fn leaving_the_pull_request_keeps_the_turn_running() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        press(&mut app, KeyCode::Char('q'));
        assert!(matches!(app.screen, Screen::Inbox));
        event(&mut app, 1, AgentEvent::Text("still here".into()));
        assert_eq!(
            transcript(&app).last(),
            Some(&Entry::Agent("still here".into()))
        );
    }

    #[test]
    fn quitting_while_it_works_asks_first() {
        let mut app = app();
        ask(&mut app, Ask::FullReview).unwrap();
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        update(&mut app, Msg::Key(ctrl_c));
        assert!(!app.should_quit);
        let status = app.status.clone().unwrap();
        assert!(status.is_error);
        assert_eq!(
            status.text,
            "The assistant is still working: Ctrl+C again to quit anyway."
        );
        update(&mut app, Msg::Key(ctrl_c));
        assert!(app.should_quit);

        // From the list, too.
        let mut app = self::app();
        ask(&mut app, Ask::FullReview).unwrap();
        press(&mut app, KeyCode::Char('q'));
        press(&mut app, KeyCode::Char('q'));
        assert!(!app.should_quit);
        assert_eq!(
            app.status.clone().unwrap().text,
            "The assistant is still working: q again to quit anyway."
        );
        press(&mut app, KeyCode::Char('q'));
        assert!(app.should_quit);
    }
}

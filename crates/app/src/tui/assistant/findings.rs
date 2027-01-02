//! `f` on the *Assistant* tab: the findings of the assistant's latest
//! review, to turn one into a draft comment on a line it names.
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
use revu_ai_assistant::domain::{Entry, Finding, MAX_FINDINGS, Place, findings};
use revu_kernel::LineAnchor;
use revu_pull_requests::domain::{ChangedFile, DiffLine, FileDiff, FileStatus, PullRequest};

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

/// The findings since the assistant last saw a new head: those of the
/// latest full review that found any (all its answers, a `Continue` of it
/// included), then those of the answers after it. A finding repeated later
/// (the same number and problem) keeps its place in the list and takes its
/// latest words. Without such a review, the answers' findings, oldest
/// first.
fn latest(conversation: &Conversation) -> Vec<Finding> {
    let transcript = conversation.session.transcript();
    let mut answers: Vec<(Option<usize>, Vec<Finding>)> = Vec::new();
    let mut review = None;
    for (at, entry) in transcript.iter().enumerate().skip(conversation.seen_from) {
        match entry {
            Entry::You(_) => review = conversation.review_of(at),
            Entry::Agent(text) => {
                let found = findings(text);
                if !found.is_empty() {
                    answers.push((review, found));
                }
            }
            _ => {}
        }
    }
    let from = answers
        .iter()
        .rev()
        .find_map(|(review, _)| *review)
        .and_then(|latest| {
            answers
                .iter()
                .position(|(review, _)| *review == Some(latest))
        })
        .unwrap_or(0);
    let mut list: Vec<Finding> = Vec::new();
    for finding in answers.into_iter().skip(from).flat_map(|(_, found)| found) {
        let same = |f: &Finding| f.number == finding.number && f.title == finding.title;
        match list.iter().position(same) {
            Some(at) => list[at] = finding,
            None if list.len() < MAX_FINDINGS => list.push(finding),
            None => {}
        }
    }
    list
}

/// `f`: open the list. `Err` says why there's none, for the status bar.
pub fn open(app: &mut App) -> Result<(), String> {
    let Screen::PullRequest(screen) = &mut app.screen else {
        return Ok(());
    };
    if screen.pull_request.is_none() {
        return Err("Wait for the pull request to load.".into());
    }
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

/// Where a comment on `place` attaches: its first line the diff shows, of
/// the new file; why none otherwise. A plain number that only a removed
/// line has isn't taken: it could be either version's. A place in the old
/// version, `(old)`, is looked for as [`on_old_diff`] says.
pub fn on_diff(pull_request: &PullRequest, place: &Place) -> Result<LineAnchor, &'static str> {
    if place.old {
        return on_old_diff(pull_request, place);
    }
    let named = |path: &str| pull_request.files.iter().find(|f| f.path == path);
    // The agent reads the project's copy under `project/`, and may name its
    // files that way.
    let Some(file) =
        named(&place.path).or_else(|| place.path.strip_prefix("project/").and_then(named))
    else {
        return Err("not a file this pull request changes");
    };
    let FileDiff::Parsed(patch) = &file.diff else {
        return Err("its diff isn't shown here");
    };
    let lines = || patch.hunks.iter().flat_map(|hunk| &hunk.lines);
    let named = |n: Option<u32>| n.is_some_and(|n| (place.line..=place.last).contains(&n));
    let removed = |line: &&DiffLine| line.new_line().is_none() && named(line.old_line());
    if let Some(line) = lines().find(|line| named(line.new_line())) {
        return Ok(line.anchor(&file.path));
    }
    // A deleted file has no new side: its lines are the old ones.
    if file.status == FileStatus::Removed
        && let Some(line) = lines().find(removed)
    {
        return Ok(line.anchor(&file.path));
    }
    if lines().any(|line| removed(&line)) {
        return Err(
            "the diff shows it only as a removed line, and the finding doesn't mark it (old): \
             c on the Files tab comments on a removed line",
        );
    }
    Err(NOT_ON_THE_DIFF)
}

/// Where a comment on an `(old)` place attaches. Its numbers are the old
/// version's, never taken as the new file's: on a removed line the comment
/// goes on the old side, on an unchanged one on the same line's new number,
/// where `c` would put it. The comment goes on the file as GitHub names it
/// now.
///
/// The prompt asks for the path the pull request gives the file, its
/// current one, but the old version may have had another: so the files
/// that go by the path, now or in the old version, are all looked at, and
/// those whose diff shows the line kept. One is taken; two (`a.rs` renamed
/// to `b.rs` and `c.rs` to `a.rs`, both showing the line) are refused as
/// ambiguous. A diff among them that isn't shown stops the look: the line
/// may be there. An added file, and one GitHub shows no lines for (only
/// renamed, a mode change, or binary), have no old line to show, and are
/// left out. Only if no file goes by the path is it tried without
/// `project/`, the agent's copy, so a real `project/` folder comes first.
fn on_old_diff(pull_request: &PullRequest, place: &Place) -> Result<LineAnchor, &'static str> {
    let by = |path: &str| -> Vec<&ChangedFile> {
        pull_request
            .files
            .iter()
            .filter(|f| f.path == path || f.previous_path.as_deref() == Some(path))
            .collect()
    };
    let mut candidates = by(&place.path);
    if candidates.is_empty()
        && let Some(path) = place.path.strip_prefix("project/")
    {
        candidates = by(path);
    }
    if candidates.is_empty() {
        return Err("not a file this pull request changes");
    }
    // An added file has no old line, shown or not.
    let old: Vec<_> = candidates
        .into_iter()
        .filter(|f| f.status != FileStatus::Added)
        .collect();
    if old.is_empty() {
        return Err("this file is new: it has no old version");
    }
    // Nor has a file GitHub shows no lines for: it sends no diff, and the
    // file would otherwise stop the look as a diff that isn't shown.
    let old: Vec<_> = old.into_iter().filter(|f| !no_lines(f)).collect();
    if old.is_empty() {
        return Err(NO_LINES);
    }
    // The line may be in a diff that isn't shown: nothing to choose from.
    if old.iter().any(|f| !matches!(f.diff, FileDiff::Parsed(_))) {
        return Err("its diff isn't shown here");
    }
    let mut shown = old.iter().filter_map(|f| old_line(f, place));
    match (shown.next(), shown.next()) {
        (Some(anchor), None) => Ok(anchor),
        (Some(_), Some(_)) => Err(
            "more than one file of this pull request goes by that path, now or before it: c on \
             the Files tab comments on the line you mean",
        ),
        (None, _) => Err(NOT_ON_THE_DIFF),
    }
}

/// Whether GitHub shows no lines for `file`: it counts none added and none
/// deleted for a file only renamed or copied, one whose mode changed, and
/// a binary file, and sends no diff for any of them.
fn no_lines(file: &ChangedFile) -> bool {
    file.additions == 0 && file.deletions == 0
}

const NO_LINES: &str = "GitHub shows no lines for this file (only renamed, a mode change, or \
                        binary): it can't take a line comment";

/// The first line of `file`'s diff with an old number in `place`, as a
/// comment's anchor.
fn old_line(file: &ChangedFile, place: &Place) -> Option<LineAnchor> {
    let FileDiff::Parsed(patch) = &file.diff else {
        return None;
    };
    patch
        .hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .find(|line| {
            line.old_line()
                .is_some_and(|n| (place.line..=place.last).contains(&n))
        })
        .map(|line| line.anchor(&file.path))
}

const NOT_ON_THE_DIFF: &str = "not on the diff: GitHub takes comments only on the lines it shows";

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
    let shown = plain_start(&place.to_string(), 200);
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
                "{} has your draft already: c on that line, on the Files tab, edits it.",
                plain_start(&anchor.to_string(), 200)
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
                    let shown = format!(" {place} ");
                    match on_diff(pull_request, place) {
                        Ok(anchor) if place.last != place.line => {
                            let text = format!("{shown} (comment on {})", anchor.line);
                            Line::from(plain_start(&text, columns))
                        }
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
- **What happens:** see `src/other.rs:3` and `lib/limits.rs:13`; all of `src/limits.rs:10-13`.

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
                total: Some(revu_ai_assistant::domain::Spend::dollars(0.01)),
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
        // A range says which of its lines the comment goes on.
        assert!(
            shown.contains("src/limits.rs:10-13  (comment on 12)"),
            "{shown}"
        );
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

    /// A turn asking `ask`, whose answer is `text`; `finish` ends it.
    fn turn(app: &mut App, ask_for: Ask, text: &str, finish: bool) {
        let Effect::Ask { turn, .. } = ask(app, ask_for).unwrap() else {
            panic!("not a turn");
        };
        let mut events = vec![
            AgentEvent::Started(revu_ai_assistant::domain::SessionId::parse("s-1").unwrap()),
            AgentEvent::Text(text.into()),
        ];
        if finish {
            events.push(AgentEvent::Finished {
                turns: Some(1),
                total: None,
            });
        }
        for event in events {
            update(
                app,
                Msg::Assistant {
                    id: id(42),
                    turn,
                    event,
                },
            );
        }
    }

    fn titles(app: &mut App) -> Vec<String> {
        press(app, KeyCode::Char('f'));
        let menu = pr_screen(app).assistant.findings.take();
        menu.map_or(Vec::new(), |m| {
            m.findings.into_iter().map(|f| f.title).collect()
        })
    }

    const REVIEWS: [&str; 4] = [
        "`more` runs twice",
        "off the diff",
        "names no line",
        "one line, on the diff",
    ];

    #[test]
    fn a_follow_up_adds_to_the_review_and_a_repeated_finding_takes_its_new_words() {
        let mut app = reviewed(ANSWER);
        let question = revu_ai_assistant::domain::Question::parse("and?").unwrap();
        turn(
            &mut app,
            Ask::Question(question),
            "**Finding 2, MEDIUM, depends on callers: off the diff.**\n- more words.\n\n\
             **Finding 1, HIGH, here: a later one.**",
            true,
        );
        let mut expected = REVIEWS.map(str::to_owned).to_vec();
        expected.push("a later one".into());
        assert_eq!(titles(&mut app), expected);
        press(&mut app, KeyCode::Char('f'));
        let menu = pr_screen(&mut app).assistant.findings.clone().unwrap();
        assert!(menu.findings[1].text.ends_with("- more words."));
    }

    #[test]
    fn a_review_on_the_same_head_that_found_nothing_keeps_the_last_findings() {
        // Stopped before it found anything.
        let mut app = reviewed(ANSWER);
        turn(&mut app, Ask::FullReview, "Reading…", false);
        assert_eq!(titles(&mut app), REVIEWS);
        // Found something: its findings replace the last review's.
        let mut app = reviewed(ANSWER);
        turn(
            &mut app,
            Ask::FullReview,
            "**Finding 1, LOW, here: only this.**",
            true,
        );
        assert_eq!(titles(&mut app), ["only this"]);
    }

    #[test]
    fn the_list_waits_for_the_pull_request() {
        // Reopened: the conversation is kept, the pull request loads again.
        let mut app = reviewed(ANSWER);
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.screen, Screen::Inbox));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('3'));
        assert!(pr_screen(&mut app).pull_request.is_none());
        press(&mut app, KeyCode::Char('f'));
        assert!(pr_screen(&mut app).assistant.findings.is_none());
        assert_eq!(status(&app), "Wait for the pull request to load.");
    }

    /// Send `events` to the running turn.
    fn send(app: &mut App, events: Vec<AgentEvent>) {
        let turn = app.conversations[&id(42)].turn;
        for event in events {
            update(
                app,
                Msg::Assistant {
                    id: id(42),
                    turn,
                    event,
                },
            );
        }
    }

    fn started() -> AgentEvent {
        AgentEvent::Started(revu_ai_assistant::domain::SessionId::parse("s-1").unwrap())
    }

    #[test]
    fn a_review_written_around_a_tool_call_keeps_all_its_findings() {
        let mut app = reviewed(ANSWER);
        ask(&mut app, Ask::FullReview).unwrap();
        send(
            &mut app,
            vec![
                started(),
                AgentEvent::Text("**Finding 1, HIGH, here: before the tool.**".into()),
                AgentEvent::ToolUse {
                    tool: "Read".into(),
                    detail: "src/limits.rs".into(),
                },
                AgentEvent::Text("**Finding 2, LOW, here: after it.**".into()),
            ],
        );
        assert_eq!(titles(&mut app), ["before the tool", "after it"]);
    }

    #[test]
    fn a_continued_review_is_one_review() {
        let mut app = reviewed(ANSWER);
        ask(&mut app, Ask::FullReview).unwrap();
        send(
            &mut app,
            vec![
                started(),
                AgentEvent::Text("Reading…".into()),
                AgentEvent::Capped {
                    cap: revu_ai_assistant::domain::Spend::dollars(0.5),
                    total: None,
                },
            ],
        );
        turn(
            &mut app,
            Ask::Continue,
            "**Finding 1, LOW, here: only this.**",
            true,
        );
        assert_eq!(titles(&mut app), ["only this"]);
    }

    #[test]
    fn a_review_that_failed_before_starting_brought_no_new_head() {
        let mut app = reviewed(ANSWER);
        pr_screen(&mut app)
            .pull_request
            .as_mut()
            .unwrap()
            .details
            .head_sha = CommitSha::new("4444444444444444444444444444444444444444").unwrap();
        ask(&mut app, Ask::FullReview).unwrap();
        send(&mut app, vec![AgentEvent::Failed("couldn't start".into())]);
        // A follow-up resumes the session that saw the old head.
        let question = revu_ai_assistant::domain::Question::parse("and?").unwrap();
        turn(
            &mut app,
            Ask::Question(question),
            "**Finding 4, LOW, here (`src/limits.rs:42`): one line, on the diff.**",
            true,
        );
        press(&mut app, KeyCode::Char('f'));
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        press(&mut app, KeyCode::Enter);
        assert!(draft_on(&mut app).is_none());
        assert!(status(&app).starts_with("The pull request changed since"));
    }

    #[test]
    fn findings_from_before_a_new_head_are_not_listed() {
        let mut app = reviewed("No findings here.");
        assert_eq!(titles(&mut app), Vec::<String>::new());
        assert!(status(&app).starts_with("No findings yet"));

        let mut app = reviewed(ANSWER);
        pr_screen(&mut app)
            .pull_request
            .as_mut()
            .unwrap()
            .details
            .head_sha = CommitSha::new("3333333333333333333333333333333333333333").unwrap();
        turn(&mut app, Ask::FullReview, "All fine now.", true);
        assert_eq!(titles(&mut app), Vec::<String>::new());
    }

    /// PR #42's files and a deleted one, `gone.rs`.
    fn with_deleted() -> revu_pull_requests::domain::PullRequest {
        let mut pr = crate::tui::fixtures::with_files(42);
        pr.files.push(crate::tui::fixtures::file(
            "gone.rs",
            revu_pull_requests::domain::FileStatus::Removed,
            crate::tui::fixtures::parsed("@@ -1,2 +0,0 @@\n-a\n-b"),
        ));
        pr
    }

    #[test]
    fn an_old_line_is_looked_for_only_among_the_old_numbers() {
        let pr = with_deleted();
        let at = |path: &str, line, old| {
            on_diff(
                &pr,
                &Place {
                    path: path.into(),
                    line,
                    last: line,
                    old,
                },
            )
        };
        // Line 15 of the new file is on the diff; the old file's 15 isn't.
        assert_eq!(at("src/limits.rs", 15, false), Ok(anchor(15)));
        let why = at("src/limits.rs", 15, true).unwrap_err();
        assert!(why.starts_with("not on the diff"), "{why}");
        // The old file's 13 is a removed line: the comment goes on the old
        // side.
        let old_side = |path: &str, line| LineAnchor {
            path: path.into(),
            line,
            side: DiffSide::Left,
        };
        assert_eq!(
            at("src/limits.rs", 13, true),
            Ok(old_side("src/limits.rs", 13))
        );
        // The old file's 12 is unchanged, the new file's 12 too: the
        // comment goes there, where c would put it.
        assert_eq!(at("src/limits.rs", 12, true), Ok(anchor(12)));
        // The old 41 is unchanged as the new 42.
        assert_eq!(at("src/limits.rs", 41, true), Ok(anchor(42)));
        // A plain 40 is only a removed line: it could be either version's.
        let why = at("src/limits.rs", 40, false).unwrap_err();
        assert!(
            why.starts_with(
                "the diff shows it only as a removed line, and the finding doesn't \
                             mark it (old)"
            ),
            "{why}"
        );
        assert_eq!(
            at("src/limits.rs", 40, true),
            Ok(old_side("src/limits.rs", 40))
        );
        // In a deleted file, it opens on the removed line.
        let removed = LineAnchor {
            path: "gone.rs".into(),
            line: 2,
            side: DiffSide::Left,
        };
        assert_eq!(at("gone.rs", 2, true), Ok(removed));
    }

    /// A renamed file, `from` now named `to`, whose diff is `patch`.
    fn renamed(from: &str, to: &str, patch: &str) -> revu_pull_requests::domain::ChangedFile {
        let mut file = crate::tui::fixtures::file(
            to,
            revu_pull_requests::domain::FileStatus::Renamed,
            crate::tui::fixtures::parsed(patch),
        );
        file.previous_path = Some(from.into());
        file
    }

    fn old_place(path: &str, line: u32) -> Place {
        Place {
            path: path.into(),
            line,
            last: line,
            old: true,
        }
    }

    fn on(path: &str, line: u32, side: DiffSide) -> LineAnchor {
        LineAnchor {
            path: path.into(),
            line,
            side,
        }
    }

    #[test]
    fn an_old_line_of_a_renamed_file_may_name_its_former_path() {
        let mut pr = with_deleted();
        // Old 3 removed; old 4 unchanged, as new 11.
        pr.files.push(renamed(
            "src/was.rs",
            "src/moved.rs",
            "@@ -3,2 +10,2 @@\n-x\n+y\n z",
        ));
        let at = |path: &str, line| on_diff(&pr, &old_place(path, line));
        // Its removed line, on the old side of the file as named now.
        assert_eq!(
            at("src/was.rs", 3),
            Ok(on("src/moved.rs", 3, DiffSide::Left))
        );
        // Its unchanged line, on the new number.
        assert_eq!(
            at("src/was.rs", 4),
            Ok(on("src/moved.rs", 11, DiffSide::Right))
        );
        // As the agent's copy names it.
        assert_eq!(
            at("project/src/was.rs", 3),
            Ok(on("src/moved.rs", 3, DiffSide::Left))
        );
        // A plain number names the new version, which has no such path.
        let plain = Place {
            old: false,
            ..old_place("src/was.rs", 3)
        };
        assert_eq!(
            on_diff(&pr, &plain),
            Err("not a file this pull request changes")
        );
        // A new file at the former path shows no old line: it doesn't stand
        // in the way.
        pr.files.push(crate::tui::fixtures::file(
            "src/was.rs",
            revu_pull_requests::domain::FileStatus::Added,
            crate::tui::fixtures::parsed("@@ -0,0 +1,1 @@\n+new"),
        ));
        assert_eq!(
            on_diff(&pr, &old_place("src/was.rs", 3)),
            Ok(on("src/moved.rs", 3, DiffSide::Left))
        );
        // Nor when its diff isn't loaded: an added file had no old version.
        pr.files.last_mut().unwrap().diff = FileDiff::NotLoaded;
        assert_eq!(
            on_diff(&pr, &old_place("src/was.rs", 3)),
            Ok(on("src/moved.rs", 3, DiffSide::Left))
        );
    }

    fn changed(
        path: &str,
        status: FileStatus,
        patch: &str,
    ) -> revu_pull_requests::domain::ChangedFile {
        crate::tui::fixtures::file(path, status, crate::tui::fixtures::parsed(patch))
    }

    const OLD_3: &str = "@@ -3,1 +3,1 @@\n-x\n+y";
    const OLD_8: &str = "@@ -8,1 +8,1 @@\n-x\n+y";

    #[test]
    fn an_old_path_may_be_a_files_current_one_or_its_former_one() {
        // a.rs renamed to b.rs, and c.rs to a.rs: a.rs names both.
        let swap = |b: revu_pull_requests::domain::ChangedFile, a_patch: &str| {
            let mut pr = with_deleted();
            pr.files.push(b);
            pr.files.push(renamed("c.rs", "a.rs", a_patch));
            pr
        };
        const AMBIGUOUS: &str = "more than one file of this pull request goes by that path";
        let pr = swap(renamed("a.rs", "b.rs", OLD_3), OLD_3);
        let why = on_diff(&pr, &old_place("a.rs", 3)).unwrap_err();
        assert!(why.starts_with(AMBIGUOUS), "{why}");
        // Each other path names one file.
        assert_eq!(
            on_diff(&pr, &old_place("c.rs", 3)),
            Ok(on("a.rs", 3, DiffSide::Left))
        );
        assert_eq!(
            on_diff(&pr, &old_place("b.rs", 3)),
            Ok(on("b.rs", 3, DiffSide::Left))
        );
        // Only today's a.rs shows an old 3, as the prompt's path names it.
        let pr = swap(renamed("a.rs", "b.rs", OLD_8), OLD_3);
        assert_eq!(
            on_diff(&pr, &old_place("a.rs", 3)),
            Ok(on("a.rs", 3, DiffSide::Left))
        );
        // Only b.rs does, as the old version named it.
        let pr = swap(renamed("a.rs", "b.rs", OLD_3), OLD_8);
        assert_eq!(
            on_diff(&pr, &old_place("a.rs", 3)),
            Ok(on("b.rs", 3, DiffSide::Left))
        );
        let why = on_diff(&pr, &old_place("a.rs", 5)).unwrap_err();
        assert!(why.starts_with("not on the diff"), "{why}");
        // b.rs's diff isn't loaded: the line may be there.
        let mut unloaded = renamed("a.rs", "b.rs", OLD_3);
        unloaded.diff = FileDiff::NotLoaded;
        let pr = swap(unloaded, OLD_3);
        assert_eq!(
            on_diff(&pr, &old_place("a.rs", 3)),
            Err("its diff isn't shown here")
        );
        // src/old.rs was renamed src/new.rs, whose diff wasn't loaded.
        assert_eq!(
            on_diff(&pr, &old_place("src/old.rs", 1)),
            Err("its diff isn't shown here")
        );
    }

    #[test]
    fn a_file_github_shows_no_lines_for_blocks_none() {
        // a.rs renamed to b.rs with no edits: GitHub sends no diff.
        let mut pure = renamed("a.rs", "b.rs", OLD_3);
        (pure.additions, pure.deletions) = (0, 0);
        pure.diff = FileDiff::Unavailable;
        let mut pr = with_deleted();
        pr.files.push(pure);
        assert_eq!(on_diff(&pr, &old_place("a.rs", 3)), Err(NO_LINES));
        // c.rs renamed to a.rs, with edits: a.rs:3 (old) is its line.
        pr.files.push(renamed("c.rs", "a.rs", OLD_3));
        assert_eq!(
            on_diff(&pr, &old_place("a.rs", 3)),
            Ok(on("a.rs", 3, DiffSide::Left))
        );
        // A file with edits whose diff GitHub didn't send (too large for
        // the API) still stops the look: the line may be there.
        let b = pr.files.len() - 2;
        for (additions, deletions) in [(1, 0), (0, 1)] {
            pr.files[b].additions = additions;
            pr.files[b].deletions = deletions;
            assert_eq!(
                on_diff(&pr, &old_place("a.rs", 3)),
                Err("its diff isn't shown here"),
                "+{additions} -{deletions}"
            );
        }
    }

    #[test]
    fn an_old_line_of_a_binary_file_is_refused_as_having_no_lines() {
        // GitHub lists a modified binary as 0 added, 0 deleted, no patch.
        let mut logo = changed("logo.png", FileStatus::Modified, OLD_3);
        (logo.additions, logo.deletions) = (0, 0);
        logo.diff = FileDiff::Unavailable;
        let mut pr = with_deleted();
        pr.files.push(logo);
        assert_eq!(on_diff(&pr, &old_place("logo.png", 3)), Err(NO_LINES));
    }

    #[test]
    fn an_old_line_of_an_added_file_is_refused_as_new() {
        let mut pr = with_deleted();
        pr.files.push(changed(
            "fresh.rs",
            FileStatus::Added,
            "@@ -0,0 +1,3 @@\n+a\n+b\n+c",
        ));
        assert_eq!(
            on_diff(&pr, &old_place("fresh.rs", 3)),
            Err("this file is new: it has no old version")
        );
        // As the agent's copy names it.
        assert_eq!(
            on_diff(&pr, &old_place("project/fresh.rs", 3)),
            Err("this file is new: it has no old version")
        );
    }

    #[test]
    fn a_real_project_folder_goes_before_the_copys_prefix() {
        // sbt: build.sbt, and project/build.sbt, both changed.
        let sbt = |root: &str, project: &str| {
            let mut pr = with_deleted();
            pr.files
                .push(changed("build.sbt", FileStatus::Modified, root));
            pr.files
                .push(changed("project/build.sbt", FileStatus::Modified, project));
            on_diff(&pr, &old_place("project/build.sbt", 3))
        };
        assert_eq!(
            sbt(OLD_3, OLD_3),
            Ok(on("project/build.sbt", 3, DiffSide::Left))
        );
        // Only the root one shows an old 3: not the file named.
        let why = sbt(OLD_3, OLD_8).unwrap_err();
        assert!(why.starts_with("not on the diff"), "{why}");
    }

    #[test]
    fn a_copy_and_its_source_showing_the_line_are_ambiguous() {
        let mut pr = with_deleted();
        pr.files.push(changed("a.rs", FileStatus::Modified, OLD_3));
        let mut copy = changed("d.rs", FileStatus::Copied, OLD_3);
        copy.previous_path = Some("a.rs".into());
        pr.files.push(copy);
        let why = on_diff(&pr, &old_place("a.rs", 3)).unwrap_err();
        assert!(
            why.starts_with("more than one file of this pull request goes by that path"),
            "{why}"
        );
    }

    #[test]
    fn a_finding_on_a_removed_line_becomes_a_draft_on_the_old_side() {
        let mut app = reviewed(
            "**Finding 1, LOW, here (`src/limits.rs:13` (old)): `old` was the check.**\n\
             - **Fix:** keep it.",
        );
        press(&mut app, KeyCode::Char('f'));
        press(&mut app, KeyCode::Enter);
        let (on, text) = draft_on(&mut app).expect("the draft window");
        let old = LineAnchor {
            path: "src/limits.rs".into(),
            line: 13,
            side: DiffSide::Left,
        };
        assert_eq!(on, old);
        assert!(text.ends_with("- **Fix:** keep it."), "{text}");
        let saved = update(
            &mut app,
            Msg::Key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)),
        );
        assert_eq!(saved, []);
        assert_eq!(app.drafts[&id(42)].comments()[0].anchor, old);
    }

    #[test]
    fn an_old_line_the_new_file_also_shows_opens_no_draft() {
        let mut app =
            reviewed("**Finding 1, LOW, here (`src/limits.rs:15` (old)): the old closing brace.**");
        press(&mut app, KeyCode::Char('f'));
        press(&mut app, KeyCode::Enter);
        // One place, off the diff: listed with why, not opened on new line 15.
        assert!(draft_on(&mut app).is_none());
        let shown = screen_text(&app);
        assert!(
            shown.contains("src/limits.rs:15 (old)  not on the diff"),
            "{shown}"
        );
        press(&mut app, KeyCode::Enter);
        assert!(draft_on(&mut app).is_none());
        assert!(
            status(&app).starts_with("src/limits.rs:15 (old): not on the diff"),
            "{}",
            status(&app)
        );
    }

    #[test]
    fn a_place_is_matched_on_the_diff_by_its_range_its_copy_and_a_deleted_file() {
        let pr = with_deleted();
        let at = |path: &str, line, last| {
            on_diff(
                &pr,
                &Place {
                    path: path.into(),
                    line,
                    last,
                    old: false,
                },
            )
        };
        // A range from above the hunk: its first line the diff shows.
        assert_eq!(at("src/limits.rs", 5, 13), Ok(anchor(12)));
        assert!(at("src/limits.rs", 5, 11).is_err());
        // As the agent's copy names it.
        assert_eq!(at("project/src/limits.rs", 13, 13), Ok(anchor(13)));
        assert!(at("project/gone.rs/x", 1, 1).is_err());
        // A deleted file's lines are the old ones.
        let old = LineAnchor {
            path: "gone.rs".into(),
            line: 2,
            side: DiffSide::Left,
        };
        assert_eq!(at("gone.rs", 2, 2), Ok(old));
        // Elsewhere a removed line isn't taken, and that's what it says.
        let why = at("src/limits.rs", 40, 40).unwrap_err();
        assert!(
            why.starts_with("the diff shows it only as a removed line"),
            "{why}"
        );
        assert!(
            at("src/limits.rs", 60, 60)
                .unwrap_err()
                .starts_with("not on the diff")
        );
    }
}

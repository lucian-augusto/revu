//! The Files tab's search: `/` finds text in the diff's lines, in every
//! file. While typing, the cursor goes to the first line with it from where
//! the search started; once kept with `Enter`, `n` and `N` go to the next
//! and previous line with it, across files and around the ends.
//!
//! Lines are matched as they're drawn (tabs as four spaces, cleaned with
//! `plain`), so a hidden character can't hide code from a search. Hunk
//! headers and comments aren't searched: only code.

use crossterm::event::KeyEvent;
use revu_pull_requests::domain::FileDiff;

use crate::tui::pull_request::PullRequestScreen;
use crate::tui::search::{Needle, Outcome, Search};
use crate::tui::view::format::plain;

/// A line's place: the file, by index, and the cursor position in its diff.
type Place = (usize, usize);

#[derive(Debug)]
pub struct DiffSearch {
    pub search: Search,
    /// Where the cursor was when the box opened: typing searches from
    /// there, and `Esc` while typing goes back to it.
    origin: Place,
    /// Every line with the text, in order.
    matches: Vec<Place>,
    /// Every diff line as searched (drawn, then folded), with its place:
    /// made on the first search, not on every key, as that is slow on a
    /// large diff. `None` until then, and after a refresh.
    lines: Option<Vec<(Place, String)>>,
    /// The last `n` or `N` went around an end.
    wrapped: bool,
}

/// A diff line's text as the Files tab draws it: tabs as four spaces,
/// cleaned.
pub(super) fn drawn(text: &str) -> String {
    plain(&text.replace('\t', "    "))
}

impl DiffSearch {
    /// What the search line says after the text: where the cursor is among
    /// the lines found, and once kept, how to move through them.
    pub fn note(&self, at: Place) -> String {
        if self.search.needle().is_none() {
            return String::new();
        }
        let total = self.matches.len();
        let found = match self.matches.binary_search(&at) {
            _ if total == 0 => "no line has it".to_owned(),
            Ok(i) => format!("line {} of {total}", i + 1),
            Err(_) if total == 1 => "1 line".to_owned(),
            Err(_) => format!("{total} lines"),
        };
        let wrapped = if self.wrapped { ", around the end" } else { "" };
        let keys = if self.search.editing || total == 0 {
            ""
        } else {
            " · n/N next/previous"
        };
        format!(" {found}{wrapped}{keys} ")
    }
}

impl PullRequestScreen {
    fn diff_search(&self) -> Option<&DiffSearch> {
        self.files.search.as_ref()
    }

    /// Whether the search box on the Files tab takes the keys.
    pub fn is_typing_diff_search(&self) -> bool {
        self.diff_search().is_some_and(|s| s.search.editing)
    }

    /// Every diff line, in every file, in order, as searched.
    fn searched_lines(&self) -> Vec<(Place, String)> {
        let mut lines = Vec::new();
        for (f, file) in self.changed_files().iter().enumerate() {
            let FileDiff::Parsed(patch) = &file.diff else {
                continue;
            };
            // Cursor positions count each hunk's header, then its lines.
            let mut at = 0;
            for hunk in &patch.hunks {
                at += 1;
                for line in &hunk.lines {
                    lines.push(((f, at), Needle::fold(&drawn(&line.text))));
                    at += 1;
                }
            }
        }
        lines
    }

    /// The diff changed: its lines are folded again on the next search.
    pub(crate) fn forget_searched_lines(&mut self) {
        if let Some(search) = &mut self.files.search {
            search.lines = None;
        }
    }

    fn place(&self) -> Place {
        (self.files.selected, self.files.cursor)
    }

    fn go_to(&mut self, (file, cursor): Place) {
        self.select_file(file);
        self.files.cursor = cursor.min(self.diff_rows().saturating_sub(1));
        self.files.free = false;
    }

    /// Search the lines again, after the text or the pull request changed.
    pub fn find_again(&mut self) {
        let Some(needle) = self.diff_search().and_then(|s| s.search.needle()) else {
            if let Some(search) = &mut self.files.search {
                search.matches.clear();
            }
            return;
        };
        let lines = match self.diff_search().and_then(|s| s.lines.as_ref()) {
            Some(_) => None,
            None => Some(self.searched_lines()),
        };
        if let Some(search) = &mut self.files.search {
            if lines.is_some() {
                search.lines = lines;
            }
            search.matches = search
                .lines
                .iter()
                .flatten()
                .filter(|(_, text)| needle.is_in_folded(text))
                .map(|&(place, _)| place)
                .collect();
            search.wrapped = false;
        }
    }

    /// While typing: the first line with the text from where the search
    /// started, around the end; where it started if none has it.
    fn follow_typing(&mut self) {
        let Some(search) = self.diff_search() else {
            return;
        };
        let origin = search.origin;
        let to = search
            .matches
            .iter()
            .find(|&&m| m >= origin)
            .or(search.matches.first())
            .copied()
            .unwrap_or(origin);
        self.go_to(to);
    }

    /// `/`: a new search from here, or the one on, to change it.
    pub fn start_diff_search(&mut self) {
        let origin = self.place();
        match &mut self.files.search {
            Some(search) => {
                search.search.editing = true;
                search.origin = origin;
            }
            None => {
                self.files.search = Some(DiffSearch {
                    search: Search::new(),
                    origin,
                    matches: Vec::new(),
                    lines: None,
                    wrapped: false,
                });
            }
        }
    }

    /// `n` (`forward`) or `N`: the next or previous line with the text,
    /// around the ends. `false` when no line has it.
    pub fn step_diff_search(&mut self, forward: bool) -> bool {
        let at = self.place();
        let Some(search) = &mut self.files.search else {
            return false;
        };
        let (Some(&first), Some(&last)) = (search.matches.first(), search.matches.last()) else {
            return false;
        };
        let (to, wrapped) = if forward {
            match search.matches.iter().find(|&&m| m > at) {
                Some(&m) => (m, false),
                None => (first, true),
            }
        } else {
            match search.matches.iter().rev().find(|&&m| m < at) {
                Some(&m) => (m, false),
                None => (last, true),
            }
        };
        search.wrapped = wrapped;
        self.go_to(to);
        true
    }

    pub fn paste_in_diff_search(&mut self, text: &str) {
        if let Some(search) = &mut self.files.search {
            search.search.paste(text);
        }
        self.find_again();
        self.follow_typing();
    }
}

/// The search box takes every key while it's open.
pub(crate) fn on_key(screen: &mut PullRequestScreen, key: KeyEvent) {
    let Some(search) = &mut screen.files.search else {
        return;
    };
    match search.search.on_key(key) {
        Outcome::Typed => {
            screen.find_again();
            screen.follow_typing();
        }
        // Nothing to search for: Enter closes the box, where it is.
        Outcome::Keep if search.search.needle().is_none() => screen.files.search = None,
        Outcome::Keep => search.search.editing = false,
        // Cancelled: back where it started.
        Outcome::Clear => {
            let origin = search.origin;
            screen.files.search = None;
            screen.go_to(origin);
        }
        Outcome::Pass => {}
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::style::Color;

    use crate::tui::app::{App, Screen};
    use crate::tui::fixtures::{self, pr_screen, press};
    use crate::tui::msg::Msg;
    use crate::tui::pull_request::PullRequestTab;
    use crate::tui::update::update;
    use crate::tui::view::{self, hostile};

    /// The fixture's src/limits.rs (`new();` on cursor 3), and logo.png
    /// given a diff: `let new` on 1, `let old_new` on 2.
    fn two_files() -> App {
        let mut pr = fixtures::with_files(42);
        pr.files[1].diff = fixtures::parsed("@@ -1,1 +1,1 @@\n-let new = 1;\n+let old_new = 2;\n");
        loaded(pr)
    }

    fn loaded(pr: revu_pull_requests::domain::PullRequest) -> App {
        let mut app = fixtures::loaded_inbox_with(42);
        press(&mut app, KeyCode::Enter);
        update(
            &mut app,
            Msg::PullRequestLoaded {
                id: fixtures::id(42),
                result: Ok(Box::new(pr)),
            },
        );
        press(&mut app, KeyCode::Char('2'));
        app
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, KeyCode::Char(c));
        }
    }

    fn at(app: &mut App) -> (usize, usize) {
        let files = &pr_screen(app).files;
        (files.selected, files.cursor)
    }

    fn note(app: &mut App) -> String {
        let screen = pr_screen(app);
        let at = (screen.files.selected, screen.files.cursor);
        screen
            .files
            .search
            .as_ref()
            .map(|s| s.note(at))
            .unwrap_or_default()
    }

    #[test]
    fn typing_goes_to_the_first_line_with_it_from_where_it_started() {
        let mut app = two_files();
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "NEW");
        assert_eq!(at(&mut app), (0, 3), "any case, from cursor 1 on");
        assert_eq!(note(&mut app).trim(), "line 1 of 3");
        type_text(&mut app, "x");
        assert_eq!(
            at(&mut app),
            (0, 1),
            "no line has it: back where it started"
        );
        assert_eq!(note(&mut app).trim(), "no line has it");
        press(&mut app, KeyCode::Backspace);
        assert_eq!(at(&mut app), (0, 3));

        // From below the last match in a file, the next file's.
        let mut app = two_files();
        press(&mut app, KeyCode::Char('G'));
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "new");
        assert_eq!(at(&mut app), (1, 1));
    }

    #[test]
    fn kept_n_and_n_go_through_the_lines_across_files_and_around() {
        let mut app = two_files();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "new");
        press(&mut app, KeyCode::Enter);
        assert!(!pr_screen(&mut app).is_typing_diff_search());
        assert_eq!(note(&mut app).trim(), "line 1 of 3 · n/N next/previous");

        let mut seen = Vec::new();
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('n'));
            seen.push(at(&mut app));
        }
        assert_eq!(seen, [(1, 1), (1, 2), (0, 3)]);
        assert!(note(&mut app).contains("line 1 of 3, around the end"));
        press(&mut app, KeyCode::Char('N'));
        assert_eq!(at(&mut app), (1, 2));
        press(&mut app, KeyCode::Char('N'));
        assert_eq!(at(&mut app), (1, 1));
        assert!(!note(&mut app).contains("around"));

        // Elsewhere, the note counts them; ] and p still change file.
        press(&mut app, KeyCode::Char('p'));
        assert_eq!(at(&mut app), (0, 0));
        assert_eq!(note(&mut app).trim(), "3 lines · n/N next/previous");
        press(&mut app, KeyCode::Char(']'));
        assert_eq!(pr_screen(&mut app).files.selected, 1);
    }

    #[test]
    fn esc_while_typing_goes_back_once_kept_it_clears_then_leaves() {
        let mut app = two_files();
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "old_new");
        assert_eq!(at(&mut app), (1, 2));
        press(&mut app, KeyCode::Esc);
        assert!(pr_screen(&mut app).files.search.is_none());
        assert_eq!(at(&mut app), (0, 1), "cancelled: back where it was");

        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "old_new");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Esc);
        assert!(pr_screen(&mut app).files.search.is_none());
        assert_eq!(at(&mut app), (1, 2), "cleared: the cursor stays");
        assert!(matches!(app.screen, Screen::PullRequest(_)));
        // With the search gone, n is the next file again, and Esc leaves.
        press(&mut app, KeyCode::Char('p'));
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(at(&mut app), (1, 0));
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.screen, Screen::Inbox));
    }

    #[test]
    fn while_typing_every_key_is_text() {
        let mut app = two_files();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "q?caxsdRCDhf12rOM");
        press(&mut app, KeyCode::Tab);
        let screen = pr_screen(&mut app);
        assert_eq!(screen.tab, PullRequestTab::Files);
        assert!(screen.open_window().is_none());
        assert!(screen.files.show_list && screen.files.show_comments);
        assert_eq!(
            screen.files.search.as_ref().unwrap().search.editor.text(),
            "q?caxsdRCDhf12rOM"
        );
        assert_eq!(app.markdown, crate::tui::view::markdown::View::Rendered);
        assert!(!app.show_help);
        assert!(app.status.is_none());
    }

    #[test]
    fn lines_are_found_as_drawn() {
        let mut pr = fixtures::with_files(42);
        pr.files[1].diff =
            fixtures::parsed("@@ -1,1 +1,1 @@\n-ne\u{200B}w_thing();\n+\tindented();\n");
        let mut app = loaded(pr);
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "new_thing");
        assert_eq!(at(&mut app), (1, 1), "a hidden character doesn't hide it");
        let screen = pr_screen(&mut app);
        screen
            .files
            .search
            .as_mut()
            .unwrap()
            .search
            .editor
            .set_text("    indented");
        screen.find_again();
        screen.follow_typing();
        assert_eq!(at(&mut app), (1, 2), "a tab is four spaces, as drawn");
    }

    #[test]
    fn a_refresh_finds_again_in_the_new_diff() {
        let mut app = two_files();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "more");
        press(&mut app, KeyCode::Enter);
        assert_eq!(at(&mut app), (0, 4));
        let mut pr = fixtures::with_files(42);
        pr.files[0].diff = fixtures::parsed("@@ -1,1 +1,1 @@\n-less\n+fewer\n");
        update(
            &mut app,
            Msg::PullRequestLoaded {
                id: fixtures::id(42),
                result: Ok(Box::new(pr)),
            },
        );
        assert_eq!(note(&mut app).trim(), "no line has it");
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(pr_screen(&mut app).files.selected, 0, "nowhere to go");
    }

    #[test]
    fn a_paste_searches_on_one_line_and_an_empty_enter_closes() {
        let mut app = two_files();
        update(&mut app, Msg::Paste("old".into()));
        assert!(
            pr_screen(&mut app).files.search.is_none(),
            "no box, no paste"
        );
        press(&mut app, KeyCode::Char('/'));
        update(&mut app, Msg::Paste("old\n_new".into()));
        assert_eq!(at(&mut app), (1, 2));

        let mut app = two_files();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, " ");
        press(&mut app, KeyCode::Enter);
        assert!(pr_screen(&mut app).files.search.is_none());
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(pr_screen(&mut app).files.selected, 1, "n is the next file");
    }

    fn draw(app: &App) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(110, 20)).unwrap();
        terminal.draw(|frame| view::draw(frame, app)).unwrap();
        terminal.backend().buffer().clone()
    }

    fn rows(buffer: &Buffer) -> Vec<String> {
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn the_search_line_hints_and_marks_show() {
        let mut app = two_files();
        press(&mut app, KeyCode::Char('/'));
        let screen = rows(&draw(&app));
        assert!(
            screen
                .iter()
                .any(|r| r.contains(" / find in the diff, every file"))
        );
        assert!(screen.last().unwrap().contains("Enter keep  Esc cancel"));

        type_text(&mut app, "new");
        press(&mut app, KeyCode::Enter);
        let buffer = draw(&app);
        let screen = rows(&buffer);
        assert!(
            screen
                .iter()
                .any(|r| r.starts_with(" / new") && r.contains("line 1 of 3 · n/N next/previous"))
        );
        assert!(screen.last().unwrap().contains("/ search"));

        // On the cursor's line, the found text is marked over its highlight.
        let y = screen.iter().position(|r| r.contains("new();")).unwrap();
        let marked: String = (0..buffer.area.width)
            .filter(|&x| buffer[(x, y as u16)].bg == Color::Yellow)
            .map(|x| buffer[(x, y as u16)].symbol().to_owned())
            .collect();
        assert_eq!(marked, "new");
        let x = screen[y].find("+").unwrap() as u16;
        assert_eq!(
            buffer[(x, y as u16)].bg,
            Color::DarkGray,
            "the cursor's line"
        );
    }

    #[test]
    fn the_search_text_is_drawn_clean() {
        let mut app = two_files();
        press(&mut app, KeyCode::Char('/'));
        update(&mut app, Msg::Paste(hostile::text("«se»")));
        hostile::assert_safe(&draw(&app), &["«se»"]);
    }

    #[test]
    fn ctrl_keys_still_reach_the_editor() {
        let mut app = two_files();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "old new");
        update(
            &mut app,
            Msg::Key(crossterm::event::KeyEvent::new(
                KeyCode::Char('w'),
                KeyModifiers::CONTROL,
            )),
        );
        let text = pr_screen(&mut app)
            .files
            .search
            .as_ref()
            .unwrap()
            .search
            .editor
            .text()
            .to_owned();
        assert!(text.len() < "old new".len(), "{text:?}");
    }
}

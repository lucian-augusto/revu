//! The Summary tab's search: `/` finds text in its rows as drawn (the
//! description, reviews, comments and revu's own lines). While typing, the
//! view goes to the first row with it from where it was; once kept with
//! `Enter`, `n` and `N` go to the next and previous one, around the ends.
//!
//! Rows are matched as drawn, already cleaned: a hidden character can't
//! hide a word from the search. A phrase that wraps onto the next row isn't
//! found as one.

use std::ops::Range;

use crossterm::event::KeyEvent;

use super::PullRequestScreen;
use super::summary::SummaryCache;
use crate::tui::search::{Outcome, Search};

/// Rows shown above the one found, for context.
const CONTEXT: usize = 2;

#[derive(Debug)]
pub struct SummarySearch {
    pub search: Search,
    /// The first row shown when the box opened: typing searches from
    /// there, and `Esc` while typing goes back to it.
    origin: usize,
    /// The row the search last went to, and the width the rows were laid
    /// out for then: at another width, rows wrap differently and the
    /// number means another row.
    current: Option<(u16, usize)>,
    /// The last `n` or `N` went around an end.
    wrapped: bool,
    /// The match `M` couldn't show, as no row of its section has it in
    /// this view, with the first row shown then: the view goes back to it
    /// only if it was followed and nothing scrolled since.
    lost: Option<(MatchPlace, usize)>,
}

/// A kept search's match as both views can find it: its section, how many
/// matches of that section come before it, and whether the view follows it
/// (it was in view).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MatchPlace {
    section: usize,
    before: usize,
    follow: bool,
}

impl SummarySearch {
    /// The row the search last went to, if the rows are still laid out
    /// for that `width` and it's in view.
    fn current_at(&self, width: u16, in_view: Range<usize>) -> Option<usize> {
        self.current
            .filter(|&(at, row)| at == width && in_view.contains(&row))
            .map(|(_, row)| row)
    }

    /// What the search line says after the text, given the rows found and
    /// the rows in view, laid out for `width`.
    pub fn note(&self, found: &[usize], in_view: Range<usize>, width: u16) -> String {
        if self.search.needle().is_none() {
            return String::new();
        }
        let total = found.len();
        let current = self.current_at(width, in_view);
        let place = match current.map(|row| found.binary_search(&row)) {
            _ if total == 0 => "not found".to_owned(),
            Some(Ok(i)) => format!("{} of {total}", i + 1),
            _ => format!("{total} found"),
        };
        let wrapped = if self.wrapped { ", around the end" } else { "" };
        let keys = if self.search.editing || total == 0 {
            ""
        } else {
            " · n/N next/previous"
        };
        format!(" {place}{wrapped}{keys} ")
    }
}

impl PullRequestScreen {
    /// Whether the search box on the Summary takes the keys.
    pub fn is_typing_summary_search(&self) -> bool {
        self.summary_search
            .as_ref()
            .is_some_and(|s| s.search.editing)
    }

    /// The rows with the text, at the width last drawn.
    fn summary_rows_found(&self) -> Vec<usize> {
        let Some(needle) = self.summary_search.as_ref().and_then(|s| s.search.needle()) else {
            return Vec::new();
        };
        self.summary
            .borrow_mut()
            .as_mut()
            .map(|cache| cache.rows_with(&needle).to_vec())
            .unwrap_or_default()
    }

    /// The width the Summary was last laid out for.
    fn summary_width(&self) -> u16 {
        self.summary
            .borrow()
            .as_ref()
            .map_or(0, |cache| cache.width())
    }

    /// Where the kept search's match is in `cache`, laid out before `M`.
    /// The view follows it only if it's in view: scrolled away from it, the
    /// reader's place is where they are. With no match, the one `M`
    /// couldn't show, if any. A match laid out for another width is
    /// dropped: its row says nothing about either view's rows now (#142).
    pub(super) fn match_place(&mut self, cache: &mut SummaryCache) -> Option<MatchPlace> {
        let scroll = self.scroll;
        let max = self.max_scroll.get();
        let height = self.summary_height.get();
        let search = self.summary_search.as_mut()?;
        let needle = search.search.needle()?;
        let top = scroll.min(max);
        let in_view = top..top + height;
        match search.current {
            Some((width, row)) if width == cache.width() => {
                let (section, _) = cache.place_of(row);
                let start = cache.section(section).start;
                let before = cache
                    .rows_with(&needle)
                    .iter()
                    .filter(|&&found| (start..row).contains(&found))
                    .count();
                Some(MatchPlace {
                    section,
                    before,
                    follow: in_view.contains(&row),
                })
            }
            Some(_) => {
                search.current = None;
                search.lost = None;
                None
            }
            None => search.lost.map(|(place, shown)| MatchPlace {
                follow: place.follow && shown == scroll,
                ..place
            }),
        }
    }

    /// After `M`: the match at `place` in the new rows (the last of its
    /// section if it has fewer), shown if the view follows it. If the
    /// section has none in this view, it's kept for the next `M`.
    pub(super) fn show_match_again(&mut self, place: Option<MatchPlace>) {
        let Some(place) = place else {
            return;
        };
        let rows = self
            .summary
            .borrow()
            .as_ref()
            .map(|cache| cache.section(place.section))
            .unwrap_or_default();
        let found: Vec<usize> = self
            .summary_rows_found()
            .into_iter()
            .filter(|row| rows.contains(row))
            .collect();
        let width = self.summary_width();
        let scroll = self.scroll;
        match found.get(place.before).or(found.last()) {
            Some(&row) if place.follow => self.show_row(row),
            Some(&row) => {
                if let Some(search) = &mut self.summary_search {
                    search.current = Some((width, row));
                    search.lost = None;
                }
            }
            None => {
                if let Some(search) = &mut self.summary_search {
                    search.current = None;
                    search.lost = Some((place, scroll));
                }
            }
        }
    }

    /// Show `row`, a little below the top.
    fn show_row(&mut self, row: usize) {
        let width = self.summary_width();
        self.scroll = row.saturating_sub(CONTEXT).min(self.max_scroll.get());
        if let Some(search) = &mut self.summary_search {
            search.current = Some((width, row));
            search.lost = None;
        }
    }

    /// `/`: a new search from the rows shown, or the one on, to change it.
    pub fn start_summary_search(&mut self) {
        let origin = self.scroll;
        match &mut self.summary_search {
            Some(search) => {
                search.search.editing = true;
                search.origin = origin;
            }
            None => {
                self.summary_search = Some(SummarySearch {
                    search: Search::new(),
                    origin,
                    current: None,
                    wrapped: false,
                    lost: None,
                });
            }
        }
    }

    /// While typing: the first row with the text from where the search
    /// started, around the end; back where it started if none has it.
    fn follow_summary_typing(&mut self) {
        let Some(origin) = self.summary_search.as_ref().map(|s| s.origin) else {
            return;
        };
        let found = self.summary_rows_found();
        if let Some(search) = &mut self.summary_search {
            search.wrapped = false;
        }
        match found.iter().find(|&&row| row >= origin).or(found.first()) {
            Some(&row) => self.show_row(row),
            None => {
                self.scroll = origin;
                if let Some(search) = &mut self.summary_search {
                    search.current = None;
                    search.lost = None;
                }
            }
        }
    }

    /// `n` (`forward`) or `N`: the next or previous row with the text,
    /// around the ends. From the row last found while it's in view,
    /// otherwise from the top of the view.
    pub fn step_summary_search(&mut self, forward: bool) {
        let found = self.summary_rows_found();
        let (Some(&first), Some(&last)) = (found.first(), found.last()) else {
            return;
        };
        let in_view = self.scroll..self.scroll + self.summary_height.get();
        let current = self
            .summary_search
            .as_ref()
            .and_then(|s| s.current_at(self.summary_width(), in_view));
        let (to, wrapped) = if forward {
            let after = |row: usize| current.map_or(row >= self.scroll, |at| row > at);
            match found.iter().find(|&&row| after(row)) {
                Some(&row) => (row, false),
                None => (first, true),
            }
        } else {
            let before = |row: usize| current.map_or(row < self.scroll, |at| row < at);
            match found.iter().rev().find(|&&row| before(row)) {
                Some(&row) => (row, false),
                None => (last, true),
            }
        };
        if let Some(search) = &mut self.summary_search {
            search.wrapped = wrapped;
        }
        self.show_row(to);
    }

    pub fn paste_in_summary_search(&mut self, text: &str) {
        if let Some(search) = &mut self.summary_search {
            search.search.paste(text);
        }
        self.follow_summary_typing();
    }

    /// After a new load, or `M` with no layout to place a match in: the
    /// rows are laid out again, so no row number kept from before holds.
    pub fn forget_summary_row(&mut self) {
        if let Some(search) = &mut self.summary_search {
            search.current = None;
            search.wrapped = false;
            search.lost = None;
        }
    }
}

/// The search box takes every key while it's open.
pub(crate) fn on_key(screen: &mut PullRequestScreen, key: KeyEvent) {
    let Some(search) = &mut screen.summary_search else {
        return;
    };
    match search.search.on_key(key) {
        Outcome::Typed => screen.follow_summary_typing(),
        // Nothing to search for: Enter closes the box, where it is.
        Outcome::Keep if search.search.needle().is_none() => screen.summary_search = None,
        Outcome::Keep => search.search.editing = false,
        // Cancelled: back where it started.
        Outcome::Clear => {
            screen.scroll = search.origin;
            screen.summary_search = None;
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

    /// A description of 60 lines, "line 0" to "line 59"; lines 10, 30 and
    /// 50 say "needle".
    fn long_summary() -> App {
        let body: Vec<String> = (0..60)
            .map(|i| match i {
                10 | 30 | 50 => format!("line {i} has a Needle"),
                _ => format!("line {i}"),
            })
            .collect();
        let mut pr = fixtures::pull_request(42);
        pr.details.body = body.join("\n");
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
        draw(&app);
        app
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

    /// A key, then a draw, as the app does.
    fn key(app: &mut App, code: KeyCode) {
        press(app, code);
        draw(app);
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            key(app, KeyCode::Char(c));
        }
    }

    /// The first description line in view, by its number.
    fn top_line(app: &App) -> usize {
        rows(&draw(app))
            .iter()
            .find_map(|row| {
                let at = row.find("line ")?;
                row[at + 5..].split_whitespace().next()?.parse().ok()
            })
            .unwrap()
    }

    fn search_line(app: &App) -> String {
        rows(&draw(app))
            .into_iter()
            .find(|row| row.starts_with(" / "))
            .unwrap_or_default()
    }

    #[test]
    fn typing_goes_to_the_first_row_with_it_from_the_view() {
        let mut app = long_summary();
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "NEEDLE");
        assert_eq!(top_line(&app), 8, "line 10, two rows below the top");
        assert!(
            search_line(&app).contains("1 of 3"),
            "{}",
            search_line(&app)
        );

        type_text(&mut app, "x");
        assert!(search_line(&app).contains("not found"));
        assert_eq!(pr_screen(&mut app).scroll, 0, "back where it started");

        // From further down, the next one there.
        let mut app = long_summary();
        pr_screen(&mut app).scroll = 25;
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "needle");
        assert_eq!(top_line(&app), 28);
        assert!(search_line(&app).contains("2 of 3"));
    }

    #[test]
    fn a_row_found_near_the_end_counts_where_it_is_shown() {
        let mut pr = fixtures::pull_request(42);
        pr.details.body = (0..60)
            .map(|i| match i {
                57 => "line 57 has the Needle".to_owned(),
                _ => format!("line {i}"),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut app = loaded(pr);
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "needle");
        assert!(
            search_line(&app).contains("1 of 1"),
            "{}",
            search_line(&app)
        );
        key(&mut app, KeyCode::Enter);
        assert!(
            search_line(&app).contains("1 of 1 · n/N"),
            "{}",
            search_line(&app)
        );

        // At another width the rows wrap differently: the row it went to
        // no longer counts as found, until n goes to it again there.
        let mut terminal = Terminal::new(TestBackend::new(14, 20)).unwrap();
        terminal.draw(|frame| view::draw(frame, &app)).unwrap();
        press(&mut app, KeyCode::Char('n'));
        terminal.draw(|frame| view::draw(frame, &app)).unwrap();
        let rows = rows(terminal.backend().buffer());
        assert!(rows.iter().any(|r| r.contains("Needle")), "{rows:#?}");
    }

    #[test]
    fn the_row_gone_to_counts_only_at_its_width_and_in_view() {
        let mut search = super::Search::new();
        search.editor.set_text("x");
        search.editing = false;
        let search = super::SummarySearch {
            search,
            origin: 0,
            current: Some((110, 5)),
            wrapped: false,
            lost: None,
        };
        assert_eq!(
            search.note(&[5, 9], 0..10, 110).trim(),
            "1 of 2 · n/N next/previous"
        );
        assert_eq!(
            search.note(&[5, 9], 0..10, 60).trim(),
            "2 found · n/N next/previous"
        );
        assert_eq!(
            search.note(&[5, 9], 6..16, 110).trim(),
            "2 found · n/N next/previous"
        );
        assert_eq!(search.note(&[], 0..10, 110).trim(), "not found");
    }

    #[test]
    fn kept_n_and_n_go_through_the_rows_and_around() {
        let mut app = long_summary();
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "needle");
        key(&mut app, KeyCode::Enter);
        assert!(search_line(&app).contains("1 of 3 · n/N next/previous"));
        let mut seen = Vec::new();
        for _ in 0..3 {
            key(&mut app, KeyCode::Char('n'));
            seen.push(top_line(&app));
        }
        assert_eq!(seen, [28, 48, 8]);
        assert!(search_line(&app).contains("1 of 3, around the end"));
        key(&mut app, KeyCode::Char('N'));
        assert_eq!(top_line(&app), 48);
        key(&mut app, KeyCode::Char('N'));
        assert_eq!(top_line(&app), 28);

        // Scrolled away from it, n goes on from the view.
        key(&mut app, KeyCode::Char('g'));
        assert!(search_line(&app).contains("3 found"));
        key(&mut app, KeyCode::Char('n'));
        assert_eq!(top_line(&app), 8);
    }

    #[test]
    fn esc_while_typing_goes_back_once_kept_it_clears_then_leaves() {
        let mut app = long_summary();
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "line 30");
        assert_eq!(top_line(&app), 28);
        key(&mut app, KeyCode::Esc);
        assert!(pr_screen(&mut app).summary_search.is_none());
        assert_eq!(pr_screen(&mut app).scroll, 0, "cancelled: back");

        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "line 30");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Esc);
        assert!(pr_screen(&mut app).summary_search.is_none());
        assert_eq!(top_line(&app), 28, "cleared: the view stays");
        key(&mut app, KeyCode::Esc);
        assert!(matches!(app.screen, Screen::Inbox));
    }

    #[test]
    fn while_typing_every_key_is_text() {
        let mut app = long_summary();
        key(&mut app, KeyCode::Char('/'));
        let mut effects = Vec::new();
        for c in "axsCRrO12q?jGM".chars() {
            effects.extend(press(&mut app, KeyCode::Char(c)));
        }
        effects.extend(press(&mut app, KeyCode::Tab));
        assert!(effects.is_empty(), "{effects:?}");
        let screen = pr_screen(&mut app);
        assert_eq!(screen.tab, PullRequestTab::Summary);
        assert!(screen.open_window().is_none());
        assert_eq!(
            screen.summary_search.as_ref().unwrap().search.editor.text(),
            "axsCRrO12q?jGM"
        );
        assert_eq!(app.markdown, crate::tui::view::markdown::View::Rendered);
        assert!(!app.show_help);
    }

    #[test]
    fn what_is_found_is_marked_and_hidden_characters_hide_nothing() {
        let mut pr = fixtures::pull_request(42);
        pr.details.body = "Uses gr\u{200B}pc now".into();
        let mut app = loaded(pr);
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "grpc");
        let buffer = draw(&app);
        let screen = rows(&buffer);
        let y = screen
            .iter()
            .position(|r| r.contains("Uses grpc now"))
            .unwrap();
        let marked: String = (0..buffer.area.width)
            .filter(|&x| buffer[(x, y as u16)].bg == Color::Yellow)
            .map(|x| buffer[(x, y as u16)].symbol().to_owned())
            .collect();
        assert_eq!(marked, "grpc");
        assert!(screen.last().unwrap().contains("Enter keep  Esc cancel"));
        key(&mut app, KeyCode::Enter);
        assert!(rows(&draw(&app)).last().unwrap().contains("/ search"));
    }

    #[test]
    fn a_kept_search_finds_what_the_raw_view_shows() {
        let mut pr = fixtures::pull_request(42);
        pr.details.body = "Uses **gRPC** now".into();
        let mut app = loaded(pr);
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "**grpc");
        key(&mut app, KeyCode::Enter);
        let marked = |app: &App| -> String {
            let buffer = draw(app);
            let area = buffer.area;
            (0..area.height)
                .flat_map(|y| (0..area.width).map(move |x| (x, y)))
                .filter(|&xy| buffer[xy].bg == Color::Yellow)
                .map(|xy| buffer[xy].symbol().to_owned())
                .collect()
        };
        assert_eq!(marked(&app), "", "rendered, the marks aren't drawn");
        key(&mut app, KeyCode::Char('M'));
        assert_eq!(marked(&app), "**gRPC");
    }

    /// Deep in a long conversation, with a kept search and without.
    #[test]
    fn m_keeps_the_place_and_the_kept_match() {
        let mut pr = fixtures::pull_request(42);
        let comment = pr.conversation[0].clone();
        pr.conversation = (1..=30)
            .map(|n| revu_pull_requests::domain::Comment {
                author: format!("u{n}"),
                body: format!("Heading {n}\n===\n\n```\ncode {n}\n```\nc{n}end"),
                ..comment.clone()
            })
            .collect();
        let mut app = loaded(pr);
        let shown = |app: &App| rows(&draw(app)).join("\n");
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "c20end");
        key(&mut app, KeyCode::Enter);
        assert!(shown(&app).contains(" 1 of 1 "), "{}", shown(&app));
        for _ in 0..2 {
            key(&mut app, KeyCode::Char('M'));
            let screen = shown(&app);
            assert!(
                screen.contains("c20end") && screen.contains(" 1 of 1 "),
                "{screen}"
            );
        }
        // Without the search, the same place: comment 20's end in view.
        key(&mut app, KeyCode::Esc);
        for _ in 0..2 {
            key(&mut app, KeyCode::Char('M'));
            let screen = shown(&app);
            assert!(screen.contains("c20end"), "{screen}");
        }
    }

    /// 30 comments, each with `word` on two lines (`… in 7, first`,
    /// `… in 7, second`), a code fence and a `===` heading.
    fn conversation_with(word: &str) -> App {
        let mut pr = fixtures::pull_request(42);
        let comment = pr.conversation[0].clone();
        pr.conversation = (1..=30)
            .map(|n| revu_pull_requests::domain::Comment {
                author: format!("u{n}"),
                body: format!(
                    "Heading {n}\n===\n\n{word} in {n}, first\n\n```\ncode\n```\n{word} in {n}, second"
                ),
                ..comment.clone()
            })
            .collect();
        loaded(pr)
    }

    fn shown(app: &App) -> String {
        rows(&draw(app)).join("\n")
    }

    #[test]
    fn m_keeps_the_match_that_was_current() {
        let mut app = conversation_with("seen");
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "seen");
        key(&mut app, KeyCode::Enter);
        for _ in 1..40 {
            key(&mut app, KeyCode::Char('n'));
        }
        assert!(shown(&app).contains(" 40 of 60 "), "{}", shown(&app));
        for _ in 0..4 {
            key(&mut app, KeyCode::Char('M'));
            let screen = shown(&app);
            assert!(
                screen.contains(" 40 of 60 ") && screen.contains("seen in 20, second"),
                "{screen}"
            );
        }
    }

    #[test]
    fn m_keeps_the_place_scrolled_to_past_a_kept_match() {
        let mut app = conversation_with("seen");
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "seen in 5, first");
        key(&mut app, KeyCode::Enter);
        for _ in 0..120 {
            key(&mut app, KeyCode::Char('j'));
        }
        // A line in view, far from the match: `seen in 24, second`.
        let before = shown(&app);
        let line = before
            .lines()
            .filter_map(|row| row.split("│ seen in ").nth(1))
            .map(|rest| format!("seen in {}", rest.trim_end_matches([' ', '│'])))
            .next()
            .unwrap_or_else(|| panic!("{before}"));
        assert!(!before.contains("│ seen in 5, first"), "{before}");
        for _ in 0..2 {
            key(&mut app, KeyCode::Char('M'));
            let screen = shown(&app);
            assert!(screen.contains(&line), "{line}: {screen}");
        }
    }

    /// The first line of text in view, as `seen in 7, first`.
    fn first_line_in_view(screen: &str, word: &str) -> String {
        screen
            .lines()
            .filter_map(|row| row.split(&format!("│ {word} in ")).nth(1))
            .map(|rest| format!("{word} in {}", rest.trim_end_matches([' ', '│'])))
            .next()
            .unwrap_or_else(|| panic!("{screen}"))
    }

    #[test]
    fn m_just_past_a_kept_match_keeps_the_place_and_the_match() {
        // As written first: its rows outnumber the rendered ones, so a row
        // number kept from it would land in view after `M`.
        let mut app = conversation_with("seen");
        key(&mut app, KeyCode::Char('M'));
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "seen");
        key(&mut app, KeyCode::Enter);
        for _ in 1..10 {
            key(&mut app, KeyCode::Char('n'));
        }
        assert!(shown(&app).contains(" 10 of 60 "), "{}", shown(&app));
        // The match two rows below the top: three down, it's gone.
        for _ in 0..3 {
            key(&mut app, KeyCode::Char('j'));
        }
        let line = first_line_in_view(&shown(&app), "seen");
        assert!(
            !shown(&app).contains("│ seen in 5, second"),
            "{}",
            shown(&app)
        );
        for _ in 0..2 {
            key(&mut app, KeyCode::Char('M'));
            let screen = shown(&app);
            assert!(screen.contains(&line), "{line}: {screen}");
        }
        // `n` goes on from the match, not from a row of another layout.
        key(&mut app, KeyCode::Char('n'));
        assert!(shown(&app).contains(" 11 of 60 "), "{}", shown(&app));
    }

    #[test]
    fn a_lost_match_doesnt_pull_back_once_scrolled_away() {
        let mut app = conversation_with("**b**");
        key(&mut app, KeyCode::Char('M'));
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "**b");
        key(&mut app, KeyCode::Enter);
        for _ in 1..10 {
            key(&mut app, KeyCode::Char('n'));
        }
        key(&mut app, KeyCode::Char('M'));
        assert!(shown(&app).contains("not found"), "{}", shown(&app));
        for _ in 0..120 {
            key(&mut app, KeyCode::Char('j'));
        }
        let line = first_line_in_view(&shown(&app), "b");
        key(&mut app, KeyCode::Char('M'));
        let screen = shown(&app);
        let raw = line.replacen("b in", "**b** in", 1);
        assert!(screen.contains(&raw), "{raw}: {screen}");
        // The match is back, out of view; `n` goes on from the rows in
        // view, as it does when the match is scrolled away from.
        let search = pr_screen(&mut app).summary_search.as_ref().unwrap();
        assert!(search.current.is_some() && search.lost.is_none());
        key(&mut app, KeyCode::Char('n'));
        assert!(!shown(&app).contains(" 10 of 60 "), "{}", shown(&app));
    }

    #[test]
    fn a_match_the_other_view_lacks_comes_back() {
        // `**` is drawn only as written.
        let mut app = conversation_with("**b**");
        key(&mut app, KeyCode::Char('M'));
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "**b");
        key(&mut app, KeyCode::Enter);
        for _ in 1..40 {
            key(&mut app, KeyCode::Char('n'));
        }
        assert!(shown(&app).contains(" 40 of 60 "), "{}", shown(&app));
        key(&mut app, KeyCode::Char('M'));
        assert!(shown(&app).contains("not found"), "{}", shown(&app));
        key(&mut app, KeyCode::Char('M'));
        let screen = shown(&app);
        assert!(
            screen.contains(" 40 of 60 ") && screen.contains("**b** in 20, second"),
            "{screen}"
        );
    }

    #[test]
    fn m_keeps_the_place_inside_a_long_description() {
        let mut pr = fixtures::pull_request(42);
        let lines: Vec<String> = (1..=200)
            .map(|n| match n % 20 {
                // Rows only one view draws: a heading's `===`, a closing fence.
                0 => format!("Part {n}\n==="),
                10 => format!("```\nline {n}\n```"),
                _ => format!("line {n}"),
            })
            .collect();
        pr.details.body = lines.join("\n");
        let mut app = loaded(pr);
        pr_screen(&mut app).scroll = 150;
        let before = shown(&app);
        // The 7th line of text in view, as `line 157`.
        let middle = before
            .lines()
            .filter_map(|row| row.split("│ line ").nth(1))
            .map(|rest| rest.split_whitespace().next().unwrap_or_default())
            .nth(6)
            .map(|number| format!("line {number}"))
            .unwrap_or_else(|| panic!("{before}"));
        for _ in 0..4 {
            key(&mut app, KeyCode::Char('M'));
            let screen = shown(&app);
            assert!(
                screen.contains(&format!("│ {middle} ")),
                "{middle}: {screen}"
            );
        }
    }

    /// #142: a match found at one width says nothing about the rows of
    /// the other view at that width, after `M` at another.
    #[test]
    fn m_at_another_width_drops_the_kept_match() {
        let mut app = conversation_with("seen");
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "seen");
        key(&mut app, KeyCode::Enter);
        for _ in 1..10 {
            key(&mut app, KeyCode::Char('n'));
        }
        assert!(shown(&app).contains(" 10 of 60 "), "{}", shown(&app));
        let mut narrow = Terminal::new(TestBackend::new(60, 20)).unwrap();
        narrow.draw(|frame| view::draw(frame, &app)).unwrap();
        press(&mut app, KeyCode::Char('M'));
        narrow.draw(|frame| view::draw(frame, &app)).unwrap();
        // Back at the first width, no row of the other view passes for it.
        let screen = shown(&app);
        assert!(screen.contains(" 60 found "), "{screen}");
        let search = pr_screen(&mut app).summary_search.as_ref().unwrap();
        assert!(search.current.is_none() && search.lost.is_none());
        // `n` goes on from the rows in view: the first match from the top.
        let top = pr_screen(&mut app).scroll;
        key(&mut app, KeyCode::Char('n'));
        let screen = pr_screen(&mut app);
        let (_, row) = screen.summary_search.as_ref().unwrap().current.unwrap();
        let first = screen
            .summary_rows_found()
            .into_iter()
            .find(|&found| found >= top);
        assert_eq!(Some(row), first);
        assert!(shown(&app).contains(" of 60 "), "{}", shown(&app));
    }

    /// With no layout to place it in, `M` drops the match too, whatever
    /// threw the layout away.
    #[test]
    fn m_with_no_layout_drops_the_kept_match() {
        let mut app = conversation_with("seen");
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "seen");
        key(&mut app, KeyCode::Enter);
        for _ in 1..10 {
            key(&mut app, KeyCode::Char('n'));
        }
        *pr_screen(&mut app).summary.get_mut() = None;
        key(&mut app, KeyCode::Char('M'));
        let screen = shown(&app);
        assert!(screen.contains(" 60 found "), "{screen}");
        let search = pr_screen(&mut app).summary_search.as_ref().unwrap();
        assert!(search.current.is_none() && search.lost.is_none());
    }

    #[test]
    fn a_new_width_finds_the_rows_again() {
        // A first line that wraps at 60 columns but not at 110: every row
        // after it moves down at 60.
        let mut pr = fixtures::pull_request(42);
        let mut body = vec!["word ".repeat(16)];
        body.extend((1..40).map(|i| match i {
            10 | 30 => format!("line {i} has a Needle"),
            _ => format!("line {i}"),
        }));
        pr.details.body = body.join("\n");
        let mut app = loaded(pr);
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "needle");
        key(&mut app, KeyCode::Enter);

        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal.draw(|frame| view::draw(frame, &app)).unwrap();
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('n'));
            terminal.draw(|frame| view::draw(frame, &app)).unwrap();
            // The row found sits two below the top: the Summary's first
            // row is the screen's fourth (header, tabs, border).
            let rows = rows(terminal.backend().buffer());
            assert!(rows[3 + 2].contains("has a Needle"), "{rows:#?}");
        }
    }

    #[test]
    fn a_paste_searches_and_its_text_is_drawn_clean() {
        let mut app = long_summary();
        update(&mut app, Msg::Paste("line 50".into()));
        assert!(
            pr_screen(&mut app).summary_search.is_none(),
            "no box, no paste"
        );
        key(&mut app, KeyCode::Char('/'));
        update(&mut app, Msg::Paste("line\n 50".into()));
        assert_eq!(top_line(&app), 48);

        let mut app = long_summary();
        key(&mut app, KeyCode::Char('/'));
        update(&mut app, Msg::Paste(hostile::text("«se»")));
        hostile::assert_safe(&draw(&app), &["«se»"]);
    }

    #[test]
    fn an_empty_enter_closes_and_ctrl_keys_edit() {
        let mut app = long_summary();
        key(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "two words");
        update(
            &mut app,
            Msg::Key(crossterm::event::KeyEvent::new(
                KeyCode::Char('w'),
                KeyModifiers::CONTROL,
            )),
        );
        let text = pr_screen(&mut app)
            .summary_search
            .as_ref()
            .unwrap()
            .search
            .editor
            .text()
            .to_owned();
        assert!(text.len() < "two words".len(), "{text:?}");

        let mut app = long_summary();
        key(&mut app, KeyCode::Char('/'));
        key(&mut app, KeyCode::Enter);
        assert!(pr_screen(&mut app).summary_search.is_none());
        key(&mut app, KeyCode::Char('n'));
        assert_eq!(pr_screen(&mut app).scroll, 0, "n does nothing here");
    }
}

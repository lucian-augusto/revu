//! The text being edited, its cursor and its undo history.

use std::borrow::Cow;
use std::cell::Cell;
use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::Action;
use crate::invisible::is_invisible;
use crate::layout::{Kind, Layout, Unit, units};

/// Most undo steps kept.
const MAX_UNDO: usize = 256;

/// A multi-line text being edited: the text, a cursor, and undo history.
///
/// The cursor moves over *units*: a grapheme cluster (`é`, `👍🏽`, `🇧🇷`),
/// or a character that draws nothing, which [`EditorView`](crate::EditorView)
/// shows as a `⟨U+XXXX⟩` token, so it can be seen and deleted like any
/// other. Line breaks are always `\n`: a `\r` typed or pasted becomes one.
///
/// Moving up and down follows the rows as they were last drawn, so it
/// matches the screen when lines wrap.
#[derive(Debug, Clone)]
pub struct Editor {
    text: String,
    /// Byte offset, always at the start of a unit or at the end.
    cursor: usize,
    /// The column that up and down aim for, kept across short lines.
    goal: Option<usize>,
    invisible: fn(char) -> bool,
    tab: usize,
    max_chars: Option<usize>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The kind of the last edit, so a run of typing undoes as one step.
    last_edit: Option<EditKind>,
    /// Set by the view each time it draws.
    pub(crate) columns: Cell<u16>,
    pub(crate) height: Cell<u16>,
    pub(crate) top: Cell<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    text: String,
    cursor: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Typing,
    Erasing,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new()
    }
}

impl Editor {
    /// An empty editor that shows the characters [`is_invisible`] names as
    /// tokens, with tabs 4 columns wide and no length limit.
    pub fn new() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            goal: None,
            invisible: is_invisible,
            tab: 4,
            max_chars: None,
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: None,
            columns: Cell::new(80),
            height: Cell::new(1),
            top: Cell::new(0),
        }
    }

    /// Show the characters `invisible` names as tokens (control characters
    /// are shown as tokens either way, except a line break or a tab).
    pub fn with_invisible(mut self, invisible: fn(char) -> bool) -> Self {
        self.invisible = invisible;
        self
    }

    /// Tab stops every `width` columns (at least 1).
    pub fn with_tab_width(mut self, width: u8) -> Self {
        self.tab = usize::from(width.max(1));
        self
    }

    /// Hold at most `max` characters: whatever would go past is left out,
    /// so a huge paste can't grow the text without bound.
    pub fn with_max_chars(mut self, max: usize) -> Self {
        self.max_chars = Some(max);
        self.text = truncate(&self.text, max).0;
        self.cursor = self.cursor.min(self.text.len());
        self
    }

    /// Start with `text`, the cursor at its end.
    pub fn with_text(mut self, text: &str) -> Self {
        self.set_text(text);
        self
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The cursor, as a byte offset into [`Self::text`].
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// How many characters the view shows as tokens.
    pub fn token_count(&self) -> usize {
        self.units()
            .iter()
            .filter(|u| matches!(u.kind, Kind::Token(_)))
            .count()
    }

    /// Replace the text, the cursor at its end, and forget the undo
    /// history. Returns how many characters were left out (see
    /// [`Self::with_max_chars`]).
    pub fn set_text(&mut self, text: &str) -> usize {
        self.text.clear();
        let (text, dropped) = self.fit(&normalize(text));
        self.text = text;
        self.cursor = self.text.len();
        self.goal = None;
        self.undo.clear();
        self.redo.clear();
        self.last_edit = None;
        self.top.set(0);
        dropped
    }

    /// Insert `text` at the cursor, as a paste: one undo step, line breaks
    /// as text. Returns how many characters were left out (see
    /// [`Self::with_max_chars`]).
    pub fn insert_str(&mut self, text: &str) -> usize {
        let (text, dropped) = self.fit(&normalize(text));
        if !text.is_empty() {
            self.record(None);
            self.replace(self.cursor..self.cursor, &text);
        }
        dropped
    }

    /// Edit the text or move the cursor. Returns whether the text changed.
    pub fn apply(&mut self, action: Action) -> bool {
        match action {
            Action::Insert(c) => self.insert(c),
            Action::Newline => self.insert('\n'),
            Action::Backspace => self.erase(self.previous()..self.cursor),
            Action::Delete => self.erase(self.cursor..self.next()),
            Action::DeleteWordBefore => self.delete(self.word_left()..self.cursor),
            Action::DeleteWordAfter => self.delete(self.cursor..self.word_right()),
            Action::DeleteToLineStart => self.delete(self.line_start()..self.cursor),
            Action::DeleteToLineEnd => {
                let end = match self.line_end() {
                    end if end == self.cursor => self.next(),
                    end => end,
                };
                self.delete(self.cursor..end)
            }
            Action::Undo => self.undo(),
            Action::Redo => self.redo(),
            movement => {
                self.last_edit = None;
                self.go(movement);
                false
            }
        }
    }

    fn go(&mut self, movement: Action) {
        let rows = match movement {
            Action::Up => -1,
            Action::Down => 1,
            Action::PageUp => -self.page(),
            Action::PageDown => self.page(),
            _ => {
                self.goal = None;
                self.cursor = match movement {
                    Action::Left => self.previous(),
                    Action::Right => self.next(),
                    Action::WordLeft => self.word_left(),
                    Action::WordRight => self.word_right(),
                    Action::LineStart => self.line_start(),
                    Action::LineEnd => self.line_end(),
                    Action::Top => 0,
                    Action::Bottom => self.text.len(),
                    _ => self.cursor,
                };
                return;
            }
        };
        let units = self.units();
        let layout = self.layout(&units);
        let place = layout.place_of(&units, self.cursor);
        let goal = *self.goal.get_or_insert(place.col);
        let last = layout.rows.len() - 1;
        self.cursor = match place.row.checked_add_signed(rows) {
            Some(row) if row <= last => layout.position_at(&units, row, goal, self.text.len()),
            // Past the first or last row: to the start or the end.
            _ if rows < 0 => 0,
            _ => self.text.len(),
        };
    }

    fn page(&self) -> isize {
        isize::try_from(self.height.get().max(1)).unwrap_or(1)
    }

    fn insert(&mut self, c: char) -> bool {
        let c = if c == '\r' { '\n' } else { c };
        let mut buffer = [0; 4];
        let (text, _) = self.fit(c.encode_utf8(&mut buffer));
        if text.is_empty() {
            return false;
        }
        // Typing undoes a word at a time: a space starts a new step.
        self.record((!c.is_whitespace()).then_some(EditKind::Typing));
        self.replace(self.cursor..self.cursor, &text);
        true
    }

    /// Backspace and Delete: a run of them undoes as one step.
    fn erase(&mut self, range: Range<usize>) -> bool {
        if range.is_empty() {
            return false;
        }
        self.record(Some(EditKind::Erasing));
        self.replace(range, "");
        true
    }

    fn delete(&mut self, range: Range<usize>) -> bool {
        if range.is_empty() {
            return false;
        }
        self.record(None);
        self.replace(range, "");
        true
    }

    fn undo(&mut self) -> bool {
        let Some(snapshot) = self.undo.pop() else {
            return false;
        };
        self.redo.push(self.snapshot());
        self.restore(snapshot);
        true
    }

    fn redo(&mut self) -> bool {
        let Some(snapshot) = self.redo.pop() else {
            return false;
        };
        self.undo.push(self.snapshot());
        self.restore(snapshot);
        true
    }

    /// Save the text before an edit, unless it continues a run of the same
    /// kind of edit.
    fn record(&mut self, kind: Option<EditKind>) {
        if kind.is_some() && kind == self.last_edit {
            return;
        }
        if self.undo.len() == MAX_UNDO {
            self.undo.remove(0);
        }
        self.undo.push(self.snapshot());
        self.redo.clear();
        self.last_edit = kind;
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
        }
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.text = snapshot.text;
        self.cursor = snapshot.cursor;
        self.goal = None;
        self.last_edit = None;
    }

    fn replace(&mut self, range: Range<usize>, with: &str) {
        self.text.replace_range(range.clone(), with);
        self.cursor = range.start + with.len();
        self.goal = None;
        self.snap();
    }

    /// An edit can merge characters into one unit (a mark typed before an
    /// accent): keep the cursor at a unit's edge, after the merged unit.
    fn snap(&mut self) {
        let units = self.units();
        let i = units.partition_point(|u| u.end <= self.cursor);
        if let Some(unit) = units.get(i)
            && unit.start < self.cursor
        {
            self.cursor = unit.end;
        }
    }

    /// `text` cut to what still fits the length limit, and how many
    /// characters were left out.
    fn fit(&self, text: &str) -> (String, usize) {
        match self.max_chars {
            None => (text.to_owned(), 0),
            Some(max) => truncate(text, max.saturating_sub(self.text.chars().count())),
        }
    }

    pub(crate) fn units(&self) -> Vec<Unit> {
        units(&self.text, self.invisible)
    }

    pub(crate) fn layout(&self, units: &[Unit]) -> Layout {
        Layout::new(units, usize::from(self.columns.get()), self.tab)
    }

    /// The index of the unit at the cursor (`units.len()` at the end).
    fn index(&self, units: &[Unit]) -> usize {
        units.partition_point(|u| u.start < self.cursor)
    }

    fn previous(&self) -> usize {
        let units = self.units();
        let i = self.index(&units);
        i.checked_sub(1).map_or(0, |i| units[i].start)
    }

    fn next(&self) -> usize {
        let units = self.units();
        let i = self.index(&units);
        units.get(i).map_or(self.text.len(), |u| u.end)
    }

    fn word_left(&self) -> usize {
        let units = self.units();
        let class = |i: usize| self.class(&units[i]);
        let mut i = self.index(&units);
        while i > 0 && class(i - 1) == Class::Space {
            i -= 1;
        }
        if let Some(word) = i.checked_sub(1).map(class) {
            while i > 0 && class(i - 1) == word {
                i -= 1;
            }
        }
        units.get(i).map_or(self.text.len(), |u| u.start)
    }

    fn word_right(&self) -> usize {
        let units = self.units();
        let class = |i: usize| self.class(&units[i]);
        let mut i = self.index(&units);
        if i < units.len() {
            let word = class(i);
            if word != Class::Space {
                while i < units.len() && class(i) == word {
                    i += 1;
                }
            }
        }
        while i < units.len() && class(i) == Class::Space {
            i += 1;
        }
        units.get(i).map_or(self.text.len(), |u| u.start)
    }

    fn class(&self, unit: &Unit) -> Class {
        match unit.kind {
            Kind::Newline | Kind::Tab => Class::Space,
            Kind::Token(_) => Class::Other,
            Kind::Text if unit.space => Class::Space,
            Kind::Text => {
                let c = self.text[unit.start..].chars().next().unwrap_or(' ');
                if c.is_alphanumeric() || c == '_' {
                    Class::Word
                } else {
                    Class::Other
                }
            }
        }
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| self.cursor + i)
    }
}

/// What word moves stop between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Other,
}

/// Line breaks as `\n` only: `\r\n` and a lone `\r` become `\n`.
fn normalize(text: &str) -> Cow<'_, str> {
    if text.contains('\r') {
        Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

/// The longest start of `text` with at most `max` characters that doesn't
/// cut a grapheme, and how many characters were left out.
fn truncate(text: &str, max: usize) -> (String, usize) {
    let total = text.chars().count();
    if total <= max {
        return (text.to_owned(), 0);
    }
    let mut kept = String::new();
    let mut count = 0;
    for grapheme in text.graphemes(true) {
        let n = grapheme.chars().count();
        if count + n > max {
            break;
        }
        kept.push_str(grapheme);
        count += n;
    }
    (kept, total - count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An editor with `text`, the cursor where `|` is.
    fn at(text: &str) -> Editor {
        let cursor = text.find('|').expect("a cursor");
        let mut editor = Editor::new().with_text(&text.replace('|', ""));
        editor.cursor = cursor;
        editor
    }

    /// The text with `|` at the cursor.
    fn shown(editor: &Editor) -> String {
        let mut text = editor.text.clone();
        text.insert(editor.cursor, '|');
        text
    }

    fn run(editor: &mut Editor, actions: &[Action]) -> String {
        for &action in actions {
            editor.apply(action);
        }
        shown(editor)
    }

    fn typed(editor: &mut Editor, text: &str) {
        for c in text.chars() {
            editor.apply(Action::Insert(c));
        }
    }

    use Action::*;

    #[test]
    fn typing_inserts_at_the_cursor() {
        let mut editor = at("ac|");
        editor.apply(Left);
        typed(&mut editor, "b");
        editor.apply(Newline);
        assert_eq!(shown(&editor), "ab\n|c");
        editor.apply(Insert('\r'));
        assert_eq!(shown(&editor), "ab\n\n|c", "a typed \\r is a line break");
    }

    #[test]
    fn pasted_line_breaks_become_newlines() {
        let mut editor = at("|");
        assert_eq!(editor.insert_str("a\r\nb\rc\n"), 0);
        assert_eq!(shown(&editor), "a\nb\nc\n|");
    }

    #[test]
    fn the_cursor_moves_over_whole_graphemes() {
        let mut editor = at("|e\u{301}👨\u{200D}👩\u{200D}👧🇧🇷x");
        assert_eq!(
            run(&mut editor, &[Right]),
            "e\u{301}|👨\u{200D}👩\u{200D}👧🇧🇷x"
        );
        assert_eq!(
            run(&mut editor, &[Right]),
            "e\u{301}👨\u{200D}👩\u{200D}👧|🇧🇷x"
        );
        assert_eq!(
            run(&mut editor, &[Right]),
            "e\u{301}👨\u{200D}👩\u{200D}👧🇧🇷|x"
        );
        assert_eq!(
            run(&mut editor, &[Backspace]),
            "e\u{301}👨\u{200D}👩\u{200D}👧|x"
        );
        assert_eq!(run(&mut editor, &[Backspace]), "e\u{301}|x");
        assert_eq!(run(&mut editor, &[Left, Delete]), "|x");
    }

    #[test]
    fn a_hidden_character_is_one_unit_of_its_own() {
        let mut editor = at("|a\u{202E}b");
        assert_eq!(editor.token_count(), 1);
        assert_eq!(run(&mut editor, &[Right, Right]), "a\u{202E}|b");
        assert_eq!(run(&mut editor, &[Backspace]), "a|b");
        assert_eq!(editor.token_count(), 0);
    }

    #[test]
    fn word_moves_stop_at_word_edges() {
        let mut editor = at("|let x = foo_bar(1);");
        assert_eq!(run(&mut editor, &[WordRight]), "let |x = foo_bar(1);");
        assert_eq!(
            run(&mut editor, &[WordRight, WordRight]),
            "let x = |foo_bar(1);"
        );
        assert_eq!(run(&mut editor, &[WordRight]), "let x = foo_bar|(1);");
        assert_eq!(run(&mut editor, &[WordLeft]), "let x = |foo_bar(1);");
        assert_eq!(
            run(&mut editor, &[Bottom, DeleteWordBefore]),
            "let x = foo_bar(1|"
        );
        assert_eq!(
            run(&mut editor, &[LineStart, DeleteWordAfter]),
            "|x = foo_bar(1"
        );
    }

    #[test]
    fn line_moves_and_deletes() {
        let mut editor = at("one\ntw|o\nthree");
        assert_eq!(run(&mut editor, &[LineStart]), "one\n|two\nthree");
        assert_eq!(run(&mut editor, &[LineEnd]), "one\ntwo|\nthree");
        assert_eq!(
            run(&mut editor, &[DeleteToLineEnd]),
            "one\ntwo|three",
            "joins the next line"
        );
        assert_eq!(run(&mut editor, &[DeleteToLineEnd]), "one\ntwo|");
        assert_eq!(run(&mut editor, &[DeleteToLineStart]), "one\n|");
        assert_eq!(run(&mut editor, &[Top]), "|one\n");
    }

    #[test]
    fn up_and_down_keep_the_column() {
        let mut editor = at("abcdef\nab\nabcd|ef");
        assert_eq!(run(&mut editor, &[Up]), "abcdef\nab|\nabcdef");
        assert_eq!(run(&mut editor, &[Up]), "abcd|ef\nab\nabcdef");
        assert_eq!(run(&mut editor, &[Down, Down]), "abcdef\nab\nabcd|ef");
        assert_eq!(run(&mut editor, &[Down]), "abcdef\nab\nabcdef|");
        assert_eq!(run(&mut editor, &[Top, Up]), "|abcdef\nab\nabcdef");
    }

    #[test]
    fn up_and_down_follow_wrapped_rows() {
        let mut editor = at("the quick brown |fox");
        editor.columns.set(11); // rows: "the quick ", "brown fox"
        assert_eq!(run(&mut editor, &[Up]), "the qu|ick brown fox");
        assert_eq!(run(&mut editor, &[Down]), "the quick brown |fox");
    }

    #[test]
    fn pages_move_by_the_height_drawn() {
        let mut editor = at("|0\n1\n2\n3\n4\n5");
        editor.height.set(2);
        assert_eq!(run(&mut editor, &[PageDown]), "0\n1\n|2\n3\n4\n5");
        assert_eq!(run(&mut editor, &[PageDown, PageDown]), "0\n1\n2\n3\n4\n5|");
        assert_eq!(run(&mut editor, &[PageUp]), "0\n1\n2\n|3\n4\n5");
    }

    #[test]
    fn typing_undoes_a_word_at_a_time() {
        let mut editor = at("|");
        typed(&mut editor, "ab cd");
        assert_eq!(run(&mut editor, &[Undo]), "ab |");
        assert_eq!(run(&mut editor, &[Undo]), "ab|");
        assert_eq!(run(&mut editor, &[Undo]), "|");
        assert!(!editor.apply(Undo), "nothing left to undo");
        assert_eq!(run(&mut editor, &[Redo, Redo]), "ab |");
        typed(&mut editor, "x");
        assert!(!editor.apply(Redo), "a new edit forgets what was undone");
    }

    #[test]
    fn a_run_of_backspaces_and_a_paste_each_undo_as_one() {
        let mut editor = at("abc|");
        editor.apply(Backspace);
        editor.apply(Backspace);
        assert_eq!(run(&mut editor, &[Undo]), "abc|");
        editor.insert_str("long paste");
        assert_eq!(run(&mut editor, &[Undo]), "abc|");
    }

    #[test]
    fn moving_ends_a_run_of_typing() {
        let mut editor = at("|");
        typed(&mut editor, "ab");
        editor.apply(Left);
        typed(&mut editor, "x");
        assert_eq!(run(&mut editor, &[Undo]), "a|b");
    }

    #[test]
    fn the_length_limit_leaves_the_rest_out() {
        let mut editor = Editor::new().with_max_chars(4);
        // 👍🏽 is two characters: it fits whole or not at all.
        assert_eq!(editor.insert_str("abc👍🏽de"), 4);
        assert_eq!(shown(&editor), "abc|");
        typed(&mut editor, "d");
        assert!(!editor.apply(Insert('e')));
        assert_eq!(shown(&editor), "abcd|");
        editor.apply(Backspace);
        assert!(editor.apply(Insert('!')));
        assert_eq!(editor.set_text("0123456789"), 6);
        assert_eq!(editor.text(), "0123");
    }

    #[test]
    fn the_cursor_stays_on_unit_edges_when_characters_merge() {
        // An accent typed before a combining mark merges with it; the
        // cursor goes after the merged unit, never inside it.
        let mut editor = at("x|\u{301}");
        editor.apply(Insert('e'));
        assert_eq!(shown(&editor), "xe\u{301}|");
    }

    #[test]
    fn set_text_starts_over() {
        let mut editor = at("abc|");
        typed(&mut editor, "d");
        editor.set_text("new");
        assert_eq!(shown(&editor), "new|");
        assert!(!editor.apply(Undo));
    }
}

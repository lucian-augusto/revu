//! What each part of the text draws as, and where lines wrap.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::invisible::{KEYCAP, VS15, VS16, ZWJ, is_keycap_base, is_pictograph, is_skin_tone};
use crate::zwj::sequence_at;

/// What a unit draws as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Newline,
    Tab,
    /// A grapheme drawn as it is.
    Text,
    /// A character that draws nothing, drawn as `⟨U+XXXX⟩`.
    Token(char),
}

/// The smallest piece the cursor moves over: a grapheme cluster, or a
/// single character where a grapheme holds characters shown as tokens (so
/// each can be seen and deleted on its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unit {
    /// Byte range in the text.
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
    /// Columns, except for a tab, whose width depends on where it falls.
    pub width: usize,
    /// Whitespace: a line may wrap after it.
    pub space: bool,
}

/// How a token reads on screen.
pub(crate) fn token(c: char) -> String {
    format!("⟨U+{:04X}⟩", c as u32)
}

/// Split `text` into units. `invisible` says which characters are shown as
/// tokens; control characters always are, except a line break or a tab.
pub(crate) fn units(text: &str, invisible: fn(char) -> bool) -> Vec<Unit> {
    let mut units = Vec::new();
    for (start, grapheme) in text.grapheme_indices(true) {
        let is_token = |c: char| c != '\n' && c != '\t' && (c.is_control() || invisible(c));
        let width = grapheme.width();
        if width > 0
            && !grapheme
                .chars()
                .any(|c| c == '\n' || c == '\t' || is_token(c))
        {
            units.push(text_unit(text, start, start + grapheme.len()));
            continue;
        }
        split(text, start, grapheme, is_token, &mut units);
    }
    units
}

/// One grapheme that holds a line break, a tab or a character shown as a
/// token, split into units. A joiner stays only inside one of Unicode's
/// recommended emoji ZWJ sequences (👨‍👩‍👧), taken whole. Otherwise, what
/// belongs to a well-formed emoji stays with it: a variation selector
/// right after it and a skin tone; a digit, `#` or `*` takes a selector
/// only as a keycap (1️⃣), with the keycap mark right after. A zero-width
/// mark after a visible character (an accent) stays with it too. Anything
/// else that draws nothing becomes a token, a joiner included.
fn split(
    text: &str,
    start: usize,
    grapheme: &str,
    is_token: impl Fn(char) -> bool,
    units: &mut Vec<Unit>,
) {
    let chars: Vec<(usize, char)> = grapheme.char_indices().collect();
    let has_joiner = grapheme.contains(ZWJ);
    // Only units of this grapheme can be joined.
    let first = units.len();
    let mut i = 0;
    while i < chars.len() {
        let (offset, c) = chars[i];
        if has_joiner && let Some(n) = sequence_at(grapheme, &chars[i..]) {
            let end = chars
                .get(i + n)
                .map_or(grapheme.len(), |&(offset, _)| offset);
            units.push(text_unit(text, start + offset, start + end));
            i += n;
            continue;
        }
        i += 1;
        let (at, end) = (start + offset, start + offset + c.len_utf8());
        let previous = i.checked_sub(2).map(|p| chars[p].1);
        let next = chars.get(i).map(|&(_, c)| c);
        let joins_emoji = match c {
            VS15 | VS16 => previous
                .is_some_and(|p| is_pictograph(p) || (is_keycap_base(p) && next == Some(KEYCAP))),
            // Outside a recommended sequence, a joiner is shown.
            ZWJ => false,
            c => is_skin_tone(c) && previous.is_some_and(is_pictograph),
        };
        let kind = match c {
            '\n' => Some(Kind::Newline),
            '\t' => Some(Kind::Tab),
            _ if joins_emoji => None,
            c if is_token(c) => Some(Kind::Token(c)),
            c if c.width().unwrap_or(0) == 0 => None,
            _ => Some(Kind::Text),
        };
        let ours = units.len() > first;
        let joined = units
            .last_mut()
            .filter(|u| ours && u.kind == Kind::Text && u.end == at);
        match (kind, joined) {
            // Part of the character before it.
            (None, Some(unit)) => *unit = text_unit(text, unit.start, end),
            // Draws nothing and has nothing to join: show it.
            (None, None) => units.push(token_unit(c, at, end)),
            (Some(Kind::Text), _) => units.push(text_unit(text, at, end)),
            (Some(Kind::Token(c)), _) => units.push(token_unit(c, at, end)),
            (Some(kind), _) => units.push(Unit {
                start: at,
                end,
                kind,
                width: 0,
                space: kind == Kind::Tab,
            }),
        }
    }
}

fn text_unit(text: &str, start: usize, end: usize) -> Unit {
    let slice = &text[start..end];
    Unit {
        start,
        end,
        kind: Kind::Text,
        width: slice.width(),
        space: slice.chars().all(char::is_whitespace),
    }
}

fn token_unit(c: char, start: usize, end: usize) -> Unit {
    Unit {
        start,
        end,
        kind: Kind::Token(c),
        width: token(c).width(),
        space: false,
    }
}

/// Where a unit, or the cursor, sits on screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Place {
    pub row: usize,
    pub col: usize,
    /// Columns it takes (a tab's depends on where it falls).
    pub width: usize,
}

/// The text laid out in rows of at most `columns`: lines wrap after a
/// space where they can, and anywhere where they can't. The last column is
/// kept free, so the cursor fits after the last character of a full row.
#[derive(Debug)]
pub(crate) struct Layout {
    /// Each row's units, by index.
    pub rows: Vec<Range<usize>>,
    /// Each unit's place.
    pub place: Vec<Place>,
    /// The place after the last unit.
    pub end: Place,
}

impl Layout {
    pub fn new(units: &[Unit], columns: usize, tab: usize) -> Self {
        let limit = columns.saturating_sub(1).max(1);
        let tab = tab.max(1);
        let mut rows = Vec::new();
        let mut place = vec![Place::default(); units.len()];
        let (mut row, mut col, mut row_start) = (0, 0, 0);
        // Where the current row may end: just after its last space.
        let mut wrap_at: Option<usize> = None;
        let mut i = 0;
        while i < units.len() {
            let unit = units[i];
            if unit.kind == Kind::Newline {
                place[i] = Place { row, col, width: 0 };
                rows.push(row_start..i + 1);
                (row, col, row_start, wrap_at) = (row + 1, 0, i + 1, None);
                i += 1;
                continue;
            }
            let width = match unit.kind {
                Kind::Tab => tab - col % tab,
                _ => unit.width,
            };
            if col > 0 && col + width > limit {
                // Wrap, and lay out again from the new row's first unit.
                let end = wrap_at.filter(|&w| w > row_start).unwrap_or(i);
                rows.push(row_start..end);
                (row, col, row_start, wrap_at) = (row + 1, 0, end, None);
                i = end;
                continue;
            }
            place[i] = Place { row, col, width };
            col += width;
            if unit.space {
                wrap_at = Some(i + 1);
            }
            i += 1;
        }
        rows.push(row_start..units.len());
        Self {
            rows,
            place,
            end: Place { row, col, width: 0 },
        }
    }

    /// Where the cursor at byte `cursor` sits: on the unit starting there,
    /// or after the last one.
    pub fn place_of(&self, units: &[Unit], cursor: usize) -> Place {
        match units.binary_search_by_key(&cursor, |u| u.start) {
            Ok(i) => self.place[i],
            Err(_) => self.end,
        }
    }

    /// The cursor position closest to column `col` of `row`: on the unit
    /// that covers it, or as far right as the row goes.
    pub fn position_at(&self, units: &[Unit], row: usize, col: usize, text_len: usize) -> usize {
        let range = self.rows[row].clone();
        for i in range.clone() {
            let place = self.place[i];
            if units[i].kind == Kind::Newline || col < place.col + place.width.max(1) {
                return units[i].start;
            }
        }
        match range.end.checked_sub(1) {
            // A wrapped row: after its last unit is where the next row
            // starts, so stay on the last unit.
            Some(last) if row + 1 < self.rows.len() => units[last].start,
            _ => text_len,
        }
    }
}

/// `text` as the editor draws it, for showing it elsewhere: each
/// character that draws nothing becomes its `⟨U+XXXX⟩` token, by the same
/// rules, and the rest (emoji included, line breaks and tabs) stays as it is.
pub fn reveal(text: &str, invisible: fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    for unit in units(text, invisible) {
        match unit.kind {
            Kind::Token(c) => out.push_str(&token(c)),
            _ => out.push_str(&text[unit.start..unit.end]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::is_invisible;

    /// Each unit's text, with tokens and line breaks spelled out.
    fn shown(text: &str) -> Vec<String> {
        units(text, is_invisible)
            .iter()
            .map(|u| match u.kind {
                Kind::Token(c) => token(c),
                Kind::Newline => "⏎".into(),
                Kind::Tab => "⇥".into(),
                Kind::Text => text[u.start..u.end].into(),
            })
            .collect()
    }

    /// The rows as drawn, tokens included.
    fn rows(text: &str, columns: usize) -> Vec<String> {
        let units = units(text, is_invisible);
        let layout = Layout::new(&units, columns, 4);
        layout
            .rows
            .iter()
            .map(|row| {
                row.clone()
                    .map(|i| match units[i].kind {
                        Kind::Token(c) => token(c),
                        Kind::Newline => String::new(),
                        Kind::Tab => " ".repeat(layout.place[i].width),
                        Kind::Text => text[units[i].start..units[i].end].into(),
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn graphemes_are_units() {
        assert_eq!(shown("ae\u{301}😀"), ["a", "e\u{301}", "😀"]);
        assert_eq!(shown("a\nb\tc"), ["a", "⏎", "b", "⇥", "c"]);
        assert_eq!(
            shown("a\r\n"),
            ["a", "⟨U+000D⟩", "⏎"],
            "the editor removes \\r first"
        );
    }

    #[test]
    fn characters_that_draw_nothing_are_tokens() {
        assert_eq!(shown("a\u{202E}b"), ["a", "⟨U+202E⟩", "b"]);
        assert_eq!(shown("x\u{200B}"), ["x", "⟨U+200B⟩"]);
        assert_eq!(shown("\x1b[31m"), ["⟨U+001B⟩", "[", "3", "1", "m"]);
        // A combining mark with nothing to combine with.
        assert_eq!(shown("\u{301}"), ["⟨U+0301⟩"]);
        // Tag characters, the usual way to smuggle hidden text.
        assert_eq!(
            shown("ok\u{E0041}\u{E0042}"),
            ["o", "k", "⟨U+E0041⟩", "⟨U+E0042⟩"]
        );
    }

    #[test]
    fn well_formed_emoji_stay_whole() {
        for emoji in [
            "❤\u{FE0F}",                  // ❤️
            "👨\u{200D}👩\u{200D}👧",     // 👨‍👩‍👧
            "👍\u{1F3FD}",                // 👍🏽
            "👩\u{1F3FD}\u{200D}💻",      // 👩🏽‍💻
            "👁\u{FE0F}\u{200D}🗨\u{FE0F}", // 👁️‍🗨️
            "1\u{FE0F}\u{20E3}",          // 1️⃣
            "🇧🇷",
        ] {
            assert_eq!(shown(emoji), [emoji], "{emoji}");
        }
    }

    #[test]
    fn joiners_and_selectors_out_of_place_are_tokens() {
        // Data smuggled as a run of variation selectors after an emoji.
        assert_eq!(
            shown("😀\u{FE0F}\u{FE0E}\u{FE0F}"),
            ["😀\u{FE0F}", "⟨U+FE0E⟩", "⟨U+FE0F⟩"]
        );
        assert_eq!(shown("a\u{FE0F}"), ["a", "⟨U+FE0F⟩"]);
        assert_eq!(shown("a\u{200D}b"), ["a", "⟨U+200D⟩", "b"]);
        assert_eq!(shown("😀\u{200D}"), ["😀", "⟨U+200D⟩"]);
        assert_eq!(shown("😀\u{E0100}"), ["😀", "⟨U+E0100⟩"]);
    }

    #[test]
    fn a_joiner_outside_unicodes_sequences_is_a_token() {
        // #56: any two emoji used to hide the joiner between them.
        assert_eq!(shown("😀\u{200D}😀"), ["😀", "⟨U+200D⟩", "😀"]);
        assert_eq!(shown("©\u{200D}©"), ["©", "⟨U+200D⟩", "©"]);
        // Fully qualified only: 👁️‍🗨️ without its selectors.
        assert_eq!(shown("👁\u{200D}🗨"), ["👁", "⟨U+200D⟩", "🗨"]);
        // A real sequence after a made-up joiner stays whole.
        assert_eq!(
            shown("😀\u{200D}👨\u{200D}👩\u{200D}👧"),
            ["😀", "⟨U+200D⟩", "👨\u{200D}👩\u{200D}👧"]
        );
        // The longest sequence wins; a joiner past it is shown.
        assert_eq!(
            shown("👨\u{200D}👩\u{200D}👧\u{200D}👦\u{200D}😀"),
            ["👨\u{200D}👩\u{200D}👧\u{200D}👦", "⟨U+200D⟩", "😀"]
        );
        // Each joiner in a run is a token of its own.
        assert_eq!(
            shown("😀\u{200D}\u{200D}😀"),
            ["😀", "⟨U+200D⟩", "⟨U+200D⟩", "😀"]
        );
    }

    #[test]
    fn every_recommended_sequence_is_one_unit() {
        for sequence in crate::zwj_table::SEQUENCES {
            assert_eq!(shown(sequence), [sequence], "{sequence}");
        }
    }

    #[test]
    fn digits_take_a_selector_only_as_a_keycap() {
        // A selector after any digit would let every number hide a mark.
        assert_eq!(shown("7\u{FE0F}x"), ["7", "⟨U+FE0F⟩", "x"]);
        assert_eq!(shown("2026\u{FE0E}"), ["2", "0", "2", "6", "⟨U+FE0E⟩"]);
        assert_eq!(shown("#\u{FE0F}"), ["#", "⟨U+FE0F⟩"]);
        assert_eq!(shown("1\u{FE0F}\u{20E3}"), ["1\u{FE0F}\u{20E3}"]);
        // Nor does a digit take part in a joiner.
        assert_eq!(shown("😀\u{200D}7"), ["😀", "⟨U+200D⟩", "7"]);
        assert_eq!(
            shown("7\u{FE0F}\u{200D}😀"),
            ["7", "⟨U+FE0F⟩", "⟨U+200D⟩", "😀"]
        );
    }

    #[test]
    fn lines_wrap_after_spaces() {
        // 11 columns: 10 for text, one kept for the cursor.
        assert_eq!(rows("the quick brown fox", 11), ["the quick ", "brown fox"]);
        assert_eq!(rows("a\nb", 11), ["a", "b"]);
        assert_eq!(rows("a\n", 11), ["a", ""]);
    }

    #[test]
    fn a_word_longer_than_a_row_is_cut() {
        assert_eq!(rows("abcdefghij", 5), ["abcd", "efgh", "ij"]);
    }

    #[test]
    fn wide_characters_are_never_split() {
        assert_eq!(rows("中中中", 6), ["中中", "中"]);
        // Too wide for any row: alone on one, cut when drawn.
        assert_eq!(rows("a中", 2), ["a", "中"]);
        assert_eq!(rows("\u{202E}", 4), ["⟨U+202E⟩"]);
    }

    #[test]
    fn tabs_reach_the_next_stop() {
        assert_eq!(rows("a\tb", 20), ["a   b"]);
        assert_eq!(rows("abcd\tb", 20), ["abcd    b"]);
    }

    #[test]
    fn positions_follow_columns() {
        let text = "ab中d\nx";
        let units = units(text, is_invisible);
        let layout = Layout::new(&units, 20, 4);
        let at = |row, col| layout.position_at(&units, row, col, text.len());
        assert_eq!(at(0, 0), 0);
        assert_eq!(at(0, 3), 2, "inside the wide character: on it");
        assert_eq!(
            at(0, 9),
            text.find('\n').unwrap(),
            "past the end: before the line break"
        );
        assert_eq!(at(1, 9), text.len());
        assert_eq!(
            layout.place_of(&units, text.len()),
            Place {
                row: 1,
                col: 1,
                width: 0
            }
        );
    }

    #[test]
    fn reveal_draws_what_the_editor_draws() {
        let text = "a\u{202E}b 👩🏽\u{200D}💻 1\u{FE0F}\n\tx\u{1b}[2J";
        assert_eq!(
            reveal(text, crate::is_invisible),
            "a⟨U+202E⟩b 👩🏽\u{200D}💻 1⟨U+FE0F⟩\n\tx⟨U+001B⟩[2J"
        );
    }
}

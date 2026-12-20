//! Drawing an editor.

use ratatui_core::buffer::Buffer;
use ratatui_core::layout::Rect;
use ratatui_core::style::{Color, Modifier, Style};
use ratatui_core::widgets::Widget;

use crate::Editor;
use crate::layout::{Kind, token};

/// Draws an [`Editor`]: its text wrapped at word boundaries, characters
/// that draw nothing as `⟨U+XXXX⟩` tokens in their own style, and the
/// cursor. Scrolls to keep the cursor in sight.
///
/// Nothing from the text reaches the terminal unless it draws something:
/// control characters, bidirectional controls and the like are always
/// drawn as tokens.
#[derive(Debug, Clone)]
pub struct EditorView<'a> {
    editor: &'a Editor,
    style: Style,
    token_style: Style,
    cursor_style: Option<Style>,
    placeholder: Option<(&'a str, Style)>,
}

impl<'a> EditorView<'a> {
    pub fn new(editor: &'a Editor) -> Self {
        Self {
            editor,
            style: Style::new(),
            token_style: Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            cursor_style: Some(Style::new().add_modifier(Modifier::REVERSED)),
            placeholder: None,
        }
    }

    /// The style of the whole area and its text.
    pub fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }

    /// The style of tokens, on top of [`Self::style`]. Yellow and bold by
    /// default.
    pub fn token_style(mut self, style: Style) -> Self {
        self.token_style = style;
        self
    }

    /// The style of the cursor's cell. Reversed by default.
    pub fn cursor_style(mut self, style: Style) -> Self {
        self.cursor_style = Some(style);
        self
    }

    /// Don't draw the cursor (e.g. while the editor isn't focused).
    pub fn hide_cursor(mut self) -> Self {
        self.cursor_style = None;
        self
    }

    /// Text shown while the editor is empty. Drawn as it is: pass only
    /// your own text here.
    pub fn placeholder(mut self, text: &'a str, style: Style) -> Self {
        self.placeholder = Some((text, style));
        self
    }
}

impl Widget for EditorView<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.is_empty() {
            return;
        }
        let editor = self.editor;
        editor.columns.set(area.width);
        editor.height.set(area.height);
        let units = editor.units();
        let layout = editor.layout(&units);
        let cursor = layout.place_of(&units, editor.cursor());

        // Scroll just enough to keep the cursor's row in sight.
        let height = usize::from(area.height);
        let mut top = editor.top.get().min(layout.rows.len() - 1);
        if cursor.row < top {
            top = cursor.row;
        } else if cursor.row >= top + height {
            top = cursor.row + 1 - height;
        }
        editor.top.set(top);

        buf.set_style(area, self.style);
        if editor.is_empty()
            && let Some((text, style)) = self.placeholder
        {
            buf.set_stringn(area.x, area.y, text, usize::from(area.width), style);
        }
        let width = usize::from(area.width);
        let token_style = self.style.patch(self.token_style);
        for (y, row) in (area.y..).zip(layout.rows.iter().skip(top).take(height)) {
            for i in row.clone() {
                let (unit, place) = (units[i], layout.place[i]);
                if place.col >= width {
                    continue;
                }
                let x = area.x + place.col as u16;
                let room = width - place.col;
                match unit.kind {
                    Kind::Text => {
                        let text = &editor.text()[unit.start..unit.end];
                        buf.set_stringn(x, y, text, room, self.style);
                    }
                    Kind::Token(c) => {
                        buf.set_stringn(x, y, token(c), room, token_style);
                    }
                    // Blank: the area's style is already there.
                    Kind::Tab | Kind::Newline => {}
                }
            }
        }

        if let Some(style) = self.cursor_style
            && (top..top + height).contains(&cursor.row)
        {
            let x = area.x + cursor.col.min(width - 1) as u16;
            let y = area.y + (cursor.row - top) as u16;
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_style(style);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, is_invisible};

    fn draw(editor: &Editor, width: u16, height: u16) -> Buffer {
        let area = Rect::new(0, 0, width, height);
        let mut buf = Buffer::empty(area);
        EditorView::new(editor).render(area, &mut buf);
        buf
    }

    fn lines(buf: &Buffer) -> Vec<String> {
        let area = buf.area;
        (0..area.height)
            .map(|y| {
                (0..area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn text_wraps_and_the_cursor_is_drawn() {
        let editor = Editor::new().with_text("the quick brown fox");
        let buf = draw(&editor, 11, 3);
        assert_eq!(lines(&buf), ["the quick", "brown fox", ""]);
        assert!(
            buf[(9, 1)].modifier.contains(Modifier::REVERSED),
            "after \"fox\""
        );
    }

    #[test]
    fn hidden_characters_are_drawn_as_tokens() {
        let editor = Editor::new().with_text("a\u{202E}b\u{200B}");
        let buf = draw(&editor, 30, 1);
        assert_eq!(lines(&buf), ["a⟨U+202E⟩b⟨U+200B⟩"]);
        assert_eq!(buf[(1, 0)].fg, Color::Yellow);
        assert_eq!(buf[(0, 0)].fg, Color::Reset);
    }

    #[test]
    fn emoji_are_drawn_whole() {
        let editor = Editor::new().with_text("ok ❤\u{FE0F} 👍🏽");
        let buf = draw(&editor, 20, 1);
        let drawn: String = lines(&buf).concat();
        assert!(drawn.contains("❤\u{FE0F}"), "{drawn:?}");
        assert!(!drawn.contains('⟨'), "{drawn:?}");
    }

    /// Every character that draws nothing, or moves the terminal, from the
    /// list and beyond: none may reach a cell.
    #[test]
    fn nothing_invisible_reaches_the_terminal() {
        let mut hostile: String = (0u32..0x20)
            .chain(0x7f..0xa0)
            // Line breaks and tabs are text; `\r` becomes a line break.
            .filter(|&c| !matches!(char::from_u32(c), Some('\n' | '\t' | '\r')))
            .filter_map(char::from_u32)
            .collect();
        hostile
            .push_str("\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2066}\u{2067}\u{2068}\u{2069}");
        hostile.push_str("\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{2060}\u{FEFF}\u{00AD}");
        hostile.push_str("\u{FE0F}\u{E0041}\u{E007F}\u{E0100}\u{034F}\u{3164}\u{0301}");
        let editor = Editor::new().with_text(&format!("x{hostile}y"));
        let buf = draw(&editor, 40, 40);
        for cell in buf.content() {
            for c in cell.symbol().chars() {
                assert!(
                    !is_invisible(c) && c != '\u{0301}',
                    "drawn: U+{:04X}",
                    c as u32
                );
            }
        }
        let drawn: String = lines(&buf).concat();
        assert!(
            drawn.contains("⟨U+001B⟩") && drawn.contains("⟨U+202E⟩"),
            "{drawn}"
        );
        assert_eq!(editor.token_count(), hostile.chars().count());
    }

    #[test]
    fn control_characters_are_tokens_whatever_the_list_says() {
        let editor = Editor::new()
            .with_invisible(|_| false)
            .with_text("a\x1b[2Jb\u{9b}c");
        assert_eq!(lines(&draw(&editor, 40, 1)), ["a⟨U+001B⟩[2Jb⟨U+009B⟩c"]);
    }

    #[test]
    fn the_view_scrolls_to_the_cursor() {
        let mut editor = Editor::new().with_text("0\n1\n2\n3\n4");
        assert_eq!(lines(&draw(&editor, 5, 2)), ["3", "4"]);
        editor.apply(Action::Top);
        assert_eq!(lines(&draw(&editor, 5, 2)), ["0", "1"]);
        editor.apply(Action::Down);
        assert_eq!(lines(&draw(&editor, 5, 2)), ["0", "1"], "no need to scroll");
    }

    #[test]
    fn the_placeholder_shows_while_empty() {
        let editor = Editor::new();
        let area = Rect::new(0, 0, 20, 1);
        let mut buf = Buffer::empty(area);
        EditorView::new(&editor)
            .placeholder("Leave a comment", Style::new())
            .render(area, &mut buf);
        assert_eq!(lines(&buf), ["Leave a comment"]);
    }
}

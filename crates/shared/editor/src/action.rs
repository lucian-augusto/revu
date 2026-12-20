/// An edit or a cursor move, for [`Editor::apply`](crate::Editor::apply).
/// A paste is [`Editor::insert_str`](crate::Editor::insert_str).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// Type a character; `'\r'` is a line break.
    Insert(char),
    Newline,
    /// Delete the unit before the cursor.
    Backspace,
    /// Delete the unit after the cursor.
    Delete,
    DeleteWordBefore,
    DeleteWordAfter,
    DeleteToLineStart,
    /// Delete to the end of the line; at its end, join the next line.
    DeleteToLineEnd,
    Left,
    Right,
    /// One row up, keeping the column.
    Up,
    Down,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    /// One screen up, keeping the column.
    PageUp,
    PageDown,
    /// The start of the text.
    Top,
    /// The end of the text.
    Bottom,
    Undo,
    Redo,
}

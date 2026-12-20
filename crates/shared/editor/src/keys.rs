//! Keys, for terminals read with crossterm.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::{Action, Editor};

/// The action a key stands for, if any.
///
/// | Keys | Action |
/// |---|---|
/// | a character, `Tab` | insert it |
/// | `Enter` | line break |
/// | `Backspace` / `Delete` | delete a character |
/// | `Ctrl+Backspace`, `Alt+Backspace`, `Ctrl+W` | delete the word before |
/// | `Ctrl+Delete`, `Alt+D` | delete the word after |
/// | `Ctrl+U` / `Ctrl+K` | delete to the line's start / end |
/// | arrows, `PageUp`, `PageDown` | move |
/// | `Ctrl`/`Alt` + `←` `→`, `Alt+B` / `Alt+F` | by word |
/// | `Home` / `End`, `Ctrl+A` / `Ctrl+E` | to the line's start / end |
/// | `Ctrl+Home` / `Ctrl+End` | to the text's start / end |
/// | `Ctrl+Z` / `Ctrl+Y`, `Ctrl+Shift+Z` | undo / redo |
///
/// Other keys (`Esc`, `Ctrl+S`…) are left to the app.
pub fn action(key: KeyEvent) -> Option<Action> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let word = ctrl || alt;
    let action = match key.code {
        KeyCode::Char('z') if ctrl => Action::Undo,
        KeyCode::Char('Z' | 'y') if ctrl => Action::Redo,
        KeyCode::Char('w') if ctrl => Action::DeleteWordBefore,
        KeyCode::Char('u') if ctrl => Action::DeleteToLineStart,
        KeyCode::Char('k') if ctrl => Action::DeleteToLineEnd,
        KeyCode::Char('a') if ctrl => Action::LineStart,
        KeyCode::Char('e') if ctrl => Action::LineEnd,
        KeyCode::Char('b') if alt => Action::WordLeft,
        KeyCode::Char('f') if alt => Action::WordRight,
        KeyCode::Char('d') if alt => Action::DeleteWordAfter,
        KeyCode::Char(c) if !ctrl && !alt => Action::Insert(c),
        KeyCode::Tab => Action::Insert('\t'),
        KeyCode::Enter => Action::Newline,
        KeyCode::Backspace if word => Action::DeleteWordBefore,
        KeyCode::Backspace => Action::Backspace,
        KeyCode::Delete if word => Action::DeleteWordAfter,
        KeyCode::Delete => Action::Delete,
        KeyCode::Left if word => Action::WordLeft,
        KeyCode::Right if word => Action::WordRight,
        KeyCode::Left => Action::Left,
        KeyCode::Right => Action::Right,
        KeyCode::Up => Action::Up,
        KeyCode::Down => Action::Down,
        KeyCode::Home if ctrl => Action::Top,
        KeyCode::End if ctrl => Action::Bottom,
        KeyCode::Home => Action::LineStart,
        KeyCode::End => Action::LineEnd,
        KeyCode::PageUp => Action::PageUp,
        KeyCode::PageDown => Action::PageDown,
        _ => return None,
    };
    Some(action)
}

impl Editor {
    /// Apply the action `key` stands for (see [`action`]). Returns whether
    /// the key was used: `false` leaves it to the app.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        match action(key) {
            Some(action) => {
                self.apply(action);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn keys_edit_and_move() {
        let mut editor = Editor::new();
        for c in "hello world".chars() {
            assert!(editor.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE)));
        }
        editor.handle_key(key(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(editor.text(), "hello ");
        editor.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
        editor.handle_key(key(KeyCode::Char('X'), KeyModifiers::SHIFT));
        assert_eq!(editor.text(), "hello \nX");
        editor.handle_key(key(KeyCode::Char('z'), KeyModifiers::CONTROL));
        assert_eq!(editor.text(), "hello \n");
    }

    #[test]
    fn the_apps_keys_are_left_to_it() {
        let mut editor = Editor::new();
        for unused in [
            key(KeyCode::Esc, KeyModifiers::NONE),
            key(KeyCode::Char('s'), KeyModifiers::CONTROL),
            key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            key(KeyCode::F(1), KeyModifiers::NONE),
        ] {
            assert!(!editor.handle_key(unused), "{unused:?}");
        }
        assert!(editor.is_empty());
    }
}

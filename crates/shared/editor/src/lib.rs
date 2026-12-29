//! A multi-line text editor widget for [ratatui](https://ratatui.rs) that
//! shows what is really there.
//!
//! Text pasted into a terminal app can carry characters that draw nothing:
//! zero-width spaces, bidirectional controls that reorder the text around
//! them, terminal escape codes, tag characters that spell out hidden words.
//! An editor that writes them to the terminal as they are shows one text and
//! holds another. This one draws each as a marked token, `⟨U+202E⟩`, which
//! the cursor treats as one character: it can be seen, moved over and
//! deleted. Emoji built with joiners and variation selectors (❤️, 👩🏽‍💻) are
//! drawn whole; the same characters out of place are tokens. A joiner is
//! drawn as part of an emoji only inside one of Unicode's recommended
//! emoji ZWJ sequences (Unicode 18.0).
//!
//! - [`Editor`]: the text, the cursor and undo; changed with [`Action`]s,
//!   [`Editor::insert_str`] for pastes, or `Editor::handle_key` for
//!   crossterm key events (feature `crossterm`, on by default).
//! - [`EditorView`]: draws an editor, wrapping lines at word boundaries,
//!   with line numbers if asked.
//! - [`is_invisible`]: the default test for characters drawn as tokens.
//! - [`reveal`]: text as the editor draws it, to show it elsewhere.
//!
//! ```
//! use revu_editor::{Action, Editor, EditorView};
//! # use ratatui_core::{buffer::Buffer, layout::Rect, widgets::Widget};
//!
//! let mut editor = Editor::new().with_max_chars(65_536);
//! editor.insert_str("looks good\u{202E}");
//! editor.apply(Action::Backspace); // the token goes, like any character
//! assert_eq!(editor.text(), "looks good");
//! # let area = Rect::new(0, 0, 20, 2);
//! # let mut buf = Buffer::empty(area);
//! EditorView::new(&editor).render(area, &mut buf);
//! ```

mod action;
mod editor;
mod invisible;
#[cfg(feature = "crossterm")]
mod keys;
mod layout;
mod view;
mod zwj;
mod zwj_table;

pub use action::Action;
pub use editor::Editor;
pub use invisible::is_invisible;
#[cfg(feature = "crossterm")]
pub use keys::action as key_action;
pub use layout::reveal;
pub use view::EditorView;

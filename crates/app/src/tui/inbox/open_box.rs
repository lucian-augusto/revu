//! The open box: a popup over the PR list to open any pull request by
//! name (`owner/repo#123`) or link, as the command line does.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Style, Stylize};
use ratatui::text::Line;
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use revu_editor::{Editor, EditorView};
use revu_github::WEB_HOST;
use revu_kernel::{PullRequestRef, WebUrl};

use crate::target;
use crate::tui::app::App;
use crate::tui::msg::Effect;
use crate::tui::view::format::plain;
use crate::tui::view::{ACCENT, centered};

/// Longer than any pull request's link, with room for a comment's anchor.
const MAX_CHARS: usize = 200;

#[derive(Debug)]
pub struct OpenBox {
    /// One line: Enter opens, and pasted line breaks are dropped.
    pub editor: Editor,
    /// Why the text can't be opened, until it's changed.
    pub error: Option<String>,
}

impl OpenBox {
    pub fn new() -> Self {
        Self {
            editor: Editor::new()
                .with_invisible(revu_kernel::text::is_hidden)
                .with_max_chars(MAX_CHARS),
            error: None,
        }
    }

    pub fn paste(&mut self, text: &str) {
        let line: String = text.chars().filter(|c| !matches!(c, '\r' | '\n')).collect();
        let dropped = self.editor.insert_str(&line);
        self.error = (dropped > 0).then(|| {
            format!("{dropped} characters were left out: the box holds at most {MAX_CHARS}.")
        });
    }
}

/// The open box takes every key while it's open.
pub(crate) fn on_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    let Some(open_box) = &mut app.inbox.open_box else {
        return Vec::new();
    };
    match key.code {
        KeyCode::Esc => app.inbox.open_box = None,
        KeyCode::Enter => match parse(open_box.editor.text()) {
            Ok((id, url)) => {
                app.inbox.open_box = None;
                return app.open(id, url);
            }
            Err(why) => open_box.error = Some(why),
        },
        // One line: nothing to move to, and no tabs in a name.
        KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {}
        KeyCode::Tab | KeyCode::BackTab => {}
        _ => {
            let before = open_box.editor.text().to_owned();
            open_box.editor.handle_key(key);
            if open_box.editor.text() != before {
                open_box.error = None;
            }
        }
    }
    Vec::new()
}

/// What was typed or pasted: `owner/repo#123`, or the pull request's link.
pub(crate) fn parse(text: &str) -> Result<(PullRequestRef, WebUrl), String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Type owner/repo#123, or paste the pull request's link.".to_owned());
    }
    let id = target::parse(text).map_err(|error| format!("Can't open that: {error:#}"))?;
    let url = WebUrl::pull_request(WEB_HOST, &id).map_err(|error| error.to_string())?;
    Ok((id, url))
}

pub fn draw(frame: &mut Frame, open_box: &OpenBox) {
    let width = frame.area().width.min(72);
    let area = centered(frame.area(), width, 7);
    let block = Block::bordered()
        .title(" Open a pull request ")
        .title_bottom(Line::from(" Enter open · Esc cancel ").right_aligned())
        .border_style(Style::new().fg(ACCENT));
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);

    let [text, error] =
        Layout::vertical([Constraint::Length(2), Constraint::Length(3)]).areas(inner);
    frame.render_widget(
        EditorView::new(&open_box.editor).placeholder(
            "owner/repo#123, or the pull request's link",
            Style::new().dark_gray(),
        ),
        text,
    );
    // The error quotes the text typed: cleaned like any other.
    if let Some(why) = &open_box.error {
        frame.render_widget(
            Paragraph::new(plain(why)).red().wrap(Wrap { trim: true }),
            error,
        );
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyModifiers;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::tui::app::Screen;
    use crate::tui::fixtures::{loaded_app, pr_screen, press};
    use crate::tui::msg::Msg;
    use crate::tui::update::update;
    use crate::tui::view::hostile;

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, KeyCode::Char(c));
        }
    }

    fn acme_42() -> PullRequestRef {
        PullRequestRef::new("acme/api".parse().unwrap(), 42).unwrap()
    }

    #[test]
    fn o_opens_the_box_and_enter_opens_the_pull_request_named() {
        let mut app = loaded_app(&[1]);
        assert_eq!(press(&mut app, KeyCode::Char('o')), []);
        assert!(app.inbox.open_box.is_some());
        type_text(&mut app, " acme/api#42 ");
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            [Effect::LoadPullRequest(acme_42())]
        );
        assert!(app.inbox.open_box.is_none());
        let screen = pr_screen(&mut app);
        assert_eq!(screen.id, acme_42());
        assert_eq!(
            screen.url.as_str(),
            "https://github.com/acme/api/pull/42",
            "built from the name, not taken from the text"
        );
    }

    #[test]
    fn a_pasted_link_opens_its_pull_request() {
        let mut app = loaded_app(&[1]);
        press(&mut app, KeyCode::Char('o'));
        update(
            &mut app,
            Msg::Paste("https://github.com/acme/api/pull/42/files?w=1\n".into()),
        );
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            [Effect::LoadPullRequest(acme_42())],
            "the line break is dropped, not taken as Enter"
        );
    }

    #[test]
    fn a_mistake_keeps_the_box_and_says_why_until_the_text_changes() {
        let mut app = loaded_app(&[1]);
        press(&mut app, KeyCode::Char('o'));
        assert_eq!(press(&mut app, KeyCode::Enter), []);
        assert!(app.inbox.open_box.as_ref().unwrap().error.is_some());

        type_text(&mut app, "https://evil.example/acme/api/pull/42");
        assert!(app.inbox.open_box.as_ref().unwrap().error.is_none());
        assert_eq!(press(&mut app, KeyCode::Enter), []);
        let open_box = app.inbox.open_box.as_ref().expect("still open");
        assert!(open_box.error.as_ref().unwrap().contains("github.com"));
        assert_eq!(
            open_box.editor.text(),
            "https://evil.example/acme/api/pull/42"
        );
        assert!(matches!(app.screen, Screen::Inbox));

        // A key that changes nothing keeps the reason.
        press(&mut app, KeyCode::Left);
        assert!(app.inbox.open_box.as_ref().unwrap().error.is_some());
    }

    #[test]
    fn the_box_takes_every_key_and_esc_closes_it() {
        let mut app = loaded_app(&[1, 2]);
        press(&mut app, KeyCode::Char('o'));
        type_text(&mut app, "qrsj?O");
        for key in [KeyCode::Tab, KeyCode::Down, KeyCode::PageDown] {
            assert_eq!(press(&mut app, key), []);
        }
        let ctrl_s = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(update(&mut app, Msg::Key(ctrl_s)), []);
        assert!(!app.should_quit && !app.show_help && app.inbox.sort_menu.is_none());
        assert_eq!(app.inbox.active, 0);
        assert_eq!(app.inbox.active().selected, 0);
        assert_eq!(app.inbox.open_box.as_ref().unwrap().editor.text(), "qrsj?O");

        assert_eq!(press(&mut app, KeyCode::Esc), []);
        assert!(app.inbox.open_box.is_none());
        assert!(!app.should_quit, "Esc closes the box, not revu");
    }

    #[test]
    fn a_paste_goes_to_the_box_only_while_it_is_open() {
        let mut app = loaded_app(&[1]);
        update(&mut app, Msg::Paste("acme/api#42".into()));
        assert!(app.inbox.open_box.is_none());
        press(&mut app, KeyCode::Char('o'));
        update(&mut app, Msg::Paste("x".repeat(MAX_CHARS + 5)));
        let open_box = app.inbox.open_box.as_ref().unwrap();
        assert_eq!(open_box.editor.text().len(), MAX_CHARS);
        assert!(open_box.error.as_ref().unwrap().contains("5 characters"));
    }

    #[test]
    fn hostile_text_is_drawn_harmless_in_the_box_and_its_error() {
        let mut app = loaded_app(&[1]);
        press(&mut app, KeyCode::Char('o'));
        update(&mut app, Msg::Paste(hostile::text("«typed»")));
        press(&mut app, KeyCode::Enter);
        let error = app.inbox.open_box.as_ref().unwrap().error.clone().unwrap();
        assert!(error.starts_with("Can't open that"), "{error}");

        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal
            .draw(|frame| crate::tui::view::draw(frame, &app))
            .unwrap();
        // The box shows the text with its hidden characters as tokens; the
        // error quotes it escaped.
        hostile::assert_safe(terminal.backend().buffer(), &["«typed»", "⟨U+001B⟩"]);
    }

    /// The fuzz target starts from these: a seed that doesn't parse only
    /// teaches it the parser's first error.
    #[test]
    fn every_fuzz_seed_parses() {
        let seeds =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/seeds/open_box");
        let mut count = 0;
        for entry in std::fs::read_dir(&seeds).expect("fuzz/seeds/open_box exists") {
            let path = entry.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            parse(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            count += 1;
        }
        assert!(count > 0, "no seeds in {}", seeds.display());
    }
}

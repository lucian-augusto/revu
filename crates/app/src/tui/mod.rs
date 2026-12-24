//! The terminal UI, built on the Elm architecture:
//!
//! - `app`: the state every screen shares, and which one is shown;
//! - `inbox` and `pull_request`: each screen's state, keys and drawing;
//!   `compose`: the window for writing a comment;
//! - `update`: `(state, Msg) -> Vec<Effect>`, pure and unit-tested; it handles
//!   the keys every screen shares and hands the rest to the screen shown;
//! - `effects`: performs effects (I/O) and reports back with a `Msg`;
//! - `view`: draws the screen shown, the status bar and the help popup.
//!
//! [`Session`] ties them together: [`run`] drives it from the terminal, and
//! tests drive it with keys.

mod app;
mod compose;
mod effects;
#[cfg(test)]
mod fixtures;
mod inbox;
#[cfg(feature = "fuzzing")]
pub(crate) use inbox::parse_open_box;
mod msg;
mod pull_request;
mod search;
mod update;
mod view;

use std::io::stdout;
use std::time::{Duration, Instant};

use crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyEvent, KeyEventKind,
};
use crossterm::execute;
use futures::StreamExt;
use ratatui::{DefaultTerminal, Frame};
use revu_kernel::{PullRequestRef, WebUrl};
use revu_pull_requests::domain::InboxSort;
use tokio::sync::mpsc::{self, UnboundedReceiver};

use crate::bootstrap::Services;
use app::App;
use effects::EffectRunner;
use msg::Msg;

/// How often the spinner moves.
const TICK: Duration = Duration::from_millis(120);

/// A draw slower than one frame at 60 Hz is logged at debug level
/// (`REVU_LOG=debug`), with the screen it was on.
const SLOW_DRAW: Duration = Duration::from_millis(16);

/// Run the UI until the user quits. It starts on `pull_request` if given,
/// with the list loading behind it, else on the list.
pub async fn run(
    services: Services,
    pull_request: Option<(PullRequestRef, WebUrl)>,
    sort: InboxSort,
) -> anyhow::Result<()> {
    let mut terminal = ratatui::init();
    // A paste arrives as one event of text, so a pasted line break can't
    // act as Enter, nor pasted letters as keys. Turned off again on the way
    // out, even after a panic.
    let restore_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableBracketedPaste);
        restore_hook(info);
    }));
    // Without it a paste arrives as keys: text in the compose window, keys
    // elsewhere. Better that than stopping revu with raw mode still on.
    if let Err(error) = execute!(stdout(), EnableBracketedPaste) {
        tracing::warn!(%error, "could not turn on bracketed paste");
    }
    let result = event_loop(&mut terminal, services, pull_request, sort).await;
    let _ = execute!(stdout(), DisableBracketedPaste);
    ratatui::restore();
    result
}

/// The app running: its state, the effects it asked for, and their answers
/// coming back. Started as `revu` starts; fed keys, pastes and answers.
#[derive(Debug)]
pub struct Session {
    app: App,
    runner: EffectRunner,
    rx: UnboundedReceiver<Msg>,
}

impl Session {
    /// Start on `pull_request` if given, with the list loading behind it,
    /// else on the list. Its first loads are already on their way.
    pub fn start(
        services: Services,
        pull_request: Option<(PullRequestRef, WebUrl)>,
        sort: InboxSort,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut app = App::with_filters(services.inbox.filters()).with_sort(sort);
        let runner = EffectRunner::new(services, tx);
        if let Some((id, url)) = pull_request {
            runner.run_all(app.open(id, url));
        }
        runner.run_all(app.start());
        Self { app, runner, rx }
    }

    /// A key pressed.
    pub fn key(&mut self, key: KeyEvent) {
        self.handle(Msg::Key(key));
    }

    /// Text pasted into the terminal.
    pub fn paste(&mut self, text: String) {
        self.handle(Msg::Paste(text));
    }

    /// Wait for the next answer to an effect and take it in. `false` once
    /// no effect can answer any more.
    pub async fn answer(&mut self) -> bool {
        match self.rx.recv().await {
            Some(msg) => {
                self.handle(msg);
                true
            }
            None => false,
        }
    }

    /// Draw the screen shown.
    pub fn draw(&self, frame: &mut Frame) {
        view::draw(frame, &self.app);
    }

    /// Whether the user has quit.
    pub fn has_quit(&self) -> bool {
        self.app.should_quit
    }

    fn handle(&mut self, msg: Msg) {
        self.runner.run_all(update::update(&mut self.app, msg));
    }
}

async fn event_loop(
    terminal: &mut DefaultTerminal,
    services: Services,
    pull_request: Option<(PullRequestRef, WebUrl)>,
    sort: InboxSort,
) -> anyhow::Result<()> {
    let mut session = Session::start(services, pull_request, sort);
    let mut events = EventStream::new();
    let mut ticker = tokio::time::interval(TICK);
    while !session.has_quit() {
        let started = Instant::now();
        terminal.draw(|frame| session.draw(frame))?;
        log_slow_draw(&session.app, started);
        let msg = tokio::select! {
            Some(event) = events.next() => match event? {
                Event::Key(key) if key.kind == KeyEventKind::Press => Some(Msg::Key(key)),
                Event::Paste(text) => Some(Msg::Paste(text)),
                _ => None, // resize and others: just redraw
            },
            Some(msg) = session.rx.recv() => Some(msg),
            _ = ticker.tick() => Some(Msg::Tick),
        };
        if let Some(msg) = msg {
            session.handle(msg);
        }
    }
    Ok(())
}

fn log_slow_draw(app: &App, started: Instant) {
    let took = started.elapsed();
    if took >= SLOW_DRAW {
        let screen = match &app.screen {
            app::Screen::Inbox => "PR list".to_owned(),
            app::Screen::PullRequest(screen) => format!("pull request, {:?} tab", screen.tab),
        };
        tracing::debug!(ms = took.as_millis(), screen, "drawing took");
    }
}

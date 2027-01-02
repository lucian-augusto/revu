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
mod assistant;
mod compose;
mod effects;
#[cfg(test)]
pub(crate) mod fixtures;
mod inbox;
#[cfg(feature = "fuzzing")]
pub(crate) use inbox::parse_open_box;
#[cfg(feature = "fuzzing")]
pub(crate) use view::markdown;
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
    give_back(terminal);
    result
}

/// Leave the terminal as it was. Once it's closed that fails, which ratatui
/// says on the terminal (in `restore`, and as a `Terminal` is dropped). That
/// fails too, as a panic, and revu would end on the spot, with the agent
/// running and the conversations on disk. So here the log is told.
fn give_back(mut terminal: DefaultTerminal) {
    if let Err(error) = ratatui::try_restore() {
        tracing::warn!(%error, "could not restore the terminal");
    }
    if let Err(error) = terminal.show_cursor() {
        tracing::warn!(%error, "could not show the cursor");
        std::mem::forget(terminal);
    }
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
        let mut app = App::with_filters(services.inbox.filters())
            .with_sort(sort)
            .with_cost_cap(services.cost_cap);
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
    let stop = stop_signal();
    tokio::pin!(stop);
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
            () = &mut stop => {
                // Nobody is there to ask: quit as Ctrl+C twice would.
                tracing::info!("asked to stop: quitting");
                break;
            }
        };
        if let Some(msg) = msg {
            session.handle(msg);
        }
    }
    Ok(())
}

/// Done when the terminal is closed (SIGHUP) or revu is asked to stop
/// (SIGTERM; closing the console window on Windows). Quitting then goes the
/// usual way, so what revu keeps on disk while it runs, such as the
/// assistant's conversations, is removed; a signal's default would end revu
/// on the spot. Never done if the signals can't be watched.
async fn stop_signal() {
    #[cfg(unix)]
    let watched = {
        use tokio::signal::unix::{SignalKind, signal};
        match (
            signal(SignalKind::hangup()),
            signal(SignalKind::terminate()),
        ) {
            (Ok(mut hangup), Ok(mut terminate)) => {
                tokio::select! {
                    _ = hangup.recv() => {}
                    _ = terminate.recv() => {}
                }
                Ok(())
            }
            (Err(error), _) | (_, Err(error)) => Err(error),
        }
    };
    #[cfg(windows)]
    let watched = match tokio::signal::windows::ctrl_close() {
        Ok(mut close) => {
            close.recv().await;
            Ok(())
        }
        Err(error) => Err(error),
    };
    #[cfg(not(any(unix, windows)))]
    let watched: std::io::Result<()> = Err(std::io::ErrorKind::Unsupported.into());
    if let Err(error) = watched {
        tracing::warn!(%error, "can't watch for the terminal closing");
        std::future::pending::<()>().await;
    }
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

#[cfg(all(test, unix))]
mod tests {
    use std::time::Duration;

    use tokio::signal::unix::{SignalKind, signal};

    use super::*;

    #[tokio::test]
    async fn a_closed_terminal_ends_the_loop_the_usual_way() {
        // Listening here first: a signal that comes too early can't end
        // the test run.
        let _guard = signal(SignalKind::hangup()).unwrap();
        let stop = tokio::spawn(stop_signal());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!stop.is_finished());
        let sent = std::process::Command::new("kill")
            .args(["-HUP", &std::process::id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        tokio::time::timeout(Duration::from_secs(5), stop)
            .await
            .expect("the closed terminal was noticed")
            .unwrap();
    }
}

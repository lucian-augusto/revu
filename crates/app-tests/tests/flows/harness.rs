//! revu, started as `main` starts it, against the fake GitHub; driven by
//! keys, read back from its screen.

use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use revu::bootstrap;
use revu::config::Config;
use revu::tui::Session;
use revu_github::{GithubClient, SecretString, WEB_HOST};
use revu_kernel::{PullRequestRef, WebUrl};
use wiremock::MockServer;

use super::github;

/// How long a step may wait for GitHub's answers before the test fails.
const PATIENCE: Duration = Duration::from_secs(5);
/// With nothing more expected: how long without an answer counts as quiet.
const QUIET: Duration = Duration::from_millis(300);

const WIDTH: u16 = 120;
const HEIGHT: u16 = 40;

pub struct Revu {
    session: Session,
    pub github: MockServer,
}

impl Revu {
    /// `revu`, or `revu <pull_request>` (as `owner/repo#123`).
    pub async fn start(pull_request: Option<&str>) -> Self {
        let github = github::start().await;
        let client =
            GithubClient::for_test_server(&SecretString::from("test-token"), github.uri()).unwrap();
        let config = Config::default();
        let sort = config.sort;
        let services = bootstrap::wire_with(client, config);
        let pull_request = pull_request.map(|target| {
            let id: PullRequestRef = target.parse().unwrap();
            let url = WebUrl::pull_request(WEB_HOST, &id).unwrap();
            (id, url)
        });
        let session = Session::start(services, pull_request, sort);
        Self { session, github }
    }

    pub fn press(&mut self, code: KeyCode) {
        self.session.key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    pub fn ctrl(&mut self, c: char) {
        self.session
            .key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    }

    /// Typed one key at a time, as you would.
    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.press(KeyCode::Char(c));
        }
    }

    /// Take GitHub's answers in until the screen shows `text`.
    pub async fn shows(&mut self, text: &str) {
        self.until(&format!("the screen shows {text:?}"), |screen| {
            screen.contains(text)
        })
        .await;
    }

    /// Take GitHub's answers in until `done` holds for the screen; past
    /// [`PATIENCE`], fail with `what` and the screen as it is.
    pub async fn until(&mut self, what: &str, done: impl Fn(&str) -> bool) {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let screen = self.screen();
            if done(&screen) {
                return;
            }
            match tokio::time::timeout_at(deadline, self.session.answer()).await {
                Ok(true) => {}
                Ok(false) => panic!("no more answers, and still not: {what}\n{screen}"),
                Err(_) => panic!("waited {PATIENCE:?}, and still not: {what}\n{screen}"),
            }
        }
    }

    /// Take GitHub's answers in until the fake GitHub has received `count`
    /// searches in all.
    pub async fn until_searched(&mut self, count: usize) {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let asked = github::searches(&self.github).await.len();
            if asked >= count {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "waited {PATIENCE:?} for {count} searches, and only {asked} came"
            );
            // An answer, or a moment for a request still on its way.
            let _ = tokio::time::timeout(Duration::from_millis(20), self.session.answer()).await;
        }
    }

    /// Take in every answer on its way, until none comes for [`QUIET`]:
    /// before checking that something *didn't* happen.
    pub async fn settle(&mut self) {
        while let Ok(true) = tokio::time::timeout(QUIET, self.session.answer()).await {}
    }

    /// The screen as drawn, one line per row.
    pub fn screen(&self) -> String {
        let mut terminal = Terminal::new(TestBackend::new(WIDTH, HEIGHT)).unwrap();
        terminal.draw(|frame| self.session.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..HEIGHT)
            .map(|y| {
                (0..WIDTH)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn has_quit(&self) -> bool {
        self.session.has_quit()
    }
}

//! The agent as Claude Code (`claude -p`), locked down.
//!
//! What keeps it from doing harm is here, not in the prompt (ARCHITECTURE
//! §7.1):
//! - `--restricted`, `--tools Read,Grep,Glob`, `--strict-mcp-config` and
//!   `--permission-mode dontAsk` (`command.rs`): it can't run commands,
//!   fetch pages, write files or read outside its working directory, and
//!   nothing it asks for is approved;
//! - a fresh private working directory holding only what revu wrote
//!   (`workdir.rs`), removed with Claude Code's copy of the conversation
//!   when the session is closed or revu exits;
//! - an environment with nothing but what `claude` needs to run and sign
//!   in: no GitHub token;
//! - limits on spending (`--max-budget-usd`), time and tool uses, and the
//!   process is killed when the turn is cancelled;
//! - a `claude` lacking any of those options is refused, and one that
//!   reports a tool revu didn't allow, or uses one, is stopped.

mod command;
mod events;
mod workdir;

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{OnceCell, mpsc};
use tokio::time::{Instant, sleep_until, timeout};

use self::events::Line;
use self::workdir::SessionDir;
use crate::domain::{AgentEvent, AgentTurn, AssistError, SessionId};
use crate::port::outbound::ReviewAgent;

/// How far one turn may go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// Passed to `claude` as `--max-budget-usd`.
    pub max_budget_usd: f64,
    /// From start to finish; then revu stops it.
    pub time: Duration,
    /// Tool uses (each file read or search); past it revu stops it.
    pub tool_uses: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_budget_usd: 2.0,
            time: Duration::from_secs(15 * 60),
            tool_uses: 100,
        }
    }
}

/// The longest line of output read, in bytes.
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
/// How much of `claude`'s error output is kept to explain a failure.
const STDERR_TAIL_BYTES: usize = 2_000;
/// How long `claude --help` may take.
const CHECK_TIME: Duration = Duration::from_secs(30);
/// How long `claude` may take to exit after its result (it may still be
/// saving the session a follow-up resumes) before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(5);
/// How long the end of its error output is waited for once it has
/// stopped: something it started may hold the stream open.
const STDERR_WAIT: Duration = Duration::from_secs(1);

pub struct ClaudeCode {
    inner: Arc<Inner>,
}

struct Inner {
    program: PathBuf,
    limits: Limits,
    /// revu's environment, from which [`command::env`] keeps a few names.
    parent_env: Vec<(OsString, OsString)>,
    /// Set once `claude` passed the check: it has every option revu needs.
    checked: OnceCell<()>,
    /// Each session's working directory: a follow-up runs where its
    /// session began, as `claude --resume` looks for it there. Removing a
    /// session lets its folder go once no turn holds it.
    sessions: Mutex<HashMap<String, Arc<SessionDir>>>,
}

impl std::fmt::Debug for ClaudeCode {
    // Not the environment: it may hold an API key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeCode")
            .field("program", &self.inner.program)
            .field("limits", &self.inner.limits)
            .finish_non_exhaustive()
    }
}

impl ClaudeCode {
    pub fn new(program: impl Into<PathBuf>, limits: Limits) -> Self {
        Self {
            inner: Arc::new(Inner {
                program: program.into(),
                limits,
                parent_env: std::env::vars_os().collect(),
                checked: OnceCell::new(),
                sessions: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Start from `env` instead of revu's environment: for tests.
    pub fn with_env(self, env: Vec<(OsString, OsString)>) -> Self {
        let inner = Arc::into_inner(self.inner).expect("not shared yet");
        Self {
            inner: Arc::new(Inner {
                parent_env: env,
                ..inner
            }),
        }
    }
}

impl ReviewAgent for ClaudeCode {
    fn run(&self, turn: AgentTurn) -> Result<mpsc::Receiver<AgentEvent>, AssistError> {
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| AssistError::Start("no async runtime".into()))?;
        let dir = match &turn.resume {
            Some(id) => self
                .inner
                .sessions
                .lock()
                .expect("not poisoned")
                .get(id.as_str())
                .cloned()
                .ok_or_else(|| {
                    AssistError::Start("that conversation is gone: start a new one.".into())
                })?,
            None => Arc::new(
                SessionDir::create(self.inner.claude_config().as_deref())
                    .map_err(|e| AssistError::Start(format!("no working folder: {e}")))?,
            ),
        };
        if let Some(files) = &turn.prompt.files {
            workdir::replace(dir.path(), files)
                .map_err(|e| AssistError::Start(format!("couldn't write the diffs: {e}")))?;
        }
        if let Some(project) = &turn.project {
            super::project_files::write(dir.path(), project).map_err(|e| {
                AssistError::Start(format!("couldn't write the project's copy: {e}"))
            })?;
        }
        let (tx, rx) = mpsc::channel(64);
        runtime.spawn(Arc::clone(&self.inner).turn(turn, dir, tx));
        Ok(rx)
    }

    fn close(&self, session: &SessionId) {
        // Marked under the lock, so a turn's start report can't list it
        // again in between.
        let mut sessions = self.inner.sessions.lock().expect("not poisoned");
        if let Some(dir) = sessions.remove(session.as_str()) {
            dir.close();
        }
    }
}

/// How a turn ended.
enum Stop {
    /// The reviewer cancelled: nobody is listening.
    Cancelled,
    /// Explain this, then stop.
    Failed(String),
    /// `claude` finished: its last event, sent once the process is gone,
    /// so a follow-up can't start while it still runs.
    Finished(AgentEvent),
}

impl Inner {
    /// Where `claude` keeps its data, as it will see its environment.
    fn claude_config(&self) -> Option<PathBuf> {
        command::config_dir(&command::env(&self.parent_env))
    }

    fn name(&self) -> String {
        self.program
            .file_name()
            .unwrap_or(self.program.as_os_str())
            .to_string_lossy()
            .into_owned()
    }

    fn command(&self, dir: &Path) -> Command {
        let mut command = Command::new(&self.program);
        command
            .env_clear()
            .envs(command::env(&self.parent_env))
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }

    /// Run one turn, sending its events; the last says how it ended.
    async fn turn(
        self: Arc<Self>,
        turn: AgentTurn,
        dir: Arc<SessionDir>,
        tx: mpsc::Sender<AgentEvent>,
    ) {
        let result = match self.check(dir.path()).await {
            Ok(()) => self.run_claude(&turn, &dir, &tx).await,
            Err(e) => Stop::Failed(e.to_string()),
        };
        // `claude` is gone: let the folder go before the last word, so a
        // closed session is removed by the time the caller hears the end.
        drop(dir);
        let last = match result {
            Stop::Cancelled => return,
            Stop::Failed(why) => AgentEvent::Failed(why),
            Stop::Finished(event) => event,
        };
        let _ = tx.send(last).await;
    }

    /// Check once that `claude` has every option revu needs.
    async fn check(&self, dir: &Path) -> Result<(), AssistError> {
        self.checked
            .get_or_try_init(|| async {
                let help = self.output(dir, "--help").await?;
                match command::missing_option(&help) {
                    None => Ok(()),
                    Some(missing) => Err(AssistError::TooOld {
                        program: self.name(),
                        found: self.version(dir).await,
                        missing: missing.to_owned(),
                    }),
                }
            })
            .await
            .map(|_| ())
    }

    /// What `claude <option>` prints.
    async fn output(&self, dir: &Path, option: &str) -> Result<String, AssistError> {
        let mut command = self.command(dir);
        command.arg(option);
        let output = timeout(CHECK_TIME, command.output())
            .await
            .map_err(|_| AssistError::Start(format!("{} {option} took too long", self.name())))?
            .map_err(|e| self.spawn_error(e))?;
        if !output.status.success() {
            // Broken rather than old: say what it said, not "update it".
            let said = String::from_utf8_lossy(&output.stderr);
            let said = said.trim();
            let start = said.len().saturating_sub(500);
            let start = (start..=said.len())
                .find(|&i| said.is_char_boundary(i))
                .unwrap_or(said.len());
            let said = &said[start..];
            let said = if said.is_empty() {
                String::new()
            } else {
                format!(": {said}")
            };
            return Err(AssistError::Start(format!(
                "{} {option} failed ({}){said}",
                self.name(),
                output.status
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// The version `claude` reports, or "(unknown version)".
    async fn version(&self, dir: &Path) -> String {
        let output = self.output(dir, "--version").await.unwrap_or_default();
        let version: String = output
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
            .take(40)
            .collect();
        if version.is_empty() {
            "(unknown version)".to_owned()
        } else {
            version
        }
    }

    fn spawn_error(&self, e: io::Error) -> AssistError {
        if e.kind() == io::ErrorKind::NotFound {
            AssistError::NotInstalled {
                program: self.name(),
            }
        } else {
            AssistError::Start(format!("{}: {e}", self.name()))
        }
    }

    async fn run_claude(
        &self,
        turn: &AgentTurn,
        dir: &Arc<SessionDir>,
        tx: &mpsc::Sender<AgentEvent>,
    ) -> Stop {
        let mut command = self.command(dir.path());
        command
            .args(command::args(
                &turn.prompt.system,
                self.limits.max_budget_usd,
                turn.resume.as_ref(),
            ))
            .stdin(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => return Stop::Failed(self.spawn_error(e).to_string()),
        };
        // The prompt goes on stdin, then stdin closes.
        if let Some(mut stdin) = child.stdin.take() {
            let prompt = turn.prompt.user.clone();
            tokio::spawn(async move {
                let _ = stdin.write_all(prompt.as_bytes()).await;
            });
        }
        let stderr = child.stderr.take().map(|stderr| tokio::spawn(tail(stderr)));
        let Some(stdout) = child.stdout.take() else {
            stop_child(&mut child).await;
            return Stop::Failed("no output from claude".into());
        };
        // The time limit and cancelling cover the whole turn, waits
        // included; the process is killed however it ends.
        let deadline = Instant::now() + self.limits.time;
        let stop = tokio::select! {
            stop = self.watch(&mut child, BufReader::new(stdout), stderr, dir, tx) => stop,
            () = tx.closed() => Stop::Cancelled,
            () = sleep_until(deadline) => {
                let minutes = self.limits.time.as_secs().div_ceil(60).max(1);
                let s = if minutes == 1 { "" } else { "s" };
                Stop::Failed(format!("revu stopped it: it took longer than {minutes} minute{s}."))
            }
        };
        stop_child(&mut child).await;
        stop
    }

    /// Follow a running `claude` until its turn ends.
    async fn watch(
        &self,
        child: &mut Child,
        stdout: impl AsyncBufRead + Unpin,
        stderr: Option<tokio::task::JoinHandle<String>>,
        dir: &Arc<SessionDir>,
        tx: &mpsc::Sender<AgentEvent>,
    ) -> Stop {
        match self.read(stdout, dir, tx).await {
            Some(Stop::Finished(event)) => {
                // Let it exit on its own first: it may still be saving.
                let _ = timeout(EXIT_GRACE, child.wait()).await;
                Stop::Finished(event)
            }
            Some(stop) => stop,
            // The output ended without a result: say what claude said.
            None => {
                let status = timeout(Duration::from_secs(5), child.wait()).await;
                stop_child(child).await;
                let tail = match stderr {
                    Some(task) => match timeout(STDERR_WAIT, task).await {
                        Ok(Ok(tail)) => tail,
                        _ => String::new(),
                    },
                    None => String::new(),
                };
                let status = match status {
                    Ok(Ok(status)) => format!(" ({status})"),
                    _ => String::new(),
                };
                let said = if tail.trim().is_empty() {
                    String::new()
                } else {
                    format!(": {}", tail.trim())
                };
                Stop::Failed(format!(
                    "{} stopped without finishing{status}{said}",
                    self.name()
                ))
            }
        }
    }

    /// Read events until the turn ends (`Some`) or the output does (`None`).
    /// The last event isn't sent: it comes back in [`Stop::Finished`].
    async fn read(
        &self,
        mut stdout: impl AsyncBufRead + Unpin,
        dir: &Arc<SessionDir>,
        tx: &mpsc::Sender<AgentEvent>,
    ) -> Option<Stop> {
        let mut tool_uses = 0;
        let mut started = false;
        loop {
            let line = match next_line(&mut stdout).await {
                Ok(Some(line)) => line,
                Ok(None) => return None,
                Err(e) => return Some(Stop::Failed(format!("couldn't read its output: {e}"))),
            };
            for line in events::parse(&String::from_utf8_lossy(&line), dir.path()) {
                let event = match self.event(line, dir, &mut tool_uses, &mut started) {
                    Ok(event) => event,
                    Err(stop) => return Some(stop),
                };
                if matches!(
                    event,
                    AgentEvent::Finished { .. } | AgentEvent::Capped { .. } | AgentEvent::Failed(_)
                ) {
                    return Some(Stop::Finished(event));
                }
                if tx.send(event).await.is_err() {
                    return Some(Stop::Cancelled);
                }
            }
        }
    }

    /// The event a line makes, or why the turn must stop. Nothing but an
    /// error passes before a start report that passed the check
    /// (`started`): fail closed, should a later `claude` report otherwise.
    fn event(
        &self,
        line: Line,
        dir: &Arc<SessionDir>,
        tool_uses: &mut usize,
        started: &mut bool,
    ) -> Result<AgentEvent, Stop> {
        use crate::domain::Spend;

        let not_allowed = |tool: &str| !command::TOOLS.contains(&tool);
        let unreported = || {
            Stop::Failed(
                "revu stopped it: it didn't report how it started, so revu can't check it.".into(),
            )
        };
        let ends_in_error = matches!(&line, Line::Result { subtype, is_error, .. } if subtype != "success" || *is_error);
        if !*started && !matches!(line, Line::Init { .. }) && !ends_in_error {
            return Err(unreported());
        }
        match line {
            Line::Init {
                session_id,
                tools,
                permission_mode,
            } => {
                let Some(tools) = tools else {
                    return Err(Stop::Failed(
                        "revu stopped it: it didn't report which tools it has.".into(),
                    ));
                };
                let extra: Vec<&str> = tools
                    .iter()
                    .map(String::as_str)
                    .filter(|t| not_allowed(t))
                    .collect();
                if !extra.is_empty() {
                    return Err(Stop::Failed(format!(
                        "revu stopped it: it was given tools revu doesn't allow ({}).",
                        extra.join(", ")
                    )));
                }
                if permission_mode.as_deref() != Some("dontAsk") {
                    return Err(Stop::Failed(
                        "revu stopped it: it didn't start in the mode that refuses what isn't allowed."
                            .into(),
                    ));
                }
                let id = session_id
                    .as_deref()
                    .and_then(|id| SessionId::parse(id).ok())
                    .ok_or_else(|| {
                        Stop::Failed(
                            "revu stopped it: it reported a session id revu can't use.".into(),
                        )
                    })?;
                *started = true;
                // One id per folder, the latest: should a resumed session
                // come back under a new id, closing that one frees it.
                // A session closed while this turn ran stays closed: its
                // folder goes when the turn ends.
                let mut sessions = self.sessions.lock().expect("not poisoned");
                sessions.retain(|_, held| !Arc::ptr_eq(held, dir));
                if !dir.is_closed() {
                    sessions.insert(id.as_str().to_owned(), Arc::clone(dir));
                }
                Ok(AgentEvent::Started(id))
            }
            Line::Text(text) => Ok(AgentEvent::Text(text)),
            Line::ToolUse { tool, detail } => {
                if not_allowed(&tool) {
                    return Err(Stop::Failed(format!(
                        "revu stopped it: it tried a tool revu doesn't allow ({tool})."
                    )));
                }
                *tool_uses += 1;
                if *tool_uses > self.limits.tool_uses {
                    return Err(Stop::Failed(format!(
                        "revu stopped it: it used more than {} tools.",
                        self.limits.tool_uses
                    )));
                }
                Ok(AgentEvent::ToolUse { tool, detail })
            }
            Line::Result {
                subtype,
                is_error,
                turns,
                cost_usd,
                message,
            } => Ok(if subtype == "success" && !is_error {
                AgentEvent::Finished {
                    turns,
                    total: cost_usd.map(Spend::dollars),
                }
            } else if subtype == "error_max_budget_usd" {
                AgentEvent::Capped {
                    cap: Spend::dollars(self.limits.max_budget_usd),
                    total: cost_usd.map(Spend::dollars),
                }
            } else {
                AgentEvent::Failed(match subtype.as_str() {
                    "error_max_turns" => "It stopped: it took too many turns.".to_owned(),
                    _ => {
                        let why = message.unwrap_or(subtype);
                        let why: String = why.chars().take(500).collect();
                        format!("It failed: {why}")
                    }
                })
            }),
        }
    }
}

/// Kill the child if it still runs, and wait for it.
async fn stop_child(child: &mut Child) {
    if let Ok(None) = child.try_wait() {
        let _ = child.kill().await;
    }
}

/// The next line, without its newline; `None` at the end. A line longer
/// than [`MAX_LINE_BYTES`] is an error, so output can't grow without end.
async fn next_line(reader: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            return Ok((!line.is_empty()).then_some(line));
        }
        let (taken, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        line.extend_from_slice(&buf[..taken - usize::from(done)]);
        reader.consume(taken);
        if line.len() > MAX_LINE_BYTES {
            return Err(io::Error::other("a line of output is too long"));
        }
        if done {
            return Ok(Some(line));
        }
    }
}

/// The last [`STDERR_TAIL_BYTES`] of a stream, as text.
async fn tail(mut stream: impl tokio::io::AsyncRead + Unpin) -> String {
    let mut kept = Vec::new();
    let mut buf = [0; 4096];
    while let Ok(n) = stream.read(&mut buf).await {
        if n == 0 {
            break;
        }
        kept.extend_from_slice(&buf[..n]);
        if kept.len() > STDERR_TAIL_BYTES {
            kept.drain(..kept.len() - STDERR_TAIL_BYTES);
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

#[cfg(all(test, unix))]
mod tests;

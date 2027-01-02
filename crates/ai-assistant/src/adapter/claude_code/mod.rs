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

use std::path::PathBuf;
use std::sync::Arc;

use tokio::io::{AsyncBufRead, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use self::events::Line;
use super::process::{Env, Limits, Program, Stop, next_line};
use super::workdir::{SessionDir, Sessions};
use crate::domain::{AgentEvent, AgentTurn, AssistError, SessionId, Spend, Unit};
use crate::port::outbound::ReviewAgent;

#[derive(Debug)]
pub struct ClaudeCode {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    program: Program,
    /// The cap is in dollars, passed as `--max-budget-usd`.
    limits: Limits,
    /// Each session's working directory: `claude --resume` looks for the
    /// session there.
    sessions: Sessions,
}

impl ClaudeCode {
    /// `program`, held to `limits`, its cap in dollars.
    pub fn new(program: impl Into<PathBuf>, limits: Limits) -> Self {
        Self {
            inner: Arc::new(Inner {
                program: Program::new(program, &["--help"], &command::REQUIRED_OPTIONS),
                limits,
                sessions: Sessions::default(),
            }),
        }
    }

    /// Start from `env` instead of revu's environment: for tests.
    #[cfg(all(test, unix))]
    fn with_env(self, env: Env) -> Self {
        let mut inner = Arc::into_inner(self.inner).expect("not shared yet");
        inner.program.parent_env = env;
        Self {
            inner: Arc::new(inner),
        }
    }
}

impl ReviewAgent for ClaudeCode {
    fn run(&self, turn: AgentTurn) -> Result<mpsc::Receiver<AgentEvent>, AssistError> {
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| AssistError::Start("no async runtime".into()))?;
        let dir = self.inner.sessions.open(&turn, || {
            SessionDir::create(command::config_dir(&self.inner.env()).as_deref())
        })?;
        let (tx, rx) = mpsc::channel(64);
        runtime.spawn(Arc::clone(&self.inner).turn(turn, dir, tx));
        Ok(rx)
    }

    fn close(&self, session: &SessionId) {
        self.inner.sessions.close(session);
    }
}

impl Inner {
    /// The environment `claude` gets.
    fn env(&self) -> Env {
        command::env(&self.program.parent_env)
    }

    /// Run one turn, sending its events; the last says how it ended.
    async fn turn(
        self: Arc<Self>,
        turn: AgentTurn,
        dir: Arc<SessionDir>,
        tx: mpsc::Sender<AgentEvent>,
    ) {
        let stop = self
            .run_claude(&turn, &dir, &tx)
            .await
            .unwrap_or_else(|e| Stop::failed(e.to_string()));
        stop.say(dir, &tx).await;
    }

    async fn run_claude(
        &self,
        turn: &AgentTurn,
        dir: &Arc<SessionDir>,
        tx: &mpsc::Sender<AgentEvent>,
    ) -> Result<Stop, AssistError> {
        let cap = self.limits.cap_in(Unit::Dollars)?;
        let env = self.env();
        self.program.check(dir.path(), &env).await?;
        let mut command = self.program.command(dir.path(), &env);
        command.args(command::args(
            &turn.prompt.system,
            cap,
            turn.resume.as_ref(),
        ));
        let (child, mut stdin, stdout) = self.program.start(&mut command)?;
        // The prompt goes on stdin, then stdin closes.
        let prompt = turn.prompt.user.clone();
        tokio::spawn(async move {
            let _ = stdin.write_all(prompt.as_bytes()).await;
        });
        let read = self.read(BufReader::new(stdout), dir, tx);
        Ok(self.program.follow(child, self.limits.time, tx, read).await)
    }

    /// Read events until the turn ends (`Some`) or the output does (`None`).
    /// The last event isn't sent: it comes back in the [`Stop`].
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
                Err(e) => return Some(Stop::failed(format!("couldn't read its output: {e}"))),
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
        let not_allowed = |tool: &str| !command::TOOLS.contains(&tool);
        let unreported = || {
            Stop::failed(
                "revu stopped it: it didn't report how it started, so revu can't check it.",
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
                    return Err(Stop::failed(
                        "revu stopped it: it didn't report which tools it has.",
                    ));
                };
                let extra: Vec<&str> = tools
                    .iter()
                    .map(String::as_str)
                    .filter(|t| not_allowed(t))
                    .collect();
                if !extra.is_empty() {
                    return Err(Stop::failed(format!(
                        "revu stopped it: it was given tools revu doesn't allow ({}).",
                        extra.join(", ")
                    )));
                }
                if permission_mode.as_deref() != Some("dontAsk") {
                    return Err(Stop::failed(
                        "revu stopped it: it didn't start in the mode that refuses what isn't allowed.",
                    ));
                }
                let id = session_id
                    .as_deref()
                    .and_then(|id| SessionId::parse(id).ok())
                    .ok_or_else(|| {
                        Stop::failed("revu stopped it: it reported a session id revu can't use.")
                    })?;
                *started = true;
                self.sessions.started(&id, dir);
                Ok(AgentEvent::Started(id))
            }
            Line::Text(text) => Ok(AgentEvent::Text(text)),
            Line::ToolUse { tool, detail } => {
                if not_allowed(&tool) {
                    return Err(Stop::failed(format!(
                        "revu stopped it: it tried a tool revu doesn't allow ({tool})."
                    )));
                }
                *tool_uses += 1;
                if *tool_uses > self.limits.tool_uses {
                    return Err(Stop::failed(format!(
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
                    cap: self.limits.cap,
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

#[cfg(all(test, unix))]
mod tests;

//! What running an agent's program on this machine takes, whichever agent
//! it is: an environment of only what it needs, the check that it has the
//! options the lock-down relies on, a turn's limits, and following it until
//! its turn ends, after which it is gone.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::{Output, Stdio};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{OnceCell, mpsc};
use tokio::time::{Instant, sleep_until, timeout};

use super::workdir::SessionDir;
use crate::domain::{AgentEvent, AssistError, Spend, Unit};

/// How far one turn may go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// Spending, in the unit the agent reports.
    pub cap: Spend,
    /// From start to finish; then revu stops it.
    pub time: Duration,
    /// Tool uses (each file read or search); past it revu stops it.
    pub tool_uses: usize,
}

impl Limits {
    /// Up to `cap`, 15 minutes and 100 tool uses.
    pub fn capped_at(cap: Spend) -> Self {
        Self {
            cap,
            time: Duration::from_secs(15 * 60),
            tool_uses: 100,
        }
    }

    /// The cap's amount, for an agent that counts in `unit`. An error if
    /// it's in another: held to that, the agent could spend more than the
    /// reviewer allowed.
    pub fn cap_in(&self, unit: Unit) -> Result<f64, AssistError> {
        if self.cap.unit != unit {
            return Err(AssistError::Start(format!(
                "revu can't hold it to a cap of {}: it counts in another unit.",
                self.cap
            )));
        }
        Ok(self.cap.amount)
    }
}

/// The longest line of output read, in bytes.
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
/// How much of a program's error output is kept to explain a failure.
const STDERR_TAIL_BYTES: usize = 2_000;
/// How long a program may take to print its help.
const CHECK_TIME: Duration = Duration::from_secs(30);
/// How long a program may take to exit after its result (it may still be
/// saving the session a follow-up resumes) before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(5);
/// How long the end of its output is waited for once it has stopped:
/// something it started may hold it open.
const OUTPUT_WAIT: Duration = Duration::from_secs(1);
/// And then, once what it started is killed too: what left its group isn't,
/// and may hold the output open for good.
const LAST_WAIT: Duration = Duration::from_secs(3);

/// Usual places of secrets in the home folder, denied to every agent by
/// name, though its lock-down already keeps reads in its own folder.
pub const SECRETS: [&str; 8] = [
    ".ssh/**",
    ".config/gh/**",
    ".gnupg/**",
    ".aws/**",
    ".config/gcloud/**",
    ".kube/**",
    ".netrc",
    ".git-credentials",
];

/// How a turn ended.
#[derive(Debug, PartialEq)]
pub enum Stop {
    /// The reviewer cancelled: nobody is listening.
    Cancelled,
    /// revu ended it: the program is killed at once, then this is said.
    Ended(AgentEvent),
    /// The program finished: its last event, sent once the process is gone,
    /// so a follow-up can't start while it still runs.
    Finished(AgentEvent),
}

impl Stop {
    /// Kill the program, then explain this.
    pub fn failed(why: impl Into<String>) -> Self {
        Self::Ended(AgentEvent::Failed(why.into()))
    }

    /// Say the turn's last word, now that its program is gone. Its folder
    /// is let go first, so a closed session is removed by the time the
    /// caller hears the end.
    pub async fn say(self, dir: Arc<SessionDir>, tx: &mpsc::Sender<AgentEvent>) {
        drop(dir);
        if let Self::Ended(event) | Self::Finished(event) = self {
            let _ = tx.send(event).await;
        }
    }
}

pub type Env = Vec<(OsString, OsString)>;

/// Of `parent`'s variables, only those called one of `names`.
pub fn only(parent: &Env, names: &[&str]) -> Env {
    parent
        .iter()
        .filter(|(name, _)| names.iter().any(|kept| same_name(kept, name)))
        .cloned()
        .collect()
}

/// The folder `name` holds in `env`, if it is an absolute path: an agent
/// runs in its working directory, where a relative one would point.
pub fn folder(env: &Env, name: &str) -> Option<PathBuf> {
    env.iter()
        .find(|(key, _)| same_name(name, key))
        .map(|(_, value)| PathBuf::from(value))
        .filter(|path| path.is_absolute())
}

/// Whether `name` is the variable `kept`. Windows ignores case in names
/// (its search path is usually stored as `Path`); other systems don't.
fn same_name(kept: &str, name: &OsStr) -> bool {
    if cfg!(windows) {
        name.to_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(kept))
    } else {
        OsStr::new(kept) == name
    }
}

/// Whether `text` has `word` as a whole: `--tools` isn't in `--tools-file`,
/// `--tools_file` or `--tools.file`, but it is in a sentence it ends.
fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric() && !"-_.".contains(c))
        .any(|found| found.trim_end_matches('.') == word)
}

/// An agent's program, and the options it must have.
pub struct Program {
    path: PathBuf,
    /// revu's environment, from which each adapter keeps a few names.
    pub parent_env: Env,
    /// What makes it print its options.
    help: &'static [&'static str],
    /// Those revu relies on. Fixed here, not given to each check: only the
    /// first one looks, so another with more would pass unseen.
    options: &'static [&'static str],
    /// Set once the program passed [`Program::check`].
    checked: OnceCell<()>,
}

impl std::fmt::Debug for Program {
    // Not the environment: it may hold an API key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.path.fmt(f)
    }
}

impl Program {
    /// The program at `path`, which prints its options when run with `help`
    /// and must have every one of `options`.
    pub fn new(
        path: impl Into<PathBuf>,
        help: &'static [&'static str],
        options: &'static [&'static str],
    ) -> Self {
        Self {
            path: path.into(),
            parent_env: std::env::vars_os().collect(),
            help,
            options,
            checked: OnceCell::new(),
        }
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or(self.path.as_os_str())
            .to_string_lossy()
            .into_owned()
    }

    /// The program in `dir`, with `env` as its whole environment.
    pub fn command(&self, dir: &Path, env: &Env) -> Command {
        let mut command = Command::new(&self.path);
        command
            .env_clear()
            .envs(env.iter().map(|(name, value)| (name, value)))
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        command
    }

    /// Check once that the program has the options it must: a version
    /// without the lock-down never runs.
    pub async fn check(&self, dir: &Path, env: &Env) -> Result<(), AssistError> {
        self.checked
            .get_or_try_init(|| async {
                let said = self.output(dir, env, self.help).await?;
                match self.options.iter().find(|option| !has_word(&said, option)) {
                    None => Ok(()),
                    Some(missing) => Err(AssistError::TooOld {
                        program: self.name(),
                        found: self.version(dir, env).await,
                        missing: (*missing).to_owned(),
                    }),
                }
            })
            .await
            .copied()
    }

    /// What the program prints when run with `args`.
    async fn output(&self, dir: &Path, env: &Env, args: &[&str]) -> Result<String, AssistError> {
        let shown = format!("{} {}", self.name(), args.join(" "));
        let mut command = self.command(dir, env);
        command.args(args);
        let program = self.spawn(&mut command)?;
        let output = timeout(CHECK_TIME, program.output())
            .await
            .map_err(|_| AssistError::Start(format!("{shown} took too long")))?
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
                "{shown} failed ({}){said}",
                output.status
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// The version the program reports, or "(unknown version)": the first
    /// word that starts with a digit, as `claude` prints it first and
    /// `devin` after its name.
    async fn version(&self, dir: &Path, env: &Env) -> String {
        let output = self
            .output(dir, env, &["--version"])
            .await
            .unwrap_or_default();
        let version: String = output
            .split_whitespace()
            .find(|word| word.starts_with(|c: char| c.is_ascii_digit()))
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

    /// Start `command`, with its input and output.
    pub fn start(
        &self,
        command: &mut Command,
    ) -> Result<(Running, ChildStdin, ChildStdout), AssistError> {
        let mut program = self.spawn(command.stdin(Stdio::piped()))?;
        let child = &mut program.child;
        match (child.stdin.take(), child.stdout.take()) {
            (Some(stdin), Some(stdout)) => Ok((program, stdin, stdout)),
            _ => Err(AssistError::Start(format!(
                "no output from {}",
                self.name()
            ))),
        }
    }

    fn spawn(&self, command: &mut Command) -> Result<Running, AssistError> {
        let child = command.spawn().map_err(|e| self.spawn_error(e))?;
        Ok(Running {
            group: Group::of(&child),
            child,
        })
    }

    /// Follow a running program while `read` reads its output, until that
    /// says how the turn ended (`None`: the output did, without saying).
    /// The time limit and cancelling cover the whole turn, waits included;
    /// the process is killed however it ends, and what it started with it
    /// (not on Windows).
    pub async fn follow(
        &self,
        mut program: Running,
        time: Duration,
        tx: &mpsc::Sender<AgentEvent>,
        read: impl Future<Output = Option<Stop>>,
    ) -> Stop {
        let deadline = Instant::now() + time;
        let stop = tokio::select! {
            stop = self.watch(&mut program, read) => stop,
            () = tx.closed() => Stop::Cancelled,
            () = sleep_until(deadline) => {
                let minutes = time.as_secs().div_ceil(60).max(1);
                let s = if minutes == 1 { "" } else { "s" };
                Stop::failed(format!("revu stopped it: it took longer than {minutes} minute{s}."))
            }
        };
        program.stop().await;
        stop
    }

    /// Follow a running program until its turn ends.
    async fn watch(&self, program: &mut Running, read: impl Future<Output = Option<Stop>>) -> Stop {
        let stderr = program.child.stderr.take();
        let stderr = stderr.map(|stderr| tokio::spawn(tail(stderr)));
        match program.ends(read).await.flatten() {
            Some(Stop::Finished(event)) => {
                // Let it exit on its own first: it may still be saving.
                let _ = timeout(EXIT_GRACE, program.child.wait()).await;
                Stop::Finished(event)
            }
            Some(stop) => stop,
            // The output ended without a result: say what the program said.
            None => {
                let status = timeout(Duration::from_secs(5), program.child.wait()).await;
                program.stop().await;
                let tail = match stderr {
                    Some(task) => match timeout(OUTPUT_WAIT, task).await {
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
                Stop::failed(format!(
                    "{} stopped without finishing{status}{said}",
                    self.name()
                ))
            }
        }
    }
}

/// A program that runs, and what it started: dropped, they're all killed.
pub struct Running {
    /// Before the program, so it's killed first: see [`Running::stop`].
    group: Group,
    child: Child,
}

impl Running {
    /// Kill it if it still runs, and what it started, and wait for it. The
    /// group goes first: until its leader is waited for, no other program
    /// can get its id. (One that ended by itself has been waited for: if it
    /// left nothing in its group, the id could in theory be another's.)
    async fn stop(&mut self) {
        self.group.kill();
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill().await;
        }
    }

    /// What `read` says of its output, `None` if that never ends. Once the
    /// program is gone, something it started may still hold the output
    /// open: killed after a moment, so that `read` gets to its end. What the
    /// kill doesn't reach isn't waited for much longer.
    async fn ends<T>(&mut self, read: impl Future<Output = T>) -> Option<T> {
        let mut read = pin!(read);
        tokio::select! {
            ended = &mut read => return Some(ended),
            _ = self.child.wait() => {}
        }
        if let Ok(ended) = timeout(OUTPUT_WAIT, &mut read).await {
            return Some(ended);
        }
        self.group.kill();
        timeout(LAST_WAIT, read).await.ok()
    }

    /// All it prints, once it's done.
    async fn output(mut self) -> io::Result<Output> {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let (out, err) = (self.child.stdout.take(), self.child.stderr.take());
        let read =
            async { tokio::try_join!(read_all(out, &mut stdout), read_all(err, &mut stderr)) };
        // If that never ends, the program is gone: what came is all it said.
        self.ends(read).await.transpose()?;
        Ok(Output {
            status: self.child.wait().await?,
            stdout,
            stderr,
        })
    }
}

/// What a program started, and itself: each leads a process group of its
/// own, and what it starts is in it, unless it leaves on purpose. Killed
/// when dropped. On Windows it's nothing: only the program itself is killed.
struct Group(#[cfg(unix)] Option<rustix::process::Pid>);

impl Group {
    #[cfg(unix)]
    fn of(program: &Child) -> Self {
        let id = program.id().and_then(|id| i32::try_from(id).ok());
        Self(id.and_then(rustix::process::Pid::from_raw))
    }

    #[cfg(not(unix))]
    fn of(_: &Child) -> Self {
        Self()
    }

    /// Once: later its id may be another's.
    fn kill(&mut self) {
        #[cfg(unix)]
        if let Some(id) = self.0.take() {
            // An error means nothing is left in it.
            let _ = rustix::process::kill_process_group(id, rustix::process::Signal::KILL);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The next line, without its newline; `None` at the end. A line longer
/// than [`MAX_LINE_BYTES`] is an error, so output can't grow without end.
pub async fn next_line(reader: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Option<Vec<u8>>> {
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

/// Everything from a stream, until its end. `into` keeps what came even if
/// this is dropped before.
async fn read_all(
    from: Option<impl tokio::io::AsyncRead + Unpin>,
    into: &mut Vec<u8>,
) -> io::Result<()> {
    if let Some(mut from) = from {
        while from.read_buf(into).await? > 0 {}
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use tokio::io::BufReader;

    use super::*;
    #[cfg(unix)]
    use crate::adapter::fake::{PATIENCE, Script};

    #[test]
    fn names_match_as_the_system_compares_them() {
        // Windows stores its search path as `Path`; elsewhere `path` is
        // another variable.
        assert_eq!(same_name("PATH", OsStr::new("Path")), cfg!(windows));
        assert_eq!(same_name("ComSpec", OsStr::new("COMSPEC")), cfg!(windows));
        assert!(same_name("PATH", OsStr::new("PATH")));
        assert!(!same_name("PATH", OsStr::new("PATHS")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_option_like_a_required_one_isnt_it() {
        use crate::adapter::fake::Script;

        let script = Script::new("agent", |_| {
            "#!/bin/sh\necho '  --tools-file <path>  --mode[=ask] \"dontAsk\", or'\n\
             echo '  --log_file, --log.level  Not with --quiet.'\n"
                .into()
        });
        let missing = async |options: &'static [&'static str]| {
            let program = Program::new(&script.program, &["--help"], options);
            match program.check(script.dir.path(), &vec![]).await {
                Ok(()) => None,
                Err(AssistError::TooOld { missing, .. }) => Some(missing),
                Err(other) => panic!("{other:?}"),
            }
        };
        let listed = &["--tools-file", "--mode", "dontAsk", "--log_file", "--quiet"];
        assert_eq!(missing(listed).await, None);
        for options in [&["--tools"], &["--mod"], &["-file"], &["Ask"], &["--log"]] {
            assert_eq!(missing(options).await.as_deref(), Some(options[0]));
        }
    }

    #[tokio::test]
    async fn lines_are_read_whole_and_bounded() {
        let mut reader = BufReader::with_capacity(4, "ab\ncdefgh\nlast".as_bytes());
        assert_eq!(next_line(&mut reader).await.unwrap(), Some(b"ab".to_vec()));
        assert_eq!(
            next_line(&mut reader).await.unwrap(),
            Some(b"cdefgh".to_vec())
        );
        assert_eq!(
            next_line(&mut reader).await.unwrap(),
            Some(b"last".to_vec())
        );
        assert_eq!(next_line(&mut reader).await.unwrap(), None);

        let long = vec![b'x'; MAX_LINE_BYTES + 10];
        let mut reader = BufReader::new(long.as_slice());
        assert!(next_line(&mut reader).await.is_err());
    }

    #[tokio::test]
    async fn only_the_end_of_stderr_is_kept() {
        let text = format!("{}END", "x".repeat(10_000));
        let kept = tail(text.as_bytes()).await;
        assert_eq!(kept.len(), STDERR_TAIL_BYTES);
        assert!(kept.ends_with("END"));
    }

    /// A program that starts a helper, which would go on for 30 seconds,
    /// says it's ready, then does the rest of `script`.
    #[cfg(unix)]
    struct Helped {
        script: Script,
        program: Program,
    }

    #[cfg(unix)]
    impl Helped {
        /// The helper writes to `output`.
        fn new(output: &str, then: &str) -> Self {
            let script = Script::new("agent", |log| {
                let log = log.display();
                format!(
                    "#!/bin/sh\nsleep 30 {output} &\necho $! > {log}/helper\necho ready\n{then}\n"
                )
            });
            let program = Program::new(&script.program, &["--help"], &["ready"]);
            Self { script, program }
        }

        fn env(&self) -> Env {
            only(&self.program.parent_env, &["PATH"])
        }

        /// It runs, and so does its helper.
        async fn start(&self) -> (Running, BufReader<ChildStdout>) {
            let mut command = self.program.command(self.script.dir.path(), &self.env());
            let (running, _stdin, stdout) = self.program.start(&mut command).unwrap();
            let mut stdout = BufReader::new(stdout);
            let ready = timeout(PATIENCE, next_line(&mut stdout)).await;
            assert_eq!(ready.unwrap().unwrap(), Some(b"ready".to_vec()));
            (running, stdout)
        }

        async fn helper_goes(&self, when: &str) {
            let deadline = Instant::now() + PATIENCE;
            while !self.script.is_gone_as("helper") {
                assert!(Instant::now() < deadline, "{when}: its helper still runs");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }

    #[cfg(unix)]
    const NOWHERE: &str = ">/dev/null 2>&1";

    #[cfg(unix)]
    #[tokio::test]
    async fn what_a_program_started_goes_with_it() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Ends {
            Finished,
            StoppedByRevu,
            WithoutAResult,
            OutOfTime,
            Cancelled,
        }
        for how in [
            Ends::Finished,
            Ends::StoppedByRevu,
            Ends::WithoutAResult,
            Ends::OutOfTime,
            Ends::Cancelled,
        ] {
            let stays = !matches!(how, Ends::Finished | Ends::WithoutAResult);
            let helped = Helped::new(NOWHERE, if stays { "exec sleep 30" } else { "" });
            let (running, _stdout) = helped.start().await;
            let (tx, rx) = mpsc::channel(1);
            let read = async {
                let end = AgentEvent::Failed(String::new());
                match how {
                    Ends::Finished => Some(Stop::Finished(end)),
                    Ends::StoppedByRevu => Some(Stop::Ended(end)),
                    Ends::WithoutAResult => None,
                    Ends::OutOfTime => std::future::pending().await,
                    Ends::Cancelled => {
                        drop(rx);
                        std::future::pending().await
                    }
                }
            };
            let time = if how == Ends::OutOfTime {
                Duration::from_millis(100)
            } else {
                PATIENCE
            };
            helped.program.follow(running, time, &tx, read).await;
            helped.helper_goes(&format!("{how:?}")).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn what_a_program_started_goes_even_if_its_turn_never_runs() {
        let helped = Helped::new(NOWHERE, "exec sleep 30");
        drop(helped.start().await);
        helped.helper_goes("never followed").await;

        // A page of options that starts something: nothing follows that.
        let helped = Helped::new(NOWHERE, "");
        let dir = helped.script.dir.path();
        helped.program.check(dir, &helped.env()).await.unwrap();
        helped.helper_goes("its options printed").await;
    }

    #[cfg(unix)]
    #[test]
    fn what_a_program_started_goes_when_revu_quits() {
        // Quitting, or the terminal closing, ends the runtime with the turn
        // still on it.
        let runtime = || tokio::runtime::Runtime::new().unwrap();
        let helped = Arc::new(Helped::new(NOWHERE, "exec sleep 30"));
        let quit = runtime();
        let (running, _stdout) = quit.block_on(helped.start());
        let turn = Arc::clone(&helped);
        quit.spawn(async move {
            let (tx, _rx) = mpsc::channel(1);
            let read = std::future::pending();
            turn.program.follow(running, PATIENCE, &tx, read).await
        });
        drop(quit);
        runtime().block_on(helped.helper_goes("revu quit"));
    }

    /// Follow `running`, reading its output: why it failed, and whether the
    /// output came to its end.
    #[cfg(unix)]
    async fn failure(
        helped: &Helped,
        running: Running,
        mut stdout: BufReader<ChildStdout>,
    ) -> (String, bool) {
        let mut ended = false;
        let read = async {
            while let Ok(Some(_)) = next_line(&mut stdout).await {}
            ended = true;
            None
        };
        let (tx, _rx) = mpsc::channel(1);
        match helped.program.follow(running, PATIENCE, &tx, read).await {
            Stop::Ended(AgentEvent::Failed(why)) => (why, ended),
            _ => panic!("not explained"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_helper_that_holds_the_output_doesnt_hold_the_turn() {
        // The program is gone, and its helper has its output and errors, or
        // only its errors, which say why it stopped.
        for output in ["", ">/dev/null"] {
            let helped = Helped::new(output, "echo last words >&2; exit 3");
            let (running, stdout) = helped.start().await;
            let (why, ended) = failure(&helped, running, stdout).await;
            assert!(ended, "{output:?}: the helper still held it");
            let all = "(exit status: 3): last words";
            assert!(why.ends_with(all), "{output:?}: {why}");
            helped.helper_goes("its program left").await;
        }

        // Nor the page of options.
        let helped = Helped::new("", "");
        let (dir, env) = (helped.script.dir.path(), helped.env());
        let check = timeout(PATIENCE, helped.program.check(dir, &env)).await;
        check.expect("its output isn't waited for").unwrap();
        helped.helper_goes("its options printed").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_helper_that_left_the_group_doesnt_hold_the_turn_either() {
        let (followed, listed) = (Helped::new("", "exit 3"), Helped::new("", "exit 3"));
        // As after `setsid`, and on Windows: the kill doesn't reach it.
        let (mut running, stdout) = followed.start().await;
        running.group.0 = None;
        let mut command = listed
            .program
            .command(listed.script.dir.path(), &listed.env());
        let mut options = listed.program.spawn(&mut command).unwrap();
        options.group.0 = None;

        let ((why, ended), options) = tokio::join!(
            failure(&followed, running, stdout),
            timeout(PATIENCE, options.output()),
        );
        assert!(why.ends_with("(exit status: 3)"), "{why}");
        assert!(!ended, "nothing ended its output");
        let options = options.expect("its output isn't waited for").unwrap();
        assert_eq!(options.status.code(), Some(3));
        assert_eq!(options.stdout, b"ready\n", "all it said");
        for helped in [followed, listed] {
            assert!(!helped.script.is_gone_as("helper"), "it held the output");
            let helper = helped.script.log("helper");
            let mut kill = std::process::Command::new("kill");
            assert!(kill.arg(helper.trim()).status().unwrap().success());
        }
    }
}

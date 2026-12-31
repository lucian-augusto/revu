//! What running an agent's program on this machine takes, whichever agent
//! it is: an environment of only what it needs, and the check that it has
//! the options the lock-down relies on.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::OnceCell;
use tokio::time::timeout;

use crate::domain::AssistError;

/// How long a program may take to print its help.
const CHECK_TIME: Duration = Duration::from_secs(30);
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
        command
    }

    /// Check once that the program has the options it must: a version
    /// without the lock-down never runs.
    pub async fn check(&self, dir: &Path, env: &Env) -> Result<(), AssistError> {
        self.checked
            .get_or_try_init(|| async {
                let said = self.output(dir, env, self.help).await?;
                match self.options.iter().find(|option| !said.contains(**option)) {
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
        let output = timeout(CHECK_TIME, command.output())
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
    ) -> Result<(Child, ChildStdin, ChildStdout), AssistError> {
        let mut child = command
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| self.spawn_error(e))?;
        match (child.stdin.take(), child.stdout.take()) {
            (Some(stdin), Some(stdout)) => Ok((child, stdin, stdout)),
            _ => Err(AssistError::Start(format!(
                "no output from {}",
                self.name()
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_as_the_system_compares_them() {
        // Windows stores its search path as `Path`; elsewhere `path` is
        // another variable.
        assert_eq!(same_name("PATH", OsStr::new("Path")), cfg!(windows));
        assert_eq!(same_name("ComSpec", OsStr::new("COMSPEC")), cfg!(windows));
        assert!(same_name("PATH", OsStr::new("PATH")));
        assert!(!same_name("PATH", OsStr::new("PATHS")));
    }
}

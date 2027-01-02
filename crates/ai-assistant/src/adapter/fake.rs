//! For the adapters' tests: a shell script in place of an agent's program,
//! which records how it was started, and a turn to give it.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::domain::{AgentEvent, AgentTurn, Prompt, ScratchFile, SessionId};

/// How long a test waits for what should take well under a second: room
/// for a busy machine, such as every crate's tests at once or a loaded CI
/// runner. Still short of the fakes' `sleep 30`, so a process revu didn't
/// stop is still caught.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// A time limit for the tests of it: short, but long enough for a fake to
/// start and record its pid first. macOS checks a new program the first
/// time it runs, which takes a good part of a second on a busy machine.
pub const SHORT: Duration = Duration::from_secs(3);

pub struct Script {
    pub dir: TempDir,
    pub program: PathBuf,
}

impl Script {
    /// `script`, given the folder it logs to, as the program `name`.
    pub fn new(name: &str, script: impl FnOnce(&Path) -> String) -> Self {
        let dir = tempfile::tempdir().unwrap();
        // Written here, but put in place by `cp`, so this process never has
        // the program open for writing. Otherwise a child that another test
        // forks while it is open holds a copy until that child execs, and
        // running the program then fails with "Text file busy" (ETXTBSY).
        let source = dir.path().join(format!("{name}.sh"));
        let program = dir.path().join(name);
        fs::write(&source, script(dir.path())).unwrap();
        let copied = Command::new("cp")
            .arg(&source)
            .arg(&program)
            .status()
            .unwrap();
        assert!(copied.success());
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir, program }
    }

    /// What the program logged as `name`.
    pub fn log(&self, name: &str) -> String {
        fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }

    /// Whether the program's process, logged as `pid`, is gone.
    pub fn is_gone(&self) -> bool {
        self.is_gone_as("pid")
    }

    /// Whether the process logged as `name` is gone. It is once it's dead,
    /// even if nothing has waited for it yet (`Z`).
    pub fn is_gone_as(&self, name: &str) -> bool {
        let pid = self.log(name);
        let pid = pid.trim();
        if pid.is_empty() {
            return false;
        }
        let ps = Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        // A `ps` that can't tell says nothing of the process either.
        assert!(ps.stderr.is_empty(), "{ps:?}");
        let state = String::from_utf8_lossy(&ps.stdout);
        matches!(state.trim().chars().next(), None | Some('Z'))
    }
}

/// Print `lines` as the program's output.
pub fn prints(lines: &[&str]) -> String {
    lines
        .iter()
        .map(|line| format!("printf '%s\\n' '{line}'\n"))
        .collect()
}

pub fn turn(resume: Option<&str>) -> AgentTurn {
    AgentTurn {
        prompt: Prompt {
            system: "SYSTEM".into(),
            user: "the prompt\nline 2".into(),
            // A follow-up keeps the folder as it is.
            files: if resume.is_some() {
                None
            } else {
                Some(vec![ScratchFile {
                    name: "diff/0001.diff".into(),
                    content: "+big diff".into(),
                }])
            },
        },
        resume: resume.map(|id| SessionId::parse(id).unwrap()),
        project: None,
    }
}

/// Every event of a turn.
pub async fn collect(mut rx: mpsc::Receiver<AgentEvent>) -> Vec<AgentEvent> {
    let mut all = Vec::new();
    while let Ok(Some(event)) = timeout(PATIENCE, rx.recv()).await {
        all.push(event);
    }
    all
}

pub fn failure(events: &[AgentEvent]) -> &str {
    match events.last() {
        Some(AgentEvent::Failed(why)) => why,
        other => panic!("expected a failure, got {other:?}"),
    }
}

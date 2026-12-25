//! The [`Checkout`] port on the reviewer's local clone, through the `git`
//! program.
//!
//! The commits read are the PR author's, so every call is pinned down
//! (ARCHITECTURE §7.1):
//! - revisions are only [`CommitSha`] values, after `--end-of-options`;
//! - git starts from an empty environment plus a short list, so no
//!   `GIT_*` variable can point it elsewhere or add config;
//! - `-c` options turn off what could run a program: fsmonitor, hooks,
//!   signature checks;
//! - it stays offline (#19): `protocol.allow=never` refuses every
//!   transport and `GIT_NO_LAZY_FETCH` keeps a partial clone from
//!   fetching what it lacks, so a missing object is an error instead;
//! - it reads commits (`ls-tree`, `cat-file`, `log`), never the working
//!   tree, so nothing uncommitted is read, and no filter or diff driver
//!   from `.gitattributes` runs.

use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead, BufReader, Write};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

use revu_kernel::CommitSha;

use crate::domain::{CheckoutError, CommitInfo, EntryKind, ObjectId, Tree, TreeEntry};
use crate::port::outbound::Checkout;

#[cfg(test)]
mod tests;

/// Config set on every call, ahead of the repository's own.
const CONFIG: &[&str] = &[
    // Offline: no transport at all, lazy fetches included (#19).
    "protocol.allow=never",
    // Nothing that runs a program.
    "core.fsmonitor=false",
    if cfg!(windows) {
        "core.hooksPath=NUL"
    } else {
        "core.hooksPath=/dev/null"
    },
    "log.showSignature=false",
    // A bare repository is used only when named, never found by walking up
    // from a folder the PR wrote.
    "safe.bareRepository=explicit",
    "color.ui=never",
];

/// What git keeps of revu's environment: where to find programs and the
/// reviewer's own git config, and the temporary folder. Windows names are
/// matched in any case, as Windows does.
const PASSED: &[&str] = &[
    "PATH",
    "HOME",
    "XDG_CONFIG_HOME",
    "TMPDIR",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "SystemRoot",
    "TEMP",
    "TMP",
];

/// What revu sets: no lazy fetch, no prompt, no optional lock files, and
/// messages in English, as revu's are.
const SET: &[(&str, &str)] = &[
    ("GIT_NO_LAZY_FETCH", "1"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("LC_ALL", "C"),
];

/// How much of what git printed on failure goes into the message.
const MAX_MESSAGE_CHARS: usize = 300;

/// The reviewer's clone in `dir`, read with `git`.
#[derive(Debug, Clone)]
pub struct GitCheckout {
    program: PathBuf,
    dir: PathBuf,
    env: Vec<(OsString, OsString)>,
}

impl GitCheckout {
    /// The clone in `dir`, with the `git` on `PATH`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self::with(dir, std::env::vars_os().collect())
    }

    /// The same, with `parent` as revu's environment.
    fn with(dir: impl Into<PathBuf>, parent: Vec<(OsString, OsString)>) -> Self {
        Self {
            program: PathBuf::from("git"),
            dir: dir.into(),
            env: env(&parent),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .current_dir(&self.dir)
            .args(arguments(args))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn spawn(&self, mut command: Command) -> Result<Child, CheckoutError> {
        command.spawn().map_err(|e| {
            CheckoutError::Run(match e.kind() {
                io::ErrorKind::NotFound => "it isn't installed, or isn't on your PATH.".into(),
                _ => e.to_string(),
            })
        })
    }

    fn output(&self, args: &[&str]) -> Result<Output, CheckoutError> {
        let child = self.spawn(self.command(args))?;
        child
            .wait_with_output()
            .map_err(|e| CheckoutError::Run(e.to_string()))
    }

    /// The clone is a repository and has `commit`.
    fn check(&self, commit: &CommitSha) -> Result<(), CheckoutError> {
        if self.has_commit(commit)? {
            Ok(())
        } else {
            Err(CheckoutError::MissingCommit(commit.clone()))
        }
    }
}

impl Checkout for GitCheckout {
    fn has_commit(&self, commit: &CommitSha) -> Result<bool, CheckoutError> {
        let repo = self.output(&["rev-parse", "--git-dir"])?;
        if !repo.status.success() {
            let said = message(&repo.stderr);
            return Err(if said.contains("not a git repository") {
                CheckoutError::NotARepository(self.dir.display().to_string())
            } else {
                CheckoutError::Git(said)
            });
        }
        let object = format!("{commit}^{{commit}}");
        let found = self.output(&["cat-file", "-e", "--end-of-options", &object])?;
        Ok(found.status.success())
    }

    fn tree(&self, commit: &CommitSha, max: usize) -> Result<Tree, CheckoutError> {
        self.check(commit)?;
        let mut child = self.spawn(self.command(&[
            "ls-tree",
            "-r",
            "-z",
            "-l",
            "--full-tree",
            "--end-of-options",
            commit.as_str(),
        ]))?;
        let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
        let mut tree = Tree::default();
        let mut record = Vec::new();
        loop {
            record.clear();
            let read = stdout.read_until(0, &mut record);
            match read {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => return Err(stop(child, &e.to_string())),
            }
            if record.last() == Some(&0) {
                record.pop();
            }
            if tree.entries.len() == max {
                tree.more = true;
                let _ = child.kill();
                let _ = child.wait();
                return Ok(tree);
            }
            match entry(&record) {
                Some(Listed::Entry(entry)) => tree.entries.push(entry),
                Some(Listed::Missing) => {
                    let _ = stop(child, "");
                    return Err(CheckoutError::MissingObjects(commit.clone()));
                }
                None => return Err(stop(child, "an entry of the tree couldn't be read.")),
            }
        }
        finish(child, commit)?;
        Ok(tree)
    }

    fn read(
        &self,
        commit: &CommitSha,
        entries: &[TreeEntry],
        each: &mut dyn FnMut(&TreeEntry, Vec<u8>) -> ControlFlow<()>,
    ) -> Result<(), CheckoutError> {
        if let Some(entry) = entries
            .iter()
            .find(|e| !matches!(e.kind, EntryKind::File | EntryKind::Executable))
        {
            return Err(CheckoutError::Git(format!(
                "only files have contents to read, and {} is a {:?}.",
                String::from_utf8_lossy(&entry.path),
                entry.kind
            )));
        }
        if entries.is_empty() {
            return Ok(());
        }
        let mut command = self.command(&["cat-file", "--batch"]);
        command.stdin(Stdio::piped());
        let mut child = self.spawn(command)?;
        // Ids go in on a thread of their own while the contents come out,
        // so neither pipe fills up and stops git.
        let mut stdin = child.stdin.take().expect("piped");
        let ids: Vec<String> = entries.iter().map(|e| e.id.as_str().to_owned()).collect();
        let writer = std::thread::spawn(move || {
            for id in ids {
                if writeln!(stdin, "{id}").is_err() {
                    return;
                }
            }
        });
        let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
        let result = read_batch(&mut stdout, commit, entries, each);
        drop(stdout);
        if result.is_ok() {
            // Every answer was read, or `each` stopped: how git ends adds
            // nothing.
            let _ = child.kill();
        }
        let _ = writer.join();
        let output = child.wait_with_output();
        match (result, output) {
            (Ok(_), _) => Ok(()),
            // git stopped answering: what it said may tell why.
            (Err(CheckoutError::Git(_)), Ok(output)) if !output.status.success() => {
                Err(failed(&output.stderr, commit))
            }
            (Err(e), _) => Err(e),
        }
    }

    fn log(
        &self,
        base: &CommitSha,
        head: &CommitSha,
        max: usize,
    ) -> Result<Vec<CommitInfo>, CheckoutError> {
        self.check(base)?;
        self.check(head)?;
        let range = format!("{base}..{head}");
        let count = format!("--max-count={max}");
        let output = self.output(&[
            "log",
            "-z",
            "--no-color",
            "--encoding=UTF-8",
            "--format=%H%x00%an%x00%aI%x00%B",
            &count,
            "--end-of-options",
            &range,
            "--",
        ])?;
        if !output.status.success() {
            return Err(CheckoutError::Git(message(&output.stderr)));
        }
        commits(&output.stdout)
            .ok_or_else(|| CheckoutError::Git("its log couldn't be read.".into()))
    }
}

/// git's arguments: the fixed options, then the command's.
fn arguments<'a>(args: &'a [&'a str]) -> Vec<&'a str> {
    let mut all = vec!["--no-pager"];
    for config in CONFIG {
        all.extend(["-c", config]);
    }
    all.extend(args);
    all
}

/// The environment git starts with.
fn env(parent: &[(OsString, OsString)]) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = parent
        .iter()
        .filter(|(name, _)| PASSED.iter().any(|kept| same_name(kept, name)))
        .cloned()
        .collect();
    env.extend(SET.iter().map(|(k, v)| (k.into(), v.into())));
    env
}

/// Whether `name` is the variable `kept`: in any case on Windows.
fn same_name(kept: &str, name: &OsStr) -> bool {
    if cfg!(windows) {
        name.to_str().is_some_and(|n| n.eq_ignore_ascii_case(kept))
    } else {
        name == kept
    }
}

/// A line of `ls-tree -l`.
enum Listed {
    Entry(TreeEntry),
    /// A file the clone lacks: git can't tell its size, and prints `BAD`.
    Missing,
}

/// One line of `ls-tree -l`: `<mode> <type> <id> <size>\t<path>`.
fn entry(record: &[u8]) -> Option<Listed> {
    let tab = record.iter().position(|&b| b == b'\t')?;
    let (meta, path) = (
        std::str::from_utf8(&record[..tab]).ok()?,
        &record[tab + 1..],
    );
    let mut fields = meta.split_ascii_whitespace();
    let (mode, _kind, id, size) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    if fields.next().is_some() || path.is_empty() {
        return None;
    }
    let kind = match mode {
        "120000" => EntryKind::Symlink,
        "160000" => EntryKind::Submodule,
        "100755" => EntryKind::Executable,
        m if m.starts_with("100") => EntryKind::File,
        _ => return None,
    };
    let size = match (kind, size) {
        (EntryKind::Submodule, "-") => 0,
        (EntryKind::Submodule, _) => return None,
        (_, "BAD") => return Some(Listed::Missing),
        (_, size) => size.parse().ok()?,
    };
    Some(Listed::Entry(TreeEntry {
        path: path.to_vec(),
        kind,
        size,
        id: ObjectId::new(id)?,
    }))
}

/// `cat-file --batch`'s answers, one per entry: `<id> blob <size>`, the
/// contents and a line break, or `<id> missing`. `Ok(true)` when all were
/// read, `Ok(false)` when `each` stopped early.
fn read_batch(
    stdout: &mut impl BufRead,
    commit: &CommitSha,
    entries: &[TreeEntry],
    each: &mut dyn FnMut(&TreeEntry, Vec<u8>) -> ControlFlow<()>,
) -> Result<bool, CheckoutError> {
    let unexpected = |what: &str| CheckoutError::Git(format!("cat-file said {what}."));
    let mut header = Vec::new();
    for entry in entries {
        header.clear();
        stdout
            .read_until(b'\n', &mut header)
            .map_err(|e| CheckoutError::Run(e.to_string()))?;
        let header = std::str::from_utf8(&header)
            .map_err(|_| unexpected("something that isn't text"))?
            .trim_end();
        let fields: Vec<&str> = header.split(' ').collect();
        match fields[..] {
            [id, "missing"] if id == entry.id.as_str() => {
                return Err(CheckoutError::MissingObjects(commit.clone()));
            }
            [id, "blob", size] if id == entry.id.as_str() => {
                let size: usize = size.parse().map_err(|_| unexpected("an odd size"))?;
                let mut contents = vec![0; size];
                let mut end = [0];
                stdout
                    .read_exact(&mut contents)
                    .and_then(|()| stdout.read_exact(&mut end))
                    .map_err(|e| CheckoutError::Run(e.to_string()))?;
                if end != *b"\n" {
                    return Err(unexpected("more than it should"));
                }
                if each(entry, contents).is_break() {
                    return Ok(false);
                }
            }
            [] | [""] => return Err(unexpected("nothing")),
            _ => return Err(unexpected(&format!("\"{}\"", cut(header)))),
        }
    }
    Ok(true)
}

/// `log -z`'s commits: four fields each, every one ended by a NUL.
fn commits(out: &[u8]) -> Option<Vec<CommitInfo>> {
    if out.is_empty() {
        return Some(Vec::new());
    }
    let fields: Vec<&[u8]> = out.strip_suffix(&[0])?.split(|&b| b == 0).collect();
    if !fields.len().is_multiple_of(4) {
        return None;
    }
    fields
        .chunks(4)
        .map(|commit| {
            let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
            Some(CommitInfo {
                sha: CommitSha::new(std::str::from_utf8(commit[0]).ok()?).ok()?,
                author: text(commit[1]),
                date: text(commit[2]),
                message: text(commit[3]).trim_end().to_owned(),
            })
        })
        .collect()
}

/// git failed: what it said, or that `commit`'s objects are missing.
fn finish(child: Child, commit: &CommitSha) -> Result<(), CheckoutError> {
    let output = child
        .wait_with_output()
        .map_err(|e| CheckoutError::Run(e.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(failed(&output.stderr, commit))
    }
}

/// Why git failed, from what it printed.
fn failed(stderr: &[u8], commit: &CommitSha) -> CheckoutError {
    let said = message(stderr);
    // What git says when an object it needs isn't in the clone; a git
    // older than `GIT_NO_LAZY_FETCH` tries to fetch it, and is refused.
    if ["missing", "unable to read", "bad tree", "promisor remote"]
        .iter()
        .any(|sign| said.contains(sign))
    {
        CheckoutError::MissingObjects(commit.clone())
    } else {
        CheckoutError::Git(said)
    }
}

/// Stop git, which said something revu can't read.
fn stop(mut child: Child, why: &str) -> CheckoutError {
    let _ = child.kill();
    let _ = child.wait();
    CheckoutError::Git(why.into())
}

/// What git printed, on one line and cut short.
fn message(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.is_empty() {
        "it said nothing.".into()
    } else {
        cut(&joined)
    }
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(MAX_MESSAGE_CHARS) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

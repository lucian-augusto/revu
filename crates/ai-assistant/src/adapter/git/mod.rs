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
//! - it stays offline (#19): `protocol.allow=never` and an empty
//!   `GIT_ALLOW_PROTOCOL` refuse every transport, whatever the reviewer's
//!   config allows, and `GIT_NO_LAZY_FETCH` keeps a partial clone from
//!   fetching what it lacks, so a missing object is an error instead;
//! - replacement refs (`refs/replace/`) are ignored, so a commit reads as
//!   what it holds, not what a ref says it holds;
//! - it reads commits (`ls-tree`, `cat-file`, `log`), never the working
//!   tree, so nothing uncommitted is read, and no filter or diff driver
//!   from `.gitattributes` runs.

use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

use revu_kernel::CommitSha;

use crate::domain::{
    CheckoutError, CommitInfo, EntryKind, Log, MAX_COMMIT_BYTES, MAX_MESSAGE_BYTES, MAX_NAME_BYTES,
    MAX_PATH_BYTES, ObjectId, Tree, TreeEntry,
};
use crate::port::outbound::Checkout;

mod checkouts;
#[cfg(test)]
mod tests;

pub use checkouts::GitCheckouts;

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

/// The longest `<mode> <type> <id> <size>\t` before a path in `ls-tree -l`:
/// 6 + 6 + 64 + 20 digits and 4 separators fit with room to spare.
const HEADER_BYTES: usize = 128;

/// The most read of one `ls-tree` record, its NUL included: a record that
/// fills it holds a path past [`MAX_PATH_BYTES`].
const RECORD_BYTES: usize = HEADER_BYTES + MAX_PATH_BYTES + 1;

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

/// What revu sets: no transport (an empty list of allowed ones, which
/// outranks every `protocol.*` setting, the reviewer's own included), no
/// lazy fetch, no replacement objects, no prompt, no optional lock files,
/// and messages in English, as revu's are.
const SET: &[(&str, &str)] = &[
    ("GIT_ALLOW_PROTOCOL", ""),
    ("GIT_NO_LAZY_FETCH", "1"),
    ("GIT_NO_REPLACE_OBJECTS", "1"),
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
        command.spawn().map_err(|e| match e.kind() {
            // Starting in a folder that isn't there fails as a program that
            // isn't (or, on Windows, as an invalid folder name).
            _ if !self.dir.is_dir() => CheckoutError::MissingFolder(self.dir.display().to_string()),
            io::ErrorKind::NotFound => {
                CheckoutError::Run("it isn't installed, or isn't on your PATH.".into())
            }
            _ => CheckoutError::Run(e.to_string()),
        })
    }

    fn output(&self, args: &[&str]) -> Result<Output, CheckoutError> {
        let child = self.spawn(self.command(args))?;
        child
            .wait_with_output()
            .map_err(|e| CheckoutError::Run(e.to_string()))
    }

    /// The clone is a repository and has `commit`, of a size to read.
    /// The size comes from the object's header alone: git doesn't load the
    /// commit to tell it.
    fn check(&self, commit: &CommitSha) -> Result<(), CheckoutError> {
        if !self.has_commit(commit)? {
            return Err(CheckoutError::MissingCommit(commit.clone()));
        }
        // The commit itself: a tag's id would size the tag.
        let object = format!("{commit}^{{commit}}");
        let size = self.output(&["cat-file", "-s", "--end-of-options", &object])?;
        if !size.status.success() {
            return Err(CheckoutError::Git(said(&size.stderr)));
        }
        let size: u64 = std::str::from_utf8(&size.stdout)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .ok_or_else(|| CheckoutError::Git("cat-file said an odd size.".into()))?;
        if size > MAX_COMMIT_BYTES {
            return Err(CheckoutError::CommitTooLarge(commit.clone()));
        }
        Ok(())
    }
}

impl Checkout for GitCheckout {
    fn location(&self) -> String {
        self.dir.display().to_string()
    }

    fn has_commit(&self, commit: &CommitSha) -> Result<bool, CheckoutError> {
        let repo = self.output(&["rev-parse", "--git-dir"])?;
        if !repo.status.success() {
            let what = said(&repo.stderr);
            return Err(if what.contains("not a git repository") {
                CheckoutError::NotARepository(self.dir.display().to_string())
            } else {
                CheckoutError::Git(what)
            });
        }
        let object = format!("{commit}^{{commit}}");
        let found = self.output(&["cat-file", "-e", "--end-of-options", &object])?;
        if found.status.success() {
            Ok(true)
        } else if absent(&found.stderr, &object) {
            Ok(false)
        } else {
            Err(CheckoutError::Git(said(&found.stderr)))
        }
    }

    fn tree(&self, commit: &CommitSha, max: usize) -> Result<Tree, CheckoutError> {
        self.check(commit)?;
        let mut child = self.spawn(self.command(&[
            "ls-tree",
            "-r",
            // Folders too: they count against `max`, so a tree of folders
            // alone, which prints no file, can't keep git going for hours.
            "-t",
            "-z",
            "-l",
            "--full-tree",
            "--end-of-options",
            commit.as_str(),
        ]))?;
        let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
        let mut tree = Tree::default();
        let mut listed = 0;
        let mut record = Vec::new();
        loop {
            let next = match next_record(&mut stdout, &mut record) {
                Ok(Next::End) => break,
                Ok(next) => next,
                Err(e) => return Err(stop(child, &e.to_string())),
            };
            if listed == max {
                tree.more = true;
                let _ = child.kill();
                let _ = child.wait();
                return Ok(tree);
            }
            listed += 1;
            if next == Next::TooLong {
                let _ = stop(child, "");
                return Err(CheckoutError::PathTooLong(commit.clone()));
            }
            match entry(&record) {
                Some(Listed::Entry(entry)) => tree.entries.push(entry),
                Some(Listed::Folder) => {}
                Some(Listed::Missing) => {
                    let _ = stop(child, "");
                    return Err(CheckoutError::MissingObjects(commit.clone()));
                }
                Some(Listed::TooLong) => {
                    let _ = stop(child, "");
                    return Err(CheckoutError::PathTooLong(commit.clone()));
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
        // The path is the author's text: it stays out of the message.
        if entries
            .iter()
            .any(|e| !matches!(e.kind, EntryKind::File | EntryKind::Executable))
        {
            return Err(CheckoutError::Git(
                "only files have contents to read, and a link or a submodule was asked for.".into(),
            ));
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
        let refused = matches!(&result, Err(CheckoutError::Git(why)) if why == OTHER_SIZE);
        if result.is_ok() || refused {
            // Every answer was read, `each` stopped, or revu did: how git
            // ends adds nothing.
            let _ = child.kill();
        }
        let _ = writer.join();
        let output = child.wait_with_output();
        match (result, output) {
            (Ok(_), _) => Ok(()),
            (Err(e), _) if refused => Err(e),
            // git stopped answering: what it said, if anything, tells why.
            (Err(CheckoutError::Git(_) | CheckoutError::Run(_)), Ok(output))
                if !output.status.success() && !message(&output.stderr).is_empty() =>
            {
                Err(failed(&output.stderr, commit))
            }
            (Err(e), _) => Err(e),
        }
    }

    fn log(&self, base: &CommitSha, head: &CommitSha, max: usize) -> Result<Log, CheckoutError> {
        self.check(base)?;
        self.check(head)?;
        // A shallow clone's history stops where it was cut, and git never
        // fills it on its own: the log may then stop short.
        let shallow = self.output(&["rev-parse", "--is-shallow-repository"])?;
        if !shallow.status.success() {
            return Err(CheckoutError::Git(said(&shallow.stderr)));
        }
        let incomplete = shallow.stdout.trim_ascii() == b"true";
        let range = format!("{base}..{head}");
        // One more than asked for, to tell whether there are more.
        let count = format!("--max-count={}", max.saturating_add(1));
        let mut child = self.spawn(self.command(&[
            "log",
            "-z",
            "--no-color",
            "--encoding=UTF-8",
            "--format=%H%x00%an%x00%aI%x00%B",
            &count,
            "--end-of-options",
            &range,
            "--",
        ]))?;
        // Read as it comes, each field cut short: a message can be a
        // gigabyte.
        let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
        let read = read_log(&mut stdout);
        drop(stdout);
        // Stopped at a cut commit, or the output is odd: what git would
        // write next isn't wanted.
        if !matches!(read, Ok(Some(LogRead { stopped: false, .. }))) {
            let _ = child.kill();
        }
        let output = child
            .wait_with_output()
            .map_err(|e| CheckoutError::Run(e.to_string()))?;
        // git stopped: what it said, if anything, tells why.
        let failed = !output.status.success() && !message(&output.stderr).is_empty();
        let (mut commits, stopped) = match read {
            // revu stopped git: how it ended says nothing.
            Ok(Some(LogRead {
                commits,
                stopped: true,
            })) => (commits, true),
            _ if failed => return Err(CheckoutError::Git(said(&output.stderr))),
            Ok(Some(listed)) if output.status.success() => (listed.commits, false),
            Ok(Some(_)) => return Err(CheckoutError::Git(said(&output.stderr))),
            Ok(None) => return Err(CheckoutError::Git("its log couldn't be read.".into())),
            Err(e) => return Err(CheckoutError::Run(e.to_string())),
        };
        let more = stopped || commits.len() > max;
        commits.truncate(max);
        Ok(Log {
            commits,
            more,
            incomplete,
        })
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

/// What [`next_record`] read.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    Record,
    /// [`RECORD_BYTES`] and no end: its path is too long.
    TooLong,
    /// The listing is over.
    End,
}

/// The next record of `ls-tree -z` into `record`, its NUL taken off.
/// Never more than [`RECORD_BYTES`] are read: one path can be megabytes.
fn next_record(stdout: &mut impl BufRead, record: &mut Vec<u8>) -> io::Result<Next> {
    record.clear();
    stdout.take(RECORD_BYTES as u64).read_until(0, record)?;
    Ok(if record.is_empty() {
        Next::End
    } else if record.last() == Some(&0) {
        record.pop();
        Next::Record
    } else if record.len() == RECORD_BYTES {
        Next::TooLong
    } else {
        // The last record, without its NUL.
        Next::Record
    })
}

/// A line of `ls-tree -l`.
enum Listed {
    Entry(TreeEntry),
    /// A folder: what it holds comes on the lines after.
    Folder,
    /// A file the clone lacks: git can't tell its size, and prints `BAD`.
    Missing,
    /// A path longer than [`MAX_PATH_BYTES`].
    TooLong,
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
    if path.len() > MAX_PATH_BYTES {
        return Some(Listed::TooLong);
    }
    let kind = match mode {
        "040000" if size == "-" => return Some(Listed::Folder),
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

/// Why revu stopped reading: git gave a file another size than the tree
/// did. revu chose to stop, so this is the reason, whatever git says of
/// its broken pipe.
const OTHER_SIZE: &str = "cat-file said a size the tree didn't give.";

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
        // `<id> blob <size>`: git writes it from revu's id, but a line is
        // read only so far.
        (&mut *stdout)
            .take(HEADER_BYTES as u64)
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
                // What the tree said is what the caller planned for: never
                // hold more.
                if size as u64 != entry.size {
                    return Err(CheckoutError::Git(OTHER_SIZE.into()));
                }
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
            _ => {
                let header = revu_kernel::text::plain(header);
                return Err(unexpected(&format!("\"{}\"", cut(&header))));
            }
        }
    }
    Ok(true)
}

/// What [`next_field`] read.
#[derive(Debug, PartialEq, Eq)]
enum Field {
    Whole,
    /// Longer than asked for: its start was kept, and the output was left
    /// inside the field.
    Cut,
    /// The output is over.
    End,
    /// The output stopped inside a field.
    Unended,
}

/// The next NUL-ended field into `field`, its NUL taken off: at most `cap`
/// bytes of it are read.
fn next_field(stdout: &mut impl BufRead, cap: usize, field: &mut Vec<u8>) -> io::Result<Field> {
    field.clear();
    stdout.take(cap as u64 + 1).read_until(0, field)?;
    Ok(if field.is_empty() {
        Field::End
    } else if field.last() == Some(&0) {
        field.pop();
        Field::Whole
    } else if field.len() > cap {
        field.truncate(cap);
        Field::Cut
    } else {
        Field::Unended
    })
}

/// The commits [`read_log`] read.
#[derive(Debug, PartialEq, Eq)]
struct LogRead {
    commits: Vec<CommitInfo>,
    /// It stopped at a commit whose name or message was cut: reading on
    /// would mean reading the rest of it, which can be a gigabyte.
    stopped: bool,
}

/// `log -z`'s commits: four fields each, every one ended by a NUL. `None`
/// if they aren't that.
fn read_log(stdout: &mut impl BufRead) -> io::Result<Option<LogRead>> {
    // A hash and a date: git writes them, short.
    const SHORT: usize = 128;
    let mut commits = Vec::new();
    let mut field = Vec::new();
    loop {
        match next_field(stdout, SHORT, &mut field)? {
            Field::End => {
                return Ok(Some(LogRead {
                    commits,
                    stopped: false,
                }));
            }
            Field::Whole => {}
            Field::Cut | Field::Unended => return Ok(None),
        }
        let Some(sha) = std::str::from_utf8(&field)
            .ok()
            .and_then(|hex| CommitSha::new(hex).ok())
        else {
            return Ok(None);
        };
        let mut commit = CommitInfo {
            sha,
            author: String::new(),
            date: String::new(),
            message: String::new(),
            cut: false,
        };
        // The name: if cut, the rest is unread, and so are the date and
        // the message.
        match next_field(stdout, MAX_NAME_BYTES, &mut field)? {
            Field::Whole => commit.author = text(&field, false, MAX_NAME_BYTES, &mut commit.cut),
            Field::Cut => {
                commit.author = text(&field, true, MAX_NAME_BYTES, &mut commit.cut);
                commits.push(commit);
                return Ok(Some(LogRead {
                    commits,
                    stopped: true,
                }));
            }
            Field::End | Field::Unended => return Ok(None),
        }
        match next_field(stdout, SHORT, &mut field)? {
            Field::Whole => commit.date = String::from_utf8_lossy(&field).into_owned(),
            _ => return Ok(None),
        }
        let cut = match next_field(stdout, MAX_MESSAGE_BYTES, &mut field)? {
            Field::Whole => false,
            Field::Cut => true,
            Field::End | Field::Unended => return Ok(None),
        };
        let message = text(&field, cut, MAX_MESSAGE_BYTES, &mut commit.cut);
        commit.message = message.trim_end().to_owned();
        commits.push(commit);
        if cut {
            return Ok(Some(LogRead {
                commits,
                stopped: true,
            }));
        }
    }
}

/// A field's bytes as text, in at most `cap` bytes; `cut` is set if any
/// was left out. Each byte that isn't UTF-8 becomes a 3-byte U+FFFD, so
/// the text is cut again once made. A field `read_cut` short may end
/// inside a character: that part is dropped, rather than shown as one
/// that isn't there.
fn text(bytes: &[u8], read_cut: bool, cap: usize, cut: &mut bool) -> String {
    let mut text = lossy(bytes, read_cut);
    if text.len() > cap {
        let mut end = cap;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        *cut = true;
    }
    *cut |= read_cut;
    text
}

/// `bytes` as text: see [`text`].
fn lossy(bytes: &[u8], cut: bool) -> String {
    let bytes = match std::str::from_utf8(bytes) {
        Err(e) if cut && e.error_len().is_none() => &bytes[..e.valid_up_to()],
        _ => bytes,
    };
    String::from_utf8_lossy(bytes).into_owned()
}

/// Whether `cat-file -e <object>` failed only because `object` isn't
/// there or isn't a commit: git said so, and nothing else but what comes
/// with it. A damaged or unreadable commit adds a line of its own (empty,
/// hash mismatch, can't open, corrupt): it's there, and fetching wouldn't
/// help.
fn absent(stderr: &[u8], object: &str) -> bool {
    let not_valid = format!("fatal: Not a valid object name {object}");
    let not_commit =
        format!("error: {object}: expected commit type, but the object dereferences to ");
    let mut said_so = false;
    for line in String::from_utf8_lossy(stderr).lines().map(str::trim_end) {
        if line == not_valid {
            said_so = true;
        } else if !(line.is_empty() || line.starts_with(&not_commit) || refused_fetch(line)) {
            return false;
        }
    }
    said_so
}

/// A line git prints in a partial clone when it would fetch what it lacks
/// and may not: the lazy fetch turned off (git 2.39, from a reviewer's
/// run), the transport refused (seen), or the fetch failing for it.
fn refused_fetch(line: &str) -> bool {
    line.starts_with("warning: lazy fetching disabled")
        || (line.starts_with("fatal: transport '") && line.ends_with("' not allowed"))
        || line
            .strip_prefix("fatal: could not fetch ")
            .and_then(|rest| rest.strip_suffix(" from promisor remote"))
            .is_some_and(|id| ObjectId::new(id).is_some())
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

/// Why git failed, from what it printed. The commit was checked first, so
/// what's missing is what it holds.
fn failed(stderr: &[u8], commit: &CommitSha) -> CheckoutError {
    let what = said(stderr);
    // What git says when an object it needs isn't in the clone: a tree in
    // a treeless clone, a file in a blobless one; without
    // `GIT_NO_LAZY_FETCH`, should a git not honour it, it tries to fetch
    // it, and is refused.
    if [
        "missing",
        "unable to read",
        "bad tree",
        "not a tree object",
        "promisor remote",
    ]
    .iter()
    .any(|sign| what.contains(sign))
    {
        CheckoutError::MissingObjects(commit.clone())
    } else {
        CheckoutError::Git(what)
    }
}

/// Stop git, which said something revu can't read.
fn stop(mut child: Child, why: &str) -> CheckoutError {
    let _ = child.kill();
    let _ = child.wait();
    CheckoutError::Git(why.into())
}

/// What git printed, for a message: on one line, cut short, and cleaned,
/// as it can quote a path or a ref the PR author named. Empty if nothing.
fn message(stderr: &[u8]) -> String {
    let text = revu_kernel::text::plain(&String::from_utf8_lossy(stderr).replace('\n', " "));
    cut(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The same, saying so when git printed nothing.
fn said(stderr: &[u8]) -> String {
    let text = message(stderr);
    if text.is_empty() {
        "it said nothing.".into()
    } else {
        text
    }
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(MAX_MESSAGE_CHARS) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

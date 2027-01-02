//! The project as of a pull request's head commit, as revu copies it for
//! the agent (step 4e): which entries of the commit's tree are copied,
//! which are left out and why, and the texts that say so.
//!
//! Every path comes from the PR author, who can name a file anything git
//! stores: `..`, `.git`, a name Windows reserves, two names that are one on
//! a disk that ignores case. A path becomes a [`ProjectPath`] only once
//! each of its parts is safe to create on any system revu runs on; the
//! rest are listed, cleaned, never written.

use std::collections::HashMap;
use std::fmt::Write;

use revu_kernel::CommitSha;

use super::checkout::{CheckoutError, EntryKind, Log, Tree, TreeEntry};

/// How much of a project is copied. What doesn't fit is left out and
/// listed; the copy itself goes ahead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyLimits {
    /// Entries of the tree listed, folders counted.
    pub entries: usize,
    /// The largest file copied, in bytes.
    pub file_bytes: u64,
    /// All the files copied together, in bytes.
    pub total_bytes: u64,
    /// Commits of the pull request listed.
    pub commits: usize,
}

impl Default for CopyLimits {
    fn default() -> Self {
        Self {
            entries: 20_000,
            file_bytes: 1024 * 1024,
            total_bytes: 50 * 1000 * 1000,
            // As many as GitHub lists for a pull request.
            commits: 250,
        }
    }
}

/// The longest part of a path, in bytes: what most file systems allow.
pub const MAX_PART_BYTES: usize = 255;

/// A path from a commit's tree that is safe to create under the copy's
/// folder on Linux, macOS and Windows: UTF-8 parts joined by `/`, none of
/// them empty, `.`, `..`, a name for `.git`, a name Windows reserves or
/// changes, or holding a character that hides or that Windows forbids.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProjectPath(String);

impl ProjectPath {
    pub fn parse(bytes: &[u8]) -> Result<Self, PathProblem> {
        let path = std::str::from_utf8(bytes).map_err(|_| PathProblem::NotUtf8)?;
        if path.is_empty() {
            return Err(PathProblem::Climbs);
        }
        for part in path.split('/') {
            check_part(part)?;
        }
        Ok(Self(path.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Its parts, top first.
    pub fn parts(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }
}

/// Why a path isn't copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathProblem {
    /// Its bytes aren't UTF-8.
    NotUtf8,
    /// An empty part, `.` or `..`: it could reach outside the copy.
    Climbs,
    /// A part names `.git` (in any case, with dots or spaces after it, or
    /// as Windows' short name `GIT~1`): writing it could plant git config.
    Git,
    /// A control character, one that hides, or one Windows forbids
    /// (`\ : * ? " < > |`).
    Character,
    /// A part ends with a dot or a space, which Windows drops.
    Trailing,
    /// A part is a device name Windows reserves (`CON`, `NUL`, `COM1`…).
    Reserved,
    /// A part is longer than [`MAX_PART_BYTES`].
    Long,
}

impl PathProblem {
    fn says(self) -> &'static str {
        match self {
            Self::NotUtf8 => "its name isn't UTF-8",
            Self::Climbs => "it has an empty, `.` or `..` part",
            Self::Git => "it names a `.git` folder",
            Self::Character => "it has a hidden or control character, or one Windows forbids",
            Self::Trailing => "a part ends with a dot or a space",
            Self::Reserved => "a part is a name Windows reserves",
            Self::Long => "a part is longer than 255 bytes",
        }
    }
}

fn check_part(part: &str) -> Result<(), PathProblem> {
    if matches!(part, "" | "." | "..") {
        return Err(PathProblem::Climbs);
    }
    if part.len() > MAX_PART_BYTES {
        return Err(PathProblem::Long);
    }
    if part.chars().any(|c| {
        revu_kernel::text::is_hidden(c)
            || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    }) {
        return Err(PathProblem::Character);
    }
    // Windows drops trailing dots and spaces, so `.git.` is `.git`.
    let trimmed = part.trim_end_matches(['.', ' ']);
    if trimmed.eq_ignore_ascii_case(".git") || is_git_short_name(trimmed) {
        return Err(PathProblem::Git);
    }
    if trimmed.len() != part.len() {
        return Err(PathProblem::Trailing);
    }
    if is_reserved(part) {
        return Err(PathProblem::Reserved);
    }
    Ok(())
}

/// `GIT~1`, `git~12`: the short names Windows may give `.git`.
fn is_git_short_name(part: &str) -> bool {
    part.get(..4)
        .is_some_and(|start| start.eq_ignore_ascii_case("git~"))
        && part.len() > 4
        && part[4..].bytes().all(|b| b.is_ascii_digit())
}

/// A device name Windows reserves, with or without an extension: `con`,
/// `NUL.txt`, `com1`, `LPT9.log`, and the superscript forms `COM¹`.
fn is_reserved(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part).trim_end();
    let upper = stem.to_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    ["COM", "LPT"].iter().any(|device| {
        upper.strip_prefix(device).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

/// Why an entry of the tree isn't copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    Path(PathProblem),
    /// Another entry has the same path on a disk that ignores case, or
    /// one is a file where the other needs a folder.
    Clash,
    /// A symbolic link: it points wherever its author likes.
    Link,
    /// Another repository's commit.
    Submodule,
    /// Larger than [`CopyLimits::file_bytes`].
    Large,
    /// Past [`CopyLimits::total_bytes`].
    Total,
    /// Holds a NUL byte near its start, as git judges binary files.
    Binary,
    /// Instructions or settings an agent may load from the folders it
    /// reads: Claude Code's (`CLAUDE.md`, `CLAUDE.local.md`, `.mcp.json`,
    /// anything in a `.claude` folder) and Devin's (`AGENTS.md`,
    /// `AGENTS.local.md`, `AGENT.md`, `.windsurfrules`, anything in a
    /// `.devin`, `.cognition` or `.agents` folder). In the copy they would
    /// be the PR author's instructions to the agent.
    AgentConfig,
}

impl Left {
    fn says(self) -> &'static str {
        match self {
            Self::Path(problem) => problem.says(),
            Self::Clash => {
                "another path is the same where case is ignored, or needs it as a folder"
            }
            Self::Link => "a symbolic link",
            Self::Submodule => "a submodule",
            Self::Large => "larger than the limit for one file",
            Self::Total => "past the limit for all files together",
            Self::Binary => "binary",
            Self::AgentConfig => "instructions or settings for an AI agent",
        }
    }
}

/// An entry left out: its path cleaned for showing (never for writing),
/// and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub path: String,
    pub why: Left,
}

/// The most of a left-out path shown, in characters.
const SHOWN_PATH_CHARS: usize = 200;

impl LeftOut {
    pub fn new(path: &[u8], why: Left) -> Self {
        let shown = revu_kernel::text::plain(&String::from_utf8_lossy(path));
        let path = match shown.char_indices().nth(SHOWN_PATH_CHARS) {
            Some((end, _)) => format!("{}…", &shown[..end]),
            None => shown,
        };
        Self { path, why }
    }
}

/// What's copied of a tree and what's left out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CopyPlan {
    /// The files to read, in the tree's order, under paths safe to write.
    pub files: Vec<(ProjectPath, TreeEntry)>,
    pub left_out: Vec<LeftOut>,
    /// The files' size together, as the tree gives it: up to twice
    /// [`CopyLimits::total_bytes`], as binaries among them don't count.
    pub bytes: u64,
    /// The tree has more entries than were listed.
    pub more: bool,
}

/// Which of `tree`'s entries to copy, within `limits`.
pub fn plan(tree: &Tree, limits: &CopyLimits) -> CopyPlan {
    plan_in_steps(tree, limits).0
}

/// The plan, and the steps it took: names checked and folders looked up. A
/// few for each entry, however deep the tree is, which tests hold it to.
fn plan_in_steps(tree: &Tree, limits: &CopyLimits) -> (CopyPlan, usize) {
    let mut plan = CopyPlan {
        more: tree.more,
        ..CopyPlan::default()
    };
    let mut names = Names::default();
    let mut taken = Taken::default();
    for entry in &tree.entries {
        let mut leave = |why| plan.left_out.push(LeftOut::new(&entry.path, why));
        let path = match names.check(&entry.path) {
            Ok(path) => path,
            Err(why) => {
                leave(why);
                continue;
            }
        };
        match entry.kind {
            EntryKind::Symlink => {
                leave(Left::Link);
                continue;
            }
            EntryKind::Submodule => {
                leave(Left::Submodule);
                continue;
            }
            EntryKind::File | EntryKind::Executable => {}
        }
        if entry.size > limits.file_bytes {
            leave(Left::Large);
            continue;
        }
        // Binaries are found only once read, and don't count: twice the
        // total is read at most, and the total itself is kept to then.
        if plan.bytes + entry.size > limits.total_bytes.saturating_mul(2) {
            leave(Left::Total);
            continue;
        }
        if !taken.claim(&path) {
            leave(Left::Clash);
            continue;
        }
        plan.bytes += entry.size;
        plan.files.push((path, entry.clone()));
    }
    (plan, names.checked + taken.looked_up)
}

/// Checks the names in paths. git lists a folder's entries together, so
/// each folder's name is checked once, not for each file in it.
#[derive(Default)]
struct Names {
    /// The last path, as far as its names passed: whole, or the folders
    /// before the first name that didn't.
    passed: String,
    /// How many names were checked.
    checked: usize,
}

impl Names {
    /// `bytes` as a path to copy, or why it's left out. Its names are
    /// checked from the top, but for the folders known to pass.
    fn check(&mut self, bytes: &[u8]) -> Result<ProjectPath, Left> {
        let path = std::str::from_utf8(bytes).map_err(|_| Left::Path(PathProblem::NotUtf8))?;
        let mut good = shared_folders(&self.passed, path);
        for name in path[good..].split('/') {
            self.checked += 1;
            if let Err(why) = check_name(name) {
                path[..good].clone_into(&mut self.passed);
                return Err(why);
            }
            good += name.len() + 1;
        }
        path.clone_into(&mut self.passed);
        Ok(ProjectPath(path.to_owned()))
    }
}

/// A name in a path to copy: safe to create, and not one an agent loads.
fn check_name(name: &str) -> Result<(), Left> {
    check_part(name).map_err(Left::Path)?;
    if is_agent_config(name) {
        return Err(Left::AgentConfig);
    }
    Ok(())
}

/// How many bytes of `path` are folders that `before` is in too.
fn shared_folders(before: &str, path: &str) -> usize {
    let same = before.bytes().zip(path.bytes()).take_while(|(a, b)| a == b);
    path.as_bytes()[..same.count()]
        .iter()
        .rposition(|b| *b == b'/')
        .map_or(0, |slash| slash + 1)
}

/// Whether an agent may load what has this name, or is in a folder with
/// it, as instructions or settings, in any case: Claude Code's, then
/// Devin's. Its folders come first, as no setting turns them off. One of
/// them its docs leave out: from `.cognition` it takes skills and subagents
/// whatever else is there, and runs its commands if there's no `.devin`.
/// The files are its standard rules. What it takes from other tools'
/// folders, its adapter turns off.
fn is_agent_config(name: &str) -> bool {
    [
        ".claude",
        "claude.md",
        "claude.local.md",
        ".mcp.json",
        ".devin",
        ".cognition",
        ".agents",
        "agents.md",
        "agents.local.md",
        "agent.md",
        ".windsurfrules",
    ]
    .contains(&fold(name).as_str())
}

/// `text` as a disk that ignores case may see it: `ſ` is `s`, `ß` and `ẞ`
/// are `ss`, `K` (Kelvin) is `k`. Lower, upper, then lower case again does
/// what full case folding does for these (lower first, or `ẞ` stays). Two names in two Unicode forms (`é` as one
/// character or two) aren't matched here: the disk itself refuses the
/// second, when each file is created only if it isn't there.
fn fold(text: &str) -> String {
    text.to_lowercase().to_uppercase().to_lowercase()
}

/// The paths taken so far, as a disk that ignores case sees them.
#[derive(Default)]
struct Taken {
    /// Each path, and whether it's a file, not a folder. Whole paths, yet
    /// bounded: folders count against the tree's limit, and no path is over
    /// `MAX_PATH_BYTES`. By default that's 20,000 of 4 KiB, 80 MB, or 240
    /// in letters that fold to three times their bytes.
    paths: HashMap<String, bool>,
    /// How many folders were looked up.
    looked_up: usize,
}

impl Taken {
    /// Take `path` for a file, and its parents for folders. `false` if one
    /// is taken the other way, or the file's path is taken at all.
    fn claim(&mut self, path: &ProjectPath) -> bool {
        let folded = fold(path.as_str());
        if self.paths.contains_key(&folded) {
            return false;
        }
        // Its folders, nearest first, up to the first one already taken:
        // those above that one were checked when it was taken.
        let mut new = Vec::new();
        let mut under_a_file = false;
        let mut end = folded.len();
        while let Some(slash) = folded[..end].rfind('/') {
            self.looked_up += 1;
            if let Some(&is_file) = self.paths.get(&folded[..slash]) {
                under_a_file = is_file;
                break;
            }
            new.push(slash);
            end = slash;
        }
        // Folders under a file can't be made any more than it can be one:
        // taken as files, they stop the next path in them at once.
        for slash in new {
            self.paths.insert(folded[..slash].to_owned(), under_a_file);
        }
        if !under_a_file {
            self.paths.insert(folded, true);
        }
        !under_a_file
    }
}

/// A file of the copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFile {
    pub path: ProjectPath,
    /// The PR author's, as the commit holds them.
    pub contents: Vec<u8>,
    pub executable: bool,
}

/// The project as of a pull request's head commit, ready to write: its
/// files, the manifest that says what was left out, and the pull
/// request's commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectCopy {
    pub head: CommitSha,
    pub files: Vec<ProjectFile>,
    /// How many files the manifest lists as left out.
    pub left_out: usize,
    /// The tree had more entries than revu lists: some weren't looked at.
    pub more: bool,
    pub manifest: String,
    pub commits: String,
}

/// Whether contents look binary, as git judges them: a NUL byte in the
/// first 8,000.
pub fn is_binary(contents: &[u8]) -> bool {
    contents.iter().take(8000).any(|&b| b == 0)
}

/// The most left-out entries named in the manifest; the rest are counted.
pub const MAX_LISTED_LEFT_OUT: usize = 500;

/// The manifest: what the copy holds, of which commit, and what was left
/// out and why. The paths are the PR author's, cleaned.
pub fn manifest(
    head: &CommitSha,
    copied: usize,
    bytes: u64,
    plan_more: bool,
    left_out: &[LeftOut],
) -> String {
    let mut text = format!(
        "The project as of commit {head}: {copied} file{} copied, {}.\n",
        if copied == 1 { "" } else { "s" },
        size(bytes)
    );
    if plan_more {
        text.push_str(
            "The tree has more entries than revu lists, so some files weren't looked at.\n",
        );
    }
    if left_out.is_empty() {
        text.push_str("Nothing was left out.\n");
        return text;
    }
    let _ = writeln!(text, "\nLeft out ({}):", left_out.len());
    for left in left_out.iter().take(MAX_LISTED_LEFT_OUT) {
        let _ = writeln!(text, "- {}: {}", left.path, left.why.says());
    }
    if left_out.len() > MAX_LISTED_LEFT_OUT {
        let _ = writeln!(text, "- and {} more", left_out.len() - MAX_LISTED_LEFT_OUT);
    }
    text
}

/// `bytes`, short: `512 bytes`, `3.4 KB`, `12.0 MB`.
fn size(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} byte{}", if bytes == 1 { "" } else { "s" }),
        1000..1_000_000 => format!("{:.1} KB", bytes as f64 / 1000.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

/// The pull request's commits as a text for the agent, newest first, or
/// why they aren't there. Names and messages are the PR author's, cleaned
/// line by line.
pub fn commits(log: &Result<Log, CheckoutError>, base: Option<&CommitSha>) -> String {
    let Some(base) = base else {
        return "The pull request's commits aren't listed: GitHub didn't give its base commit.\n"
            .to_owned();
    };
    let log = match log {
        Ok(log) => log,
        Err(CheckoutError::MissingCommit(missing)) if missing == base => {
            return format!(
                "The pull request's commits aren't listed: the clone doesn't have the base \
                 branch's commit {base}, as when the base branch moved since the clone last \
                 fetched it, or in a shallow clone. Fetching that commit from the \
                 repository's remote (`git fetch <remote> {base}`) adds it.\n"
            );
        }
        Err(e) => return format!("The pull request's commits aren't listed: {e}\n"),
    };
    let mut text = String::new();
    if log.incomplete {
        text.push_str(
            "The clone is shallow, so this list may stop short of the first commit, or hold \
             commits that aren't the pull request's.\n\n",
        );
    }
    if log.commits.is_empty() {
        text.push_str("No commits are listed.\n");
    }
    for commit in &log.commits {
        let _ = writeln!(text, "commit {}", commit.sha);
        let _ = writeln!(text, "Author: {}", revu_kernel::text::plain(&commit.author));
        let _ = writeln!(text, "Date:   {}", revu_kernel::text::plain(&commit.date));
        text.push('\n');
        for line in commit.message.lines() {
            let _ = writeln!(text, "    {}", revu_kernel::text::plain(line));
        }
        if commit.cut {
            text.push_str("    (cut: longer than revu reads)\n");
        }
        text.push('\n');
    }
    if log.more {
        text.push_str("There may be more commits than are listed.\n");
    }
    text
}

#[cfg(test)]
mod tests;

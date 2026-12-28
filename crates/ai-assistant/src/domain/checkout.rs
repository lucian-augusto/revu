//! A commit's files and history, as the reviewer's local clone has them
//! (step 4e). Everything here comes from the pull request's commits, so
//! it's the PR author's: paths, file contents, names and messages alike.
//! Nothing is checked or cleaned here; whoever writes it anywhere must.

use revu_kernel::CommitSha;
use thiserror::Error;

/// The id of an object in a git repository: hex, as git prints it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObjectId(String);

impl ObjectId {
    /// A full id: 40 hex digits (SHA-1) or 64 (SHA-256).
    pub fn new(hex: &str) -> Option<Self> {
        (matches!(hex.len(), 40 | 64) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| Self(hex.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What an entry of a commit's tree is. Only files have contents to read:
/// a link points anywhere its author likes, and a submodule is another
/// repository's commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    /// A file with the executable bit.
    Executable,
    Symlink,
    Submodule,
}

/// The longest path read from a tree, in bytes: as long as Linux allows,
/// and far past any real project's. git stores paths of any length and
/// nests folders thousands deep, so without it a few megabytes of objects
/// list as gigabytes of paths.
pub const MAX_PATH_BYTES: usize = 4096;
// [`CheckoutError::PathTooLong`]'s message says it in words.
const _: () = assert!(MAX_PATH_BYTES == 4096);

/// One entry of a commit's tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    /// The path as git stores it: bytes, not always UTF-8, unchecked.
    /// The PR author picks it, so it must never become a file name before
    /// it is checked.
    pub path: Vec<u8>,
    pub kind: EntryKind,
    /// The contents' size in bytes; 0 for a submodule.
    pub size: u64,
    pub id: ObjectId,
}

/// A commit's tree, as far as it was listed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tree {
    /// Its files, links and submodules; folders are only counted.
    pub entries: Vec<TreeEntry>,
    /// The tree holds more than was asked for, folders counted.
    pub more: bool,
}

/// The largest commit read, in bytes: its header and message together.
/// A real one is a few kilobytes. git loads a commit whole to read any of
/// it, so a huge one costs memory in git even when revu keeps a little.
pub const MAX_COMMIT_BYTES: u64 = 1024 * 1024;
// [`CheckoutError::CommitTooLarge`]'s message says it in words.
const _: () = assert!(MAX_COMMIT_BYTES == 1024 * 1024);

/// The most kept of a commit's author name, in bytes.
pub const MAX_NAME_BYTES: usize = 256;

/// The most kept of a commit's message, in bytes: far past any real one.
/// git stores messages of any size, and a few hundred kilobytes of objects
/// can hold a gigabyte of them.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// One commit of a pull request, as `git log` gives it. The name and the
/// message are the PR author's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    pub sha: CommitSha,
    /// At most [`MAX_NAME_BYTES`].
    pub author: String,
    /// When it was written, as the commit says (ISO 8601).
    pub date: String,
    /// At most [`MAX_MESSAGE_BYTES`].
    pub message: String,
    /// The name or the message was longer, and only its start was kept.
    /// The log stops at such a commit; when the name was cut, the date and
    /// the message weren't read, and are empty.
    pub cut: bool,
}

/// A pull request's commits, from [`CommitInfo`]s `git log` gave.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Log {
    /// Newest first.
    pub commits: Vec<CommitInfo>,
    /// There are more commits than were listed, or may be: more than were
    /// asked for, or the log stopped at a commit whose name or message was
    /// cut, since reading on would mean reading the rest of it.
    pub more: bool,
    /// The clone is shallow: its history stops where it was cut. The log
    /// may then stop short of the pull request's first commit or, when the
    /// base's history was cut before the two met, list commits that aren't
    /// the pull request's.
    pub incomplete: bool,
}

/// Why the checkout couldn't be read. revu never fetches: what the clone
/// lacks, the reviewer fetches.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CheckoutError {
    #[error("{0} isn't in a git repository.")]
    NotARepository(String),
    #[error("{0} doesn't exist, or isn't a folder.")]
    MissingFolder(String),
    /// The clone doesn't have the commit.
    #[error("The checkout doesn't have commit {}.", .0.short())]
    MissingCommit(CommitSha),
    /// The commit is there, but git can't read some of its folders or
    /// files: most often a partial clone, which git would fill from the
    /// network; else a damaged one.
    #[error(
        "The checkout lacks some of commit {}'s files (usually a partial clone), and revu doesn't fetch them.",
        .0.short()
    )]
    MissingObjects(CommitSha),
    /// A path in the commit is longer than [`MAX_PATH_BYTES`]. The path
    /// itself stays out of the message: its author picked it.
    #[error(
        "A path in commit {} is longer than 4,096 bytes, so revu doesn't read its files.",
        .0.short()
    )]
    PathTooLong(CommitSha),
    /// The pull request's head or base commit is larger than
    /// [`MAX_COMMIT_BYTES`]: a message that size is made to cost memory.
    #[error(
        "Commit {} is larger than 1 MiB (its message, most likely), so revu doesn't read it.",
        .0.short()
    )]
    CommitTooLarge(CommitSha),
    /// git couldn't be started.
    #[error("git couldn't be run: {0}")]
    Run(String),
    /// git ran and failed, or said something revu didn't expect.
    #[error("git failed: {0}")]
    Git(String),
}

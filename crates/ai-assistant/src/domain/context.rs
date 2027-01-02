//! The pull request as the agent sees it. The app maps its own pull
//! request into this (an anti-corruption layer), so this feature never
//! depends on another.

use revu_kernel::{CommitSha, PullRequestRef};

/// What the agent is told about a pull request. Every text field is
/// written by other people, as it came from GitHub: the prompt policy
/// cleans it, not the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewContext {
    pub id: PullRequestRef,
    pub title: String,
    pub author: String,
    pub base_branch: String,
    pub head_branch: String,
    pub head: CommitSha,
    /// The base branch's commit: where the pull request's commits are
    /// listed from. `None` when GitHub didn't give it.
    pub base: Option<CommitSha>,
    pub description: String,
    pub files: Vec<ContextFile>,
    /// What people said about it.
    pub discussion: Discussion,
    /// Lists revu doesn't have all of: GitHub cut them, or some items
    /// couldn't be read. The agent is told, so it doesn't take a partial
    /// list for the whole.
    pub missing: Vec<Missing>,
}

/// Reviews, the conversation and the inline threads, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Discussion {
    pub reviews: Vec<Remark>,
    pub comments: Vec<Remark>,
    pub threads: Vec<Thread>,
}

impl Discussion {
    pub fn is_empty(&self) -> bool {
        self.reviews.is_empty() && self.comments.is_empty() && self.threads.is_empty()
    }
}

/// One review or comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remark {
    pub author: String,
    /// The author's relation to the repository, in words: "member",
    /// "first-time contributor"…; GitHub counts approvals only from those
    /// who may write to it.
    pub role: String,
    /// A review's verdict, in words: "approved", "requested changes",
    /// "commented", "dismissed"; `None` for a comment.
    pub verdict: Option<String>,
    /// When, in words, such as "2026-12-24 10:00 UTC".
    pub when: String,
    pub body: String,
}

/// An inline thread: its comments, first one first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub path: String,
    /// The line it is on; `None` when it is on none: outdated, or about the
    /// whole file.
    pub line: Option<ThreadLine>,
    pub comments: Vec<Remark>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadLine {
    pub line: u32,
    /// On the old version of the file (a removed line), not the new one.
    pub old: bool,
}

/// A list revu doesn't have all of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    Files,
    Reviews,
    Conversation,
    InlineComments,
}

/// One changed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextFile {
    pub path: String,
    /// The path before a rename.
    pub previous_path: Option<String>,
    /// How it changed, in words: "modified", "added", "renamed"…
    pub status: String,
    pub additions: u64,
    pub deletions: u64,
    /// The unified diff, without the `diff --git` header, each line after
    /// its number: in the new version of the file, or in the old one for a
    /// removed line. `None` when there is none to read: GitHub gave none (a
    /// binary file, or one too large), or revu didn't load or couldn't read
    /// it.
    pub patch: Option<String>,
}

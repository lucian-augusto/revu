use std::ops::ControlFlow;

use revu_kernel::CommitSha;

use crate::domain::{CheckoutError, Log, Tree, TreeEntry};

/// The reviewer's local clone of a pull request's repository, read
/// offline: nothing missing is fetched (#19). It reads commits, never the
/// working tree, so nothing uncommitted is ever read. Every call blocks
/// while git runs: call it off the async runtime.
pub trait Checkout: Send + Sync {
    /// Where the clone is, as the reviewer named it: to tell them where a
    /// copy came from.
    fn location(&self) -> String;

    /// Whether the clone has `commit`.
    fn has_commit(&self, commit: &CommitSha) -> Result<bool, CheckoutError>;

    /// The files, links and submodules of `commit`, every folder down.
    /// Folders are counted, not listed: at most `max` of all of them.
    fn tree(&self, commit: &CommitSha, max: usize) -> Result<Tree, CheckoutError>;

    /// The contents of `entries` (from [`Self::tree`] of `commit`), one at
    /// a time and in order, as `each` wants them: it may stop early. Only
    /// files have contents: a link or a submodule is an error.
    fn read(
        &self,
        commit: &CommitSha,
        entries: &[TreeEntry],
        each: &mut dyn FnMut(&TreeEntry, Vec<u8>) -> ControlFlow<()>,
    ) -> Result<(), CheckoutError>;

    /// The commits `head` has and `base` doesn't, newest first, at most
    /// `max` of them.
    fn log(&self, base: &CommitSha, head: &CommitSha, max: usize) -> Result<Log, CheckoutError>;
}

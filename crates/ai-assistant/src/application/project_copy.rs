//! Copying the project as of a pull request's head commit, through the
//! [`Checkout`] port (step 4e): what the plan allows is read, binaries are
//! left out, and the log is listed. Nothing is written here.

use std::ops::ControlFlow;

use revu_kernel::CommitSha;

use crate::domain::{
    CheckoutError, CopyLimits, EntryKind, Left, LeftOut, Log, ProjectCopy, ProjectFile, TreeEntry,
    commits, is_binary, manifest, plan,
};
use crate::port::outbound::Checkout;

/// The project at `head`, within `limits`, and the commits since `base`.
/// Blocking: it runs git. An error means no copy at all (the head commit
/// is missing, too large, or unreadable); what merely doesn't fit is left
/// out and listed, and a log that can't be listed says why in its place.
pub fn copy_project(
    checkout: &dyn Checkout,
    base: Option<&CommitSha>,
    head: &CommitSha,
    limits: &CopyLimits,
) -> Result<ProjectCopy, CheckoutError> {
    let tree = checkout.tree(head, limits.entries)?;
    let plan = plan(&tree, limits);
    let entries: Vec<TreeEntry> = plan.files.iter().map(|(_, entry)| entry.clone()).collect();
    let mut left_out = plan.left_out;
    let mut files = Vec::with_capacity(entries.len());
    let mut bytes = 0;
    let mut paths = plan.files.into_iter().map(|(path, _)| path);
    checkout.read(head, &entries, &mut |entry, contents| {
        // Answers come in the order asked, one each.
        let path = paths.next().expect("one path per entry");
        if is_binary(&contents) {
            left_out.push(LeftOut::new(&entry.path, Left::Binary));
        } else if bytes + contents.len() as u64 > limits.total_bytes {
            left_out.push(LeftOut::new(&entry.path, Left::Total));
        } else {
            bytes += contents.len() as u64;
            files.push(ProjectFile {
                path,
                contents,
                executable: entry.kind == EntryKind::Executable,
            });
        }
        ControlFlow::Continue(())
    })?;
    // Without a base there is no range: `commits` says so.
    let log = match base {
        Some(base) => checkout.log(base, head, limits.commits),
        None => Ok(Log::default()),
    };
    Ok(ProjectCopy {
        head: head.clone(),
        left_out: left_out.len(),
        more: plan.more,
        manifest: manifest(head, files.len(), bytes, plan.more, &left_out),
        commits: commits(&log, base),
        files,
    })
}

#[cfg(test)]
mod tests;

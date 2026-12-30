use std::sync::Arc;

use revu_kernel::RepoName;

use super::Checkout;

/// The reviewer's local clones, by repository: where the project is
/// copied from (step 4e). A repository without one is reviewed from its
/// diff alone.
pub trait Checkouts: Send + Sync {
    /// The clone of `repo`, if the reviewer named one.
    fn for_repo(&self, repo: &RepoName) -> Option<Arc<dyn Checkout>>;
}

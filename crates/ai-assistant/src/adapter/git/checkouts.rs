//! The reviewer's clones by repository, as their config names them.

use std::path::PathBuf;
use std::sync::Arc;

use revu_kernel::RepoName;

use super::GitCheckout;
use crate::port::outbound::{Checkout, Checkouts};

/// Each repository's clone, read with the `git` on `PATH`.
#[derive(Debug, Clone, Default)]
pub struct GitCheckouts {
    clones: Vec<(RepoName, PathBuf)>,
}

impl GitCheckouts {
    pub fn new(clones: impl IntoIterator<Item = (RepoName, PathBuf)>) -> Self {
        Self {
            clones: clones.into_iter().collect(),
        }
    }
}

impl Checkouts for GitCheckouts {
    /// Names are matched without regard to case, as GitHub matches them:
    /// `Acme/API` is `acme/api`.
    fn for_repo(&self, repo: &RepoName) -> Option<Arc<dyn Checkout>> {
        let (_, dir) = self.clones.iter().find(|(name, _)| {
            name.owner().eq_ignore_ascii_case(repo.owner())
                && name.name().eq_ignore_ascii_case(repo.name())
        })?;
        Some(Arc::new(GitCheckout::new(dir.clone())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(name: &str) -> RepoName {
        name.parse().unwrap()
    }

    #[test]
    fn a_repo_finds_its_clone_in_any_case() {
        let clones = GitCheckouts::new([
            (repo("Acme/API"), PathBuf::from("/code/api")),
            (repo("acme/web"), PathBuf::from("/code/web")),
        ]);
        let found = |name| clones.for_repo(&repo(name)).map(|c| c.location());
        let api = PathBuf::from("/code/api").display().to_string();
        assert_eq!(found("acme/api"), Some(api.clone()));
        assert_eq!(found("ACME/Api"), Some(api));
        assert_eq!(found("acme/apis"), None);
        assert_eq!(found("other/api"), None);
        assert!(
            GitCheckouts::default()
                .for_repo(&repo("acme/api"))
                .is_none()
        );
    }
}

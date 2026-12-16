//! Shared kernel.
//!
//! The *only* code shared between feature modules. It holds small, stable value
//! objects that identify things (a repository, a pull request, a line in a diff).
//! Keep it tiny: anything with behaviour belongs to a feature's `domain`.

use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KernelError {
    #[error("invalid repository name `{0}` (expected `owner/name`)")]
    InvalidRepoName(String),
}

/// `owner/name` of a hosted repository.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepoName {
    owner: String,
    name: String,
}

impl RepoName {
    pub fn new(owner: impl Into<String>, name: impl Into<String>) -> Result<Self, KernelError> {
        let (owner, name) = (owner.into(), name.into());
        let valid = |s: &str| !s.is_empty() && !s.contains('/') && !s.contains(char::is_whitespace);
        if valid(&owner) && valid(&name) {
            Ok(Self { owner, name })
        } else {
            Err(KernelError::InvalidRepoName(format!("{owner}/{name}")))
        }
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl FromStr for RepoName {
    type Err = KernelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (owner, name) = s
            .trim()
            .split_once('/')
            .ok_or_else(|| KernelError::InvalidRepoName(s.to_owned()))?;
        Self::new(owner, name)
    }
}

impl fmt::Display for RepoName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// Identity of a pull request: repository + number.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PullRequestRef {
    pub repo: RepoName,
    pub number: u64,
}

impl PullRequestRef {
    pub fn new(repo: RepoName, number: u64) -> Self {
        Self { repo, number }
    }
}

impl fmt::Display for PullRequestRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.repo, self.number)
    }
}

/// A git commit hash.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CommitSha(String);

impl CommitSha {
    pub fn new(sha: impl Into<String>) -> Self {
        Self(sha.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn short(&self) -> &str {
        self.0.get(..7).unwrap_or(&self.0)
    }
}

impl fmt::Display for CommitSha {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which side of a diff a line belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiffSide {
    /// The base (old) version: removed lines.
    Left,
    /// The head (new) version: added and context lines.
    Right,
}

/// A position in a pull request's diff that a review comment can be attached to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LineAnchor {
    pub path: String,
    pub line: u32,
    pub side: DiffSide,
}

impl fmt::Display for LineAnchor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.side {
            DiffSide::Right => write!(f, "{}:{}", self.path, self.line),
            DiffSide::Left => write!(f, "{}:{} (old)", self.path, self.line),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_repo_names() {
        let repo: RepoName = "rust-lang/rust".parse().unwrap();
        assert_eq!(repo.owner(), "rust-lang");
        assert_eq!(repo.name(), "rust");
        assert_eq!(repo.to_string(), "rust-lang/rust");
    }

    #[test]
    fn rejects_malformed_repo_names() {
        for bad in ["", "rust", "/rust", "rust-lang/", "a/b/c", "a b/c"] {
            assert!(
                bad.parse::<RepoName>().is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn formats_pull_request_refs_and_shas() {
        let pr = PullRequestRef::new("o/r".parse().unwrap(), 42);
        assert_eq!(pr.to_string(), "o/r#42");
        assert_eq!(CommitSha::new("0123456789abcdef").short(), "0123456");
        assert_eq!(CommitSha::new("abc").short(), "abc");
    }
}

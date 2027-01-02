//! Shared kernel.
//!
//! The *only* code shared between feature modules. It holds small, stable value
//! objects that identify things (a repository, a pull request, a line in a diff),
//! and [`text::plain`], the filter for untrusted text that every crate must share.
//! Keep it tiny: anything else with behaviour belongs to a feature's `domain`.

pub mod text;

use std::fmt;
use std::str::FromStr;

/// Errors that hold rejected input hold only an excerpt of it, made safe to
/// show or log: its first 64 characters, quoted and escaped (no raw control
/// characters).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KernelError {
    /// Holds an excerpt of the rejected input.
    #[error("invalid repository name {0} (expected owner/name)")]
    InvalidRepoName(String),
    /// Holds an excerpt of the rejected input.
    #[error("invalid organization name {0} (letters, digits and single hyphens, at most 39)")]
    InvalidOrgName(String),
    /// Holds an excerpt of the rejected input.
    #[error("invalid pull request {0} (expected owner/name#number)")]
    InvalidPullRequestRef(String),
    #[error("pull request numbers start at 1")]
    InvalidPullRequestNumber,
    /// Holds an excerpt of the rejected input.
    #[error("invalid commit hash {0}")]
    InvalidCommitSha(String),
    /// Holds an excerpt of the rejected link, then the expected host.
    #[error("refusing link {0}: only https links to {1} are allowed")]
    UntrustedUrl(String, String),
}

/// Rejected input, made safe to show or log: cut to 64 characters, then
/// quoted and escaped with `{:?}` (no raw control characters). Escaping can
/// make it longer (`\u{10ffff}` is 10 characters), so the result stays under
/// about 650 characters.
fn excerpt(input: &str) -> String {
    const MAX_CHARS: usize = 64;
    let mut chars = input.chars();
    let head: String = chars.by_ref().take(MAX_CHARS).collect();
    match chars.next() {
        Some(_) => format!("{head:?}…"),
        None => format!("{head:?}"),
    }
}

/// GitHub's limit for repository names; account names are shorter.
const MAX_NAME_LEN: usize = 100;

/// A safe owner or repository name. These values end up in REST paths, so
/// only GitHub's own alphabet is accepted: no `/`, `%`, `?`, `#`, spaces or
/// dot segments that could change which URL is requested.
fn is_valid_segment(s: &str) -> bool {
    (1..=MAX_NAME_LEN).contains(&s.len())
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `owner/name` of a hosted repository. Equal, hashed and ordered without
/// regard to ASCII case, as GitHub's names are (they're ASCII, checked
/// here): `Acme/API` is `acme/api`. Shown as written.
#[derive(Debug, Clone)]
pub struct RepoName {
    owner: String,
    name: String,
}

/// A name's bytes as compared: without regard to case.
fn folded(text: &str) -> impl Iterator<Item = u8> + '_ {
    text.bytes().map(|b| b.to_ascii_lowercase())
}

impl PartialEq for RepoName {
    fn eq(&self, other: &Self) -> bool {
        self.owner.eq_ignore_ascii_case(&other.owner) && self.name.eq_ignore_ascii_case(&other.name)
    }
}

impl Eq for RepoName {}

impl std::hash::Hash for RepoName {
    /// As [`PartialEq`] compares: two spellings of a name hash alike.
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // `/` is in neither part, so it keeps where the owner ends.
        for b in folded(&self.owner).chain(*b"/").chain(folded(&self.name)) {
            state.write_u8(b);
        }
        // Where the name ends, as `str` marks it: so `(a/b, "cx")` and
        // `(a/bc, "x")` don't hash alike. No name has this byte.
        state.write_u8(0xff);
    }
}

impl Ord for RepoName {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        folded(&self.owner)
            .cmp(folded(&other.owner))
            .then_with(|| folded(&self.name).cmp(folded(&other.name)))
    }
}

impl PartialOrd for RepoName {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl RepoName {
    pub fn new(owner: impl Into<String>, name: impl Into<String>) -> Result<Self, KernelError> {
        let (owner, name) = (owner.into(), name.into());
        if is_valid_segment(&owner) && is_valid_segment(&name) {
            Ok(Self { owner, name })
        } else {
            Err(KernelError::InvalidRepoName(excerpt(&format!(
                "{owner}/{name}"
            ))))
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
            .split_once('/')
            .ok_or_else(|| KernelError::InvalidRepoName(excerpt(s)))?;
        Self::new(owner, name)
    }
}

impl fmt::Display for RepoName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// The login of an organization on the code host. It ends up in search
/// queries (`org:<name>`) and request paths, so only GitHub's alphabet for
/// logins is accepted: letters, digits and single hyphens, not at either
/// end, at most 39 characters. Nothing that could add a qualifier, such as
/// a space or a `:`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OrgName(String);

/// GitHub's limit for account names.
const MAX_LOGIN_LEN: usize = 39;

impl FromStr for OrgName {
    type Err = KernelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let valid = (1..=MAX_LOGIN_LEN).contains(&s.len())
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !s.starts_with('-')
            && !s.ends_with('-')
            && !s.contains("--");
        if valid {
            Ok(Self(s.to_owned()))
        } else {
            Err(KernelError::InvalidOrgName(excerpt(s)))
        }
    }
}

impl OrgName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OrgName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Identity of a pull request: repository + number (never 0).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PullRequestRef {
    repo: RepoName,
    number: u64,
}

impl PullRequestRef {
    pub fn new(repo: RepoName, number: u64) -> Result<Self, KernelError> {
        if number == 0 {
            return Err(KernelError::InvalidPullRequestNumber);
        }
        Ok(Self { repo, number })
    }

    pub fn repo(&self) -> &RepoName {
        &self.repo
    }

    pub fn number(&self) -> u64 {
        self.number
    }
}

/// `owner/name#number`, as [`fmt::Display`] writes it.
impl FromStr for PullRequestRef {
    type Err = KernelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || KernelError::InvalidPullRequestRef(excerpt(s));
        let (repo, number) = s.split_once('#').ok_or_else(invalid)?;
        // `u64` would also take a leading `+`.
        if !number.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        Self::new(repo.parse()?, number.parse().map_err(|_| invalid())?)
    }
}

impl fmt::Display for PullRequestRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.repo, self.number)
    }
}

/// A web link that is safe to hand to the browser: `https`, on the expected
/// host, with no credentials or custom port. Links come from GitHub data
/// that other people write, so they are checked once, where they enter.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WebUrl(url::Url);

impl WebUrl {
    /// Accept `text` only if it is an https link to `host` (e.g. `github.com`).
    pub fn parse(text: &str, host: &str) -> Result<Self, KernelError> {
        let refuse = || KernelError::UntrustedUrl(excerpt(text), host.to_owned());
        let url = url::Url::parse(text).map_err(|_| refuse())?;
        let trusted = url.scheme() == "https"
            && url.host_str().is_some_and(|h| h.eq_ignore_ascii_case(host))
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none();
        if trusted {
            Ok(Self(url))
        } else {
            Err(refuse())
        }
    }

    /// The pull request's page on `host`, built from its validated id, so
    /// nothing in the link comes from the server.
    pub fn pull_request(host: &str, id: &PullRequestRef) -> Result<Self, KernelError> {
        Self::parse(
            &format!("https://{host}/{}/pull/{}", id.repo(), id.number()),
            host,
        )
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for WebUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A git commit hash (hex; abbreviated or full SHA-1/SHA-256).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CommitSha(String);

impl CommitSha {
    pub fn new(sha: impl Into<String>) -> Result<Self, KernelError> {
        let sha = sha.into();
        if (7..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(Self(sha))
        } else {
            Err(KernelError::InvalidCommitSha(excerpt(&sha)))
        }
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

    fn hash_of(value: &impl std::hash::Hash) -> u64 {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        BuildHasherDefault::<DefaultHasher>::default().hash_one(value)
    }

    #[test]
    fn names_are_one_whatever_their_case_as_on_github() {
        let typed: PullRequestRef = "Acme/API#7".parse().unwrap();
        let listed: PullRequestRef = "acme/api#7".parse().unwrap();
        assert_eq!(typed, listed);
        assert_eq!(hash_of(&typed), hash_of(&listed));
        assert_eq!(typed.cmp(&listed), std::cmp::Ordering::Equal);
        assert_eq!(typed.repo(), listed.repo());
        assert_eq!(hash_of(typed.repo()), hash_of(listed.repo()));
        // Shown as written.
        assert_eq!(typed.to_string(), "Acme/API#7");
        assert_eq!(typed.repo().owner(), "Acme");
    }

    #[test]
    fn other_names_and_numbers_still_differ() {
        let one: PullRequestRef = "acme/api#7".parse().unwrap();
        for other in ["acme/api#8", "acme/apis#7", "acme-x/api#7", "ACME/web#7"] {
            let other: PullRequestRef = other.parse().unwrap();
            assert_ne!(one, other, "{other}");
            assert_ne!(one.cmp(&other), std::cmp::Ordering::Equal, "{other}");
        }
        // Where the owner ends counts: "ab/c" isn't "a/bc".
        let ab: RepoName = "ab/c".parse().unwrap();
        let a: RepoName = "a/bc".parse().unwrap();
        assert_ne!(ab, a);
        // Nor do they hash alike, which would put them in one bucket.
        assert_ne!(hash_of(&ab), hash_of(&a));
        // Nor with what follows them in a key, such as a check's name.
        let (b, bc): (RepoName, RepoName) = ("a/b".parse().unwrap(), "a/bc".parse().unwrap());
        assert_ne!(hash_of(&(b, "cx")), hash_of(&(bc, "x")));
    }

    #[test]
    fn names_sort_without_regard_to_case() {
        let mut names: Vec<RepoName> = ["acme/web", "Acme/api", "beta/x", "ACME/cli"]
            .iter()
            .map(|n| n.parse().unwrap())
            .collect();
        names.sort();
        let sorted: Vec<String> = names.iter().map(ToString::to_string).collect();
        assert_eq!(sorted, ["Acme/api", "ACME/cli", "acme/web", "beta/x"]);
    }

    #[test]
    fn parses_repo_names() {
        let repo: RepoName = "rust-lang/rust".parse().unwrap();
        assert_eq!(repo.owner(), "rust-lang");
        assert_eq!(repo.name(), "rust");
        assert_eq!(repo.to_string(), "rust-lang/rust");
    }

    #[test]
    fn org_names_take_githubs_login_alphabet_only() {
        for good in ["acme", "Acme-Platform", "a1", "x", &"a".repeat(39)] {
            assert_eq!(good.parse::<OrgName>().unwrap().as_str(), good);
        }
        for bad in [
            "",
            "-acme",
            "acme-",
            "ac--me",
            "acme corp",
            "acme is:closed",
            "acme:x",
            "a.b",
            "a_b",
            "a/b",
            "acmé",
            "acme\n",
            &"a".repeat(40),
        ] {
            assert!(
                bad.parse::<OrgName>().is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn accepts_githubs_alphabet() {
        for good in ["o/r", "my-org/my_repo.rs", "A1/.github", "x/..x", "o/r..."] {
            assert!(
                good.parse::<RepoName>().is_ok(),
                "{good:?} should be accepted"
            );
        }
    }

    #[test]
    fn rejects_names_that_could_change_the_url() {
        let long = format!("o/{}", "r".repeat(MAX_NAME_LEN + 1));
        for bad in [
            "",
            "rust",
            "/rust",
            "rust-lang/",
            "a/b/c",
            "a b/c",
            " o/r",
            "o/r\n",
            "./r",
            "../r",
            "o/..",
            "o/.",
            "o/r%2F..",
            "o/r?x=1",
            "o/r#1",
            "o\\x/r",
            "o/ré",
            long.as_str(),
        ] {
            assert!(
                bad.parse::<RepoName>().is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn web_urls_must_be_https_links_to_the_expected_host() {
        let ok = WebUrl::parse("https://github.com/o/r/pull/1", "github.com").unwrap();
        assert_eq!(ok.as_str(), "https://github.com/o/r/pull/1");
        assert!(WebUrl::parse("https://GitHub.com/o/r", "github.com").is_ok());
        for bad in [
            "http://github.com/o/r",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "vscode://file/etc/passwd",
            "https://evil.example/github.com",
            "https://github.com.evil.example/o/r",
            "https://github.com@evil.example/o/r",
            "https://user:pass@github.com/o/r",
            "https://github.com:8443/o/r",
            "github.com/o/r",
            "",
        ] {
            assert!(
                WebUrl::parse(bad, "github.com").is_err(),
                "{bad:?} should be refused"
            );
        }
    }

    #[test]
    fn pull_request_links_are_built_from_the_id() {
        let id = PullRequestRef::new("o/r".parse().unwrap(), 42).unwrap();
        let url = WebUrl::pull_request("github.com", &id).unwrap();
        assert_eq!(url.as_str(), "https://github.com/o/r/pull/42");
        assert!(WebUrl::pull_request("evil.example/x", &id).is_err());
    }

    #[test]
    fn rejected_input_is_escaped_and_cut_in_errors() {
        let error = "o\x1b[2J/r".parse::<RepoName>().unwrap_err().to_string();
        assert_eq!(
            error,
            r#"invalid repository name "o\u{1b}[2J/r" (expected owner/name)"#
        );

        let long = "x".repeat(10_000);
        let error = CommitSha::new(long).unwrap_err().to_string();
        assert!(error.len() < 100, "{error}");
        assert!(error.ends_with("\"…"), "{error}");

        let link = format!("https://evil.example/\x1b[2J{}", "x".repeat(10_000));
        let error = WebUrl::parse(&link, "github.com").unwrap_err().to_string();
        assert!(error.len() < 150, "{error}");
        assert!(error.contains(r"\u{1b}"), "{error}");
    }

    #[test]
    fn pull_request_number_zero_is_rejected() {
        assert_eq!(
            PullRequestRef::new("o/r".parse().unwrap(), 0),
            Err(KernelError::InvalidPullRequestNumber)
        );
    }

    #[test]
    fn parses_pull_request_refs() {
        let pr: PullRequestRef = "acme/api#42".parse().unwrap();
        assert_eq!((pr.to_string().as_str(), pr.number()), ("acme/api#42", 42));

        for bad in [
            "acme/api",
            "acme/api#",
            "acme/api#+1",
            "acme/api#-1",
            "acme/api#1x",
            "acme/api#1#2",
            "acme/api# 1",
            "acme/api#99999999999999999999",
            "acme/api#0",
            "api#1",
            "acme/api/x#1",
            "#1",
        ] {
            assert!(bad.parse::<PullRequestRef>().is_err(), "{bad}");
        }
    }

    #[test]
    fn commit_shas_are_hex() {
        assert!(CommitSha::new("abc").is_err());
        assert!(CommitSha::new("../../etc").is_err());
        assert!(CommitSha::new("g123456").is_err());
    }

    #[test]
    fn formats_pull_request_refs_and_shas() {
        let pr = PullRequestRef::new("o/r".parse().unwrap(), 42).unwrap();
        assert_eq!(pr.to_string(), "o/r#42");
        assert_eq!((pr.repo().name(), pr.number()), ("r", 42));
        assert_eq!(
            CommitSha::new("0123456789abcdef").unwrap().short(),
            "0123456"
        );
    }
}

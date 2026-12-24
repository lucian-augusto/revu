//! `[favourites]`: repositories and organizations for the *Favourites* tab.

use anyhow::Context;
use revu_kernel::{OrgName, RepoName};
use revu_pull_requests::domain::Favourites;
use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Section {
    #[serde(default)]
    repos: Vec<String>,
    #[serde(default)]
    orgs: Vec<String>,
}

/// The section's names, checked.
pub(super) fn read(section: &Section) -> anyhow::Result<Favourites> {
    let repos = section
        .repos
        .iter()
        .map(|repo| repo.parse::<RepoName>())
        .collect::<Result<_, _>>()
        .context("in [favourites] repos (owner/name)")?;
    let orgs = section
        .orgs
        .iter()
        .map(|org| org.parse::<OrgName>())
        .collect::<Result<_, _>>()
        .context("in [favourites] orgs")?;
    Favourites::new(repos, orgs).context("in [favourites]")
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    fn error(text: &str) -> String {
        format!("{:#}", parse(text).unwrap_err())
    }

    #[test]
    fn reads_favourites() {
        let config = parse(
            r#"
            [favourites]
            repos = ["acme/api", "acme/web"]
            orgs = ["acme-platform"]
            "#,
        )
        .unwrap();
        let repos: Vec<String> = config
            .favourites
            .repos()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(repos, ["acme/api", "acme/web"]);
        assert_eq!(config.favourites.orgs()[0].as_str(), "acme-platform");
    }

    #[test]
    fn names_are_checked() {
        let repo = error("[favourites]\nrepos = [\"acme\"]");
        assert!(repo.contains("in [favourites] repos"), "{repo}");
        assert!(repo.contains("\"acme\""), "{repo}");
        // A name that would add a search qualifier is refused.
        let org = error("[favourites]\norgs = [\"acme is:closed\"]");
        assert!(org.contains("in [favourites] orgs"), "{org}");
        assert!(org.contains("invalid organization name"), "{org}");
    }

    #[test]
    fn too_many_favourites_are_refused() {
        let repos: Vec<String> = (0..101).map(|i| format!("\"o/r{i}\"")).collect();
        let text = format!("[favourites]\nrepos = [{}]", repos.join(", "));
        assert!(error(&text).contains("too many favourites: 101"));
    }
}

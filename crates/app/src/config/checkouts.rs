//! `[[checkouts]]`: the reviewer's local clones, one entry per repository,
//! for the AI assistant to copy the project from.
//!
//! ```toml
//! [[checkouts]]
//! repo = "acme/api"
//! path = "~/code/api"
//! ```

use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail};
use revu_kernel::RepoName;
use serde::Deserialize;

/// Each repository's clone. Paths are full; nothing here says the folder
/// is there: a clone on a drive that isn't mounted mustn't stop revu, and
/// the assistant says what it found when it looks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checkouts {
    clones: Vec<(RepoName, PathBuf)>,
}

impl Checkouts {
    pub fn clones(&self) -> &[(RepoName, PathBuf)] {
        &self.clones
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    repo: String,
    path: String,
}

/// The entries, checked; `home` stands for a leading `~`.
pub(super) fn read(entries: &[Entry], home: Option<&Path>) -> anyhow::Result<Checkouts> {
    let mut clones: Vec<(RepoName, PathBuf)> = Vec::with_capacity(entries.len());
    for entry in entries {
        let repo: RepoName = entry
            .repo
            .parse()
            .context("in [[checkouts]] repo (owner/name)")?;
        // GitHub ignores case in names, so two entries that differ only in
        // case name one repository.
        let same = |(name, _): &&(RepoName, PathBuf)| {
            name.owner().eq_ignore_ascii_case(repo.owner())
                && name.name().eq_ignore_ascii_case(repo.name())
        };
        if clones.iter().any(|clone| same(&clone)) {
            bail!("in [[checkouts]]: {repo} has more than one entry");
        }
        let path = full_path(&entry.path, home)
            .with_context(|| format!("in [[checkouts]] path for {repo}"))?;
        clones.push((repo, path));
    }
    Ok(Checkouts { clones })
}

/// How a full path starts, for the message: Windows' need a drive.
const FULL: &str = if cfg!(windows) {
    "start it with a drive, as in C:\\, or with ~\\"
} else {
    "start it with / or ~/"
};

/// `text` as a full path: `~` or `~/…` is under `home`, anything else
/// must already be full. A relative path would depend on where revu was
/// started.
fn full_path(text: &str, home: Option<&Path>) -> anyhow::Result<PathBuf> {
    let rest = match text {
        "~" => Some(""),
        _ => text.strip_prefix("~/").or_else(|| {
            // `~\…` on Windows, as people write it there.
            cfg!(windows).then(|| text.strip_prefix("~\\")).flatten()
        }),
    };
    let path = match rest {
        Some(rest) => {
            let Some(home) = home else {
                bail!("{text:?} starts with ~, and your home folder isn't known");
            };
            // `~//code` is `~/code`, as in a shell: joined as it is, a rest
            // that starts at a root would replace the home folder.
            let rest = rest.trim_start_matches(|c| c == '/' || (cfg!(windows) && c == '\\'));
            let first = Path::new(rest).components().next();
            if matches!(first, Some(Component::Prefix(_) | Component::RootDir)) {
                bail!("{text:?} names a drive after ~");
            }
            home.join(rest)
        }
        None => PathBuf::from(text),
    };
    if !path.is_absolute() {
        bail!("{text:?} isn't a full path: {FULL}");
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::super::parse;
    use super::*;

    fn checkouts(text: &str, home: Option<&Path>) -> anyhow::Result<Checkouts> {
        let file: super::super::File = toml::from_str(text)?;
        read(&file.checkouts, home)
    }

    fn error(text: &str) -> String {
        format!(
            "{:#}",
            checkouts(text, Some(&std::env::temp_dir())).unwrap_err()
        )
    }

    #[test]
    fn each_entry_names_a_repo_and_its_clone() {
        let home = std::env::temp_dir();
        let full = home.join("elsewhere").join("web");
        let text = format!(
            "[[checkouts]]\nrepo = \"acme/api\"\npath = \"~/code/api\"\n\n\
             [[checkouts]]\nrepo = \"acme/web\"\npath = {:?}\n\n\
             [[checkouts]]\nrepo = \"acme/home\"\npath = \"~\"\n",
            full.display().to_string()
        );
        let read = checkouts(&text, Some(&home)).unwrap();
        let clones: Vec<_> = read
            .clones()
            .iter()
            .map(|(repo, path)| (repo.to_string(), path.clone()))
            .collect();
        assert_eq!(
            clones,
            [
                ("acme/api".to_owned(), home.join("code/api")),
                ("acme/web".to_owned(), full),
                ("acme/home".to_owned(), home.clone()),
            ]
        );
        // None at all is the default.
        assert_eq!(parse("").unwrap().checkouts, Checkouts::default());
    }

    #[test]
    fn mistakes_say_which_entry() {
        let entry =
            |repo: &str, path: &str| format!("[[checkouts]]\nrepo = {repo:?}\npath = {path:?}\n");
        let err = error(&entry("acme", "~/api"));
        assert!(err.contains("in [[checkouts]] repo (owner/name)"), "{err}");
        let err = error(&entry("acme/api", "code/api"));
        assert!(err.contains("in [[checkouts]] path for acme/api"), "{err}");
        assert!(err.contains(&format!("isn't a full path: {FULL}")), "{err}");
        // `~user` isn't expanded: it's a relative path.
        assert!(error(&entry("acme/api", "~bob/api")).contains("isn't a full path"));
        let twice = format!("{}{}", entry("acme/api", "~/a"), entry("Acme/API", "~/b"));
        let err = error(&twice);
        assert!(err.contains("Acme/API has more than one entry"), "{err}");
        let err = error("[[checkouts]]\nrepo = \"acme/api\"\n");
        assert!(err.contains("missing field `path`"), "{err}");
        let err = error("[[checkouts]]\nrepo = \"acme/api\"\npath = \"~/a\"\nbranch = \"main\"\n");
        assert!(err.contains("unknown field `branch`"), "{err}");
        // A root after `~` stays under the home folder, as in a shell.
        let home = std::env::temp_dir();
        let doubled = checkouts(&entry("acme/api", "~//code/api"), Some(&home)).unwrap();
        assert_eq!(doubled.clones()[0].1, home.join("code/api"));
        let no_home = checkouts(&entry("acme/api", "~/api"), None).unwrap_err();
        assert!(format!("{no_home:#}").contains("your home folder isn't known"));
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_a_full_path_names_a_drive() {
        let entry = |path: &str| format!("[[checkouts]]\nrepo = \"acme/api\"\npath = {path:?}\n");
        let err = error(&entry("/srv/src/web"));
        assert!(err.contains("start it with a drive, as in C:\\"), "{err}");
        let home = std::env::temp_dir();
        let read = checkouts(&entry("~\\code\\api"), Some(&home)).unwrap();
        assert_eq!(read.clones()[0].1, home.join("code\\api"));
        for drive in ["~/C:\\x", "~/C:x"] {
            assert!(
                error(&entry(drive)).contains("names a drive after ~"),
                "{drive}"
            );
        }
    }
}

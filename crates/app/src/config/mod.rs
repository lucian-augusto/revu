//! The config file: `~/.config/revu/config.toml` (see [`path`]).
//!
//! Optional: without a file, revu runs with the defaults. A file that can't
//! be read or has a mistake stops revu with a message that says where,
//! rather than running with part of it: a misspelt key would otherwise be
//! ignored without a word.
//!
//! revu writes one thing to it, when asked: the PR list's default sort
//! ([`save_sort`]). Only those keys change; the rest of the file stays as the
//! user wrote it.
//!
//! One file per section: `favourites.rs`, `pr_list.rs`, `assistant.rs` and
//! `checkouts.rs`.

mod assistant;
mod checkouts;
mod favourites;
mod pr_list;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::Context;
use anyhow::bail;
use revu_pull_requests::domain::{Favourites, InboxSort};
use serde::Deserialize;

pub use assistant::{Assistant, CostCap};
pub use checkouts::Checkouts;
pub use pr_list::save_sort;

/// A config file larger than this is refused: it's a handful of lines.
const MAX_BYTES: u64 = 64 * 1024;

/// What the config file sets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    /// Repositories and organizations for the *Favourites* tab.
    pub favourites: Favourites,
    /// How the PR list is sorted when revu starts.
    pub sort: InboxSort,
    /// The AI assistant's limits.
    pub assistant: Assistant,
    /// The reviewer's local clones, for the assistant to copy from.
    pub checkouts: Checkouts,
}

/// Where the config file is looked for: `$XDG_CONFIG_HOME/revu/config.toml`,
/// else `~/.config/revu/config.toml`, as `gh` does (macOS included); on
/// Windows, `%APPDATA%\revu\config.toml`.
pub fn path() -> Option<PathBuf> {
    let dir = if cfg!(windows) {
        dirs::config_dir()
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            // The spec ignores a relative path.
            .filter(|dir| dir.is_absolute())
            .or_else(|| dirs::home_dir().map(|home| home.join(".config")))
    };
    Some(dir?.join("revu").join("config.toml"))
}

/// Read the config at [`path`]; the defaults if there is no file.
pub fn load() -> anyhow::Result<Config> {
    match path() {
        Some(path) => load_from(&path),
        None => Ok(Config::default()),
    }
}

/// Read the config at `path`; the defaults if there is no file there.
pub fn load_from(path: &Path) -> anyhow::Result<Config> {
    read(path).with_context(|| format!("config file {}", path.display()))
}

fn read(path: &Path) -> anyhow::Result<Config> {
    parse(&read_text(path)?.unwrap_or_default())
}

/// The file's text; `None` if there is no file.
pub(super) fn read_text(path: &Path) -> anyhow::Result<Option<String>> {
    let size = match fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if size > MAX_BYTES {
        bail!("{size} bytes: a config file is at most {MAX_BYTES}");
    }
    Ok(Some(fs::read_to_string(path)?))
}

/// Parse the text of a config file.
pub(crate) fn parse(text: &str) -> anyhow::Result<Config> {
    let file: File = toml::from_str(text)?;
    Ok(Config {
        favourites: favourites::read(&file.favourites)?,
        sort: pr_list::read(&file.pr_list),
        assistant: assistant::read(&file.assistant, text)?,
        checkouts: checkouts::read(&file.checkouts, dirs::home_dir().as_deref())?,
    })
}

/// The file's layout; unknown keys are mistakes.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    favourites: favourites::Section,
    #[serde(default)]
    pr_list: pr_list::Section,
    #[serde(default)]
    assistant: assistant::Section,
    #[serde(default)]
    checkouts: Vec<checkouts::Entry>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The error and every cause, as revu prints them.
    fn error(text: &str) -> String {
        format!("{:#}", parse(text).unwrap_err())
    }

    #[test]
    fn everything_is_optional() {
        assert_eq!(parse("").unwrap(), Config::default());
        assert_eq!(parse("[favourites]").unwrap(), Config::default());
        let only_orgs = parse("[favourites]\norgs = [\"acme\"]").unwrap();
        assert!(only_orgs.favourites.repos().is_empty());
    }

    #[test]
    fn a_missing_file_means_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let config = load_from(&dir.path().join("config.toml")).unwrap();
        assert_eq!(config, Config::default());
    }

    #[test]
    fn a_file_with_a_mistake_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "[favourites]\nrepos = [\"acme\"]").unwrap();
        let message = format!("{:#}", load_from(&path).unwrap_err());
        assert!(message.starts_with("config file "), "{message}");
        assert!(message.contains("config.toml"), "{message}");
    }

    #[test]
    fn a_huge_file_is_refused_unread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "#".repeat(MAX_BYTES as usize + 1)).unwrap();
        let message = format!("{:#}", load_from(&path).unwrap_err());
        assert!(message.contains("a config file is at most"), "{message}");
    }

    #[test]
    fn the_path_ends_in_revu_config_toml() {
        let path = path().unwrap();
        assert!(path.ends_with(Path::new("revu").join("config.toml")));
    }

    #[test]
    fn misspelt_keys_are_mistakes() {
        assert!(error("[favorites]\nrepos = [\"acme/api\"]").contains("unknown field `favorites`"));
        assert!(error("[favourites]\nrepo = [\"acme/api\"]").contains("unknown field `repo`"));
        assert!(error("[assistant]\nmax_cost = 2").contains("unknown field `max_cost`"));
    }

    #[test]
    fn mistakes_say_where() {
        let wrong_type = error("[favourites]\n\nrepos = \"acme/api\"");
        assert!(wrong_type.contains("line 3"), "{wrong_type}");
    }
    /// The fuzz target starts from these: a seed that doesn't parse only
    /// teaches it the parser's first error.
    #[test]
    fn every_fuzz_seed_parses() {
        let seeds =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/seeds/config");
        let mut count = 0;
        for entry in std::fs::read_dir(&seeds).expect("fuzz/seeds/config exists") {
            let path = entry.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            parse(&text).unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
            count += 1;
        }
        assert!(count > 0, "no seeds in {}", seeds.display());
    }
}

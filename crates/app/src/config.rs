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

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use revu_kernel::{OrgName, RepoName};
use revu_pull_requests::domain::{Favourites, InboxSort, SortColumn, SortDirection};
use serde::Deserialize;

/// A config file larger than this is refused: it's a handful of lines.
const MAX_BYTES: u64 = 64 * 1024;

/// What the config file sets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    /// Repositories and organizations for the *Favourites* tab.
    pub favourites: Favourites,
    /// How the PR list is sorted when revu starts.
    pub sort: InboxSort,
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
fn read_text(path: &Path) -> anyhow::Result<Option<String>> {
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

/// Save `sort` as the PR list's default in the config file at [`path`],
/// creating the file if there is none. Returns the file written.
pub fn save_sort(sort: InboxSort) -> anyhow::Result<PathBuf> {
    let path = path().context("no config directory: $HOME isn't set")?;
    save_sort_to(&path, sort)
}

/// Save `sort` as the PR list's default in the config file at `path`.
///
/// Only `[pr_list] sort` and `order` change: comments, layout and the other
/// sections stay as they are. A file with a mistake is left alone, with the
/// same message as at startup. The new text goes to a temporary file that
/// replaces the old one, so a crash can't leave half a file; when `path` is
/// a link (a dotfiles setup), the file it points to is replaced, not the
/// link.
pub fn save_sort_to(path: &Path, sort: InboxSort) -> anyhow::Result<PathBuf> {
    let target = resolve(path).with_context(|| format!("config file {}", path.display()))?;
    write_sort(&target, sort).with_context(|| format!("config file {}", target.display()))?;
    Ok(target)
}

/// The file `path` links to, if it is a link; else `path` itself, also when
/// there is nothing there yet. A link to a missing file is refused rather
/// than replaced.
fn resolve(path: &Path) -> anyhow::Result<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => match fs::canonicalize(path) {
            Ok(target) => Ok(target),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                bail!("it's a link to a missing file")
            }
            Err(error) => Err(error.into()),
        },
        Ok(_) => Ok(path.to_owned()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(path.to_owned()),
        Err(error) => Err(error.into()),
    }
}

fn write_sort(path: &Path, sort: InboxSort) -> anyhow::Result<()> {
    let old = read_text(path)?;
    let text = old.as_deref().unwrap_or_default();
    // Saving would otherwise keep a mistake made since revu started.
    parse(text)?;
    let mut doc: toml_edit::DocumentMut = text.parse()?;
    // `parse` checked that a `pr_list` there is a table.
    let section = doc
        .entry("pr_list")
        .or_insert_with(toml_edit::table)
        .as_table_like_mut()
        .context("[pr_list] isn't a table")?;
    set(section, "sort", column_key(sort.column));
    set(section, "order", direction_key(sort.direction));
    let new = doc.to_string();
    debug_assert_eq!(parse(&new)?.sort, sort);

    let dir = path.parent().context("no parent directory")?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(new.as_bytes())?;
    if old.is_some() {
        file.as_file()
            .set_permissions(fs::metadata(path)?.permissions())?;
    }
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// Set `key` to `value`, keeping the comment and spacing around an old value.
fn set(section: &mut dyn toml_edit::TableLike, key: &str, value: &str) {
    match section.get_mut(key).and_then(toml_edit::Item::as_value_mut) {
        Some(old) => {
            let decor = old.decor().clone();
            *old = value.into();
            *old.decor_mut() = decor;
        }
        None => {
            section.insert(key, toml_edit::value(value));
        }
    }
}

/// How a column is written in the file.
fn column_key(column: SortColumn) -> &'static str {
    match column {
        SortColumn::PullRequest => "pull-request",
        SortColumn::Title => "title",
        SortColumn::Author => "author",
        SortColumn::Changes => "changes",
        SortColumn::Ci => "ci",
        SortColumn::Review => "review",
        SortColumn::Age => "age",
    }
}

fn direction_key(direction: SortDirection) -> &'static str {
    match direction {
        SortDirection::Ascending => "ascending",
        SortDirection::Descending => "descending",
    }
}

/// Parse the text of a config file.
pub(crate) fn parse(text: &str) -> anyhow::Result<Config> {
    let file: File = toml::from_str(text)?;
    let repos = file
        .favourites
        .repos
        .iter()
        .map(|repo| repo.parse::<RepoName>())
        .collect::<Result<_, _>>()
        .context("in [favourites] repos (owner/name)")?;
    let orgs = file
        .favourites
        .orgs
        .iter()
        .map(|org| org.parse::<OrgName>())
        .collect::<Result<_, _>>()
        .context("in [favourites] orgs")?;
    let favourites = Favourites::new(repos, orgs).context("in [favourites]")?;
    let defaults = InboxSort::default();
    let sort = InboxSort {
        column: file.pr_list.sort.map_or(defaults.column, Into::into),
        direction: file.pr_list.order.map_or(defaults.direction, Into::into),
    };
    Ok(Config { favourites, sort })
}

// --- The file's layout; unknown keys are mistakes. ---

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    favourites: FavouritesSection,
    #[serde(default)]
    pr_list: PrListSection,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FavouritesSection {
    #[serde(default)]
    repos: Vec<String>,
    #[serde(default)]
    orgs: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrListSection {
    sort: Option<ColumnKey>,
    order: Option<DirectionKey>,
}

/// A column as written in the file: [`column_key`] in reverse.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ColumnKey {
    PullRequest,
    Title,
    Author,
    Changes,
    Ci,
    Review,
    Age,
}

impl From<ColumnKey> for SortColumn {
    fn from(key: ColumnKey) -> Self {
        match key {
            ColumnKey::PullRequest => Self::PullRequest,
            ColumnKey::Title => Self::Title,
            ColumnKey::Author => Self::Author,
            ColumnKey::Changes => Self::Changes,
            ColumnKey::Ci => Self::Ci,
            ColumnKey::Review => Self::Review,
            ColumnKey::Age => Self::Age,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum DirectionKey {
    Ascending,
    Descending,
}

impl From<DirectionKey> for SortDirection {
    fn from(key: DirectionKey) -> Self {
        match key {
            DirectionKey::Ascending => Self::Ascending,
            DirectionKey::Descending => Self::Descending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The error and every cause, as revu prints them.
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
    fn everything_is_optional() {
        assert_eq!(parse("").unwrap(), Config::default());
        assert_eq!(parse("[favourites]").unwrap(), Config::default());
        let only_orgs = parse("[favourites]\norgs = [\"acme\"]").unwrap();
        assert!(only_orgs.favourites.repos().is_empty());
    }

    #[test]
    fn misspelt_keys_are_mistakes() {
        assert!(error("[favorites]\nrepos = [\"acme/api\"]").contains("unknown field `favorites`"));
        assert!(error("[favourites]\nrepo = [\"acme/api\"]").contains("unknown field `repo`"));
    }

    #[test]
    fn mistakes_say_where() {
        let wrong_type = error("[favourites]\n\nrepos = \"acme/api\"");
        assert!(wrong_type.contains("line 3"), "{wrong_type}");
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
    fn reads_the_pr_lists_sort() {
        let config = parse("[pr_list]\nsort = \"review\"\norder = \"descending\"").unwrap();
        assert_eq!(
            config.sort,
            InboxSort {
                column: SortColumn::Review,
                direction: SortDirection::Descending,
            }
        );
        // The order is optional: ascending, as picking a column is.
        let config = parse("[pr_list]\nsort = \"title\"").unwrap();
        assert_eq!(config.sort.direction, SortDirection::Ascending);
        assert_eq!(parse("[pr_list]").unwrap().sort, InboxSort::default());
    }

    #[test]
    fn a_wrong_sort_is_a_mistake() {
        let column = error("[favourites]\n\n[pr_list]\nsort = \"reviews\"");
        assert!(column.contains("line 4"), "{column}");
        assert!(column.contains("unknown variant `reviews`"), "{column}");
        let order = error("[pr_list]\norder = \"up\"");
        assert!(order.contains("unknown variant `up`"), "{order}");
        assert!(error("[pr_list]\nsorting = \"age\"").contains("unknown field `sorting`"));
    }

    /// Every sort revu can save.
    fn every_sort() -> impl Iterator<Item = InboxSort> {
        SortColumn::ALL.into_iter().flat_map(|column| {
            [SortDirection::Ascending, SortDirection::Descending]
                .map(|direction| InboxSort { column, direction })
        })
    }

    #[test]
    fn every_sort_saved_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revu").join("config.toml");
        for sort in every_sort() {
            assert_eq!(save_sort_to(&path, sort).unwrap(), path);
            assert_eq!(load_from(&path).unwrap().sort, sort);
        }
    }

    #[test]
    fn saving_keeps_the_rest_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mine = "# My revu setup\n\n[favourites]\nrepos = [\"acme/api\"]   # the API\n\n\
                    [pr_list]\nsort = \"age\" # oldest work first\norder = \"descending\"\n";
        fs::write(&path, mine).unwrap();
        let sort = InboxSort {
            column: SortColumn::Changes,
            direction: SortDirection::Ascending,
        };
        save_sort_to(&path, sort).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            mine.replace("\"age\"", "\"changes\"")
                .replace("\"descending\"", "\"ascending\"")
        );
        let config = load_from(&path).unwrap();
        assert_eq!(config.sort, sort);
        assert_eq!(config.favourites.repos()[0].to_string(), "acme/api");
    }

    #[test]
    fn saving_adds_the_section_after_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mine = "[favourites]\norgs = [\"acme\"]\n";
        fs::write(&path, mine).unwrap();
        save_sort_to(&path, InboxSort::default()).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(mine), "{text}");
        assert!(
            text.contains("[pr_list]\nsort = \"age\"\norder = \"ascending\"\n"),
            "{text}"
        );
    }

    #[test]
    fn a_file_with_a_mistake_is_not_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mine = "[favorites]\nrepos = [\"acme/api\"]\n";
        fs::write(&path, mine).unwrap();
        let message = format!(
            "{:#}",
            save_sort_to(&path, InboxSort::default()).unwrap_err()
        );
        assert!(message.starts_with("config file "), "{message}");
        assert!(message.contains("unknown field `favorites`"), "{message}");
        assert_eq!(fs::read_to_string(&path).unwrap(), mine);
    }

    #[test]
    fn a_huge_file_is_not_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mine = "#".repeat(MAX_BYTES as usize + 1);
        fs::write(&path, &mine).unwrap();
        assert!(save_sort_to(&path, InboxSort::default()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), mine);
    }

    #[cfg(unix)]
    #[test]
    fn saving_through_a_link_keeps_the_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let dotfiles = dir.path().join("dotfiles");
        fs::create_dir(&dotfiles).unwrap();
        let real = dotfiles.join("revu.toml");
        fs::write(&real, "[favourites]\norgs = [\"acme\"]\n").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("config.toml");
        symlink(&real, &link).unwrap();

        let written = save_sort_to(&link, InboxSort::default()).unwrap();
        assert_eq!(written, real.canonicalize().unwrap());
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(fs::read_to_string(&real).unwrap().contains("[pr_list]"));
        let mode = fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_missing_file_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("config.toml");
        std::os::unix::fs::symlink(dir.path().join("gone.toml"), &link).unwrap();
        let message = format!(
            "{:#}",
            save_sort_to(&link, InboxSort::default()).unwrap_err()
        );
        assert!(message.contains("a link to a missing file"), "{message}");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn the_path_ends_in_revu_config_toml() {
        let path = path().unwrap();
        assert!(path.ends_with(Path::new("revu").join("config.toml")));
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

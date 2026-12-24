//! `[pr_list]`: how the PR list is sorted when revu starts, which revu also
//! saves when asked ([`save_sort`]).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use revu_pull_requests::domain::{InboxSort, SortColumn, SortDirection};
use serde::Deserialize;

use super::{parse, path, read_text};

/// The sort the section sets; the default for what it leaves out.
pub(super) fn read(section: &Section) -> InboxSort {
    let defaults = InboxSort::default();
    InboxSort {
        column: section.sort.map_or(defaults.column, Into::into),
        direction: section.order.map_or(defaults.direction, Into::into),
    }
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

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Section {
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
    use super::super::{MAX_BYTES, load_from, parse};
    use super::*;

    fn error(text: &str) -> String {
        format!("{:#}", parse(text).unwrap_err())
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
}

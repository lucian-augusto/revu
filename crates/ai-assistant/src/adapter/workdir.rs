//! The agents' working directories: a fresh folder only the user can open,
//! holding only the files revu wrote, which each adapter's lock-down keeps
//! its agent's file tools in.
//!
//! A session keeps its folder, since a follow-up continues the
//! conversation there. When the session is done with it, the folder goes,
//! and so does the agent's copy of the conversation, which holds the pull
//! request's text: [`SessionDir`].

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tempfile::TempDir;

use crate::domain::{AgentTurn, AssistError, ScratchFile, SessionId};

/// A new, empty, private folder, removed when dropped.
fn create() -> io::Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("revu-assistant-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}

/// A session's folder. When the last turn holding it lets go, it is
/// removed.
///
/// Claude Code saves the conversation somewhere else, in a folder that goes
/// too. It names that one after the working directory's path, each
/// character but an ASCII letter or digit turned into `-`, under
/// `projects/` in its config folder; the working directory is new, so that
/// folder holds this session alone. Which path is the system's: macOS
/// reports the real one (`/private/var/…` for `/var/…`), while Windows may
/// keep the one `claude` was started in, short names (`LUCIAN~1`) and all.
/// So both names are removed.
#[derive(Debug)]
pub struct SessionDir {
    dir: TempDir,
    /// Where Claude Code may save the conversation: named after the path as
    /// given and after the real one (one name when they're the same);
    /// none when its config folder isn't known.
    saved: Vec<PathBuf>,
    /// The reviewer closed the session: a turn still running in it must
    /// not list it again.
    closed: AtomicBool,
}

impl SessionDir {
    /// A new folder, for a `claude` that keeps its data in `claude_config`.
    pub fn create(claude_config: Option<&Path>) -> io::Result<Self> {
        let dir = create()?;
        let saved = claude_config.map_or_else(Vec::new, |config| saved_in(config, dir.path()));
        Ok(Self {
            dir,
            saved,
            closed: AtomicBool::new(false),
        })
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

impl Drop for SessionDir {
    fn drop(&mut self) {
        // Only a real folder, never through a link: the name is revu's own
        // `revu-assistant-…`, so nothing else is in its way. Best effort:
        // a folder that can't be removed stays, as Claude Code's own
        // sessions do. The working directory removes itself.
        for saved in &self.saved {
            if fs::symlink_metadata(saved).is_ok_and(|meta| meta.is_dir()) {
                let _ = fs::remove_dir_all(saved);
            }
        }
    }
}

/// Each session's folder: a follow-up runs where its session began.
/// Removing a session lets its folder go once no turn holds it.
#[derive(Debug, Default)]
pub struct Sessions(Mutex<HashMap<String, Arc<SessionDir>>>);

impl Sessions {
    /// The folder `turn` runs in, holding its files: its session's, or for
    /// a new session one from `create`.
    pub fn open(
        &self,
        turn: &AgentTurn,
        create: impl FnOnce() -> io::Result<SessionDir>,
    ) -> Result<Arc<SessionDir>, AssistError> {
        let dir = match &turn.resume {
            Some(id) => self
                .0
                .lock()
                .expect("not poisoned")
                .get(id.as_str())
                .cloned()
                .ok_or_else(|| {
                    AssistError::Start("that conversation is gone: start a new one.".into())
                })?,
            None => Arc::new(
                create().map_err(|e| AssistError::Start(format!("no working folder: {e}")))?,
            ),
        };
        if let Some(files) = &turn.prompt.files {
            replace(dir.path(), files)
                .map_err(|e| AssistError::Start(format!("couldn't write the diffs: {e}")))?;
        }
        if let Some(project) = &turn.project {
            super::project_files::write(dir.path(), project).map_err(|e| {
                AssistError::Start(format!("couldn't write the project's copy: {e}"))
            })?;
        }
        Ok(dir)
    }

    /// The agent reported that session `id` runs in `dir`. One id per
    /// folder, the latest: should a resumed session come back under a new
    /// id, closing that one frees it. A session closed while this turn ran
    /// stays closed: its folder goes when the turn ends.
    pub fn started(&self, id: &SessionId, dir: &Arc<SessionDir>) {
        let mut sessions = self.0.lock().expect("not poisoned");
        sessions.retain(|_, held| !Arc::ptr_eq(held, dir));
        if !dir.is_closed() {
            sessions.insert(id.as_str().to_owned(), Arc::clone(dir));
        }
    }

    pub fn close(&self, session: &SessionId) {
        // Marked under the lock, so a turn's start report can't list it
        // again in between.
        let mut sessions = self.0.lock().expect("not poisoned");
        if let Some(dir) = sessions.remove(session.as_str()) {
            dir.close();
        }
    }
}

/// The folders in `config` where Claude Code may save the conversations
/// run in `dir`: after `dir` as given, and after its real path.
fn saved_in(config: &Path, dir: &Path) -> Vec<PathBuf> {
    let real = fs::canonicalize(dir).ok();
    let mut saved: Vec<PathBuf> = [Some(dir), real.as_deref()]
        .into_iter()
        .flatten()
        .filter_map(Path::to_str)
        // Windows gives the real path as `\\?\C:\…`; Claude Code sees `C:\…`.
        .map(|path| path.strip_prefix(r"\\?\").unwrap_or(path))
        .map(|path| {
            path.chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect::<String>()
        })
        .map(|name| config.join("projects").join(name))
        .collect();
    saved.dedup();
    saved
}

/// Make `dir` hold exactly `files`: what an earlier turn wrote goes first,
/// so a new look at the pull request can't find an old diff.
fn replace(dir: &Path, files: &[ScratchFile]) -> io::Result<()> {
    check_names(files)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        // A link is removed, never followed.
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    write(dir, files)
}

/// revu names the files, but a name is checked again where it touches the
/// disk: plain relative parts only.
fn check_names(files: &[ScratchFile]) -> io::Result<()> {
    match files.iter().find(|file| !is_plain(&file.name)) {
        Some(file) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not a plain relative file name: {:?}", file.name),
        )),
        None => Ok(()),
    }
}

/// Write `files`, their names checked, into `dir`.
fn write(dir: &Path, files: &[ScratchFile]) -> io::Result<()> {
    for file in files {
        let path = dir.join(&file.name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, &file.content)?;
    }
    Ok(())
}

/// ASCII letters, digits, `.`, `_` and `-` in parts joined by `/`; no
/// empty part, `.` or `..`, nothing absolute.
fn is_plain(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
        && name.split('/').all(|part| !part.is_empty())
        && Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// The longest tool detail kept, in characters.
pub const MAX_DETAIL_CHARS: usize = 200;

/// What a tool was used on, for the transcript, from what it was given: the
/// file or the pattern, with the working directory left out of paths.
pub fn detail(input: &Value, work: &Path) -> String {
    let field = |key: &str| input.get(key).and_then(Value::as_str);
    let path = |p: &str| {
        let shown = [work.to_path_buf(), work.canonicalize().unwrap_or_default()]
            .iter()
            .find_map(|dir| Path::new(p).strip_prefix(dir).ok())
            .map(|rel| rel.display().to_string())
            .unwrap_or_else(|| p.to_owned());
        if shown.is_empty() {
            ".".to_owned()
        } else {
            shown
        }
    };
    let detail = match (field("file_path"), field("pattern"), field("path")) {
        (Some(file), _, _) => path(file),
        (None, Some(pattern), Some(dir)) => format!("{pattern} in {}", path(dir)),
        (None, Some(pattern), None) => pattern.to_owned(),
        _ => String::new(),
    };
    if detail.chars().count() > MAX_DETAIL_CHARS {
        let cut: String = detail.chars().take(MAX_DETAIL_CHARS).collect();
        format!("{cut}…")
    } else {
        detail
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> ScratchFile {
        ScratchFile {
            name: name.into(),
            content: "data".into(),
        }
    }

    #[test]
    fn files_are_written_where_revu_named_them() {
        let dir = create().unwrap();
        replace(dir.path(), &[file("diff/0001.diff"), file("notes.txt")]).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("diff/0001.diff")).unwrap(),
            "data"
        );
        assert!(dir.path().join("notes.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_open_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = create().unwrap();
        let mode = fs::metadata(dir.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn a_name_that_could_leave_the_folder_is_refused() {
        let dir = create().unwrap();
        for bad in [
            "",
            "../x",
            "diff/../../x",
            "/etc/passwd",
            "a//b",
            "./a",
            "a/",
            "C:\\x",
            "a\\..\\b",
            "ü",
        ] {
            assert!(replace(dir.path(), &[file(bad)]).is_err(), "{bad:?}");
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        // Nothing is removed for a turn whose files can't be written.
        replace(dir.path(), &[file("diff/0001.diff")]).unwrap();
        assert!(replace(dir.path(), &[file("../x")]).is_err());
        assert!(dir.path().join("diff/0001.diff").exists());
    }

    /// The names of the files under `dir`, sorted.
    fn files_in(dir: &Path) -> Vec<String> {
        let mut names = Vec::new();
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            if path.is_dir() {
                names.extend(files_in(&path).into_iter().map(|n| format!("{name}/{n}")));
            } else {
                names.push(name);
            }
        }
        names.sort();
        names
    }

    #[test]
    fn replacing_leaves_only_the_new_files() {
        let dir = create().unwrap();
        replace(
            dir.path(),
            &[file("diff/0001.diff"), file("diff/0002.diff")],
        )
        .unwrap();
        replace(dir.path(), &[file("diff/0003.diff")]).unwrap();
        assert_eq!(files_in(dir.path()), ["diff/0003.diff"]);
        replace(dir.path(), &[]).unwrap();
        assert!(files_in(dir.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn replacing_removes_a_link_not_what_it_points_to() {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("keep"), "mine").unwrap();
        let dir = create().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("diff")).unwrap();
        replace(dir.path(), &[]).unwrap();
        assert!(files_in(dir.path()).is_empty());
        assert_eq!(
            fs::read_to_string(outside.path().join("keep")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn claude_codes_copy_is_named_after_the_real_path() {
        let config = tempfile::tempdir().unwrap();
        let session = SessionDir::create(Some(config.path())).unwrap();
        let saved = session.saved.last().unwrap().clone();
        assert_eq!(saved.parent().unwrap(), config.path().join("projects"));
        let name = saved.file_name().unwrap().to_str().unwrap();
        assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        // The real path: on macOS the temp folder is a link into /private.
        let real = fs::canonicalize(session.path()).unwrap();
        let last = real.file_name().unwrap().to_str().unwrap();
        assert!(last.starts_with("revu-assistant-"));
        assert!(name.ends_with(&last.replace(|c: char| !c.is_ascii_alphanumeric(), "-")));
        #[cfg(unix)]
        assert_eq!(
            name,
            real.to_str()
                .unwrap()
                .replace(|c: char| !c.is_ascii_alphanumeric(), "-")
        );
    }

    #[test]
    fn every_character_but_letters_and_digits_becomes_a_dash() {
        // As Claude Code names `~/.herdr/x` `-Users-me--herdr-x`.
        let parent = tempfile::Builder::new().prefix("a.b_c").tempdir().unwrap();
        let config = Path::new("/c");
        let saved = saved_in(config, parent.path());
        let name = saved[0].file_name().unwrap().to_str().unwrap();
        assert!(name.contains("-a-b-c"), "{name}");
        assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    }

    #[test]
    fn a_session_takes_its_folder_and_claude_codes_copy_with_it() {
        let config = tempfile::tempdir().unwrap();
        let other = config.path().join("projects/-home-me-dev-api");
        fs::create_dir_all(&other).unwrap();
        let session = SessionDir::create(Some(config.path())).unwrap();
        let (dir, saved) = (
            session.path().to_owned(),
            session.saved.last().unwrap().clone(),
        );
        fs::create_dir_all(&saved).unwrap();
        fs::write(saved.join("s-1.jsonl"), "the pull request").unwrap();

        drop(session);
        assert!(!dir.exists());
        assert!(!saved.exists());
        assert!(other.exists(), "only the session's own");
    }

    #[test]
    fn the_copy_named_after_the_path_as_given_goes_too() {
        // On macOS the temp folder is given as /var/…, really /private/var/…;
        // on Windows it may be given with short names. Elsewhere the two
        // are the same, and there is one name.
        let config = tempfile::tempdir().unwrap();
        let session = SessionDir::create(Some(config.path())).unwrap();
        let as_given: String = session
            .path()
            .to_str()
            .unwrap()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let as_given = config.path().join("projects").join(as_given);
        assert_eq!(session.saved[0], as_given);
        fs::create_dir_all(&as_given).unwrap();
        fs::write(as_given.join("s-1.jsonl"), "the pull request").unwrap();
        drop(session);
        assert!(!as_given.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_claude_codes_copy_isnt_followed() {
        let config = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        fs::write(target.path().join("keep"), "mine").unwrap();
        let session = SessionDir::create(Some(config.path())).unwrap();
        fs::create_dir_all(config.path().join("projects")).unwrap();
        for saved in &session.saved {
            std::os::unix::fs::symlink(target.path(), saved).unwrap();
        }
        drop(session);
        assert_eq!(
            fs::read_to_string(target.path().join("keep")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn without_a_config_folder_only_the_working_folder_goes() {
        let session = SessionDir::create(None).unwrap();
        let dir = session.path().to_owned();
        assert!(session.saved.is_empty());
        drop(session);
        assert!(!dir.exists());
    }
}

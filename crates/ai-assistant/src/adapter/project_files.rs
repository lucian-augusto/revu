//! Writing the project copy into an agent's working directory (step 4e).
//!
//! The paths were checked part by part ([`ProjectPath`]): they climb
//! nowhere and name nothing a disk changes. What's left is what only the
//! disk knows: which names it takes for one (case, Unicode forms, by its
//! own rules). So nothing is overwritten and nothing is followed: each
//! folder is made by revu or was made by revu a moment before, and each
//! file is created only if no entry of that name is there. A file the
//! disk refuses, that way or any other (a path too long for it), is listed
//! with the reason, not written: one file never costs the whole copy. No
//! file is made executable: the agent runs nothing.
//!
//! [`ProjectPath`]: crate::domain::ProjectPath

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use crate::domain::ProjectFile;

/// The copy's folder in the working directory.
pub const PROJECT_DIR: &str = "project";

/// Where the files that couldn't be written are listed, if any were.
pub const NOT_WRITTEN_FILE: &str = "revu/not-written.txt";

/// A file of the copy that isn't on the disk, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotWritten {
    pub path: String,
    pub why: String,
}

/// Write `files` under `dir/project`, which mustn't exist yet, and list
/// those that couldn't be written. Fails only when the folder or the list
/// can't be made.
pub fn write(dir: &Path, files: &[ProjectFile]) -> io::Result<Vec<NotWritten>> {
    let root = dir.join(PROJECT_DIR);
    fs::create_dir(&root)?;
    let mut missing = Vec::new();
    for file in files {
        if let Err(why) = write_one(&root, file) {
            missing.push(NotWritten {
                path: file.path.as_str().to_owned(),
                why,
            });
        }
    }
    if !missing.is_empty() {
        let list = dir.join(NOT_WRITTEN_FILE);
        if let Some(parent) = list.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut text = String::from("Files of the copy that couldn't be written here, and why:\n");
        for file in &missing {
            text.push_str(&format!("- {}: {}\n", file.path, file.why));
        }
        create_new(&list)?.write_all(text.as_bytes())?;
    }
    Ok(missing)
}

/// What another entry by the name means for a file.
const TAKEN: &str = "another entry already has that name on this disk";

/// Write one file, making its folders, or say why it can't be.
fn write_one(root: &Path, file: &ProjectFile) -> Result<(), String> {
    let parts: Vec<&str> = file.path.parts().collect();
    let (name, folders) = parts.split_last().expect("a path has a part");
    let mut at = root.to_path_buf();
    for folder in folders {
        at.push(folder);
        match fs::create_dir(&at) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                // A folder an earlier file needed, under this name or one
                // the disk takes for it: fine. Anything else (a file, or a
                // link, which is never followed): refused.
                let is_folder = fs::symlink_metadata(&at).is_ok_and(|meta| meta.is_dir());
                if !is_folder {
                    return Err(TAKEN.to_owned());
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    at.push(name);
    let mut out = match create_new(&at) {
        Ok(out) => out,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(TAKEN.to_owned()),
        Err(e) => return Err(e.to_string()),
    };
    if let Err(e) = out.write_all(&file.contents) {
        // Half a file would pass for the whole: none, and listed.
        drop(out);
        let _ = fs::remove_file(&at);
        return Err(e.to_string());
    }
    Ok(())
}

/// A new file, never one that's there: no overwriting, and no following a
/// link in its place.
fn create_new(path: &Path) -> io::Result<fs::File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ProjectPath;

    fn file(path: &str, contents: &[u8]) -> ProjectFile {
        ProjectFile {
            path: ProjectPath::parse(path.as_bytes()).unwrap(),
            contents: contents.to_vec(),
            executable: false,
        }
    }

    #[test]
    fn the_files_are_written_under_the_copys_folder() {
        let dir = tempfile::tempdir().unwrap();
        let missing = write(
            dir.path(),
            &[
                file("README.md", b"hi\n"),
                file("src/main.rs", b"fn main() {}\n"),
                file("src/lib/mod.rs", b""),
            ],
        )
        .unwrap();
        assert!(missing.is_empty());
        let root = dir.path().join("project");
        assert_eq!(fs::read(root.join("README.md")).unwrap(), b"hi\n");
        assert_eq!(
            fs::read(root.join("src/main.rs")).unwrap(),
            b"fn main() {}\n"
        );
        assert_eq!(fs::read(root.join("src/lib/mod.rs")).unwrap(), b"");
        assert!(!dir.path().join(NOT_WRITTEN_FILE).exists());
    }

    /// Whether this disk ignores case, as macOS' and Windows' usually do.
    fn ignores_case(dir: &Path) -> bool {
        fs::write(dir.join("probe"), b"").unwrap();
        let ignores = dir.join("PROBE").exists();
        fs::remove_file(dir.join("probe")).unwrap();
        ignores
    }

    #[test]
    fn a_name_the_disk_already_has_is_listed_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        // Two forms of `é`: one name on APFS, two on most Linux disks. And
        // two cases, one name where case is ignored.
        let files = [
            file("caf\u{e9}.txt", b"first"),
            file("cafe\u{301}.txt", b"second"),
            file("Read.md", b"first"),
            file("READ.md", b"second"),
        ];
        let missing = write(dir.path(), &files).unwrap();
        let refused: Vec<_> = missing.iter().map(|m| m.path.as_str()).collect();
        let root = dir.path().join("project");
        let first = fs::read(root.join("caf\u{e9}.txt")).unwrap();
        assert_eq!(first, b"first", "never overwritten");
        assert_eq!(fs::read(root.join("Read.md")).unwrap(), b"first");
        if ignores_case(dir.path()) {
            assert!(refused.contains(&"READ.md"), "{refused:?}");
            let listed = fs::read_to_string(dir.path().join(NOT_WRITTEN_FILE)).unwrap();
            assert!(
                listed.contains(&format!("- READ.md: {TAKEN}\n")),
                "{listed}"
            );
        } else {
            assert!(!refused.contains(&"READ.md"), "{refused:?}");
        }
    }

    #[test]
    fn a_file_where_a_folder_is_needed_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let missing = write(dir.path(), &[file("a", b"file"), file("a/b", b"inside")]).unwrap();
        assert_eq!(
            missing,
            [NotWritten {
                path: "a/b".into(),
                why: TAKEN.into()
            }]
        );
        assert_eq!(fs::read(dir.path().join("project/a")).unwrap(), b"file");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_way_is_never_followed() {
        // The copy's folder is new, so nothing should be in the way; if
        // something is, it's refused, never written through.
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("src")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("x"), root.join("top")).unwrap();
        // `write` makes the folder itself: write into it through the
        // private part, as a disk with links already in place would.
        assert_eq!(
            write_one(&root, &file("src/main.rs", b"evil")),
            Err(TAKEN.into())
        );
        assert_eq!(write_one(&root, &file("top", b"evil")), Err(TAKEN.into()));
        assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
    }

    #[test]
    fn a_path_too_long_for_the_disk_is_listed_and_the_rest_written() {
        // 17 parts of 250 bytes: past macOS' 1,024 and Linux's 4,096.
        // Windows takes it, as Rust reaches past its 260 there.
        let long = vec!["x".repeat(250); 17].join("/");
        let dir = tempfile::tempdir().unwrap();
        let missing = write(
            dir.path(),
            &[file(&long, b"far"), file("src/main.rs", b"near")],
        )
        .unwrap();
        let main = dir.path().join("project/src/main.rs");
        assert_eq!(fs::read(main).unwrap(), b"near");
        if cfg!(unix) {
            assert_eq!(missing.len(), 1, "{missing:?}");
            assert_eq!(missing[0].path, long);
            let listed = fs::read_to_string(dir.path().join(NOT_WRITTEN_FILE)).unwrap();
            assert!(listed.starts_with("Files of the copy that couldn't be written here"));
            assert!(listed.contains(&format!("- {long}: ")), "{listed}");
        } else {
            assert!(missing.is_empty(), "{missing:?}");
        }

        // 4 parts of 250: the folders fit macOS' 1,024, the file doesn't.
        // On Linux and Windows it's written.
        let long = vec!["x".repeat(250); 4].join("/");
        let dir = tempfile::tempdir().unwrap();
        let missing = write(dir.path(), &[file(&long, b"far")]).unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(missing.len(), 1, "{missing:?}");
            assert_eq!(missing[0].path, long);
        } else {
            assert!(missing.is_empty(), "{missing:?}");
        }
    }

    #[test]
    fn the_copys_folder_must_be_new() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("project")).unwrap();
        let error = write(dir.path(), &[file("a", b"")]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    }
}

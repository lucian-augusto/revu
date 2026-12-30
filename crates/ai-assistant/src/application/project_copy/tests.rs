use std::collections::HashMap;
use std::sync::Mutex;

use super::*;
use crate::domain::{CommitInfo, Log, ObjectId, Tree};

const HEAD: &str = "1111111111111111111111111111111111111111";
const BASE: &str = "2222222222222222222222222222222222222222";

fn sha(hex: &str) -> CommitSha {
    CommitSha::new(hex).unwrap()
}

/// A clone that holds what the test says.
struct Fake {
    tree: Result<Tree, CheckoutError>,
    contents: HashMap<String, Vec<u8>>,
    log: Result<Log, CheckoutError>,
    /// What `read` was asked for.
    asked: Mutex<Vec<Vec<u8>>>,
}

impl Checkout for Fake {
    fn location(&self) -> String {
        "the fake".into()
    }

    fn has_commit(&self, _: &CommitSha) -> Result<bool, CheckoutError> {
        Ok(true)
    }

    fn tree(&self, _: &CommitSha, _: usize) -> Result<Tree, CheckoutError> {
        self.tree.clone()
    }

    fn read(
        &self,
        _: &CommitSha,
        entries: &[TreeEntry],
        each: &mut dyn FnMut(&TreeEntry, Vec<u8>) -> ControlFlow<()>,
    ) -> Result<(), CheckoutError> {
        for entry in entries {
            self.asked.lock().unwrap().push(entry.path.clone());
            let contents = self.contents[entry.id.as_str()].clone();
            if each(entry, contents).is_break() {
                break;
            }
        }
        Ok(())
    }

    fn log(&self, _: &CommitSha, _: &CommitSha, _: usize) -> Result<Log, CheckoutError> {
        self.log.clone()
    }
}

/// A file whose id is its index, so the fake can find its contents.
fn entry(n: usize, path: &str, kind: EntryKind, contents: &[u8]) -> (TreeEntry, Vec<u8>) {
    let id = format!("{n:040x}");
    (
        TreeEntry {
            path: path.as_bytes().to_vec(),
            kind,
            size: contents.len() as u64,
            id: ObjectId::new(&id).unwrap(),
        },
        contents.to_vec(),
    )
}

fn fake(entries: Vec<(TreeEntry, Vec<u8>)>, log: Result<Log, CheckoutError>) -> Fake {
    Fake {
        contents: entries
            .iter()
            .map(|(entry, contents)| (entry.id.as_str().to_owned(), contents.clone()))
            .collect(),
        tree: Ok(Tree {
            entries: entries.into_iter().map(|(entry, _)| entry).collect(),
            more: false,
        }),
        log,
        asked: Mutex::new(Vec::new()),
    }
}

fn one_commit() -> Log {
    Log {
        commits: vec![CommitInfo {
            sha: sha(HEAD),
            author: "Ann".into(),
            date: "2026-01-01T00:00:00Z".into(),
            message: "Add it".into(),
            cut: false,
        }],
        more: false,
        incomplete: false,
    }
}

#[test]
fn the_copy_holds_what_fits_and_lists_the_rest() {
    let clone = fake(
        vec![
            entry(1, "src/main.rs", EntryKind::File, b"fn main() {}\n"),
            entry(2, "logo.png", EntryKind::File, b"\x89PNG\r\n\x1a\n\0\0"),
            entry(3, "run.sh", EntryKind::Executable, b"echo hi\n"),
            entry(4, "link", EntryKind::Symlink, b"/etc/passwd"),
            entry(5, ".git/config", EntryKind::File, b"[core]\n"),
            entry(6, "huge.txt", EntryKind::File, &[b'x'; 2000]),
        ],
        Ok(one_commit()),
    );
    let limits = CopyLimits {
        file_bytes: 1000,
        ..CopyLimits::default()
    };
    let copy = copy_project(&clone, Some(&sha(BASE)), &sha(HEAD), &limits).unwrap();
    assert_eq!(copy.head, sha(HEAD));
    let files: Vec<(&str, &[u8], bool)> = copy
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.contents.as_slice(), f.executable))
        .collect();
    assert_eq!(
        files,
        [
            ("src/main.rs", &b"fn main() {}\n"[..], false),
            ("run.sh", &b"echo hi\n"[..], true),
        ]
    );
    // Only what the plan allowed was read: never a link, a `.git` path or
    // a file over the limit.
    let asked = clone.asked.lock().unwrap().clone();
    assert_eq!(asked, [&b"src/main.rs"[..], b"logo.png", b"run.sh"]);
    assert_eq!(
        copy.manifest,
        format!(
            "The project as of commit {HEAD}: 2 files copied, 21 bytes.\n\n\
             Left out (4):\n\
             - link: a symbolic link\n\
             - .git/config: it names a `.git` folder\n\
             - huge.txt: larger than the limit for one file\n\
             - logo.png: binary\n"
        )
    );
    assert!(
        copy.commits
            .starts_with(&format!("commit {HEAD}\nAuthor: Ann\n"))
    );
}

#[test]
fn a_head_that_cant_be_read_is_no_copy() {
    let mut clone = fake(Vec::new(), Ok(one_commit()));
    clone.tree = Err(CheckoutError::MissingCommit(sha(HEAD)));
    assert_eq!(
        copy_project(&clone, Some(&sha(BASE)), &sha(HEAD), &CopyLimits::default()),
        Err(CheckoutError::MissingCommit(sha(HEAD)))
    );
}

#[test]
fn a_log_that_cant_be_listed_still_leaves_the_copy() {
    // A shallow clone: the head is there, the base isn't.
    let clone = fake(
        vec![entry(1, "a.rs", EntryKind::File, b"a\n")],
        Err(CheckoutError::MissingCommit(sha(BASE))),
    );
    let copy = copy_project(&clone, Some(&sha(BASE)), &sha(HEAD), &CopyLimits::default()).unwrap();
    assert_eq!(copy.files.len(), 1);
    assert!(
        copy.commits.starts_with(
            "The pull request's commits aren't listed: the clone doesn't have the base branch's \
             commit"
        ),
        "{}",
        copy.commits
    );
}

#[test]
fn binaries_dont_count_against_the_total() {
    // Five binaries first, then ten sources: the sources all fit the
    // total, though with the binaries they'd pass it.
    let mut entries = Vec::new();
    for n in 0..5 {
        entries.push(entry(n, &format!("img{n}.png"), EntryKind::File, &[0; 100]));
    }
    for n in 5..15 {
        entries.push(entry(
            n,
            &format!("src{n}.rs"),
            EntryKind::File,
            &[b'x'; 100],
        ));
    }
    // And one more source: read, as the plan reads up to twice the total,
    // but past the total once read.
    entries.push(entry(15, "late.rs", EntryKind::File, &[b'x'; 100]));
    let limits = CopyLimits {
        file_bytes: 100,
        total_bytes: 1000,
        ..CopyLimits::default()
    };
    let copy = copy_project(
        &fake(entries, Ok(one_commit())),
        Some(&sha(BASE)),
        &sha(HEAD),
        &limits,
    )
    .unwrap();
    let names: Vec<&str> = copy.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(names.len(), 10, "{names:?}");
    assert!(names.iter().all(|n| n.starts_with("src")));
    assert!(
        copy.manifest
            .contains("- late.rs: past the limit for all files together"),
        "{}",
        copy.manifest
    );
}

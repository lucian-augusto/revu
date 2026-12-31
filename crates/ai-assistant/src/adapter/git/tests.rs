//! Against real repositories, made in temporary folders with the `git` on
//! `PATH`: each test builds the commits it reads with git's plumbing, so a
//! path can hold what a PR author could put there.

use std::ffi::OsString;
use std::ops::ControlFlow;
use std::path::Path;
use std::process::{Command, Stdio};

use tempfile::TempDir;

use super::*;

/// The environment for the tests' git, and for revu's: the reviewer's
/// config is a file of the test's own.
fn test_env(home: &Path) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(k, _)| {
            let k = k.to_string_lossy();
            ["PATH", "SystemRoot", "SYSTEMROOT", "TEMP", "TMP", "TMPDIR"]
                .iter()
                .any(|kept| k.eq_ignore_ascii_case(kept))
        })
        .collect();
    env.push(("HOME".into(), home.into()));
    env.push(("USERPROFILE".into(), home.into()));
    env.push(("XDG_CONFIG_HOME".into(), home.join("xdg").into()));
    env
}

/// A repository in a folder of its own, with a home folder beside it.
struct Repo {
    root: TempDir,
}

impl Repo {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        std::fs::create_dir(root.path().join("home")).unwrap();
        std::fs::create_dir(root.path().join("repo")).unwrap();
        let repo = Self { root };
        repo.git(&["init", "-q"]);
        repo
    }

    fn home(&self) -> std::path::PathBuf {
        self.root.path().join("home")
    }

    fn dir(&self) -> std::path::PathBuf {
        self.root.path().join("repo")
    }

    fn checkout(&self) -> GitCheckout {
        GitCheckout::with(self.dir(), test_env(&self.home()))
    }

    /// Run git here; what it printed, trimmed.
    fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.dir(), args, b"")
    }

    fn git_in(&self, dir: &Path, args: &[&str], input: &[u8]) -> String {
        let mut child = Command::new("git")
            .env_clear()
            .envs(test_env(&self.home()))
            .current_dir(dir)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// A clone of this repository beside it, made with `options`.
    fn clone_with(&self, options: &[&str], name: &str) -> std::path::PathBuf {
        // `file:///C:/…` on Windows, `file:///tmp/…` elsewhere.
        let path = self.dir().display().to_string().replace('\\', "/");
        let slash = if path.starts_with('/') { "" } else { "/" };
        let url = format!("file://{slash}{path}");
        let mut args = vec!["clone", "-q", "--no-checkout"];
        args.extend(options);
        args.extend([url.as_str(), name]);
        self.git_in(self.root.path(), &args, b"");
        self.root.path().join(name)
    }

    fn blob(&self, contents: &[u8]) -> String {
        self.git_in(&self.dir(), &["hash-object", "-w", "--stdin"], contents)
    }

    /// A commit of exactly `entries` (mode, id, path), after `parent`.
    fn commit(
        &self,
        entries: &[(&str, &str, &[u8])],
        parent: Option<&str>,
        message: &str,
    ) -> String {
        self.git(&["read-tree", "--empty"]);
        let mut info = Vec::new();
        for (mode, id, path) in entries {
            info.extend_from_slice(format!("{mode} {id}\t").as_bytes());
            info.extend_from_slice(path);
            info.push(0);
        }
        self.git_in(&self.dir(), &["update-index", "-z", "--index-info"], &info);
        let tree = self.git(&["write-tree"]);
        let mut args = vec!["commit-tree", &tree, "-m", message];
        if let Some(parent) = parent {
            args.extend(["-p", parent]);
        }
        self.git(&args)
    }
}

fn sha(hex: &str) -> CommitSha {
    CommitSha::new(hex).unwrap()
}

/// Every file's contents, by path.
fn read_all(
    checkout: &GitCheckout,
    commit: &CommitSha,
    entries: &[TreeEntry],
) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut got = Vec::new();
    checkout
        .read(commit, entries, &mut |entry, contents| {
            got.push((entry.path.clone(), contents));
            ControlFlow::Continue(())
        })
        .unwrap();
    got
}

#[test]
fn a_tree_lists_files_links_and_submodules_with_their_paths_as_bytes() {
    let repo = Repo::new();
    let text = repo.blob(b"fn main() {}\n");
    let script = repo.blob(b"#!/bin/sh\n");
    let link = repo.blob(b"../../../.ssh/id_ed25519");
    let other = repo.commit(&[], None, "another repository's commit");
    let head = repo.commit(
        &[
            ("100644", &text, b"src/main.rs"),
            ("100755", &script, b"run.sh"),
            ("120000", &link, b"key"),
            ("160000", &other, b"vendor/lib"),
        ],
        None,
        "files",
    );
    let tree = repo.checkout().tree(&sha(&head), 100).unwrap();
    assert!(!tree.more);
    let listed: Vec<(&[u8], EntryKind, u64)> = tree
        .entries
        .iter()
        .map(|e| (e.path.as_slice(), e.kind, e.size))
        .collect();
    assert_eq!(
        listed,
        [
            (&b"key"[..], EntryKind::Symlink, 24),
            (b"run.sh", EntryKind::Executable, 10),
            (b"src/main.rs", EntryKind::File, 13),
            (b"vendor/lib", EntryKind::Submodule, 0),
        ]
    );
    assert_eq!(tree.entries[2].id.as_str(), text);
}

#[test]
fn a_name_comes_through_as_the_bytes_its_author_wrote() {
    // What a PR author can name a file. Git for Windows won't put some of
    // these in an index, so the tree is written as an object directly, as
    // a commit made elsewhere would bring it.
    let repo = Repo::new();
    let text = repo.blob(b"x\n");
    let names: [&[u8]; 4] = [b"-rf", b"line\nbreak", b"not\xffutf8", b"tab\there"];
    let mut listing = Vec::new();
    for name in names {
        listing.extend_from_slice(format!("100644 blob {text}\t").as_bytes());
        listing.extend_from_slice(name);
        listing.push(0);
    }
    let tree = repo.git_in(&repo.dir(), &["mktree", "-z"], &listing);
    let head = repo.git(&["commit-tree", &tree, "-m", "names"]);
    let checkout = repo.checkout();
    let commit = sha(&head);
    let tree = checkout.tree(&commit, 10).unwrap();
    let listed: Vec<&[u8]> = tree.entries.iter().map(|e| e.path.as_slice()).collect();
    assert_eq!(listed, names);
    let read = read_all(&checkout, &commit, &tree.entries);
    assert!(
        read.iter().all(|(_, contents)| contents == b"x\n"),
        "{read:?}"
    );
}

#[test]
fn a_tree_stops_at_its_limit_and_says_there_is_more() {
    let repo = Repo::new();
    let blob = repo.blob(b"x");
    let head = repo.commit(
        &[
            ("100644", &blob, b"a"),
            ("100644", &blob, b"b"),
            ("100644", &blob, b"c"),
        ],
        None,
        "three",
    );
    let checkout = repo.checkout();
    let tree = checkout.tree(&sha(&head), 2).unwrap();
    assert!(tree.more);
    assert_eq!(tree.entries.len(), 2);
    let tree = checkout.tree(&sha(&head), 3).unwrap();
    assert!(!tree.more, "exactly the limit is all of it");
    assert_eq!(tree.entries.len(), 3);
}

#[test]
fn files_are_read_in_order_and_each_can_stop() {
    let repo = Repo::new();
    let one = repo.blob(b"one\n");
    let two = repo.blob(b"two\nlines\n");
    let empty = repo.blob(b"");
    let binary = repo.blob(b"\0\x01\x02\n\n");
    let head = repo.commit(
        &[
            ("100644", &one, b"a"),
            ("100644", &two, b"b"),
            ("100644", &empty, b"c"),
            ("100755", &binary, b"d"),
            ("100644", &one, b"e"),
        ],
        None,
        "five",
    );
    let checkout = repo.checkout();
    let commit = sha(&head);
    let tree = checkout.tree(&commit, 100).unwrap();
    let got = read_all(&checkout, &commit, &tree.entries);
    let expected: Vec<(Vec<u8>, Vec<u8>)> = [
        (&b"a"[..], &b"one\n"[..]),
        (b"b", b"two\nlines\n"),
        (b"c", b""),
        (b"d", b"\0\x01\x02\n\n"),
        (b"e", b"one\n"),
    ]
    .iter()
    .map(|(p, c)| (p.to_vec(), c.to_vec()))
    .collect();
    assert_eq!(got, expected);

    // Some of them, in the order asked.
    let some = [tree.entries[3].clone(), tree.entries[0].clone()];
    let got = read_all(&checkout, &commit, &some);
    assert_eq!(got[0].0, b"d");
    assert_eq!(got[1].0, b"a");

    let mut seen = 0;
    checkout
        .read(&commit, &tree.entries, &mut |_, _| {
            seen += 1;
            if seen == 2 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .unwrap();
    assert_eq!(seen, 2);
    checkout
        .read(&commit, &[], &mut |_, _| panic!("nothing to read"))
        .unwrap();
}

#[test]
fn a_link_or_a_submodule_has_no_contents_to_read() {
    let repo = Repo::new();
    let link = repo.blob(b"/etc/passwd");
    let other = repo.commit(&[], None, "other");
    let head = repo.commit(
        &[
            ("120000", &link, b"link\x1b[31m\xe2\x80\xae"),
            ("160000", &other, b"sub"),
        ],
        None,
        "links",
    );
    let checkout = repo.checkout();
    let commit = sha(&head);
    let tree = checkout.tree(&commit, 100).unwrap();
    for entry in &tree.entries {
        let read = checkout.read(&commit, std::slice::from_ref(entry), &mut |_, _| {
            panic!("read {:?}", entry.kind)
        });
        let Err(CheckoutError::Git(why)) = &read else {
            panic!("{read:?}")
        };
        assert!(why.contains("only files"), "{why}");
        // The author's name for it stays out.
        assert!(!why.contains('\x1b') && !why.contains("[31m"), "{why}");
    }
}

#[test]
fn what_git_says_is_cleaned_before_it_becomes_a_message() {
    let said =
        message("fatal: bad\n  ref \x1b]52;c;ZXZpbA==\x07\u{202e}name\x1b[2J\r\n".as_bytes());
    assert_eq!(said, "fatal: bad ref ]52;c;ZXZpbA==name[2J");
    assert_eq!(message(b""), "");
    assert_eq!(super::said(b" \n"), "it said nothing.");
}

#[test]
fn a_replacement_ref_doesnt_change_what_a_commit_holds() {
    let repo = Repo::new();
    let real = repo.blob(b"what the commit holds\n");
    let fake = repo.blob(b"what a ref says it holds\n");
    let head = repo.commit(&[("100644", &real, b"file")], None, "one");
    repo.git(&["replace", &real, &fake]);
    let checkout = repo.checkout();
    let commit = sha(&head);
    let tree = checkout.tree(&commit, 10).unwrap();
    let read = read_all(&checkout, &commit, &tree.entries);
    assert_eq!(read[0].1, b"what the commit holds\n");
}

#[test]
fn a_treeless_clone_lacks_files_and_says_so() {
    let source = Repo::new();
    let blob = source.blob(b"x\n");
    let head = source.commit(&[("100644", &blob, b"dir/file")], None, "one");
    source.git(&["update-ref", "refs/heads/main", &head]);
    source.git(&["config", "uploadpack.allowFilter", "true"]);
    let clone = source.clone_with(&["--filter=tree:0"], "treeless");
    let checkout = GitCheckout::with(&clone, test_env(&source.home()));
    let commit = sha(&head);
    assert_eq!(checkout.has_commit(&commit), Ok(true));
    assert_eq!(
        checkout.tree(&commit, 10),
        Err(CheckoutError::MissingObjects(commit))
    );
}

#[test]
fn a_shallow_clones_log_says_it_may_stop_short() {
    let source = Repo::new();
    let mut commits = vec![source.commit(&[], None, "0")];
    for n in 1..5 {
        let next = source.commit(&[], Some(&commits[n - 1]), &n.to_string());
        commits.push(next);
    }
    source.git(&["update-ref", "refs/heads/main", &commits[4]]);
    source.git(&["update-ref", "refs/heads/base", &commits[0]]);
    let clone = source.clone_with(&["--depth=1", "--no-single-branch"], "shallow");
    let checkout = GitCheckout::with(&clone, test_env(&source.home()));
    let (base, head) = (sha(&commits[0]), sha(&commits[4]));
    let log = checkout.log(&base, &head, 10).unwrap();
    assert!(log.incomplete);
    assert_eq!(log.commits.len(), 1, "the clone was cut at the head");

    // The base two past where the two met, the head one, two deep: the
    // base's side is cut above the meeting point, so git lists it as the
    // pull request's.
    let forked = Repo::new();
    let met = forked.commit(&[], None, "met");
    let met = forked.commit(&[], Some(&met), "met after");
    let pr = forked.commit(&[], Some(&met), "the pull request's");
    let first = forked.commit(&[], Some(&met), "base 1");
    let second = forked.commit(&[], Some(&first), "base 2");
    forked.git(&["update-ref", "refs/heads/main", &second]);
    forked.git(&["update-ref", "refs/heads/pr", &pr]);
    let clone = forked.clone_with(&["--depth=2", "--no-single-branch"], "cut");
    let log = GitCheckout::with(&clone, test_env(&forked.home()))
        .log(&sha(&second), &sha(&pr), 10)
        .unwrap();
    assert!(log.incomplete);
    let listed: Vec<&str> = log.commits.iter().map(|c| c.message.as_str()).collect();
    assert_eq!(listed, ["the pull request's", "met after"]);

    // The full history: complete.
    let full = source.clone_with(&[], "full");
    let log = GitCheckout::with(&full, test_env(&source.home()))
        .log(&base, &head, 10)
        .unwrap();
    assert!(!log.incomplete);
    assert_eq!(log.commits.len(), 4);
}

#[test]
fn a_tree_of_folders_alone_stops_at_the_limit_at_once() {
    // Each folder holds the next one ten times, down to an empty one:
    // 10^9 paths and not one file, in a few kilobytes of objects. Without
    // counting folders, git would print nothing for a minute or more.
    let repo = Repo::new();
    let mut tree = repo.git_in(&repo.dir(), &["mktree"], b"");
    for _ in 0..9 {
        let listing: String = (0..10)
            .map(|n| format!("040000 tree {tree}\td{n}\n"))
            .collect();
        tree = repo.git_in(&repo.dir(), &["mktree"], listing.as_bytes());
    }
    let head = repo.git(&["commit-tree", &tree, "-m", "folders"]);
    // A thread, so a git that runs on fails the test instead of hanging it.
    let checkout = repo.checkout();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(checkout.tree(&sha(&head), 100));
    });
    let listed = rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the listing went on past the limit")
        .unwrap();
    assert!(listed.more);
    assert!(listed.entries.is_empty(), "folders are only counted");
}

#[test]
fn folders_count_in_every_branch_that_holds_them() {
    // 40 folders that all hold the same tree, nine folders and a file at
    // the bottom: git keeps that tree once, but lists it 40 times. The
    // copy's plan keeps each folder's path, so few files mustn't mean few
    // entries: 50 are four branches of 11 and part of a fifth.
    let repo = Repo::new();
    let mktree = |lines: String| repo.git_in(&repo.dir(), &["mktree"], lines.as_bytes());
    let mut tree = mktree(format!("100644 blob {}\tf\n", repo.blob(b"x\n")));
    for _ in 0..9 {
        tree = mktree(format!("040000 tree {tree}\td\n"));
    }
    let branches = (10..50).map(|n| format!("040000 tree {tree}\tb{n}\n"));
    let head = repo.git(&["commit-tree", &mktree(branches.collect()), "-m", "x"]);
    let listed = repo.checkout().tree(&sha(&head), 50).unwrap();
    assert!(listed.more);
    assert_eq!(listed.entries.len(), 4);
}

#[test]
fn a_tree_of_long_names_nested_deep_stops_at_the_first_long_path() {
    // 2,048 folders, each named with 1,000 bytes and holding a file: git
    // stores it in a few megabytes and would list it as about 4 GB of
    // paths. It must stop at the first path past the limit, five folders
    // down.
    let repo = Repo::new();
    let file = repo.blob(b"x\n");
    let name = "n".repeat(1000);
    let mut mktree = Command::new("git")
        .env_clear()
        .envs(test_env(&repo.home()))
        .current_dir(repo.dir())
        .args(["mktree", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = mktree.stdin.take().unwrap();
    let mut output = io::BufReader::new(mktree.stdout.take().unwrap());
    let mut tree = String::new();
    for depth in 0..=2048 {
        let folder = if depth == 0 {
            String::new()
        } else {
            format!("040000 tree {tree}\t{name}\n")
        };
        write!(input, "{folder}100644 blob {file}\tf\n\n").unwrap();
        input.flush().unwrap();
        tree.clear();
        output.read_line(&mut tree).unwrap();
        tree.truncate(tree.trim_end().len());
    }
    drop(input);
    assert!(mktree.wait().unwrap().success());
    let head = repo.git(&["commit-tree", &tree, "-m", "deep"]);
    let commit = sha(&head);
    let checkout = repo.checkout();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(checkout.tree(&commit, 10_000));
    });
    let listed = rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the listing went on past the long path");
    assert_eq!(listed, Err(CheckoutError::PathTooLong(sha(&head))));
}

#[test]
fn a_path_is_listed_up_to_the_limit_and_no_further() {
    let repo = Repo::new();
    let file = repo.blob(b"x\n");
    let tree_of = |name: &str| {
        let listing = format!("100644 blob {file}\t{name}\n");
        repo.git_in(&repo.dir(), &["mktree"], listing.as_bytes())
    };
    let longest = "a".repeat(MAX_PATH_BYTES);
    let fits = repo.git(&["commit-tree", &tree_of(&longest), "-m", "fits"]);
    let listed = repo.checkout().tree(&sha(&fits), 10).unwrap();
    assert_eq!(listed.entries.len(), 1);
    assert_eq!(listed.entries[0].path, longest.as_bytes());

    // One byte more is refused, though the record holding it is shorter
    // than the most read of one.
    let over = repo.git(&[
        "commit-tree",
        &tree_of(&format!("{longest}a")),
        "-m",
        "over",
    ]);
    assert_eq!(
        repo.checkout().tree(&sha(&over), 10),
        Err(CheckoutError::PathTooLong(sha(&over)))
    );
    assert_eq!(
        CheckoutError::PathTooLong(sha(&over)).to_string(),
        format!(
            "A path in commit {} is longer than 4,096 bytes, so revu doesn't read its files.",
            &over[..7]
        )
    );
}

#[test]
fn a_record_is_never_read_past_its_limit() {
    // 64 MiB with no NUL: one name, as long as git allows.
    let mut endless = io::BufReader::new(io::Read::take(io::repeat(b'n'), 64 << 20));
    let mut record = Vec::new();
    assert_eq!(
        next_record(&mut endless, &mut record).unwrap(),
        Next::TooLong
    );
    assert_eq!(record.len(), RECORD_BYTES);

    let mut two = io::BufReader::new(&b"first\0last"[..]);
    assert_eq!(next_record(&mut two, &mut record).unwrap(), Next::Record);
    assert_eq!(record, b"first");
    assert_eq!(next_record(&mut two, &mut record).unwrap(), Next::Record);
    assert_eq!(record, b"last");
    assert_eq!(next_record(&mut two, &mut record).unwrap(), Next::End);
}

/// The file git keeps `object` in, unpacked.
fn loose(repo: &Repo, object: &str) -> std::path::PathBuf {
    let file = repo
        .dir()
        .join(".git/objects")
        .join(&object[..2])
        .join(&object[2..]);
    assert!(file.is_file());
    file
}

/// Make the file git keeps `object` in writable: git leaves it read-only.
fn writable(file: &Path) {
    let mut permissions = std::fs::metadata(file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(file, permissions).unwrap();
}

#[test]
fn a_damaged_commit_is_an_error_not_a_missing_one() {
    // Each, git says, is "Not a valid object name", after a line of its
    // own: that one says it's there.
    let repo = Repo::new();
    let other = loose(&repo, &repo.blob(b"other"));
    // What it is, how it's made, and what git says.
    type Damage<'a> = (&'a str, &'a dyn Fn(&Path), &'a str);
    let damage: [Damage; 3] = [
        (
            "corrupt",
            &|file| std::fs::write(file, b"not an object").unwrap(),
            "unable to unpack",
        ),
        (
            "empty",
            &|file| std::fs::write(file, b"").unwrap(),
            "is empty",
        ),
        // Another object's file: sound, but not the commit's.
        (
            "not its own",
            &|file| {
                std::fs::copy(&other, file).unwrap();
            },
            "hash mismatch",
        ),
    ];
    for (n, (what, damage, sign)) in damage.into_iter().enumerate() {
        let head = repo.commit(&[], None, &format!("head {n}"));
        let file = loose(&repo, &head);
        writable(&file);
        damage(&file);
        let found = repo.checkout().has_commit(&sha(&head));
        assert!(
            matches!(&found, Err(CheckoutError::Git(said)) if said.contains(sign)),
            "{what}: {found:?}"
        );
    }
}

/// A commit after `parent` with `message`, by `name` if given.
fn commit_with(repo: &Repo, parent: &str, name: Option<&str>, message: &[u8]) -> String {
    let tree = repo.git(&["write-tree"]);
    let name = name.map(|n| format!("user.name={n}"));
    let mut args = Vec::new();
    if let Some(name) = &name {
        args.extend(["-c", name.as_str()]);
    }
    args.extend(["commit-tree", &tree, "-p", parent, "-F", "-"]);
    repo.git_in(&repo.dir(), &args, message)
}

#[test]
fn a_long_message_comes_back_cut_and_the_log_stops_there() {
    // Three 32 MiB messages: the newest is cut, and git isn't read on
    // through the other two.
    let repo = Repo::new();
    let base = repo.commit(&[], None, "base");
    let message = "m".repeat(32 << 20);
    let mut head = base.clone();
    for _ in 0..3 {
        head = commit_with(&repo, &head, None, message.as_bytes());
    }
    let after = repo.commit(&[], Some(&head), "after");
    let (base, after) = (sha(&base), sha(&after));
    let checkout = repo.checkout();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(checkout.log(&base, &after, 10));
    });
    let log = rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the log went on past the cut")
        .unwrap();
    assert!(log.more, "it stopped, so there may be more");
    assert_eq!(log.commits.len(), 2);
    let (first, cut) = (&log.commits[0], &log.commits[1]);
    assert_eq!(
        (first.message.as_str(), first.author.as_str(), first.cut),
        ("after", "Test", false)
    );
    assert_eq!(cut.sha, sha(&head));
    assert!(cut.cut);
    assert_eq!(cut.author, "Test");
    assert_eq!(cut.message, "m".repeat(MAX_MESSAGE_BYTES));
}

#[test]
fn a_head_or_base_over_the_limit_is_refused() {
    let repo = Repo::new();
    let base = repo.commit(&[], None, "base");
    let huge = commit_with(&repo, &base, None, "m".repeat(2 << 20).as_bytes());
    let (base, huge) = (sha(&base), sha(&huge));
    let checkout = repo.checkout();
    let too_large = Err(CheckoutError::CommitTooLarge(huge.clone()));
    assert_eq!(checkout.tree(&huge, 10).map(|_| ()), too_large);
    assert_eq!(checkout.log(&base, &huge, 10).map(|_| ()), too_large);
    let after = sha(&repo.commit(&[], Some(huge.as_str()), "after"));
    assert_eq!(checkout.log(&huge, &after, 10).map(|_| ()), too_large);
    // Just under it is read.
    let header = repo
        .git(&["cat-file", "-s", base.as_str()])
        .parse::<u64>()
        .unwrap();
    let fits = "m".repeat((MAX_COMMIT_BYTES - header - 64) as usize);
    let fits = sha(&commit_with(&repo, base.as_str(), None, fits.as_bytes()));
    assert!(checkout.tree(&fits, 10).is_ok());
    assert_eq!(
        CheckoutError::CommitTooLarge(huge.clone()).to_string(),
        format!(
            "Commit {} is larger than 1 MiB (its message, most likely), so revu doesn't read it.",
            huge.short()
        )
    );
}

#[test]
fn a_tag_is_sized_as_the_commit_it_names() {
    // A tag of a few bytes names a 2 MiB commit: the commit is what
    // git would load.
    let repo = Repo::new();
    let base = repo.commit(&[], None, "base");
    let huge = commit_with(&repo, &base, None, "m".repeat(2 << 20).as_bytes());
    let tag = repo.git_in(
        &repo.dir(),
        &["mktag"],
        format!("object {huge}\ntype commit\ntag t\ntagger T <t@example.com> 0 +0000\n\nt\n")
            .as_bytes(),
    );
    assert_eq!(
        repo.checkout().tree(&sha(&tag), 10).map(|_| ()),
        Err(CheckoutError::CommitTooLarge(sha(&tag)))
    );
}

#[test]
fn a_file_isnt_read_at_a_size_the_tree_didnt_give() {
    let repo = Repo::new();
    let blob = repo.blob(b"four");
    let head = repo.commit(&[("100644", &blob, b"f")], None, "one");
    let checkout = repo.checkout();
    let mut entry = checkout.tree(&sha(&head), 10).unwrap().entries.remove(0);
    entry.size = 3;
    let read = checkout.read(&sha(&head), &[entry], &mut |_, _| {
        panic!("read past what was planned")
    });
    assert!(
        matches!(&read, Err(CheckoutError::Git(said)) if said.contains("a size the tree didn't give")),
        "{read:?}"
    );
}

#[test]
fn a_long_name_comes_back_cut_and_the_log_stops_there() {
    let repo = Repo::new();
    let base = repo.commit(&[], None, "base");
    let long = commit_with(&repo, &base, Some(&"n".repeat(1000)), b"named");
    let log = repo.checkout().log(&sha(&base), &sha(&long), 10).unwrap();
    assert!(log.more);
    assert_eq!(log.commits.len(), 1);
    let cut = &log.commits[0];
    assert!(cut.cut);
    assert_eq!(cut.author, "n".repeat(MAX_NAME_BYTES));
    assert_eq!(
        (cut.date.as_str(), cut.message.as_str()),
        ("", ""),
        "not read"
    );
}

#[test]
fn a_field_is_never_read_past_its_limit() {
    // 256 MiB of message, then the next field.
    let huge = io::Read::chain(
        io::Read::take(io::repeat(b'm'), 256 << 20),
        &b"\0next\0"[..],
    );
    let mut stdout = io::BufReader::new(huge);
    let mut field = Vec::new();
    assert_eq!(
        next_field(&mut stdout, 1000, &mut field).unwrap(),
        Field::Cut
    );
    assert_eq!(field.len(), 1000);
    assert!(
        field.capacity() < 64 * 1024,
        "{} bytes held",
        field.capacity()
    );
    // The rest is left unread.
    let mut rest = [0; 4];
    io::Read::read_exact(&mut stdout, &mut rest).unwrap();
    assert_eq!(rest, *b"mmmm");

    // Exactly the limit is whole, one more is cut; output that stops
    // inside a field isn't either.
    let mut exact = io::BufReader::new(&b"abc\0abcd\0"[..]);
    assert_eq!(next_field(&mut exact, 3, &mut field).unwrap(), Field::Whole);
    assert_eq!(field, b"abc");
    assert_eq!(next_field(&mut exact, 3, &mut field).unwrap(), Field::Cut);
    assert_eq!(field, b"abc");
    let mut unended = io::BufReader::new(&b"ab"[..]);
    assert_eq!(
        next_field(&mut unended, 3, &mut field).unwrap(),
        Field::Unended
    );
    assert_eq!(next_field(&mut unended, 3, &mut field).unwrap(), Field::End);
}

#[test]
fn a_log_that_isnt_four_fields_a_commit_isnt_read() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let read = |out: &[u8]| read_log(&mut io::BufReader::new(out)).unwrap();
    let commit = format!("{sha}\0Ann\02026-01-01T00:00:00Z\0Fix it\n\0");
    let listed = read(commit.as_bytes()).unwrap();
    assert!(!listed.stopped);
    assert_eq!(listed.commits.len(), 1);
    assert_eq!(
        (
            listed.commits[0].author.as_str(),
            listed.commits[0].date.as_str(),
            listed.commits[0].message.as_str()
        ),
        ("Ann", "2026-01-01T00:00:00Z", "Fix it")
    );
    assert_eq!(
        read(b""),
        Some(LogRead {
            commits: Vec::new(),
            stopped: false
        })
    );
    // git writes the hash and the date: either one odd is no log of git's.
    let long_date = format!("{sha}\0Ann\0{}\0Fix it\0", "9".repeat(200));
    for odd in [
        long_date.as_str(),
        "not a hash\0Ann\0date\0Fix it\0",
        &format!("{sha}\0Ann\0date\0"),
        &format!("{sha}\0Ann\0date\0no end"),
    ] {
        assert_eq!(read(odd.as_bytes()), None, "{odd:?}");
    }
    // A cut message ends the listing, whatever follows.
    let long = format!(
        "{sha}\0Ann\0date\0{}\0{commit}",
        "m".repeat(MAX_MESSAGE_BYTES + 1)
    );
    let listed = read(long.as_bytes()).unwrap();
    assert!(listed.stopped);
    assert_eq!(listed.commits.len(), 1);
    assert!(listed.commits[0].cut);
}

#[test]
fn text_is_cut_to_its_limit_once_made() {
    let mut cut = false;
    // Every byte that isn't UTF-8 becomes three: 300 of them make 900.
    let made = text(&[0xff; 300], false, MAX_NAME_BYTES, &mut cut);
    assert!(cut);
    assert!(made.len() <= MAX_NAME_BYTES, "{} bytes", made.len());
    assert_eq!(made, "\u{fffd}".repeat(MAX_NAME_BYTES / 3));
    let mut cut = false;
    assert_eq!(text(b"Ann", false, MAX_NAME_BYTES, &mut cut), "Ann");
    assert!(!cut);
}

#[test]
fn text_cut_inside_a_character_drops_that_character() {
    let text = "aé".as_bytes();
    assert_eq!(lossy(&text[..2], true), "a");
    // Not cut: the bytes were the author's, broken or not.
    assert_eq!(lossy(&text[..2], false), "a\u{fffd}");
}

#[cfg(unix)]
#[test]
fn an_unreadable_commit_is_an_error_not_a_missing_one() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new();
    let head = repo.commit(&[], None, "head");
    let file = loose(&repo, &head);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::File::open(&file).is_ok() {
        // Run as root: nothing is unreadable.
        return;
    }
    let found = repo.checkout().has_commit(&sha(&head));
    // Put back, so the folder can be cleaned up.
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
    assert!(
        matches!(&found, Err(CheckoutError::Git(said)) if said.contains("unable to open")),
        "{found:?}"
    );
}

#[test]
fn a_folder_that_isnt_there_is_said_so() {
    let repo = Repo::new();
    let gone = repo.root.path().join("gone");
    let checkout = GitCheckout::with(&gone, test_env(&repo.home()));
    let any = sha("0123456789abcdef0123456789abcdef01234567");
    assert_eq!(
        checkout.has_commit(&any),
        Err(CheckoutError::MissingFolder(gone.display().to_string()))
    );
    // Still told apart from a missing git.
    let mut no_git = repo.checkout();
    no_git.program = repo.root.path().join("no-such-git");
    assert!(
        matches!(no_git.has_commit(&any), Err(CheckoutError::Run(why)) if why.contains("isn't installed")),
    );
}

#[test]
fn a_commit_the_clone_lacks_is_said_so() {
    let repo = Repo::new();
    let base = repo.commit(&[], None, "base");
    let checkout = repo.checkout();
    let absent = sha("0123456789abcdef0123456789abcdef01234567");
    assert_eq!(checkout.has_commit(&sha(&base)), Ok(true));
    assert_eq!(checkout.has_commit(&absent), Ok(false));
    assert_eq!(
        checkout.tree(&absent, 10),
        Err(CheckoutError::MissingCommit(absent.clone()))
    );
    assert_eq!(
        checkout.log(&absent, &sha(&base), 10),
        Err(CheckoutError::MissingCommit(absent.clone()))
    );
    assert_eq!(
        checkout.log(&sha(&base), &absent, 10),
        Err(CheckoutError::MissingCommit(absent.clone()))
    );
    // A blob isn't a commit.
    let blob = repo.blob(b"x");
    assert_eq!(checkout.has_commit(&sha(&blob)), Ok(false));
    assert_eq!(
        CheckoutError::MissingCommit(absent).to_string(),
        "The checkout doesn't have commit 0123456."
    );
}

#[test]
fn a_folder_outside_any_repository_is_said_so() {
    let repo = Repo::new();
    let elsewhere = repo.root.path().join("home");
    let checkout = GitCheckout::with(&elsewhere, test_env(&repo.home()));
    let any = sha("0123456789abcdef0123456789abcdef01234567");
    assert_eq!(
        checkout.has_commit(&any),
        Err(CheckoutError::NotARepository(
            elsewhere.display().to_string()
        ))
    );
    assert!(matches!(
        checkout.tree(&any, 10),
        Err(CheckoutError::NotARepository(_))
    ));
}

#[test]
fn the_log_lists_the_pull_requests_commits_newest_first() {
    let repo = Repo::new();
    let base = repo.commit(&[], None, "base");
    let first = repo.commit(&[], Some(&base), "first\n\nwith a body\nof two lines");
    let second = repo.commit(&[], Some(&first), "second");
    let checkout = repo.checkout();
    let log = checkout.log(&sha(&base), &sha(&second), 10).unwrap();
    assert!(!log.incomplete);
    assert!(!log.more);
    let log = log.commits;
    let got: Vec<(&str, &str, &str)> = log
        .iter()
        .map(|c| (c.sha.as_str(), c.author.as_str(), c.message.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (second.as_str(), "Test", "second"),
            (first.as_str(), "Test", "first\n\nwith a body\nof two lines"),
        ]
    );
    assert!(log[0].date.contains('T'), "{}", log[0].date);
    let cut = checkout.log(&sha(&base), &sha(&second), 1).unwrap();
    assert!(cut.more);
    assert!(
        !checkout.log(&sha(&base), &sha(&second), 2).unwrap().more,
        "exactly all"
    );
    let log = cut.commits;
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].sha.as_str(), second);
    assert_eq!(
        checkout.log(&sha(&second), &sha(&second), 10),
        Ok(Log::default())
    );
}

#[test]
fn a_partial_clone_isnt_filled_from_the_network() {
    let source = Repo::new();
    let blob = source.blob(b"only in the source\n");
    let head = source.commit(&[("100644", &blob, b"file")], None, "one");
    source.git(&["update-ref", "refs/heads/main", &head]);
    source.git(&["config", "uploadpack.allowFilter", "true"]);
    let clone = source.clone_with(&["--filter=blob:none"], "clone");
    let checkout = GitCheckout::with(&clone, test_env(&source.home()));
    let commit = sha(&head);
    assert_eq!(checkout.has_commit(&commit), Ok(true));
    // Listing it would need the file's size.
    assert_eq!(
        checkout.tree(&commit, 10),
        Err(CheckoutError::MissingObjects(commit.clone()))
    );
    // Reading it, from an entry listed elsewhere.
    let entry = TreeEntry {
        path: b"file".to_vec(),
        kind: EntryKind::File,
        size: 19,
        id: ObjectId::new(&blob).unwrap(),
    };
    let read = checkout.read(&commit, std::slice::from_ref(&entry), &mut |_, _| {
        panic!("the file was fetched")
    });
    assert_eq!(read, Err(CheckoutError::MissingObjects(commit.clone())));

    // Without `GIT_NO_LAZY_FETCH`, should a git not honour it, git tries
    // to fetch, and the transport is refused: the same answer, even when
    // the reviewer's own config allows it.
    std::fs::write(
        source.home().join(".gitconfig"),
        "[protocol \"file\"]\n\tallow = always\n[protocol]\n\tallow = always\n",
    )
    .unwrap();
    let mut old = checkout.clone();
    old.env.retain(|(k, _)| k != "GIT_NO_LAZY_FETCH");
    assert_eq!(
        old.tree(&commit, 10),
        Err(CheckoutError::MissingObjects(commit.clone()))
    );
    let read = old.read(&commit, &[entry], &mut |_, _| {
        panic!("the file was fetched")
    });
    assert_eq!(read, Err(CheckoutError::MissingObjects(commit)));
    // A commit it lacks: git tries to fetch it too, and is refused. It's
    // still just not there.
    let absent = sha("0123456789abcdef0123456789abcdef01234567");
    assert_eq!(old.has_commit(&absent), Ok(false));
    assert_eq!(
        old.tree(&absent, 10),
        Err(CheckoutError::MissingCommit(absent.clone()))
    );
    assert_eq!(checkout.has_commit(&absent), Ok(false));

    // Still missing: nothing was fetched.
    let mut check = Command::new("git");
    check
        .env_clear()
        .envs(test_env(&source.home()))
        .env("GIT_NO_LAZY_FETCH", "1")
        .current_dir(&clone)
        .args(["-c", "protocol.allow=never", "cat-file", "-e", &blob])
        .stderr(Stdio::null());
    assert!(!check.status().unwrap().success(), "the file was fetched");
}

#[test]
fn git_variables_in_revus_environment_dont_reach_git() {
    let repo = Repo::new();
    let other = Repo::new();
    let theirs = other.commit(&[], None, "the other repository's");
    let mut env = test_env(&repo.home());
    env.push(("GIT_DIR".into(), other.dir().join(".git").into()));
    env.push((
        "GIT_CONFIG_PARAMETERS".into(),
        "'protocol.allow'='always'".into(),
    ));
    env.push(("GIT_NO_LAZY_FETCH".into(), "0".into()));
    let checkout = GitCheckout::with(repo.dir(), env.clone());
    assert_eq!(checkout.has_commit(&sha(&theirs)), Ok(false));

    let passed = super::env(&env);
    let names: Vec<String> = passed
        .iter()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    assert!(
        !names
            .iter()
            .any(|n| n == "GIT_DIR" || n == "GIT_CONFIG_PARAMETERS"),
        "{names:?}"
    );
    assert!(
        passed.contains(&("GIT_NO_LAZY_FETCH".into(), "1".into())),
        "{passed:?}"
    );
    assert_eq!(
        names.iter().filter(|n| *n == "GIT_NO_LAZY_FETCH").count(),
        1
    );
}

#[test]
fn git_starts_from_an_empty_environment() {
    // Cargo gives every test its own variables: none may reach git. An
    // alias that prints the environment shows what git got.
    assert!(std::env::vars_os().any(|(k, _)| k.to_string_lossy().starts_with("CARGO")));
    let repo = Repo::new();
    let checkout = GitCheckout::new(repo.dir());
    let out = checkout
        .command(&["-c", "alias.show-env=!env", "show-env"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let env = String::from_utf8_lossy(&out.stdout);
    assert!(!env.lines().any(|l| l.starts_with("CARGO")), "{env}");
    assert!(env.lines().any(|l| l == "GIT_NO_LAZY_FETCH=1"), "{env}");
}

#[test]
fn every_call_is_offline_and_runs_nothing_else() {
    let args = arguments(&["log"]);
    assert_eq!(args[0], "--no-pager");
    assert_eq!(args.last(), Some(&"log"));
    let configs: Vec<&str> = args
        .windows(2)
        .filter(|w| w[0] == "-c")
        .map(|w| w[1])
        .collect();
    for needed in [
        "protocol.allow=never",
        "core.fsmonitor=false",
        "log.showSignature=false",
        "safe.bareRepository=explicit",
    ] {
        assert!(configs.contains(&needed), "{needed} in {configs:?}");
    }
    assert!(configs.iter().any(|c| c.starts_with("core.hooksPath=")));
}

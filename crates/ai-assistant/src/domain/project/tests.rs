use super::*;
use crate::domain::{CommitInfo, ObjectId};

fn sha(hex: &str) -> CommitSha {
    CommitSha::new(hex).unwrap()
}

const HEAD: &str = "1111111111111111111111111111111111111111";
const BASE: &str = "2222222222222222222222222222222222222222";

fn entry(path: &[u8], kind: EntryKind, size: u64) -> TreeEntry {
    TreeEntry {
        path: path.to_vec(),
        kind,
        size,
        id: ObjectId::new("3333333333333333333333333333333333333333").unwrap(),
    }
}

fn file(path: &str, size: u64) -> TreeEntry {
    entry(path.as_bytes(), EntryKind::File, size)
}

fn tree(entries: Vec<TreeEntry>) -> Tree {
    Tree {
        entries,
        more: false,
    }
}

fn copied(plan: &CopyPlan) -> Vec<&str> {
    plan.files.iter().map(|(path, _)| path.as_str()).collect()
}

#[test]
fn ordinary_paths_are_kept_as_they_are() {
    for path in [
        "src/main.rs",
        ".github/workflows/ci.yml",
        "docs/naïve café.md",
        "a..b",
        "..hidden",
        ".gitignore",
        ".gitmodules",
        "git",
        "my.git",
        "console.log",
        "COM10",
        "LPT0",
        "auxiliary.rs",
        "日本語/ファイル.txt",
    ] {
        let parsed = ProjectPath::parse(path.as_bytes());
        assert_eq!(
            parsed.as_ref().map(ProjectPath::as_str),
            Ok(path),
            "{path:?}"
        );
    }
    let parsed = ProjectPath::parse(b"a/b/c").unwrap();
    assert_eq!(parsed.parts().collect::<Vec<_>>(), ["a", "b", "c"]);
}

#[test]
fn paths_that_could_escape_plant_git_config_or_change_on_windows_are_refused() {
    let cases: &[(&[u8], PathProblem)] = &[
        (b"\xff\xfe", PathProblem::NotUtf8),
        (b"", PathProblem::Climbs),
        (b"..", PathProblem::Climbs),
        (b"../x", PathProblem::Climbs),
        (b"a/../../x", PathProblem::Climbs),
        (b"a/./b", PathProblem::Climbs),
        (b"a//b", PathProblem::Climbs),
        (b"/etc/passwd", PathProblem::Climbs),
        (b"a/", PathProblem::Climbs),
        (b".git", PathProblem::Git),
        (b".git/config", PathProblem::Git),
        (b"sub/.GIT/hooks/pre-commit", PathProblem::Git),
        (b".Git", PathProblem::Git),
        (b".git.", PathProblem::Git),
        (b".git ", PathProblem::Git),
        (b".git. . ", PathProblem::Git),
        (b"GIT~1/config", PathProblem::Git),
        (b"git~12", PathProblem::Git),
        // HFS+ ignores some invisible characters: `.g\u{200c}it` is `.git`.
        (".g\u{200c}it".as_bytes(), PathProblem::Character),
        (b"a\\..\\b", PathProblem::Character),
        (b"C:x", PathProblem::Character),
        (b".git::$INDEX_ALLOCATION", PathProblem::Character),
        (b"what?", PathProblem::Character),
        (b"a\nb", PathProblem::Character),
        (b"a\x1b[31mb", PathProblem::Character),
        (b"a\0b", PathProblem::Character),
        ("evil\u{202e}txt.rs".as_bytes(), PathProblem::Character),
        (b"name.", PathProblem::Trailing),
        (b"name ", PathProblem::Trailing),
        (b"dir./x", PathProblem::Trailing),
        (b"CON", PathProblem::Reserved),
        (b"con.txt", PathProblem::Reserved),
        (b"src/Nul.rs", PathProblem::Reserved),
        (b"aux .c", PathProblem::Reserved),
        (b"COM1", PathProblem::Reserved),
        (b"lpt9.log", PathProblem::Reserved),
        ("COM\u{b9}".as_bytes(), PathProblem::Reserved),
        (b"CONIN$", PathProblem::Reserved),
    ];
    for (path, problem) in cases {
        assert_eq!(
            ProjectPath::parse(path),
            Err(*problem),
            "{:?}",
            String::from_utf8_lossy(path)
        );
    }
    let long = "x".repeat(MAX_PART_BYTES + 1);
    assert_eq!(ProjectPath::parse(long.as_bytes()), Err(PathProblem::Long));
    assert!(ProjectPath::parse("x".repeat(MAX_PART_BYTES).as_bytes()).is_ok());
}

#[test]
fn links_submodules_and_bad_paths_are_listed_not_copied() {
    let plan = plan(
        &tree(vec![
            file("README.md", 10),
            entry(b"link", EntryKind::Symlink, 9),
            entry(b"vendor/lib", EntryKind::Submodule, 0),
            file(".git/config", 10),
            entry(b"run.sh", EntryKind::Executable, 5),
        ]),
        &CopyLimits::default(),
    );
    assert_eq!(copied(&plan), ["README.md", "run.sh"]);
    assert_eq!(plan.bytes, 15);
    let left: Vec<(&str, Left)> = plan
        .left_out
        .iter()
        .map(|l| (l.path.as_str(), l.why))
        .collect();
    assert_eq!(
        left,
        [
            ("link", Left::Link),
            ("vendor/lib", Left::Submodule),
            (".git/config", Left::Path(PathProblem::Git)),
        ]
    );
}

#[test]
fn files_over_the_limits_are_left_out_and_the_rest_go_on() {
    // Twice the total is read: binaries among the files don't count.
    let limits = CopyLimits {
        file_bytes: 100,
        total_bytes: 125,
        ..CopyLimits::default()
    };
    let plan = plan(
        &tree(vec![
            file("a", 100),
            file("big", 101),
            file("b", 100),
            file("c", 100),
            file("d", 50),
            file("e", 1),
        ]),
        &limits,
    );
    // `c` would pass the total; `d` still fits after it, `e` doesn't.
    assert_eq!(copied(&plan), ["a", "b", "d"]);
    assert_eq!(plan.bytes, 250);
    let left: Vec<(&str, Left)> = plan
        .left_out
        .iter()
        .map(|l| (l.path.as_str(), l.why))
        .collect();
    assert_eq!(
        left,
        [("big", Left::Large), ("c", Left::Total), ("e", Left::Total)]
    );
}

#[test]
fn paths_that_are_one_where_case_is_ignored_are_copied_once() {
    let plan = plan(
        &tree(vec![
            file("Makefile", 1),
            file("README", 1),
            file("docs/a.md", 1),
            file("makefile", 1),
            // A file where a folder is needed, and the other way.
            file("readme/x", 1),
            file("readme/y/a", 1),
            file("readme/y/b", 1),
            file("README/Y", 1),
            file("DOCS", 1),
            file("Docs/b.md", 1),
        ]),
        &CopyLimits::default(),
    );
    assert_eq!(
        copied(&plan),
        ["Makefile", "README", "docs/a.md", "Docs/b.md"]
    );
    let clashes: Vec<&str> = plan
        .left_out
        .iter()
        .filter(|l| l.why == Left::Clash)
        .map(|l| l.path.as_str())
        .collect();
    assert_eq!(
        clashes,
        [
            "makefile",
            "readme/x",
            "readme/y/a",
            "readme/y/b",
            "README/Y",
            "DOCS"
        ]
    );
    // Nothing left out counts against the total.
    assert_eq!(plan.bytes, 4);
}

#[test]
fn a_left_out_path_is_shown_cleaned_and_cut() {
    let shown = LeftOut::new(b"a\x1b[31m\xffb\xe2\x80\xaex", Left::Binary);
    assert_eq!(shown.path, "a[31m\u{fffd}bx");
    let long = LeftOut::new("é".repeat(300).as_bytes(), Left::Large);
    assert_eq!(long.path, format!("{}…", "é".repeat(200)));
}

#[test]
fn binary_is_a_nul_near_the_start() {
    assert!(is_binary(b"PK\x03\x04\0\0"));
    assert!(!is_binary(b"plain text\n"));
    let mut late = vec![b'a'; 8000];
    late.push(0);
    assert!(!is_binary(&late), "past the first 8,000 bytes");
}

#[test]
fn the_manifest_says_what_was_copied_and_what_was_left_out() {
    let head = sha(HEAD);
    let left = vec![
        LeftOut::new(b"link", Left::Link),
        LeftOut::new(b"logo.png", Left::Binary),
    ];
    assert_eq!(
        manifest(&head, 2, 1234, false, &left),
        format!(
            "The project as of commit {HEAD}: 2 files copied, 1.2 KB.\n\n\
             Left out (2):\n- link: a symbolic link\n- logo.png: binary\n"
        )
    );
    assert_eq!(
        manifest(&head, 1, 1, true, &[]),
        format!(
            "The project as of commit {HEAD}: 1 file copied, 1 byte.\n\
             The tree has more entries than revu lists, so some files weren't looked at.\n\
             Nothing was left out.\n"
        )
    );
    let many: Vec<LeftOut> = (0..MAX_LISTED_LEFT_OUT + 3)
        .map(|n| LeftOut::new(format!("f{n}").as_bytes(), Left::Large))
        .collect();
    let text = manifest(&head, 0, 0, false, &many);
    assert_eq!(
        text.lines().filter(|l| l.starts_with("- f")).count(),
        MAX_LISTED_LEFT_OUT
    );
    assert!(text.ends_with("- and 3 more\n"), "{text}");
    assert!(manifest(&head, 0, 12_345_678, false, &[]).contains("12.3 MB"));
}

fn commit(message: &str, cut: bool) -> CommitInfo {
    CommitInfo {
        sha: sha(HEAD),
        author: "Ann\u{202e}".into(),
        date: "2026-01-01T00:00:00Z".into(),
        message: message.into(),
        cut,
    }
}

#[test]
fn the_commits_are_listed_cleaned() {
    let log = Ok(Log {
        commits: vec![
            commit("Fix it\n\nThe \x1b[2Jbody", false),
            commit("Long", true),
        ],
        more: true,
        incomplete: false,
    });
    assert_eq!(
        commits(&log, Some(&sha(BASE))),
        format!(
            "commit {HEAD}\nAuthor: Ann\nDate:   2026-01-01T00:00:00Z\n\n    Fix it\n    \n    The [2Jbody\n\n\
             commit {HEAD}\nAuthor: Ann\nDate:   2026-01-01T00:00:00Z\n\n    Long\n    (cut: longer than revu reads)\n\n\
             There may be more commits than are listed.\n"
        )
    );
    let shallow = Ok(Log {
        commits: Vec::new(),
        more: false,
        incomplete: true,
    });
    let text = commits(&shallow, Some(&sha(BASE)));
    assert!(text.starts_with("The clone is shallow"), "{text}");
    assert!(text.ends_with("No commits are listed.\n"), "{text}");
}

#[test]
fn commits_that_cant_be_listed_say_why() {
    let base = sha(BASE);
    let text = commits(
        &Err(CheckoutError::MissingCommit(base.clone())),
        Some(&base),
    );
    assert!(
        text.contains(&format!(
            "doesn't have the base branch's commit {BASE}, as when the base branch moved"
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!("git fetch <remote> {BASE}")),
        "{text}"
    );
    let text = commits(
        &Err(CheckoutError::CommitTooLarge(base.clone())),
        Some(&base),
    );
    assert_eq!(
        text,
        "The pull request's commits aren't listed: Commit 2222222 is larger than 1 MiB (its \
         message, most likely), so revu doesn't read it.\n"
    );
}

#[test]
fn files_an_agent_may_load_as_instructions_are_left_out() {
    let plan = plan(
        &tree(vec![
            file("CLAUDE.md", 1),
            file("docs/claude.MD", 1),
            file("CLAUDE.local.md", 1),
            file(".claude/settings.json", 1),
            file("pkg/.CLAUDE/skills/x/SKILL.md", 1),
            file(".mcp.json", 1),
            file("sub/.MCP.json", 1),
            // As a disk that ignores case sees them: `ſ` is `s`.
            file("a/.mcp.j\u{17f}on", 1),
            // Devin's. It runs the commands set in the first two folders.
            file(".devin/hooks.v1.json", 1),
            file("pkg/.Devin/config.json", 1),
            file(".cognition/hooks.v1.json", 1),
            file("pkg/.Cognition/config.json", 1),
            file(".agents/skills/review/SKILL.md", 1),
            file("pkg/.Agents/agents/helper.md", 1),
            file("AGENTS.md", 1),
            file("docs/agents.MD", 1),
            file("AGENTS.local.md", 1),
            file("agent.md", 1),
            file("pkg/.WindsurfRules", 1),
            // Names an agent doesn't load stay.
            file("claude.rs", 1),
            file("CLAUDE.md.bak", 1),
            file("docs/claude/notes.md", 1),
            file("devin/agents.rs", 1),
            file("agents/skills/list.md", 1),
            file("cognition/hooks.v1.json", 1),
            file(".github/workflows/ci.yml", 1),
        ]),
        &CopyLimits::default(),
    );
    assert_eq!(
        copied(&plan),
        [
            "claude.rs",
            "CLAUDE.md.bak",
            "docs/claude/notes.md",
            "devin/agents.rs",
            "agents/skills/list.md",
            "cognition/hooks.v1.json",
            ".github/workflows/ci.yml"
        ]
    );
    assert!(plan.left_out.iter().all(|l| l.why == Left::AgentConfig));
    assert_eq!(plan.left_out.len(), 19);
}

#[test]
fn names_a_disk_folds_together_are_copied_once() {
    let folded = plan(
        &tree(vec![
            file("class.rs", 1),
            file("cla\u{17f}s.rs", 1),
            file("stra\u{df}e.txt", 1),
            file("strasse.txt", 1),
            // Capital sharp s: lower case first, or it stays one letter.
            file("STRA\u{1e9e}E.TXT", 1),
            file("\u{212a}elvin", 1),
            file("kelvin", 1),
            file("\u{fb01}le", 1),
            file("FILE", 1),
        ]),
        &CopyLimits::default(),
    );
    assert_eq!(
        copied(&folded),
        ["class.rs", "stra\u{df}e.txt", "\u{212a}elvin", "\u{fb01}le"]
    );
    assert_eq!(folded.left_out.len(), 5);
    assert!(folded.left_out.iter().all(|l| l.why == Left::Clash));

    // One character or two for `é`: both are planned. The disk is what
    // knows they're one, and the copy creates a file only if it isn't
    // there (part 2b).
    let both = plan(
        &tree(vec![file("caf\u{e9}", 1), file("cafe\u{301}", 1)]),
        &CopyLimits::default(),
    );
    assert_eq!(both.files.len(), 2);
}

#[test]
fn a_path_is_judged_the_same_whatever_came_before_it() {
    // A folder's name is checked once for all that's in it. That mustn't
    // let a path through, such as the second one in a `.claude` folder.
    let paths: [&[u8]; 25] = [
        b"a",
        b"a/b",
        b"a/b/c",
        b"a/bc/d",
        b"ab/c",
        b".claude/a",
        b".claude/b",
        b"a/.claude/b",
        b"a/.claude/b/c",
        b"a/CLAUDE.md",
        b"a/CLAUDE.md/b",
        b"a/.git/config",
        b"a/.git/hooks/b",
        b"a/.gitignore",
        b"a/../b",
        b"a/../c",
        b"a//b",
        b"a//c",
        b"a/b./c",
        b"a/b./d",
        b"a/\xff/b",
        b"a/\xff/c",
        "a/\u{e9}/b".as_bytes(),
        "a/\u{e8}/b".as_bytes(),
        b"",
    ];
    // Why the last of `entries` is left out, if it is.
    let left = |entries: &[&[u8]]| {
        let path = *entries.last().unwrap();
        let entries = entries.iter().map(|p| entry(p, EntryKind::File, 1));
        let plan = plan(&tree(entries.collect()), &CopyLimits::default());
        let copied = copied(&plan).iter().any(|p| p.as_bytes() == path);
        (!copied).then(|| plan.left_out.last().unwrap().why)
    };
    for path in paths {
        let alone = left(&[path]);
        for before in paths.into_iter().filter(|before| *before != path) {
            let after = left(&[before, path]);
            let clash = alone.is_none() && after == Some(Left::Clash);
            assert!(
                after == alone || clash,
                "{:?} after {:?}: {after:?}, but alone {alone:?}",
                String::from_utf8_lossy(path),
                String::from_utf8_lossy(before),
            );
        }
    }
}

#[test]
fn only_whole_folders_are_shared() {
    for (before, path, shared) in [
        ("", "a/b", ""),
        ("a/b/c", "a/b/d", "a/b/"),
        ("a/b/c", "a/b", "a/"),
        ("a/b", "a/b/c", "a/"),
        ("a/b", "a/bc/d", "a/"),
        ("ab/c", "a/c", ""),
        ("\u{e9}/a", "\u{e8}/a", ""),
    ] {
        assert_eq!(
            &path[..shared_folders(before, path)],
            shared,
            "{path} after {before}"
        );
    }
}

#[test]
fn a_deep_tree_takes_few_steps_for_each_file() {
    // Steps, not seconds, so a slow machine can't fail it.
    let steps_after = |first: Vec<TreeEntry>, names: &[&str]| {
        let folders = "d/".repeat(2000);
        let files = names.iter().map(|n| file(&format!("{folders}{n}"), 1));
        let tree = tree(first.into_iter().chain(files).collect());
        plan_in_steps(&tree, &CopyLimits::default()).1
    };
    let steps = |names: &[&str]| steps_after(vec![], names);
    // The first file's names and folders are all new. Another one there
    // takes two: its name, and the folder both are in.
    assert_eq!(steps(&["a"]), 2001 + 2000);
    assert_eq!(steps(&["a", "b", "c"]), 2001 + 2000 + 2 + 2);
    // One left out for a name takes one, whether that's its own name or a
    // folder's, and whether or not a file there passed.
    assert_eq!(steps(&["x.", "y.", "z."]), 2001 + 1 + 1);
    assert_eq!(
        steps(&[".claude/a", ".claude/b", ".claude/c"]),
        2001 + 1 + 1
    );
    assert_eq!(steps(&["a", ".claude/b", "c"]), 2001 + 2000 + 1 + 2);
    // In a folder that can't be made, as a file has its name, each other one
    // takes two as well.
    let clash = steps_after(vec![file("D", 1)], &["a", "b", "c"]);
    assert_eq!(clash, 1 + 2001 + 2000 + 2 + 2);
}

//! How `devin` is started: its options, its settings, its environment and
//! the folders it takes for the reviewer's own. Here, so the lock-down can
//! be read in one place and tested.

use std::fs;
use std::io;
use std::path::{Path, PathBuf, is_separator};

use serde_json::json;

use crate::adapter::process::{Env, SECRETS, folder, only};

/// The only tools the agent gets: it reads and searches files, each time
/// only if revu allows it.
pub const TOOLS: [&str; 3] = ["read", "grep", "find_file_by_name"];

/// The mode the agent runs in: it answers questions, and changes nothing.
pub const MODE: &str = "ask";

/// Run the agent inside this process: by default it runs in one all of the
/// user's `devin`s share, which killing this one wouldn't stop.
pub const ARGS: [&str; 3] = ["acp", "--process-model", "in-process"];

/// What prints the options `devin acp` has.
pub const HELP: [&str; 2] = ["acp", "--help"];

/// Options revu relies on. They came after every setting in [`settings`],
/// so a `devin` that has them knows those too.
pub const REQUIRED_OPTIONS: [&str; 2] = ["--process-model", "in-process"];

/// Every other tool known to exist, turned off by name.
const OFF: &[&str] = &[
    "exec",
    "get_output",
    "kill_shell",
    "write_to_process",
    "edit",
    "MultiEdit",
    "write",
    "apply_patch",
    "notebook_edit",
    "notebook_read",
    "web",
    "webfetch",
    "web_search",
    "browser",
    "browser_preview",
    "close_browser_preview",
    "browser_tab",
    "read_page_content",
    "code_search",
    "find_code_context",
    "computer",
    "run_subagent",
    "read_subagent",
    "skill",
    "ask_user_question",
    "exit_plan_mode",
    "todo_write",
    "request_scope",
    "add_workspace_directory",
    "mcp_call_tool",
    "mcp_list_servers",
    "mcp_list_tools",
    "mcp_read_resource",
];

/// The folder the agent runs in, in a session's.
pub const WORK: &str = "work";

/// What `devin` takes for the reviewer's folders, each in a session's.
const FOLDERS: [(&str, &str); 5] = [
    ("HOME", "home"),
    ("XDG_CONFIG_HOME", "config"),
    ("XDG_DATA_HOME", "data"),
    ("XDG_CACHE_HOME", "cache"),
    ("TMPDIR", "tmp"),
];

/// What `devin` needs to run and to sign in, and nothing else: no GitHub
/// token, no cloud credentials, nothing from revu's own environment. Not
/// `SHELL` either, which `devin` would start to read its settings.
const PASSED: [&str; 15] = [
    "PATH",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    API_KEY,
    // Networks that need a proxy.
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
];

/// Where `devin` takes a key from, instead of its stored login.
const API_KEY: &str = "WINDSURF_API_KEY";

/// What of `parent` is passed on. An empty key is none: it would only be
/// used instead of the login.
fn passed(parent: &Env) -> Env {
    let mut passed = only(parent, &PASSED);
    passed.retain(|(name, value)| name != API_KEY || !value.is_empty());
    passed
}

/// `devin`'s whole environment, for a session in `root`.
pub fn env(parent: &Env, root: &Path) -> Env {
    let mut env = passed(parent);
    env.extend(
        FOLDERS
            .iter()
            .map(|(name, dir)| ((*name).into(), root.join(dir).into())),
    );
    // Its log goes to its error output too, where revu looks for why it
    // stopped: only errors, then.
    env.push(("RUST_LOG".into(), "error".into()));
    env
}

/// The reviewer's login, in the folder for `devin`'s data.
const LOGIN: &str = "devin/credentials.toml";
/// Programs `devin` downloads for itself, in the folder for its cache.
const HELPERS: &str = "devin/cli/tools";

/// One of the reviewer's own folders, where `devin` looks for it: the one
/// `variable` names, else `default` in their home folder.
fn theirs(parent: &Env, variable: &str, default: &str) -> Option<PathBuf> {
    folder(parent, variable).or_else(|| folder(parent, "HOME").map(|home| home.join(default)))
}

/// Where their `devin` keeps its data, the login included.
fn their_data(parent: &Env) -> Option<PathBuf> {
    theirs(parent, "XDG_DATA_HOME", ".local/share")
}

fn login(parent: &Env) -> Option<PathBuf> {
    their_data(parent)
        .map(|data| data.join(LOGIN))
        .filter(|login| login.exists())
}

/// The folder `path` as a rule can name it, for a `/` to follow. It may hold
/// what a rule takes for a pattern, which Devin's docs give no way to write:
/// each run of that becomes `*`, any characters there. So the rule may cover
/// more, not less.
fn named(path: &Path) -> String {
    let mut name = String::new();
    for c in path.to_string_lossy().chars() {
        let plain = is_separator(c) || !"*?[]{}()!\\\u{fffd}".contains(c);
        if plain {
            name.push(c);
        } else if !name.ends_with('*') {
            name.push('*');
        }
    }
    name.truncate(name.trim_end_matches(is_separator).len());
    name
}

/// The rules against every path to the login: `devin`'s data, the session's
/// in `root` and the reviewer's, and the login itself. Each as it is written
/// and, if that's another path, as it resolves.
fn login_rules(root: &Path, parent: &Env) -> Vec<String> {
    let real = |path: &Path| path.canonicalize().ok();
    let login = login(parent).and_then(|login| real(&login));
    let mut rules: Vec<_> = [Some(root.join("data")), their_data(parent)]
        .into_iter()
        .flatten()
        .map(|data| data.join("devin"))
        .flat_map(|data| [Some(data.clone()), real(&data)])
        .flatten()
        .map(|data| format!("Read({}/**)", named(&data)))
        .chain(login.map(|login| format!("Read({})", named(&login))))
        .collect();
    rules.dedup();
    rules
}

/// Whether `devin` can sign in: with a stored login, or a key.
pub fn can_sign_in(parent: &Env) -> bool {
    login(parent).is_some() || passed(parent).iter().any(|(name, _)| name == API_KEY)
}

/// Make the folders `devin` takes for the reviewer's, in `root`: with
/// revu's settings in place of theirs, and links to two things of theirs.
/// One is their login, which revu neither reads nor copies; the other, the
/// programs `devin` would otherwise download again for each session.
pub fn prepare(root: &Path, parent: &Env) -> io::Result<()> {
    for (_, dir) in FOLDERS {
        fs::create_dir(root.join(dir))?;
    }
    // Where `devin`'s project ends. It looks for one from where it runs up
    // to the nearest `.git`, and as a session opens it runs the commands
    // set in that project's `.devin` folders: hooks and MCP servers.
    // Without this it would go on to the temporary folder, where on Linux
    // any user of the machine can plant both.
    fs::create_dir(root.join(".git"))?;
    for dir in ["config/devin", "data/devin", "cache/devin/cli"] {
        fs::create_dir_all(root.join(dir))?;
    }
    fs::write(
        root.join("config/devin/config.json"),
        settings(root, parent),
    )?;
    let helpers = theirs(parent, "XDG_CACHE_HOME", ".cache")
        .map(|cache| cache.join(HELPERS))
        .filter(|helpers| helpers.exists());
    for (theirs, dir, path) in [(login(parent), "data", LOGIN), (helpers, "cache", HELPERS)] {
        if let Some(theirs) = theirs {
            link(&theirs, &root.join(dir).join(path))?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn link(to: &Path, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(to, at)
}

/// revu doesn't run `devin` there: its lock-down wasn't checked on Windows.
#[cfg(not(unix))]
fn link(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// revu's settings for `devin`, all it has:
/// - every read asks. By default its read tools open any file the user
///   can, wherever it is, without asking (seen live).
/// - commands, edits, fetches, searches and MCP are denied, and their tools
///   turned off; so are the usual places of secrets in the reviewer's home
///   folder, every path to their login, and `/proc`, where Linux shows the
///   environment and so a key. By name, though revu already refuses reads
///   outside [`WORK`].
/// - nothing is imported from other tools or from the Devin account, and
///   `devin` doesn't update itself while it works on a pull request.
fn settings(root: &Path, parent: &Env) -> String {
    let denied = [
        "exec",
        "edit",
        "write",
        "webfetch",
        "web_search",
        "mcp__*",
        "Exec(*)",
        "Fetch(*)",
        "Write(/**)",
        "Read(/proc/**)",
    ]
    .map(str::to_owned);
    let secrets = folder(parent, "HOME")
        .into_iter()
        .flat_map(|home| SECRETS.map(|place| format!("Read({}/{place})", named(&home))))
        .chain(login_rules(root, parent));
    let imports: serde_json::Map<_, _> = [
        "agents_standard",
        "cursor",
        "windsurf",
        "claude",
        "copilot",
        "codex",
        "kiro",
        "opencode",
        "zed",
        "cloud",
    ]
    .into_iter()
    .map(|tool| (tool.to_owned(), false.into()))
    .collect();
    json!({
        "version": 1,
        "permissions": {
            "allow": [],
            "ask": ["Read(/**)"],
            "deny": denied.into_iter().chain(secrets).collect::<Vec<_>>(),
        },
        "disabled_tools": OFF,
        "subagents_enabled": false,
        "auto_update": false,
        "read_config_from": imports,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> Env {
        pairs.iter().map(|(k, v)| (k.into(), v.into())).collect()
    }

    #[test]
    fn its_settings_are_exactly_these() {
        // Whole, so that none can be lost unnoticed.
        let home = tempfile::tempdir().unwrap();
        let parent = env_of(&[("HOME", home.path().to_str().unwrap())]);
        let root = Path::new("/s");
        let read = |folder: &Path, what: &str| format!("Read({}/{what})", folder.display());
        let denied = ["exec", "edit", "write", "webfetch", "web_search", "mcp__*"]
            .into_iter()
            .chain(["Exec(*)", "Fetch(*)", "Write(/**)", "Read(/proc/**)"])
            .map(str::to_owned)
            .chain(SECRETS.map(|place| read(home.path(), place)))
            .chain([
                read(&root.join("data").join("devin"), "**"),
                read(&home.path().join(".local/share").join("devin"), "**"),
            ]);
        let off = "exec get_output kill_shell write_to_process edit MultiEdit write apply_patch \
                   notebook_edit notebook_read web webfetch web_search browser browser_preview \
                   close_browser_preview browser_tab read_page_content code_search \
                   find_code_context computer run_subagent read_subagent skill ask_user_question \
                   exit_plan_mode todo_write request_scope add_workspace_directory mcp_call_tool \
                   mcp_list_servers mcp_list_tools mcp_read_resource";
        let expected = json!({
            "version": 1,
            "permissions": {
                "allow": [],
                "ask": ["Read(/**)"],
                "deny": denied.collect::<Vec<_>>(),
            },
            "disabled_tools": off.split_whitespace().collect::<Vec<_>>(),
            "subagents_enabled": false,
            "auto_update": false,
            "read_config_from": {
                "agents_standard": false,
                "cursor": false,
                "windsurf": false,
                "claude": false,
                "copilot": false,
                "codex": false,
                "kiro": false,
                "opencode": false,
                "zed": false,
                "cloud": false,
            },
        });
        let settings: Value = serde_json::from_str(&settings(root, &parent)).unwrap();
        assert_eq!(settings, expected);
        for tool in TOOLS {
            assert!(!off.split_whitespace().any(|off| off == tool), "{tool}");
        }
    }

    #[test]
    fn a_name_that_looks_like_a_pattern_is_still_covered() {
        for (path, name) in [
            ("/home/me/.local", "/home/me/.local"),
            ("/home/a[b]c", "/home/a*b*c"),
            // One `*` at a time: two would match across folders.
            ("/home/a[*]b/(c) d", "/home/a*b/*c* d"),
            ("/home/!{a,b}?", "/home/*a,b*"),
            // What follows starts with a `/` of its own.
            ("/root/", "/root"),
            ("/", ""),
        ] {
            assert_eq!(named(Path::new(path)), name);
        }
        let parent = env_of(&[("HOME", "/nowhere")]);
        let rules = login_rules(Path::new("/tmp/a(b"), &parent);
        assert!(rules[0].starts_with("Read(/tmp/a*b"), "{rules:?}");
    }

    #[cfg(unix)]
    #[test]
    fn no_path_leads_to_the_login() {
        use std::os::unix::fs::symlink;

        // Kept elsewhere, in a folder that's a link, and itself a link.
        let (theirs, session) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let real = |path: &Path| path.canonicalize().unwrap();
        let (kept, data) = (theirs.path().join("kept"), theirs.path().join("data"));
        fs::create_dir_all(theirs.path().join("disk/devin")).unwrap();
        symlink(theirs.path().join("disk"), &data).unwrap();
        fs::write(&kept, "secret").unwrap();
        symlink(&kept, data.join(LOGIN)).unwrap();
        // The session's folder is under a link too, as on macOS.
        let root = theirs.path().join("session");
        symlink(session.path(), &root).unwrap();
        let parent = env_of(&[
            ("HOME", "/nowhere"),
            ("XDG_DATA_HOME", data.to_str().unwrap()),
        ]);
        prepare(&root, &parent).unwrap();

        let settings = fs::read_to_string(root.join("config/devin/config.json")).unwrap();
        let settings: Value = serde_json::from_str(&settings).unwrap();
        let denied: Vec<PathBuf> = settings["permissions"]["deny"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|rule| rule.as_str()?.strip_prefix("Read(")?.strip_suffix(')'))
            .map(PathBuf::from)
            .collect();
        let linked = Path::new("data").join(LOGIN);
        for path in [
            root.join(&linked),
            real(&root).join(&linked),
            data.join(LOGIN),
            real(&data).join(LOGIN),
            real(&kept),
        ] {
            assert_eq!(fs::read(&path).unwrap(), b"secret", "it leads there");
            let covers = |rule: &PathBuf| {
                if rule.ends_with("**") {
                    path.starts_with(rule.parent().unwrap())
                } else {
                    path == *rule
                }
            };
            assert!(denied.iter().any(covers), "{path:?} isn't in {denied:?}");
        }
        // What it's asked to read isn't.
        let work = real(&root).join(WORK).join("diff/0001.diff");
        assert!(
            !denied
                .iter()
                .any(|rule| work.starts_with(rule.parent().unwrap()))
        );
    }

    #[test]
    fn only_what_devin_needs_is_passed_on() {
        let parent = env_of(&[
            ("PATH", "/bin"),
            ("HOME", "/home/me"),
            ("XDG_CONFIG_HOME", "/home/me/.config"),
            ("TMPDIR", "/tmp"),
            ("SHELL", "/bin/zsh"),
            ("WINDSURF_API_KEY", "key"),
            ("GITHUB_TOKEN", "ghp"),
            ("GH_TOKEN", "gho"),
            ("ANTHROPIC_API_KEY", "sk"),
            ("DEVIN_PERMISSION_MODE", "dangerous"),
            ("SSH_AUTH_SOCK", "/tmp/agent"),
            ("no_proxy", "localhost"),
        ]);
        let env = env(&parent, Path::new("/s"));
        let pairs: Vec<_> = env
            .iter()
            .map(|(k, v)| (k.to_str().unwrap(), v.to_str().unwrap()))
            .collect();
        let under = |dir: &str| Path::new("/s").join(dir).to_str().unwrap().to_owned();
        assert_eq!(
            pairs,
            [
                ("PATH", "/bin"),
                ("WINDSURF_API_KEY", "key"),
                ("no_proxy", "localhost"),
                ("HOME", under("home").as_str()),
                ("XDG_CONFIG_HOME", under("config").as_str()),
                ("XDG_DATA_HOME", under("data").as_str()),
                ("XDG_CACHE_HOME", under("cache").as_str()),
                ("TMPDIR", under("tmp").as_str()),
                ("RUST_LOG", "error"),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn its_folders_hold_revus_settings_and_links_to_the_login_and_helpers() {
        let home = tempfile::tempdir().unwrap();
        let stored = home.path().join(".local/share/devin");
        let helpers = home.path().join(".cache/devin/cli/tools");
        let parent = env_of(&[("HOME", home.path().to_str().unwrap())]);
        assert!(!can_sign_in(&parent));

        fs::create_dir_all(&stored).unwrap();
        fs::write(stored.join("credentials.toml"), "secret").unwrap();
        assert!(can_sign_in(&parent));
        let linked = |root: &Path, path: &str| fs::read_link(root.join(path)).ok();
        let root = tempfile::tempdir().unwrap();
        prepare(root.path(), &parent).unwrap();
        assert_eq!(
            linked(root.path(), "data/devin/credentials.toml"),
            Some(stored.join("credentials.toml")),
            "linked, not copied"
        );
        // None yet: `devin` gets its own.
        assert_eq!(linked(root.path(), "cache/devin/cli/tools"), None);
        assert!(root.path().join(".git").is_dir(), "its project ends here");
        let settings = fs::read_to_string(root.path().join("config/devin/config.json")).unwrap();
        assert!(settings.contains(r#""ask":["Read(/**)"]"#), "{settings}");

        fs::create_dir_all(&helpers).unwrap();
        let root = tempfile::tempdir().unwrap();
        prepare(root.path(), &parent).unwrap();
        assert_eq!(linked(root.path(), "cache/devin/cli/tools"), Some(helpers));
    }

    #[cfg(unix)]
    #[test]
    fn the_login_is_where_devin_keeps_it() {
        let data = tempfile::tempdir().unwrap();
        fs::create_dir(data.path().join("devin")).unwrap();
        fs::write(data.path().join("devin/credentials.toml"), "secret").unwrap();
        let parent = env_of(&[
            ("HOME", "/nowhere"),
            ("XDG_DATA_HOME", data.path().to_str().unwrap()),
        ]);
        assert_eq!(
            login(&parent),
            Some(data.path().join("devin/credentials.toml"))
        );
        // A key does without one, but not an empty one, nor is that passed
        // on, to be used instead of a login.
        assert!(can_sign_in(&env_of(&[("WINDSURF_API_KEY", "key")])));
        assert!(!can_sign_in(&env_of(&[("HOME", "/nowhere")])));
        let empty = env_of(&[("WINDSURF_API_KEY", "")]);
        assert!(!can_sign_in(&empty));
        let passed = env(&empty, Path::new("/s"));
        assert!(!passed.iter().any(|(name, _)| name == API_KEY));
    }
}

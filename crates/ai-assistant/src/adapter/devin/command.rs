//! How `devin` is started: its options, its settings, its environment and
//! the folders it takes for the reviewer's own. Here, so the lock-down can
//! be read in one place and tested.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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

/// `devin`'s whole environment, for a session in `root`.
pub fn env(parent: &Env, root: &Path) -> Env {
    let mut env = only(parent, &PASSED);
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

/// `path` in one of the reviewer's own folders, if it's there: the folder
/// `variable` names, else `default` in their home folder, as `devin` looks.
fn theirs(parent: &Env, variable: &str, default: &str, path: &str) -> Option<PathBuf> {
    folder(parent, variable)
        .or_else(|| folder(parent, "HOME").map(|home| home.join(default)))
        .map(|dir| dir.join(path))
        .filter(|path| path.exists())
}

fn login(parent: &Env) -> Option<PathBuf> {
    theirs(parent, "XDG_DATA_HOME", ".local/share", LOGIN)
}

/// Whether `devin` can sign in: with a stored login, or a key.
pub fn can_sign_in(parent: &Env) -> bool {
    login(parent).is_some() || !only(parent, &[API_KEY]).is_empty()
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
        settings(folder(parent, "HOME").as_deref()),
    )?;
    let helpers = theirs(parent, "XDG_CACHE_HOME", ".cache", HELPERS);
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
///   turned off; so are the usual places of secrets in the reviewer's
///   `home`, by name, though revu already refuses reads outside the folder.
/// - nothing is imported from other tools or from the Devin account, and
///   `devin` doesn't update itself while it works on a pull request.
fn settings(home: Option<&Path>) -> String {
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
    ]
    .map(str::to_owned);
    let secrets = home.into_iter().flat_map(|home| {
        SECRETS
            .iter()
            .chain(&[".local/share/devin/**"])
            .map(move |place| format!("Read({})", home.join(place).display()))
    });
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
    fn every_read_asks_and_the_rest_is_off() {
        let home = Path::new("/home/me");
        let settings: Value = serde_json::from_str(&settings(Some(home))).unwrap();
        let rules = &settings["permissions"];
        assert_eq!(rules["ask"], json!(["Read(/**)"]));
        assert_eq!(rules["allow"], json!([]));
        let denied = rules["deny"].as_array().unwrap();
        for rule in ["exec", "edit", "write", "webfetch", "web_search", "mcp__*"] {
            assert!(denied.iter().any(|d| d == rule), "{rule}");
        }
        for place in [".ssh/**", ".netrc", ".local/share/devin/**"] {
            let rule = format!("Read({})", home.join(place).display());
            assert!(denied.iter().any(|d| *d == rule), "{rule}");
        }
        let off = settings["disabled_tools"].as_array().unwrap();
        for tool in ["exec", "edit", "write", "webfetch", "web_search", "skill"] {
            assert!(off.iter().any(|t| t == tool), "{tool}");
        }
        for tool in TOOLS {
            assert!(!off.iter().any(|t| t == tool), "{tool}");
        }
        assert_eq!(settings["subagents_enabled"], false);
        let imports = settings["read_config_from"].as_object().unwrap();
        assert!(imports.contains_key("cloud") && imports.contains_key("claude"));
        assert!(imports.values().all(|on| on == false));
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
        // A key does without one.
        assert!(can_sign_in(&env_of(&[("WINDSURF_API_KEY", "key")])));
        assert!(!can_sign_in(&env_of(&[("HOME", "/nowhere")])));
    }
}

//! How `claude` is started: its options and its environment. Pure, so the
//! lock-down can be read in one place and tested.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use crate::domain::SessionId;

/// The only tools the agent gets: it reads and searches the files in its
/// working directory, and nothing else.
pub const TOOLS: [&str; 3] = ["Read", "Grep", "Glob"];

/// Options revu relies on. A `claude` whose `--help` lacks any of them is
/// refused, so a version without the lock-down never runs.
pub const REQUIRED_OPTIONS: [&str; 7] = [
    "--restricted",
    "--tools",
    "--strict-mcp-config",
    "--permission-mode",
    "dontAsk",
    "--max-budget-usd",
    "--disable-slash-commands",
];

/// Settings revu adds on top of the lock-down (user, project and local
/// settings are ignored under `--restricted`): no hooks; the tools that
/// change or fetch anything denied by name, should a later version add
/// them back; and the usual places of secrets denied by name too, though
/// `--restricted` already keeps reads in the working directory.
pub const SETTINGS: &str = r#"{"disableAllHooks":true,"permissions":{"defaultMode":"dontAsk","deny":["Bash","Edit","Write","NotebookEdit","WebFetch","WebSearch","Read(~/.ssh/**)","Read(~/.config/gh/**)","Read(~/.gnupg/**)","Read(~/.aws/**)","Read(~/.config/gcloud/**)","Read(~/.kube/**)","Read(~/.netrc)","Read(~/.git-credentials)"]}}"#;

/// The options for one turn. The prompt itself goes on stdin, never on the
/// command line, where other programs on the machine could read it.
pub fn args(system: &str, max_budget_usd: f64, resume: Option<&SessionId>) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-p",
        // No commands, no web fetches, files only in the working
        // directory, user/project/local settings ignored.
        "--restricted",
        "--tools",
        &TOOLS.join(","),
        // No MCP servers but the built-in ones; no browser.
        "--strict-mcp-config",
        "--no-chrome",
        "--disable-slash-commands",
        // Nobody is there to approve anything: whatever needs approval is
        // refused.
        "--permission-mode",
        "dontAsk",
        "--settings",
        SETTINGS,
        "--system-prompt",
        system,
        "--output-format",
        "stream-json",
        "--verbose",
        "--max-budget-usd",
        &format!("{max_budget_usd:.2}"),
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    if let Some(id) = resume {
        // Checked to start with a letter or digit: it can't pass for an
        // option.
        args.push("--resume".into());
        args.push(id.as_str().into());
    }
    args
}

/// What `claude` needs to run and to sign in, and nothing else: no GitHub
/// token, no cloud credentials, nothing from revu's own environment.
const PASSED: [&str; 28] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    // Windows: where programs are and how they run.
    "SystemRoot",
    "PATHEXT",
    "ComSpec",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
    // Signing in to Anthropic, and where Claude Code keeps its own files.
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    // From `claude setup-token`.
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CONFIG_DIR",
    // Networks that need a proxy or their own certificates.
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "NO_PROXY",
    "no_proxy",
    "NODE_EXTRA_CA_CERTS",
];

/// Set for every run: no updates, telemetry or error reports while it
/// works on a pull request.
const SET: [(&str, &str); 1] = [("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")];

/// The child's whole environment, from `parent`'s: only the names above.
pub fn env(parent: &[(OsString, OsString)]) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = parent
        .iter()
        .filter(|(name, _)| PASSED.iter().any(|kept| same_name(kept, name)))
        .cloned()
        .collect();
    env.extend(SET.iter().map(|(k, v)| (k.into(), v.into())));
    env
}

/// Where a `claude` started with `env` keeps its data, sessions included:
/// `CLAUDE_CONFIG_DIR`, else `.claude` in the home folder. Only an absolute
/// path counts: `claude` runs in its working directory, where a relative
/// one would point.
pub fn config_dir(env: &[(OsString, OsString)]) -> Option<PathBuf> {
    let get = |name: &str| {
        env.iter()
            .find(|(key, _)| same_name(name, key))
            .map(|(_, value)| PathBuf::from(value))
            .filter(|path| path.is_absolute())
    };
    get("CLAUDE_CONFIG_DIR").or_else(|| {
        get(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(|home| home.join(".claude"))
    })
}

/// Whether `name` is the variable `kept`. Windows ignores case in names
/// (its search path is usually stored as `Path`); other systems don't.
fn same_name(kept: &str, name: &OsStr) -> bool {
    if cfg!(windows) {
        name.to_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(kept))
    } else {
        OsStr::new(kept) == name
    }
}

/// The first option revu needs that `help` doesn't mention.
pub fn missing_option(help: &str) -> Option<&'static str> {
    REQUIRED_OPTIONS
        .into_iter()
        .find(|option| !help.contains(option))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[OsString]) -> Vec<&str> {
        args.iter().map(|a| a.to_str().unwrap()).collect()
    }

    /// The value after `option`.
    fn value<'a>(args: &[&'a str], option: &str) -> &'a str {
        let at = args.iter().position(|a| *a == option).unwrap();
        args[at + 1]
    }

    #[test]
    fn the_agent_is_locked_down() {
        let args = args("SYSTEM", 1.5, None);
        let args = strings(&args);
        assert_eq!(args[0], "-p");
        for flag in [
            "--restricted",
            "--strict-mcp-config",
            "--no-chrome",
            "--disable-slash-commands",
            "--verbose",
        ] {
            assert!(args.contains(&flag), "{flag}");
        }
        assert_eq!(value(&args, "--tools"), "Read,Grep,Glob");
        assert_eq!(value(&args, "--permission-mode"), "dontAsk");
        assert_eq!(value(&args, "--output-format"), "stream-json");
        assert_eq!(value(&args, "--max-budget-usd"), "1.50");
        assert_eq!(value(&args, "--system-prompt"), "SYSTEM");
        let settings: serde_json::Value = serde_json::from_str(value(&args, "--settings")).unwrap();
        assert_eq!(settings["disableAllHooks"], true);
        let denied = settings["permissions"]["deny"].as_array().unwrap();
        for tool in [
            "Bash",
            "Edit",
            "Write",
            "WebFetch",
            "WebSearch",
            "Read(~/.ssh/**)",
            "Read(~/.config/gh/**)",
        ] {
            assert!(denied.iter().any(|d| d == tool), "{tool}");
        }
        assert!(!args.contains(&"--resume"));
        for forbidden in [
            "--dangerously-skip-permissions",
            "bypassPermissions",
            "--add-dir",
        ] {
            assert!(!args.contains(&forbidden));
        }
    }

    #[test]
    fn a_follow_up_resumes_its_session() {
        let id = SessionId::parse("abc-1").unwrap();
        let args = args("S", 1.0, Some(&id));
        assert_eq!(value(&strings(&args), "--resume"), "abc-1");
    }

    #[test]
    fn only_what_claude_needs_is_passed_on() {
        let parent: Vec<(OsString, OsString)> = [
            ("PATH", "/bin"),
            ("HOME", "/home/me"),
            ("ANTHROPIC_API_KEY", "sk"),
            ("GITHUB_TOKEN", "ghp"),
            ("GH_TOKEN", "gho"),
            ("AWS_SECRET_ACCESS_KEY", "aws"),
            ("SSH_AUTH_SOCK", "/tmp/agent"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "oauth"),
            ("no_proxy", "localhost"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
        let env = env(&parent);
        let names: Vec<&str> = env.iter().map(|(k, _)| k.to_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "PATH",
                "HOME",
                "ANTHROPIC_API_KEY",
                "CLAUDE_CODE_OAUTH_TOKEN",
                "no_proxy",
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"
            ]
        );
    }

    #[test]
    fn claudes_config_folder_is_where_its_environment_says() {
        let env = |pairs: &[(&str, &str)]| -> Vec<(OsString, OsString)> {
            pairs.iter().map(|(k, v)| (k.into(), v.into())).collect()
        };
        let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let root = if cfg!(windows) { r"C:\me" } else { "/home/me" };
        let other = if cfg!(windows) {
            r"D:\claude"
        } else {
            "/srv/claude"
        };
        assert_eq!(
            config_dir(&env(&[(home, root)])),
            Some(PathBuf::from(root).join(".claude"))
        );
        assert_eq!(
            config_dir(&env(&[(home, root), ("CLAUDE_CONFIG_DIR", other)])),
            Some(PathBuf::from(other))
        );
        // Empty or relative: not where claude would look from its folder.
        assert_eq!(
            config_dir(&env(&[(home, root), ("CLAUDE_CONFIG_DIR", "")])),
            Some(PathBuf::from(root).join(".claude"))
        );
        assert_eq!(config_dir(&env(&[(home, "me")])), None);
        assert_eq!(config_dir(&[]), None);
    }

    #[test]
    fn names_match_as_the_system_compares_them() {
        // Windows stores its search path as `Path`; elsewhere `path` is
        // another variable.
        assert_eq!(same_name("PATH", OsStr::new("Path")), cfg!(windows));
        assert_eq!(same_name("ComSpec", OsStr::new("COMSPEC")), cfg!(windows));
        assert!(same_name("PATH", OsStr::new("PATH")));
        assert!(!same_name("PATH", OsStr::new("PATHS")));
    }

    #[test]
    fn a_claude_without_the_lock_down_is_found_out() {
        let all = REQUIRED_OPTIONS.join(" ");
        assert_eq!(missing_option(&all), None);
        let old = all.replace("--restricted", "");
        assert_eq!(missing_option(&old), Some("--restricted"));
    }
}

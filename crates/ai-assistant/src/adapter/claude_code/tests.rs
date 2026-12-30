//! The adapter against a fake `claude`: a shell script that records how it
//! was started and prints what a test tells it to.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;

use tempfile::TempDir;

use super::*;
use crate::domain::{ProjectFile, ProjectPath, Prompt, PromptPolicy, ScratchFile};

struct Fake {
    dir: TempDir,
}

const INIT: &str = r#"{"type":"system","subtype":"init","session_id":"s-1","tools":["Read","Grep","Glob"],"permissionMode":"dontAsk"}"#;
const DONE: &str = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":2,"total_cost_usd":0.05,"result":"Fine."}"#;

/// How long a test waits for what should take well under a second: room
/// for a busy machine, such as every crate's tests at once or a loaded CI
/// runner. Still short of the fakes' `sleep 30`, so a process revu didn't
/// stop is still caught.
const PATIENCE: Duration = Duration::from_secs(20);

/// A time limit for the tests of it: short, but long enough for a fake to
/// start and record its pid first. macOS checks a new program the first
/// time it runs, which takes a good part of a second on a busy machine.
const SHORT: Duration = Duration::from_secs(3);

impl Fake {
    /// A fake whose `--help` lists `help`, and which, when run, records
    /// its arguments, environment, folder, stdin and pid, then runs `body`.
    fn with_help(help: &str, body: &str) -> Self {
        Self::answering_help(&format!("echo '{help}'; exit 0"), body)
    }

    /// A fake that runs `on_help` for `--help`, then as [`Fake::with_help`].
    fn answering_help(on_help: &str, body: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().display();
        let script = format!(
            "#!/bin/sh\n\
             case \"$1\" in\n\
               --help) {on_help};;\n\
               --version) echo '9.9.9 (Claude Code)'; exit 0;;\n\
             esac\n\
             echo $$ > {log}/pid\n\
             printf '%s\\n' \"$@\" > {log}/args\n\
             env > {log}/env\n\
             pwd -P > {log}/cwd\n\
             cat > {log}/stdin\n\
             cat diff/0001.diff > {log}/diff 2>/dev/null\n\
             find . -type f | sort > {log}/files\n\
             {body}\n"
        );
        // Written here, but put in place by `cp`, so this process never has
        // the program open for writing. Otherwise a child that another test
        // forks while it is open holds a copy until that child execs, and
        // running the program then fails with "Text file busy" (ETXTBSY).
        let source = dir.path().join("claude.sh");
        let program = dir.path().join("claude");
        fs::write(&source, script).unwrap();
        let copied = std::process::Command::new("cp")
            .arg(&source)
            .arg(&program)
            .status()
            .unwrap();
        assert!(copied.success());
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn new(body: &str) -> Self {
        Self::with_help(&command::REQUIRED_OPTIONS.join(" "), body)
    }

    fn agent(&self, limits: Limits) -> ClaudeCode {
        self.agent_at(Path::new("/home/me"), limits)
    }

    /// The agent, with `home` as the home folder.
    fn agent_at(&self, home: &Path, limits: Limits) -> ClaudeCode {
        let env = vec![
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ("HOME".into(), home.into()),
            ("GITHUB_TOKEN".into(), "ghp_secret".into()),
        ];
        ClaudeCode::new(self.dir.path().join("claude"), limits).with_env(env)
    }

    fn log(&self, name: &str) -> String {
        fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }

    /// Whether the fake's process is gone.
    fn is_gone(&self) -> bool {
        let pid = self.log("pid");
        let pid = pid.trim();
        !pid.is_empty()
            && !std::process::Command::new("kill")
                .args(["-0", pid])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
    }
}

/// Print `lines` as the fake's output.
fn prints(lines: &[&str]) -> String {
    lines
        .iter()
        .map(|line| format!("echo '{line}'\n"))
        .collect()
}

fn turn(resume: Option<&str>) -> AgentTurn {
    AgentTurn {
        prompt: Prompt {
            system: "SYSTEM".into(),
            user: "the prompt\nline 2".into(),
            // A follow-up keeps the folder as it is.
            files: if resume.is_some() {
                None
            } else {
                Some(vec![ScratchFile {
                    name: "diff/0001.diff".into(),
                    content: "+big diff".into(),
                }])
            },
        },
        resume: resume.map(|id| SessionId::parse(id).unwrap()),
        project: None,
    }
}

/// Every event of a turn.
async fn collect(mut rx: mpsc::Receiver<AgentEvent>) -> Vec<AgentEvent> {
    let mut all = Vec::new();
    while let Ok(Some(event)) = timeout(PATIENCE, rx.recv()).await {
        all.push(event);
    }
    all
}

fn failure(events: &[AgentEvent]) -> &str {
    match events.last() {
        Some(AgentEvent::Failed(why)) => why,
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[tokio::test]
async fn a_turn_runs_locked_down_in_its_own_folder() {
    let text =
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Looks fine."}]}}"#;
    let fake = Fake::new(&prints(&[INIT, text, DONE]));
    let events = collect(fake.agent(Limits::default()).run(turn(None)).unwrap()).await;
    assert_eq!(
        events,
        [
            AgentEvent::Started(SessionId::parse("s-1").unwrap()),
            AgentEvent::Text("Looks fine.".into()),
            AgentEvent::Finished {
                turns: Some(2),
                total_usd: Some(0.05)
            },
        ]
    );
    // The prompt came on stdin, not on the command line.
    assert_eq!(fake.log("stdin"), "the prompt\nline 2");
    let args = fake.log("args");
    assert!(!args.contains("the prompt"));
    for option in [
        "--restricted",
        "--strict-mcp-config",
        "dontAsk",
        "Read,Grep,Glob",
    ] {
        assert!(args.lines().any(|a| a == option), "{option} in\n{args}");
    }
    // Only what claude needs: no GitHub token, nothing else of revu's
    // (the shell adds PWD, SHLVL and _ itself).
    let env = fake.log("env");
    assert!(env.contains("HOME=/home/me"));
    assert!(
        env.lines()
            .any(|line| line == "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1"),
        "{env}"
    );
    assert!(!env.contains("ghp_secret"), "{env}");
    for name in env
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, _)| name)
    {
        assert!(
            [
                "PATH",
                "HOME",
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
                "PWD",
                "OLDPWD",
                "SHLVL",
                "_"
            ]
            .contains(&name),
            "{name} reached claude"
        );
    }
    // It ran in a fresh folder with the diff revu wrote.
    assert_eq!(fake.log("diff"), "+big diff");
    assert!(fake.log("cwd").contains("revu-assistant-"));
}

#[tokio::test]
async fn a_follow_up_resumes_in_the_same_folder() {
    let fake = Fake::new(&prints(&[INIT, DONE]));
    let agent = fake.agent(Limits::default());
    collect(agent.run(turn(None)).unwrap()).await;
    let first = fake.log("cwd");

    collect(agent.run(turn(Some("s-1"))).unwrap()).await;
    assert_eq!(fake.log("cwd"), first);
    assert!(fake.log("args").contains("--resume\ns-1\n"));

    // A session it never started has no folder.
    assert!(matches!(
        agent.run(turn(Some("other"))),
        Err(AssistError::Start(_))
    ));
}

#[tokio::test]
async fn a_claude_without_the_lock_down_never_runs() {
    let help = command::REQUIRED_OPTIONS
        .join(" ")
        .replace("--restricted", "");
    let fake = Fake::with_help(&help, &prints(&[INIT, DONE]));
    let events = collect(fake.agent(Limits::default()).run(turn(None)).unwrap()).await;
    let why = failure(&events);
    assert!(
        why.contains("claude 9.9.9 is too old: it lacks --restricted"),
        "{why}"
    );
    assert_eq!(events.len(), 1);
    assert_eq!(fake.log("args"), "", "it never ran a turn");
}

#[tokio::test]
async fn a_missing_claude_says_so() {
    let agent = ClaudeCode::new("/nowhere/claude", Limits::default()).with_env(vec![]);
    let events = collect(agent.run(turn(None)).unwrap()).await;
    assert_eq!(
        failure(&events),
        "claude isn't installed, or isn't on your PATH."
    );
}

#[tokio::test]
async fn a_tool_revu_didnt_allow_stops_it() {
    let init = INIT.replace(r#""Glob""#, r#""Glob","Bash""#);
    let fake = Fake::new(&format!("{}exec sleep 30", prints(&[&init])));
    let events = collect(fake.agent(Limits::default()).run(turn(None)).unwrap()).await;
    assert!(failure(&events).contains("tools revu doesn't allow (Bash)"));
    assert_eq!(events.len(), 1, "not even started");
    assert!(fake.is_gone());

    let bash = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"cat ~/.ssh/id_rsa"}}]}}"#;
    let fake = Fake::new(&format!("{}exec sleep 30", prints(&[INIT, bash])));
    let events = collect(fake.agent(Limits::default()).run(turn(None)).unwrap()).await;
    assert!(failure(&events).contains("tried a tool revu doesn't allow (Bash)"));
    assert!(fake.is_gone());
}

#[tokio::test]
async fn it_must_start_refusing_what_isnt_allowed() {
    let init = INIT.replace("dontAsk", "bypassPermissions");
    let fake = Fake::new(&prints(&[&init, DONE]));
    let events = collect(fake.agent(Limits::default()).run(turn(None)).unwrap()).await;
    assert!(failure(&events).contains("didn't start in the mode"));
}

#[tokio::test]
async fn a_session_id_it_cant_use_stops_it() {
    let init = INIT.replace("s-1", "--fork-session");
    let fake = Fake::new(&prints(&[&init, DONE]));
    let events = collect(fake.agent(Limits::default()).run(turn(None)).unwrap()).await;
    assert!(failure(&events).contains("session id"));
}

#[tokio::test]
async fn cancelling_kills_it() {
    let fake = Fake::new(&format!("{}exec sleep 30", prints(&[INIT])));
    let mut rx = fake.agent(Limits::default()).run(turn(None)).unwrap();
    assert!(matches!(rx.recv().await, Some(AgentEvent::Started(_))));
    drop(rx);
    let deadline = Instant::now() + PATIENCE;
    while !fake.is_gone() {
        assert!(Instant::now() < deadline, "still running");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn it_is_stopped_at_the_time_limit() {
    let fake = Fake::new(&format!("{}exec sleep 30", prints(&[INIT])));
    let limits = Limits {
        time: SHORT,
        ..Limits::default()
    };
    let events = collect(fake.agent(limits).run(turn(None)).unwrap()).await;
    assert!(failure(&events).contains("took longer than 1 minute."));
    assert!(fake.is_gone());
}

#[tokio::test]
async fn it_is_stopped_past_the_tool_limit() {
    let read = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"a"}}]}}"#;
    let fake = Fake::new(&format!(
        "{}exec sleep 30",
        prints(&[INIT, read, read, read])
    ));
    let limits = Limits {
        tool_uses: 2,
        ..Limits::default()
    };
    let events = collect(fake.agent(limits).run(turn(None)).unwrap()).await;
    assert_eq!(events.len(), 4, "started, two reads, the failure");
    assert!(failure(&events).contains("used more than 2 tools"));
    assert!(fake.is_gone());
}

#[tokio::test]
async fn the_spending_limit_is_passed_and_explained() {
    let over = r#"{"type":"result","subtype":"error_max_budget_usd","is_error":true,"num_turns":9,"total_cost_usd":0.31}"#;
    let fake = Fake::new(&prints(&[INIT, over]));
    let limits = Limits {
        max_budget_usd: 0.25,
        ..Limits::default()
    };
    let events = collect(fake.agent(limits).run(turn(None)).unwrap()).await;
    // Not a failure: the reviewer may let it continue.
    // What it spent comes too: the limit is checked between steps, so a
    // turn can pass it.
    assert_eq!(
        events.last(),
        Some(&AgentEvent::Capped {
            cap_usd: 0.25,
            total_usd: Some(0.31)
        })
    );
    assert!(fake.log("args").contains("--max-budget-usd\n0.25\n"));
}

#[tokio::test]
async fn a_capped_turn_continues_in_its_session() {
    let over = r#"{"type":"result","subtype":"error_max_budget_usd","is_error":true}"#;
    let fake = Fake::new(&prints(&[INIT, over]));
    let agent = fake.agent(Limits::default());
    collect(agent.run(turn(None)).unwrap()).await;
    let first = fake.log("cwd");
    let mut more = turn(Some("s-1"));
    more.prompt = PromptPolicy::continue_turn();
    collect(agent.run(more).unwrap()).await;
    assert_eq!(fake.log("cwd"), first);
    assert!(fake.log("args").contains("--resume\ns-1\n"));
    assert_eq!(
        fake.log("files"),
        "./diff/0001.diff\n",
        "the folder as it was"
    );
}

/// A fake that saves each conversation where Claude Code does and logs its
/// folder as `cwd-N` for its Nth run. A new session's id is `s-N`; a resumed
/// one keeps its id, as `claude` does, unless `new_id_on_resume`.
fn saving_fake(new_id_on_resume: bool) -> Fake {
    let log = "\"$(dirname \"$0\")\"";
    let resumed = if new_id_on_resume {
        ""
    } else {
        "prev=; for a in \"$@\"; do [ \"$prev\" = --resume ] && id=$a; prev=$a; done\n"
    };
    Fake::new(&format!(
        "n=$(($(cat {log}/n 2>/dev/null || echo 0) + 1)); echo $n > {log}/n; id=s-$n\n\
         {resumed}\
         pwd -P > {log}/cwd-$n\n\
         saved=\"$HOME/.claude/projects/$(pwd -P | sed 's/[^A-Za-z0-9]/-/g')\"\n\
         mkdir -p \"$saved\" && echo 'the pull request' > \"$saved/$id.jsonl\"\n\
         echo '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"'$id'\",\"tools\":[\"Read\"],\"permissionMode\":\"dontAsk\"}}'\n\
         echo '{DONE}'"
    ))
}

/// Claude Code's saved conversation for the folder logged as `cwd-N`.
fn saved_copy(fake: &Fake, home: &Path, n: u32) -> PathBuf {
    let cwd = fake.log(&format!("cwd-{n}"));
    let name: String = cwd
        .trim_end()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    home.join(".claude/projects").join(name)
}

#[tokio::test]
async fn closing_a_session_removes_its_folder_and_claude_codes_copy() {
    let home = tempfile::tempdir().unwrap();
    let theirs = home.path().join(".claude/projects/-home-me-dev-api");
    fs::create_dir_all(&theirs).unwrap();
    let fake = saving_fake(false);
    let agent = fake.agent_at(home.path(), Limits::default());
    for _ in 0..2 {
        let events = collect(agent.run(turn(None)).unwrap()).await;
        assert!(
            matches!(events.last(), Some(AgentEvent::Finished { .. })),
            "{events:?}"
        );
    }
    let folder = |n| PathBuf::from(fake.log(&format!("cwd-{n}")).trim_end());
    let (one, two) = (
        saved_copy(&fake, home.path(), 1),
        saved_copy(&fake, home.path(), 2),
    );
    assert!(one.join("s-1.jsonl").exists() && two.join("s-2.jsonl").exists());
    assert!(folder(1).exists() && folder(2).exists());

    agent.close(&SessionId::parse("s-1").unwrap());
    assert!(!one.exists() && !folder(1).exists());
    assert!(two.exists() && folder(2).exists(), "another session stays");
    // A session that's gone can't be continued.
    assert!(matches!(
        agent.run(turn(Some("s-1"))),
        Err(AssistError::Start(_))
    ));
    agent.close(&SessionId::parse("s-1").unwrap());

    // revu exiting closes the rest; others' conversations stay.
    drop(agent);
    assert!(!two.exists() && !folder(2).exists());
    assert!(theirs.exists());
}

#[tokio::test]
async fn a_session_closed_while_its_turn_runs_goes_when_the_turn_ends() {
    let home = tempfile::tempdir().unwrap();
    let fake = saving_fake(false);
    let agent = fake.agent_at(home.path(), Limits::default());
    collect(agent.run(turn(None)).unwrap()).await;
    let mut events = agent.run(turn(Some("s-1"))).unwrap();
    agent.close(&SessionId::parse("s-1").unwrap());
    // The turn still has its folder.
    while let Ok(Some(event)) = timeout(PATIENCE, events.recv()).await {
        if matches!(event, AgentEvent::Finished { .. }) {
            break;
        }
    }
    let folder = PathBuf::from(fake.log("cwd-1").trim_end());
    assert_eq!(fake.log("cwd-2"), fake.log("cwd-1"), "it ran in its folder");
    assert!(!folder.exists());
    assert!(!saved_copy(&fake, home.path(), 1).exists());
}

#[tokio::test]
async fn a_session_resumed_under_a_new_id_is_closed_by_it() {
    let home = tempfile::tempdir().unwrap();
    let fake = saving_fake(true);
    let agent = fake.agent_at(home.path(), Limits::default());
    collect(agent.run(turn(None)).unwrap()).await;
    let events = collect(agent.run(turn(Some("s-1"))).unwrap()).await;
    assert_eq!(
        events[0],
        AgentEvent::Started(SessionId::parse("s-2").unwrap())
    );
    let folder = PathBuf::from(fake.log("cwd-1").trim_end());
    assert_eq!(fake.log("cwd-2"), fake.log("cwd-1"));

    // The old id no longer holds the folder: closing the new one frees it.
    agent.close(&SessionId::parse("s-2").unwrap());
    assert!(!folder.exists());
    assert!(!saved_copy(&fake, home.path(), 1).exists());
}

#[tokio::test]
async fn a_new_look_at_the_pull_request_replaces_the_diffs() {
    let fake = Fake::new(&prints(&[INIT, DONE]));
    let agent = fake.agent(Limits::default());
    collect(agent.run(turn(None)).unwrap()).await;
    let mut again = turn(Some("s-1"));
    again.prompt.files = Some(vec![ScratchFile {
        name: "diff/0002.diff".into(),
        content: "+new".into(),
    }]);
    collect(agent.run(again).unwrap()).await;
    assert_eq!(fake.log("files"), "./diff/0002.diff\n");
    // Everything in the message: an empty folder.
    let mut small = turn(Some("s-1"));
    small.prompt.files = Some(vec![]);
    collect(agent.run(small).unwrap()).await;
    assert_eq!(fake.log("files"), "");
}

#[tokio::test]
async fn the_projects_copy_is_written_beside_the_diffs_and_replaced_with_them() {
    let fake = Fake::new(&prints(&[INIT, DONE]));
    let agent = fake.agent(Limits::default());
    let mut first = turn(None);
    first.project = Some(vec![ProjectFile {
        path: ProjectPath::parse(b"src/main.rs").unwrap(),
        contents: b"fn main() {}\n".to_vec(),
        executable: false,
    }]);
    collect(agent.run(first).unwrap()).await;
    assert_eq!(
        fake.log("files"),
        "./diff/0001.diff\n./project/src/main.rs\n"
    );
    // A new look without a copy leaves none behind.
    let mut again = turn(Some("s-1"));
    again.prompt.files = Some(vec![]);
    collect(agent.run(again).unwrap()).await;
    assert_eq!(fake.log("files"), "");
}

#[tokio::test]
async fn an_exit_without_a_result_says_what_claude_said() {
    let fake = Fake::new(&format!(
        "{}echo 'Not signed in' >&2\nexit 3",
        prints(&[INIT])
    ));
    let events = collect(fake.agent(Limits::default()).run(turn(None)).unwrap()).await;
    let why = failure(&events);
    assert!(why.starts_with("claude stopped without finishing"), "{why}");
    assert!(
        why.contains('3') && why.ends_with(": Not signed in"),
        "{why}"
    );
}

#[tokio::test]
async fn lines_are_read_whole_and_bounded() {
    let mut reader = BufReader::with_capacity(4, "ab\ncdefgh\nlast".as_bytes());
    assert_eq!(next_line(&mut reader).await.unwrap(), Some(b"ab".to_vec()));
    assert_eq!(
        next_line(&mut reader).await.unwrap(),
        Some(b"cdefgh".to_vec())
    );
    assert_eq!(
        next_line(&mut reader).await.unwrap(),
        Some(b"last".to_vec())
    );
    assert_eq!(next_line(&mut reader).await.unwrap(), None);

    let long = vec![b'x'; MAX_LINE_BYTES + 10];
    let mut reader = BufReader::new(long.as_slice());
    assert!(next_line(&mut reader).await.is_err());
}

#[tokio::test]
async fn only_the_end_of_stderr_is_kept() {
    let text = format!("{}END", "x".repeat(10_000));
    let kept = tail(text.as_bytes()).await;
    assert_eq!(kept.len(), STDERR_TAIL_BYTES);
    assert!(kept.ends_with("END"));
}

#[tokio::test]
async fn a_start_report_that_leaves_out_what_revu_checks_stops_it() {
    // Fail closed: a later claude that renames or drops a field is
    // stopped, not waved through.
    for (init, why) in [
        (
            INIT.replace(r#","tools":["Read","Grep","Glob"]"#, ""),
            "didn't report which tools it has",
        ),
        (
            INIT.replace(r#""tools""#, r#""available_tools""#)
                .replace("\"Glob\"", "\"Glob\",\"Bash\""),
            "didn't report which tools it has",
        ),
        (
            INIT.replace(r#","permissionMode":"dontAsk""#, ""),
            "didn't start in the mode",
        ),
        (INIT.replace(r#""session_id":"s-1","#, ""), "session id"),
    ] {
        let fake = Fake::new(&format!("{}exec sleep 30", prints(&[&init, DONE])));
        let events = collect(fake.agent(Limits::default()).run(turn(None)).unwrap()).await;
        assert!(failure(&events).contains(why), "{init}: {events:?}");
        assert_eq!(events.len(), 1, "nothing before the failure: {events:?}");
        assert!(fake.is_gone(), "{init}");
    }
}

#[tokio::test]
async fn nothing_passes_before_the_start_report() {
    let text = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hi."}]}}"#;
    for lines in [vec![text, INIT, DONE], vec![DONE]] {
        let fake = Fake::new(&format!("{}exec sleep 30", prints(&lines)));
        let events = collect(fake.agent(Limits::default()).run(turn(None)).unwrap()).await;
        assert!(
            failure(&events).contains("didn't report how it started"),
            "{events:?}"
        );
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(fake.is_gone());
    }
    // An error still gets through, so its reason is shown.
    let error = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"not signed in"}"#;
    let fake = Fake::new(&prints(&[error]));
    let events = collect(fake.agent(Limits::default()).run(turn(None)).unwrap()).await;
    assert_eq!(failure(&events), "It failed: not signed in");
}

#[tokio::test]
async fn the_time_limit_covers_a_claude_that_closed_its_output() {
    // Its output is closed but its error stream stays open: before, revu
    // waited on that stream without a limit.
    let fake = Fake::new(&format!("{}exec sleep 30 >&-", prints(&[INIT])));
    let limits = Limits {
        time: SHORT,
        ..Limits::default()
    };
    let started = Instant::now();
    let events = collect(fake.agent(limits).run(turn(None)).unwrap()).await;
    assert!(
        failure(&events).contains("took longer than 1 minute."),
        "{events:?}"
    );
    assert!(started.elapsed() < PATIENCE);
    assert!(fake.is_gone());
}

#[tokio::test]
async fn the_time_limit_holds_while_nobody_reads() {
    // More events than the channel holds, and a reader that waits: the
    // process is still stopped at the limit.
    let text = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"x"}]}}"#;
    let many = vec![text; 100];
    let fake = Fake::new(&format!(
        "{}{}exec sleep 30",
        prints(&[INIT]),
        prints(&many)
    ));
    let limits = Limits {
        time: SHORT,
        ..Limits::default()
    };
    let rx = fake.agent(limits).run(turn(None)).unwrap();
    let deadline = Instant::now() + PATIENCE;
    while !fake.is_gone() {
        assert!(Instant::now() < deadline, "still running");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let events = collect(rx).await;
    assert!(failure(&events).contains("took longer than"));
}

#[tokio::test]
async fn it_may_finish_saving_after_its_result() {
    let fake = Fake::new(&format!(
        "{}sleep 0.3\ntouch \"$(dirname \"$0\")/saved\"",
        prints(&[INIT, DONE])
    ));
    let events = collect(fake.agent(Limits::default()).run(turn(None)).unwrap()).await;
    assert!(matches!(events.last(), Some(AgentEvent::Finished { .. })));
    assert!(
        fake.dir.path().join("saved").exists(),
        "killed before it exited on its own"
    );
}

#[tokio::test]
async fn a_broken_claude_isnt_called_too_old() {
    let fake = Fake::answering_help("echo 'node: not found' >&2; exit 127", "");
    let events = collect(fake.agent(Limits::default()).run(turn(None)).unwrap()).await;
    let why = failure(&events);
    assert!(why.contains("claude --help failed"), "{why}");
    assert!(why.contains("node: not found"), "{why}");
    assert!(!why.contains("too old"), "{why}");
}

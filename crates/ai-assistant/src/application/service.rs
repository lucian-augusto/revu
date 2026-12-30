use std::fmt::Write;
use std::sync::Arc;

use tokio::sync::mpsc;

use crate::application::copy_project;
use crate::domain::{
    AgentEvent, AgentTurn, Ask, AssistError, CheckoutError, CopyLimits, Nonce, ProjectCopy,
    PromptPolicy, ReviewContext, SessionId,
};
use crate::port::inbound::AssistReview;
use crate::port::outbound::{Checkout, Checkouts, ReviewAgent};

/// Builds each turn's prompt and hands it to the agent; on a turn that
/// brings the pull request, copies the project first from the reviewer's
/// clone, if they named one.
pub struct AssistantService {
    agent: Arc<dyn ReviewAgent>,
    nonces: Box<dyn Fn() -> Result<Nonce, AssistError> + Send + Sync>,
    checkouts: Option<(Arc<dyn Checkouts>, CopyLimits)>,
}

impl std::fmt::Debug for AssistantService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssistantService").finish_non_exhaustive()
    }
}

impl AssistantService {
    pub fn new(agent: Arc<dyn ReviewAgent>) -> Self {
        Self {
            agent,
            nonces: Box::new(random_nonce),
            checkouts: None,
        }
    }

    /// Copy the project from the reviewer's clones, within `limits`, on
    /// each turn that brings the pull request.
    pub fn with_checkouts(mut self, checkouts: Arc<dyn Checkouts>, limits: CopyLimits) -> Self {
        self.checkouts = Some((checkouts, limits));
        self
    }

    /// Codes for the data tags from `nonces` instead of at random: for
    /// tests.
    pub fn with_nonces(mut self, nonces: impl Fn() -> Nonce + Send + Sync + 'static) -> Self {
        self.nonces = Box::new(move || Ok(nonces()));
        self
    }
}

/// A code the pull request can't guess: 128 bits from the operating
/// system's random source. It only has to stay unknown to the text being
/// framed, which is written before the code exists and never sees it. If
/// that source fails, no turn starts: there is no weaker one to fall back on.
fn random_nonce() -> Result<Nonce, AssistError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| AssistError::Start(format!("the system's random source failed: {e}")))?;
    let mut hex = String::with_capacity(32);
    for byte in bytes {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(Nonce::parse(&hex).expect("32 hex digits"))
}

/// What a turn that brings the pull request needs, once the project is
/// copied.
struct Turn {
    context: ReviewContext,
    ask: Ask,
    nonce: Nonce,
    resume: Option<SessionId>,
}

/// Copy the project, then run the turn with it, passing the agent's events
/// on. git and the writing run where blocking is allowed. If the copy
/// fails, revu says why in the transcript and the turn goes on with the
/// diff alone. Dropping the receiver stops the turn, as it does the agent.
fn copy_then_run(
    agent: Arc<dyn ReviewAgent>,
    checkout: Arc<dyn Checkout>,
    limits: CopyLimits,
    turn: Turn,
) -> Result<mpsc::Receiver<AgentEvent>, AssistError> {
    let runtime = tokio::runtime::Handle::try_current()
        .map_err(|_| AssistError::Start("no async runtime".into()))?;
    let (tx, rx) = mpsc::channel(64);
    let location = checkout.location();
    runtime.spawn(async move {
        let (base, head) = (turn.context.base.clone(), turn.context.head.clone());
        let result = tokio::task::spawn_blocking(move || {
            copy_project(&*checkout, base.as_ref(), &head, &limits)
        })
        .await;
        let copy = match result {
            Ok(Ok(copy)) => {
                if tx
                    .send(AgentEvent::Note(copied(&copy, &location)))
                    .await
                    .is_err()
                {
                    return;
                }
                Some(copy)
            }
            Ok(Err(error)) => {
                let note = not_copied(&error, &turn.context);
                if tx.send(AgentEvent::Note(note)).await.is_err() {
                    return;
                }
                None
            }
            Err(_) => {
                let note = "The project wasn't copied: the copy stopped unexpectedly. The review \
                            uses the diff alone.";
                if tx.send(AgentEvent::Note(note.into())).await.is_err() {
                    return;
                }
                None
            }
        };
        if tx.is_closed() {
            return;
        }
        let prompt = match PromptPolicy::first_turn_with(
            &turn.context,
            &turn.ask,
            &turn.nonce,
            copy.as_ref(),
        ) {
            Ok(prompt) => prompt,
            Err(error) => {
                let why = AssistError::from(error).to_string();
                let _ = tx.send(AgentEvent::Failed(why)).await;
                return;
            }
        };
        let turn = AgentTurn {
            prompt,
            resume: turn.resume,
            project: copy.map(|copy| copy.files),
        };
        // The agent writes the files before it starts.
        let started = tokio::task::spawn_blocking(move || agent.run(turn)).await;
        let mut events = match started {
            Ok(Ok(events)) => events,
            Ok(Err(error)) => {
                let _ = tx.send(AgentEvent::Failed(error.to_string())).await;
                return;
            }
            Err(_) => {
                let why = "the agent couldn't be started.".to_owned();
                let _ = tx.send(AgentEvent::Failed(why)).await;
                return;
            }
        };
        // The reviewer may leave while the agent is quiet (a long think):
        // dropping the agent's receiver then stops it, not its next event.
        loop {
            tokio::select! {
                () = tx.closed() => return,
                event = events.recv() => match event {
                    Some(event) => {
                        if tx.send(event).await.is_err() {
                            return;
                        }
                    }
                    None => return,
                },
            }
        }
    });
    Ok(rx)
}

/// What was read from where, for the transcript, before the agent
/// starts: the files it gets. Any the disk then refuses are listed for the
/// agent, not counted here (#167).
fn copied(copy: &ProjectCopy, location: &str) -> String {
    let files = copy.files.len();
    let mut note = format!(
        "Read the project from {location}, as of commit {}, for the assistant: {files} file{}",
        copy.head.short(),
        if files == 1 { "" } else { "s" }
    );
    match copy.left_out {
        0 => {}
        n => note.push_str(&format!(", {n} left out (its manifest lists them)")),
    }
    if copy.more {
        note.push_str(", from a tree larger than revu reads");
    }
    note.push('.');
    note
}

/// Why the project wasn't copied, for the transcript. A missing head
/// commit says how to fetch it: revu never does.
fn not_copied(error: &CheckoutError, context: &ReviewContext) -> String {
    let fetch = match error {
        CheckoutError::MissingCommit(commit) if *commit == context.head => format!(
            " Fetching the pull request (`git fetch <remote> pull/{}/head`) lets revu copy it.",
            context.id.number()
        ),
        CheckoutError::MissingCommit(commit) => {
            format!(" Fetching it (`git fetch <remote> {commit}`) lets revu copy it.")
        }
        _ => String::new(),
    };
    format!("The project wasn't copied: {error}{fetch} The review uses the diff alone.")
}

impl AssistReview for AssistantService {
    fn ask(
        &self,
        context: &ReviewContext,
        ask: &Ask,
        resume: Option<SessionId>,
    ) -> Result<mpsc::Receiver<AgentEvent>, AssistError> {
        let prompt = match (ask, &resume) {
            (Ask::Question(question), Some(_)) => PromptPolicy::follow_up(question),
            (Ask::AboutLine(line), Some(_)) => {
                PromptPolicy::follow_up_about_line(line, &(self.nonces)()?)?
            }
            (Ask::Continue, Some(_)) => PromptPolicy::continue_turn(),
            (Ask::Continue, None) => return Err(AssistError::NothingToContinue),
            // A full review always brings the pull request again, as it
            // may have changed, and with it the project.
            _ => {
                let nonce = (self.nonces)()?;
                let clone = self.checkouts.as_ref().and_then(|(checkouts, limits)| {
                    Some((checkouts.for_repo(context.id.repo())?, *limits))
                });
                if let Some((checkout, limits)) = clone {
                    return copy_then_run(
                        Arc::clone(&self.agent),
                        checkout,
                        limits,
                        Turn {
                            context: context.clone(),
                            ask: ask.clone(),
                            nonce,
                            resume,
                        },
                    );
                }
                PromptPolicy::first_turn(context, ask, &nonce)?
            }
        };
        self.agent.run(AgentTurn {
            prompt,
            resume,
            project: None,
        })
    }

    fn close(&self, session: &SessionId) {
        self.agent.close(session);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use revu_kernel::{CommitSha, PullRequestRef};

    use std::ops::ControlFlow;

    use revu_kernel::RepoName;

    use super::*;
    use crate::domain::{EntryKind, Log, ObjectId, PromptError, Question, Tree, TreeEntry};

    #[derive(Default)]
    struct FakeAgent {
        turns: Mutex<Vec<AgentTurn>>,
        closed: Mutex<Vec<SessionId>>,
        /// Whether each turn started where tokio's runtime can be found,
        /// as the Claude Code adapter needs.
        runtime: Mutex<Vec<bool>>,
    }

    impl ReviewAgent for FakeAgent {
        fn run(&self, turn: AgentTurn) -> Result<mpsc::Receiver<AgentEvent>, AssistError> {
            let found = tokio::runtime::Handle::try_current().is_ok();
            self.runtime.lock().unwrap().push(found);
            self.turns.lock().unwrap().push(turn);
            let (tx, rx) = mpsc::channel(4);
            tx.try_send(AgentEvent::Text("ok".into())).unwrap();
            Ok(rx)
        }

        fn close(&self, session: &SessionId) {
            self.closed.lock().unwrap().push(session.clone());
        }
    }

    const CODE: &str = "feedfacefeedfacefeedfacefeedface";

    fn service(agent: Arc<FakeAgent>) -> AssistantService {
        AssistantService::new(agent).with_nonces(|| Nonce::parse(CODE).unwrap())
    }

    fn context() -> ReviewContext {
        ReviewContext {
            id: PullRequestRef::new("acme/api".parse().unwrap(), 7).unwrap(),
            title: "T".into(),
            author: "mona".into(),
            base_branch: "main".into(),
            head_branch: "x".into(),
            head: CommitSha::new("b".repeat(40)).unwrap(),
            base: None,
            description: String::new(),
            files: vec![],
            discussion: Default::default(),
            missing: vec![],
        }
    }

    #[test]
    fn a_first_turn_brings_the_pull_request_and_a_follow_up_only_the_question() {
        let agent = Arc::new(FakeAgent::default());
        let assistant = service(agent.clone());
        let mut events = assistant.ask(&context(), &Ask::FullReview, None).unwrap();
        assert_eq!(events.try_recv(), Ok(AgentEvent::Text("ok".into())));

        let question = Ask::Question(Question::parse("Why?").unwrap());
        let session = SessionId::parse("s1").unwrap();
        assistant
            .ask(&context(), &question, Some(session.clone()))
            .unwrap();
        // Without a session, a question brings the pull request too.
        assistant.ask(&context(), &question, None).unwrap();
        // A full review in a session brings it again.
        assistant
            .ask(&context(), &Ask::FullReview, Some(session.clone()))
            .unwrap();

        let turns = agent.turns.lock().unwrap();
        let framed = |turn: &AgentTurn| turn.prompt.user.contains(CODE);
        assert!(framed(&turns[0]) && turns[0].resume.is_none());
        assert!(!framed(&turns[1]) && turns[1].resume == Some(session.clone()));
        assert!(framed(&turns[2]) && turns[2].resume.is_none());
        assert!(framed(&turns[3]) && turns[3].resume == Some(session));
    }

    #[test]
    fn a_line_follow_up_brings_only_the_line_framed_with_new_tags() {
        let agent = Arc::new(FakeAgent::default());
        let assistant = service(agent.clone());
        let line = crate::domain::LineAsk::new(
            revu_kernel::LineAnchor {
                path: "src/a.rs".into(),
                line: 3,
                side: revu_kernel::DiffSide::Right,
            },
            CommitSha::new("b".repeat(40)).unwrap(),
            &[" a"],
            "+b",
            &[" c"],
            None,
        );
        let session = SessionId::parse("s1").unwrap();
        let ask = Ask::AboutLine(line.clone());
        assistant
            .ask(&context(), &ask, Some(session.clone()))
            .unwrap();
        // Without a session, the whole pull request comes with it.
        assistant.ask(&context(), &ask, None).unwrap();

        let turns = agent.turns.lock().unwrap();
        assert_eq!(
            turns[0].prompt,
            PromptPolicy::follow_up_about_line(&line, &Nonce::parse(CODE).unwrap()).unwrap()
        );
        assert_eq!(turns[0].resume, Some(session));
        assert!(turns[1].prompt.user.contains("Pull request: acme/api#7"));
        assert!(turns[1].prompt.user.contains(">> +b"));
        assert_eq!(turns[1].resume, None);
    }

    #[test]
    fn continuing_needs_a_session_and_brings_nothing_new() {
        let agent = Arc::new(FakeAgent::default());
        let assistant = service(agent.clone());
        assert_eq!(
            assistant.ask(&context(), &Ask::Continue, None).err(),
            Some(AssistError::NothingToContinue)
        );
        assert!(agent.turns.lock().unwrap().is_empty());

        let session = SessionId::parse("s1").unwrap();
        assistant
            .ask(&context(), &Ask::Continue, Some(session.clone()))
            .unwrap();
        let turns = agent.turns.lock().unwrap();
        assert_eq!(turns[0].prompt, PromptPolicy::continue_turn());
        assert_eq!(turns[0].resume, Some(session));
    }

    #[test]
    fn closing_a_session_reaches_the_agent() {
        let agent = Arc::new(FakeAgent::default());
        let session = SessionId::parse("s1").unwrap();
        service(agent.clone()).close(&session);
        assert_eq!(*agent.closed.lock().unwrap(), [session]);
    }

    #[test]
    fn a_pull_request_with_the_code_never_reaches_the_agent() {
        let agent = Arc::new(FakeAgent::default());
        let mut ctx = context();
        ctx.title = CODE.into();
        let result = service(agent.clone()).ask(&ctx, &Ask::FullReview, None);
        assert_eq!(
            result.err(),
            Some(AssistError::Prompt(PromptError::TagInText))
        );
        assert!(agent.turns.lock().unwrap().is_empty());
    }

    #[test]
    fn codes_differ_every_time() {
        let codes: std::collections::HashSet<_> =
            (0..100).map(|_| random_nonce().unwrap()).collect();
        assert_eq!(codes.len(), 100);
    }

    #[test]
    fn each_review_gets_a_fresh_code() {
        let agent = Arc::new(FakeAgent::default());
        let assistant = AssistantService::new(agent.clone());
        assistant.ask(&context(), &Ask::FullReview, None).unwrap();
        assistant.ask(&context(), &Ask::FullReview, None).unwrap();
        let turns = agent.turns.lock().unwrap();
        // The same pull request twice: only the code can tell them apart.
        assert_ne!(turns[0].prompt, turns[1].prompt);
    }

    /// A clone that holds one file, or lacks every commit.
    struct OneFile {
        missing: bool,
    }

    impl Checkout for OneFile {
        fn location(&self) -> String {
            "~/code/api".into()
        }

        fn has_commit(&self, _: &CommitSha) -> Result<bool, CheckoutError> {
            Ok(!self.missing)
        }

        fn tree(&self, commit: &CommitSha, _: usize) -> Result<Tree, CheckoutError> {
            if self.missing {
                return Err(CheckoutError::MissingCommit(commit.clone()));
            }
            Ok(Tree {
                entries: vec![TreeEntry {
                    path: b"src/main.rs".to_vec(),
                    kind: EntryKind::File,
                    size: 3,
                    id: ObjectId::new(&"c".repeat(40)).unwrap(),
                }],
                more: false,
            })
        }

        fn read(
            &self,
            _: &CommitSha,
            entries: &[TreeEntry],
            each: &mut dyn FnMut(&TreeEntry, Vec<u8>) -> ControlFlow<()>,
        ) -> Result<(), CheckoutError> {
            for entry in entries {
                let _ = each(entry, b"hi\n".to_vec());
            }
            Ok(())
        }

        fn log(&self, _: &CommitSha, _: &CommitSha, _: usize) -> Result<Log, CheckoutError> {
            Ok(Log::default())
        }
    }

    /// The reviewer's clones: `acme/api`'s only.
    struct Clones(Arc<dyn Checkout>);

    impl Checkouts for Clones {
        fn for_repo(&self, repo: &RepoName) -> Option<Arc<dyn Checkout>> {
            (repo.to_string() == "acme/api").then(|| Arc::clone(&self.0))
        }
    }

    fn with_clone(agent: Arc<FakeAgent>, missing: bool) -> AssistantService {
        service(agent).with_checkouts(
            Arc::new(Clones(Arc::new(OneFile { missing }))),
            CopyLimits::default(),
        )
    }

    async fn all(mut events: mpsc::Receiver<AgentEvent>) -> Vec<AgentEvent> {
        let mut all = Vec::new();
        while let Some(event) = events.recv().await {
            all.push(event);
        }
        all
    }

    #[tokio::test]
    async fn a_full_review_brings_the_project_from_the_clone() {
        let agent = Arc::new(FakeAgent::default());
        let assistant = with_clone(agent.clone(), false);
        let events = assistant.ask(&context(), &Ask::FullReview, None).unwrap();
        assert_eq!(
            all(events).await,
            [
                AgentEvent::Note(
                    "Read the project from ~/code/api, as of commit bbbbbbb, for the assistant: \
                     1 file."
                        .into()
                ),
                AgentEvent::Text("ok".into())
            ]
        );
        assert_eq!(*agent.runtime.lock().unwrap(), [true]);

        let turns = agent.turns.lock().unwrap();
        let project = turns[0].project.as_ref().expect("the copy");
        assert_eq!(project.len(), 1);
        assert_eq!(project[0].path.as_str(), "src/main.rs");
        assert_eq!(project[0].contents, b"hi\n");
        let prompt = &turns[0].prompt;
        assert!(prompt.user.contains("in project/"), "{}", prompt.user);
        let names: Vec<_> = prompt
            .files
            .iter()
            .flatten()
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(names, ["revu/manifest.txt", "revu/commits.txt"]);
        // Framed like the diffs, and the base GitHub didn't give is said.
        let commits = &prompt.files.as_ref().unwrap()[1].content;
        assert!(
            commits.starts_with(&format!("<untrusted-pr-data-{CODE}>\n")),
            "{commits}"
        );
        assert!(
            commits.contains("GitHub didn't give its base commit"),
            "{commits}"
        );
    }

    #[tokio::test]
    async fn a_copy_that_fails_is_explained_and_the_review_goes_on() {
        let agent = Arc::new(FakeAgent::default());
        let assistant = with_clone(agent.clone(), true);
        let events = assistant.ask(&context(), &Ask::FullReview, None).unwrap();
        let events = all(events).await;
        let [AgentEvent::Note(note), AgentEvent::Text(_)] = &events[..] else {
            panic!("{events:?}");
        };
        assert!(note.starts_with("The project wasn't copied:"), "{note}");
        assert!(
            note.contains("(`git fetch <remote> pull/7/head`)"),
            "{note}"
        );
        assert!(note.ends_with("The review uses the diff alone."), "{note}");

        let turns = agent.turns.lock().unwrap();
        assert_eq!(turns[0].project, None);
        // The prompt is the one without a copy.
        assert_eq!(
            turns[0].prompt,
            PromptPolicy::first_turn(&context(), &Ask::FullReview, &Nonce::parse(CODE).unwrap())
                .unwrap()
        );
    }

    #[tokio::test]
    async fn only_a_turn_that_brings_the_pull_request_copies() {
        let agent = Arc::new(FakeAgent::default());
        let assistant = with_clone(agent.clone(), false);
        // Another repository: no clone, nothing said.
        let mut other = context();
        other.id = PullRequestRef::new("acme/web".parse().unwrap(), 7).unwrap();
        assistant.ask(&other, &Ask::FullReview, None).unwrap();
        // A follow-up keeps the folder as it is.
        let question = Ask::Question(Question::parse("Why?").unwrap());
        let session = SessionId::parse("s1").unwrap();
        assistant.ask(&context(), &question, Some(session)).unwrap();

        let turns = agent.turns.lock().unwrap();
        assert_eq!(turns.len(), 2);
        assert!(turns.iter().all(|turn| turn.project.is_none()));
        assert!(!turns[0].prompt.user.contains("project/"));
    }

    /// An agent that starts and then says nothing, as in a long think.
    #[derive(Default)]
    struct QuietAgent {
        sender: Mutex<Option<mpsc::Sender<AgentEvent>>>,
    }

    impl ReviewAgent for QuietAgent {
        fn run(&self, _: AgentTurn) -> Result<mpsc::Receiver<AgentEvent>, AssistError> {
            let (tx, rx) = mpsc::channel(4);
            *self.sender.lock().unwrap() = Some(tx);
            Ok(rx)
        }

        fn close(&self, _: &SessionId) {}
    }

    #[tokio::test]
    async fn a_reviewer_who_leaves_a_quiet_agent_stops_it() {
        let agent = Arc::new(QuietAgent::default());
        let assistant = AssistantService::new(agent.clone())
            .with_nonces(|| Nonce::parse(CODE).unwrap())
            .with_checkouts(
                Arc::new(Clones(Arc::new(OneFile { missing: false }))),
                CopyLimits::default(),
            );
        let events = assistant.ask(&context(), &Ask::FullReview, None).unwrap();
        let started = async {
            loop {
                if let Some(sender) = agent.sender.lock().unwrap().clone() {
                    return sender;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        let sender = tokio::time::timeout(std::time::Duration::from_secs(10), started)
            .await
            .expect("the agent started");
        assert!(!sender.is_closed());
        drop(events);
        // The agent's events are no longer read: what stops it.
        tokio::time::timeout(std::time::Duration::from_secs(10), sender.closed())
            .await
            .expect("the agent's receiver is dropped");
    }

    #[tokio::test]
    async fn a_reviewer_who_stops_waiting_stops_the_turn_before_it_starts() {
        let agent = Arc::new(FakeAgent::default());
        let assistant = with_clone(agent.clone(), false);
        let events = assistant.ask(&context(), &Ask::FullReview, None).unwrap();
        drop(events);
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(agent.turns.lock().unwrap().is_empty());
    }

    #[test]
    fn the_notes_say_what_was_copied_and_what_would_help() {
        let mut copy = ProjectCopy {
            head: CommitSha::new("c".repeat(40)).unwrap(),
            files: vec![],
            left_out: 0,
            more: false,
            manifest: String::new(),
            commits: String::new(),
        };
        assert_eq!(
            copied(&copy, "/code/api"),
            "Read the project from /code/api, as of commit ccccccc, for the assistant: 0 files."
        );
        copy.left_out = 12;
        copy.more = true;
        assert!(
            copied(&copy, "/code/api").ends_with(
                "0 files, 12 left out (its manifest lists them), from a tree larger than revu \
                 reads."
            ),
            "{}",
            copied(&copy, "/code/api")
        );

        // A missing commit that isn't the head is fetched by its id.
        let other = CommitSha::new("d".repeat(40)).unwrap();
        let note = not_copied(&CheckoutError::MissingCommit(other.clone()), &context());
        assert!(
            note.contains(&format!("(`git fetch <remote> {other}`)")),
            "{note}"
        );
        // Anything else has nothing to fetch.
        let note = not_copied(
            &CheckoutError::MissingFolder("/code/api".into()),
            &context(),
        );
        assert!(!note.contains("git fetch"), "{note}");
        assert!(note.ends_with("The review uses the diff alone."), "{note}");
    }

    #[test]
    fn without_a_code_no_turn_starts() {
        let agent = Arc::new(FakeAgent::default());
        let assistant = AssistantService {
            agent: agent.clone(),
            nonces: Box::new(|| Err(AssistError::Start("no randomness".into()))),
            checkouts: None,
        };
        assert_eq!(
            assistant.ask(&context(), &Ask::FullReview, None).err(),
            Some(AssistError::Start("no randomness".into()))
        );
        assert!(agent.turns.lock().unwrap().is_empty());
    }
}

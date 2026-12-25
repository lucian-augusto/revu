use std::fmt::Write;
use std::sync::Arc;

use tokio::sync::mpsc;

use crate::domain::{
    AgentEvent, AgentTurn, Ask, AssistError, Nonce, PromptPolicy, ReviewContext, SessionId,
};
use crate::port::inbound::AssistReview;
use crate::port::outbound::ReviewAgent;

/// Builds each turn's prompt and hands it to the agent.
pub struct AssistantService {
    agent: Arc<dyn ReviewAgent>,
    nonces: Box<dyn Fn() -> Result<Nonce, AssistError> + Send + Sync>,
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
        }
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
            // may have changed.
            _ => PromptPolicy::first_turn(context, ask, &(self.nonces)()?)?,
        };
        self.agent.run(AgentTurn { prompt, resume })
    }

    fn close(&self, session: &SessionId) {
        self.agent.close(session);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use revu_kernel::{CommitSha, PullRequestRef};

    use super::*;
    use crate::domain::{PromptError, Question};

    #[derive(Default)]
    struct FakeAgent {
        turns: Mutex<Vec<AgentTurn>>,
        closed: Mutex<Vec<SessionId>>,
    }

    impl ReviewAgent for FakeAgent {
        fn run(&self, turn: AgentTurn) -> Result<mpsc::Receiver<AgentEvent>, AssistError> {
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

    #[test]
    fn without_a_code_no_turn_starts() {
        let agent = Arc::new(FakeAgent::default());
        let assistant = AssistantService {
            agent: agent.clone(),
            nonces: Box::new(|| Err(AssistError::Start("no randomness".into()))),
        };
        assert_eq!(
            assistant.ask(&context(), &Ask::FullReview, None).err(),
            Some(AssistError::Start("no randomness".into()))
        );
        assert!(agent.turns.lock().unwrap().is_empty());
    }
}

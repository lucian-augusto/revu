use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;
use std::time::Instant;

use revu_kernel::PullRequestRef;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;

use revu_ai_assistant::domain::AgentEvent;

use super::inbox;
use super::msg::{Effect, Msg};
use crate::bootstrap::Services;
use crate::config;

/// Performs effects through the inbound ports and reports back as messages.
pub struct EffectRunner {
    services: Services,
    tx: UnboundedSender<Msg>,
    /// Each pull request's latest assistant turn, which passes its events
    /// on: aborting it drops the events' receiver, which stops `claude`.
    turns: Mutex<HashMap<PullRequestRef, JoinHandle<()>>>,
}

impl fmt::Debug for EffectRunner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EffectRunner").finish_non_exhaustive()
    }
}

impl EffectRunner {
    pub fn new(services: Services, tx: UnboundedSender<Msg>) -> Self {
        Self {
            services,
            tx,
            turns: Mutex::new(HashMap::new()),
        }
    }

    pub fn run_all(&self, effects: Vec<Effect>) {
        for effect in effects {
            self.run(effect);
        }
    }

    fn run(&self, effect: Effect) {
        match effect {
            Effect::LoadInbox(filter) => {
                let inbox = self.services.inbox.clone();
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let started = Instant::now();
                    let result = inbox.inbox(filter).await.map_err(|error| {
                        tracing::warn!(?filter, %error, "loading inbox failed");
                        error.to_string()
                    });
                    tracing::debug!(
                        ?filter,
                        ms = started.elapsed().as_millis(),
                        "loading the PR list took"
                    );
                    // The receiver is gone only when the app is shutting down.
                    let _ = tx.send(Msg::InboxLoaded { filter, result });
                });
            }
            Effect::LoadRequiredCi {
                filter,
                pull_requests,
            } => {
                let inbox = self.services.inbox.clone();
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let report = inbox.required_ci(&pull_requests).await;
                    let _ = tx.send(Msg::RequiredCiLoaded { filter, report });
                });
            }
            Effect::LoadPullRequest(id) => {
                let inspector = self.services.pull_request.clone();
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let started = Instant::now();
                    let result = inspector.open(&id).await.map(Box::new).map_err(|error| {
                        tracing::warn!(%id, %error, "loading pull request failed");
                        error.to_string()
                    });
                    tracing::debug!(%id, ms = started.elapsed().as_millis(), "loading the pull request took");
                    let _ = tx.send(Msg::PullRequestLoaded { id, result });
                });
            }
            Effect::PostComment { id, body, recheck } => {
                let review = self.services.review.clone();
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let result = review.comment(id.clone(), body, recheck).await;
                    if let Err(error) = &result {
                        tracing::warn!(%id, %error, "posting a comment failed");
                    }
                    let _ = tx.send(Msg::CommentPosted { id, result });
                });
            }
            Effect::PostReply {
                id,
                thread,
                body,
                recheck,
            } => {
                let review = self.services.review.clone();
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let result = review.reply(id.clone(), thread, body, recheck).await;
                    if let Err(error) = &result {
                        tracing::warn!(%id, thread, %error, "posting a reply failed");
                    }
                    let _ = tx.send(Msg::ReplyPosted { id, result });
                });
            }
            Effect::SaveSort(sort) => {
                let tx = self.tx.clone();
                tokio::task::spawn_blocking(move || {
                    let result = config::save_sort(sort)
                        .map(|path| path.display().to_string())
                        .map_err(|error| {
                            tracing::warn!(error = format!("{error:#}"), "saving the sort failed");
                            format!("{error:#}")
                        });
                    let _ = tx.send(Msg::SortSaved(result));
                });
            }
            Effect::SubmitReview { review, recheck } => {
                let service = self.services.review.clone();
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let id = review.pull_request().clone();
                    let (verdict, comments) = (review.verdict(), review.comments().to_vec());
                    let result = service.submit(review, recheck).await;
                    if let Err(error) = &result {
                        tracing::warn!(%id, %error, "sending a review failed");
                    }
                    let _ = tx.send(Msg::ReviewSubmitted {
                        id,
                        verdict,
                        comments,
                        result,
                    });
                });
            }
            Effect::CatchUpList { round } => {
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(inbox::CATCH_UP).await;
                    let _ = tx.send(Msg::CatchUpList { round });
                });
            }
            Effect::Ask {
                id,
                turn,
                context,
                ask,
                resume,
            } => {
                let assistant = self.services.assistant.clone();
                let tx = self.tx.clone();
                let key = id.clone();
                let task = tokio::spawn(async move {
                    match assistant.ask(&context, &ask, resume) {
                        Ok(mut events) => {
                            while let Some(event) = events.recv().await {
                                let msg = Msg::Assistant {
                                    id: id.clone(),
                                    turn,
                                    event,
                                };
                                if tx.send(msg).is_err() {
                                    return;
                                }
                            }
                        }
                        Err(error) => {
                            tracing::warn!(%id, %error, "the assistant couldn't start");
                            let _ = tx.send(Msg::Assistant {
                                id: id.clone(),
                                turn,
                                event: AgentEvent::Failed(error.to_string()),
                            });
                        }
                    }
                    let _ = tx.send(Msg::AssistantEnded { id, turn });
                });
                // One turn at a time per pull request: an earlier one has
                // ended, or was stopped.
                self.turns.lock().expect("not poisoned").insert(key, task);
            }
            Effect::StopAsk { id } => {
                if let Some(task) = self.turns.lock().expect("not poisoned").remove(&id) {
                    task.abort();
                }
            }
            Effect::CloseConversation(session) => self.services.assistant.close(&session),
            Effect::OpenUrl(url) => {
                if let Err(error) = open::that_detached(url.as_str()) {
                    let _ = self
                        .tx
                        .send(Msg::EffectFailed(format!("could not open {url}: {error}")));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use revu_ai_assistant::domain::{AssistError, ReviewContext, SessionId};
    use revu_ai_assistant::port::inbound::AssistReview;
    use revu_github::GithubClient;
    use secrecy::SecretString;
    use tokio::sync::mpsc;
    use tokio::time::timeout;

    use super::*;
    use crate::config::Config;
    use crate::context::review_context;
    use crate::tui::fixtures::{id, pull_request};

    /// An assistant whose turns the test drives: it keeps each turn's
    /// sender, and fails to start when asked to.
    #[derive(Default)]
    struct FakeAssistant {
        senders: Mutex<Vec<mpsc::Sender<AgentEvent>>>,
        refuse: Option<AssistError>,
        closed: Mutex<Vec<SessionId>>,
    }

    impl AssistReview for FakeAssistant {
        fn ask(
            &self,
            _: &ReviewContext,
            _: &revu_ai_assistant::domain::Ask,
            _: Option<SessionId>,
        ) -> Result<mpsc::Receiver<AgentEvent>, AssistError> {
            if let Some(error) = &self.refuse {
                return Err(error.clone());
            }
            let (tx, rx) = mpsc::channel(8);
            self.senders.lock().unwrap().push(tx);
            Ok(rx)
        }

        fn close(&self, session: &SessionId) {
            self.closed.lock().unwrap().push(session.clone());
        }
    }

    fn runner(assistant: Arc<FakeAssistant>) -> (EffectRunner, mpsc::UnboundedReceiver<Msg>) {
        let github =
            GithubClient::for_test_server(&SecretString::from("t"), "http://127.0.0.1:9").unwrap();
        let mut services = crate::bootstrap::wire_with(github, Config::default());
        services.assistant = assistant;
        let (tx, rx) = mpsc::unbounded_channel();
        (EffectRunner::new(services, tx), rx)
    }

    fn ask(turn: u64) -> Effect {
        Effect::Ask {
            id: id(1),
            turn,
            context: Box::new(review_context(&pull_request(1))),
            ask: revu_ai_assistant::domain::Ask::FullReview,
            resume: None,
        }
    }

    async fn next(rx: &mut mpsc::UnboundedReceiver<Msg>) -> Msg {
        timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("a message")
            .expect("the runner is there")
    }

    #[tokio::test]
    async fn a_turns_events_come_back_in_order_then_its_end() {
        let assistant = Arc::new(FakeAssistant::default());
        let (runner, mut rx) = runner(assistant.clone());
        runner.run_all(vec![ask(3)]);
        tokio::task::yield_now().await;
        let tx = assistant.senders.lock().unwrap().pop().unwrap();
        tx.send(AgentEvent::Text("one".into())).await.unwrap();
        tx.send(AgentEvent::Text("two".into())).await.unwrap();
        drop(tx);
        for expected in ["one", "two"] {
            match next(&mut rx).await {
                Msg::Assistant {
                    id: got,
                    turn: 3,
                    event: AgentEvent::Text(text),
                } => {
                    assert_eq!((got, text.as_str()), (id(1), expected));
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(matches!(
            next(&mut rx).await,
            Msg::AssistantEnded { turn: 3, .. }
        ));
    }

    #[tokio::test]
    async fn stopping_a_turn_drops_its_events_which_stops_the_agent() {
        let assistant = Arc::new(FakeAssistant::default());
        let (runner, _rx) = runner(assistant.clone());
        runner.run_all(vec![ask(1)]);
        tokio::task::yield_now().await;
        let tx = assistant.senders.lock().unwrap().pop().unwrap();
        assert!(!tx.is_closed());
        runner.run_all(vec![Effect::StopAsk { id: id(1) }]);
        // What the adapter watches to kill `claude`.
        timeout(Duration::from_secs(5), tx.closed())
            .await
            .expect("the turn's events were dropped");
    }

    #[tokio::test]
    async fn a_turn_that_cant_start_says_why_then_ends() {
        let assistant = Arc::new(FakeAssistant {
            refuse: Some(AssistError::NotInstalled {
                program: "claude".into(),
            }),
            ..FakeAssistant::default()
        });
        let (runner, mut rx) = runner(assistant);
        runner.run_all(vec![ask(1)]);
        match next(&mut rx).await {
            Msg::Assistant {
                event: AgentEvent::Failed(why),
                turn: 1,
                ..
            } => {
                assert_eq!(why, "claude isn't installed, or isn't on your PATH.");
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            next(&mut rx).await,
            Msg::AssistantEnded { turn: 1, .. }
        ));
    }

    #[tokio::test]
    async fn closing_a_conversation_reaches_the_assistant() {
        let assistant = Arc::new(FakeAssistant::default());
        let (runner, _rx) = runner(assistant.clone());
        let session = SessionId::parse("s-1").unwrap();
        runner.run_all(vec![Effect::CloseConversation(session.clone())]);
        assert_eq!(*assistant.closed.lock().unwrap(), [session]);
    }
}

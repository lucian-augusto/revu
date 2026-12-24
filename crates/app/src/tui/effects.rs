use std::fmt;
use std::time::Instant;

use tokio::sync::mpsc::UnboundedSender;

use super::inbox;
use super::msg::{Effect, Msg};
use crate::bootstrap::Services;
use crate::config;

/// Performs effects through the inbound ports and reports back as messages.
pub struct EffectRunner {
    services: Services,
    tx: UnboundedSender<Msg>,
}

impl fmt::Debug for EffectRunner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EffectRunner").finish_non_exhaustive()
    }
}

impl EffectRunner {
    pub fn new(services: Services, tx: UnboundedSender<Msg>) -> Self {
        Self { services, tx }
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
            Effect::LoadChangeOptions(id) => {
                let manage = self.services.manage.clone();
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let result = manage.options(&id).await.map(Box::new).map_err(|error| {
                        tracing::warn!(%id, %error, "reading a pull request to change failed");
                        error.to_string()
                    });
                    let _ = tx.send(Msg::ChangeOptionsLoaded { id, result });
                });
            }
            Effect::SetDraft(change) => {
                let manage = self.services.manage.clone();
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let id = change.pull_request().clone();
                    let to_draft = change.to_draft();
                    let result = manage.set_draft(change).await;
                    if let Err(error) = &result {
                        tracing::warn!(%id, %error, "changing the draft state failed");
                    }
                    let _ = tx.send(Msg::DraftSet {
                        id,
                        to_draft,
                        result,
                    });
                });
            }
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

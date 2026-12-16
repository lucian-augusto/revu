use std::fmt;

use tokio::sync::mpsc::UnboundedSender;

use super::msg::{Effect, Msg};
use crate::bootstrap::Services;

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
                    let result = inbox.inbox(filter).await.map_err(|error| {
                        tracing::warn!(?filter, %error, "loading inbox failed");
                        error.to_string()
                    });
                    // The receiver is gone only when the app is shutting down.
                    let _ = tx.send(Msg::InboxLoaded { filter, result });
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

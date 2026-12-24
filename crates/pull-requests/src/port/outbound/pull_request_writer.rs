use async_trait::async_trait;
use revu_kernel::PullRequestRef;

use crate::domain::{ChangeError, ChangeOptions, DraftChange, PullRequestError};

/// Changes a pull request on a code host. Each write is sent once.
#[async_trait]
pub trait PullRequestWriter: Send + Sync {
    async fn change_options(&self, id: &PullRequestRef) -> Result<ChangeOptions, PullRequestError>;
    async fn set_draft(&self, change: &DraftChange) -> Result<(), ChangeError>;
}

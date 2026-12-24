use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use revu_kernel::PullRequestRef;

use crate::domain::{ChangeError, ChangeOptions, DraftChange, PullRequestError};
use crate::port::inbound::ManagePullRequest;
use crate::port::outbound::PullRequestWriter;

/// Application service: changes a pull request through the writer.
pub struct PullRequestManager {
    writer: Arc<dyn PullRequestWriter>,
}

impl PullRequestManager {
    pub fn new(writer: Arc<dyn PullRequestWriter>) -> Self {
        Self { writer }
    }
}

impl fmt::Debug for PullRequestManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PullRequestManager").finish_non_exhaustive()
    }
}

#[async_trait]
impl ManagePullRequest for PullRequestManager {
    async fn options(&self, id: &PullRequestRef) -> Result<ChangeOptions, PullRequestError> {
        self.writer.change_options(id).await
    }

    async fn set_draft(&self, change: DraftChange) -> Result<(), ChangeError> {
        self.writer.set_draft(&change).await
    }
}

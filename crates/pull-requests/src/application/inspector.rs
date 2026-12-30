use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use revu_kernel::PullRequestRef;

use crate::domain::{Incomplete, PullRequest, PullRequestError, ReviewThread};
use crate::port::inbound::InspectPullRequest;
use crate::port::outbound::PullRequestReader;

/// Application service: loads a pull request through the reader.
pub struct PullRequestInspector {
    reader: Arc<dyn PullRequestReader>,
}

impl PullRequestInspector {
    pub fn new(reader: Arc<dyn PullRequestReader>) -> Self {
        Self { reader }
    }
}

impl fmt::Debug for PullRequestInspector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PullRequestInspector")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl InspectPullRequest for PullRequestInspector {
    /// The five reads are independent, so they run at the same time; the
    /// first error ends the load.
    async fn open(&self, id: &PullRequestRef) -> Result<PullRequest, PullRequestError> {
        let reader = &self.reader;
        let (details, files, reviews, conversation, comments) = futures::try_join!(
            reader.details(id),
            reader.files(id),
            reader.reviews(id),
            reader.conversation(id),
            reader.review_comments(id),
        )?;
        Ok(PullRequest {
            details,
            incomplete: Incomplete {
                files: files.gap,
                reviews: reviews.gap,
                conversation: conversation.gap,
                inline_comments: comments.gap,
            },
            files: files.items,
            reviews: reviews.items,
            conversation: conversation.items,
            threads: ReviewThread::group(comments.items),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use jiff::Timestamp;
    use revu_kernel::{CommitSha, DiffSide, LineAnchor, WebUrl};

    use super::*;
    use crate::domain::{
        Association, ChangedFile, Comment, FileDiff, FileStatus, Gap, PullRequestDetails,
        PullRequestState, Review, ReviewComment,
    };
    use crate::port::outbound::Loaded;

    fn at() -> Timestamp {
        "2026-12-01T10:00:00Z".parse().unwrap()
    }

    fn id() -> PullRequestRef {
        PullRequestRef::new("o/r".parse().unwrap(), 7).unwrap()
    }

    fn all<T>(items: Vec<T>) -> Loaded<T> {
        Loaded {
            items,
            gap: Gap::default(),
        }
    }

    /// Answers from memory and records which reads were asked for.
    #[derive(Default)]
    struct FakeReader {
        asked: Mutex<Vec<&'static str>>,
        fail_reviews: bool,
        cut_comments: bool,
    }

    impl FakeReader {
        fn ask(&self, what: &'static str) {
            self.asked.lock().unwrap().push(what);
        }
    }

    #[async_trait]
    impl PullRequestReader for FakeReader {
        async fn details(
            &self,
            id: &PullRequestRef,
        ) -> Result<PullRequestDetails, PullRequestError> {
            self.ask("details");
            Ok(PullRequestDetails {
                url: WebUrl::pull_request("github.com", id).unwrap(),
                id: id.clone(),
                title: "t".into(),
                body: String::new(),
                author: "octocat".into(),
                author_association: Association::FirstTimeContributor,
                state: PullRequestState::Open,
                is_draft: false,
                base_branch: "main".into(),
                head_branch: "topic".into(),
                base_sha: None,
                head_sha: CommitSha::new("abc1234").unwrap(),
                review_decision: None,
                ci: None,
                merge_queue: None,
                created_at: at(),
                updated_at: at(),
            })
        }

        async fn files(&self, _: &PullRequestRef) -> Result<Loaded<ChangedFile>, PullRequestError> {
            self.ask("files");
            Ok(all(vec![ChangedFile {
                path: "a.rs".into(),
                previous_path: None,
                status: FileStatus::Added,
                additions: 1,
                deletions: 0,
                diff: FileDiff::Unavailable,
            }]))
        }

        async fn reviews(&self, _: &PullRequestRef) -> Result<Loaded<Review>, PullRequestError> {
            self.ask("reviews");
            if self.fail_reviews {
                return Err(PullRequestError::RateLimited);
            }
            Ok(all(Vec::new()))
        }

        async fn conversation(
            &self,
            _: &PullRequestRef,
        ) -> Result<Loaded<Comment>, PullRequestError> {
            self.ask("conversation");
            Ok(all(Vec::new()))
        }

        async fn review_comments(
            &self,
            _: &PullRequestRef,
        ) -> Result<Loaded<ReviewComment>, PullRequestError> {
            self.ask("review_comments");
            let comment = |id: u64, reply: Option<u64>| ReviewComment {
                id,
                in_reply_to: reply,
                author: "ana".into(),
                association: Association::Member,
                body: "?".into(),
                created_at: at(),
                path: "a.rs".into(),
                anchor: Some(LineAnchor {
                    path: "a.rs".into(),
                    line: 1,
                    side: DiffSide::Right,
                }),
            };
            Ok(Loaded {
                items: vec![comment(1, None), comment(2, Some(1))],
                gap: Gap {
                    cut: self.cut_comments,
                    skipped: 1,
                },
            })
        }
    }

    #[tokio::test]
    async fn assembles_the_pull_request_from_every_read() {
        let reader = Arc::new(FakeReader {
            cut_comments: true,
            ..Default::default()
        });
        let pr = PullRequestInspector::new(reader.clone())
            .open(&id())
            .await
            .unwrap();

        let mut asked = reader.asked.lock().unwrap().clone();
        asked.sort_unstable();
        assert_eq!(
            asked,
            [
                "conversation",
                "details",
                "files",
                "review_comments",
                "reviews"
            ]
        );
        assert_eq!(pr.details.id, id());
        assert_eq!(pr.files.len(), 1);
        assert_eq!(pr.threads.len(), 1, "the reply joins its thread");
        assert_eq!(pr.threads[0].comments.len(), 2);
        assert_eq!(
            pr.incomplete,
            Incomplete {
                inline_comments: Gap {
                    cut: true,
                    skipped: 1
                },
                ..Incomplete::default()
            }
        );
    }

    #[tokio::test]
    async fn one_failed_read_fails_the_load() {
        let reader = Arc::new(FakeReader {
            fail_reviews: true,
            ..Default::default()
        });
        let error = PullRequestInspector::new(reader)
            .open(&id())
            .await
            .unwrap_err();
        assert!(matches!(error, PullRequestError::RateLimited));
    }
}

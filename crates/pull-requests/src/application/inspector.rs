use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use revu_kernel::PullRequestRef;

use crate::domain::{Incomplete, PullRequest, PullRequestError, ReviewThread};
use crate::port::inbound::InspectPullRequest;
use crate::port::outbound::PullRequestReader;

/// How long the threads' statuses may take, from the start of the load:
/// they only add to the pull request, so they never hold it up for long.
const STATUS_LIMIT: Duration = Duration::from_secs(10);

/// The reader keeps to the limit itself, keeping what it read by then;
/// this much later, a reader that didn't is no longer waited for.
const GRACE: Duration = Duration::from_secs(1);

/// Application service: loads a pull request through the reader.
pub struct PullRequestInspector {
    reader: Arc<dyn PullRequestReader>,
    status_limit: Duration,
}

impl PullRequestInspector {
    pub fn new(reader: Arc<dyn PullRequestReader>) -> Self {
        Self {
            reader,
            status_limit: STATUS_LIMIT,
        }
    }

    /// Give the threads' statuses `limit` instead of ten seconds.
    #[cfg(test)]
    fn with_status_limit(mut self, limit: Duration) -> Self {
        self.status_limit = limit;
        self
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
    /// The reads are independent, so they run at the same time; the first
    /// error ends the load at once. The threads' statuses only add to the
    /// rest: their read never fails the load, it gets ten seconds, and
    /// without it the threads say they don't know.
    async fn open(&self, id: &PullRequestRef) -> Result<PullRequest, PullRequestError> {
        let reader = &self.reader;
        let statuses = async {
            let read = tokio::time::timeout(
                self.status_limit + GRACE,
                reader.thread_statuses(id, self.status_limit),
            )
            .await;
            Ok::<_, PullRequestError>(match read {
                Ok(Ok(statuses)) => Some(statuses),
                Ok(Err(error)) => {
                    tracing::warn!(%id, %error, "threads open without their statuses");
                    None
                }
                Err(_) => {
                    tracing::warn!(%id, "threads open without their statuses: they took too long");
                    None
                }
            })
        };
        let (details, files, reviews, conversation, comments, statuses) = futures::try_join!(
            reader.details(id),
            reader.files(id),
            reader.reviews(id),
            reader.conversation(id),
            reader.review_comments(id),
            statuses,
        )?;
        let mut threads = ReviewThread::group(comments.items);
        if let Some(statuses) = statuses {
            ReviewThread::mark(&mut threads, &statuses.items);
        }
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
            threads,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use jiff::Timestamp;
    use revu_kernel::{CommitSha, DiffSide, LineAnchor, WebUrl};

    use std::time::Duration;

    use super::*;
    use crate::domain::{
        Association, ChangedFile, Comment, FileDiff, FileStatus, Gap, PullRequestDetails,
        PullRequestState, Resolution, Review, ReviewComment, ThreadStatus,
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
        fail_statuses: bool,
        /// The status read never ends.
        hang_statuses: bool,
        /// The time the status read was given.
        within: Mutex<Option<Duration>>,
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
                whole_file: Some(false),
            };
            Ok(Loaded {
                items: vec![comment(1, None), comment(2, Some(1))],
                gap: Gap {
                    cut: self.cut_comments,
                    skipped: 1,
                },
            })
        }

        async fn thread_statuses(
            &self,
            _: &PullRequestRef,
            within: Duration,
        ) -> Result<Loaded<ThreadStatus>, PullRequestError> {
            self.ask("thread_statuses");
            *self.within.lock().unwrap() = Some(within);
            if self.hang_statuses {
                std::future::pending::<()>().await;
            }
            if self.fail_statuses {
                return Err(PullRequestError::RateLimited);
            }
            Ok(all(vec![ThreadStatus {
                first_comment: 1,
                resolution: Resolution::Resolved { by: "mona".into() },
                outdated: false,
            }]))
        }
    }

    #[tokio::test]
    async fn a_failed_read_doesnt_wait_for_the_thread_statuses() {
        let reader = Arc::new(FakeReader {
            fail_reviews: true,
            hang_statuses: true,
            ..Default::default()
        });
        let inspector = PullRequestInspector::new(reader);
        let id = id();
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), inspector.open(&id))
            .await
            .expect("the error ends the load at once");
        assert!(
            matches!(result, Err(PullRequestError::RateLimited)),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn slow_thread_statuses_dont_hold_up_the_pull_request() {
        let reader = Arc::new(FakeReader {
            hang_statuses: true,
            ..Default::default()
        });
        let inspector = PullRequestInspector::new(reader).with_status_limit(Duration::ZERO);
        let id = id();
        let pr = tokio::time::timeout(Duration::from_secs(5), inspector.open(&id))
            .await
            .expect("opens without the statuses")
            .unwrap();
        assert_eq!(pr.threads[0].resolution, Resolution::Unknown);
        assert_eq!(pr.threads[0].outdated, None);
    }

    #[tokio::test]
    async fn the_status_read_is_given_the_limit() {
        let reader = Arc::new(FakeReader::default());
        let inspector = PullRequestInspector::new(reader.clone())
            .with_status_limit(Duration::from_millis(1234));
        inspector.open(&id()).await.unwrap();
        assert_eq!(
            *reader.within.lock().unwrap(),
            Some(Duration::from_millis(1234))
        );
        // Unless told otherwise, ten seconds.
        let reader = Arc::new(FakeReader::default());
        PullRequestInspector::new(reader.clone())
            .open(&id())
            .await
            .unwrap();
        assert_eq!(*reader.within.lock().unwrap(), Some(STATUS_LIMIT));
    }

    #[tokio::test]
    async fn opens_without_the_thread_statuses() {
        let reader = Arc::new(FakeReader {
            fail_statuses: true,
            ..Default::default()
        });
        let pr = PullRequestInspector::new(reader)
            .open(&id())
            .await
            .expect("opens all the same");
        assert_eq!(pr.threads.len(), 1);
        assert_eq!(pr.threads[0].resolution, Resolution::Unknown);
        assert_eq!(pr.threads[0].outdated, None);
        assert_eq!(
            pr.threads[0].whole_file,
            Some(false),
            "REST said it, without the statuses"
        );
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
                "reviews",
                "thread_statuses"
            ]
        );
        assert_eq!(pr.details.id, id());
        assert_eq!(pr.files.len(), 1);
        assert_eq!(pr.threads.len(), 1, "the reply joins its thread");
        assert_eq!(pr.threads[0].comments.len(), 2);
        assert_eq!(
            pr.threads[0].resolution,
            Resolution::Resolved { by: "mona".into() }
        );
        assert_eq!(pr.threads[0].outdated, Some(false));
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

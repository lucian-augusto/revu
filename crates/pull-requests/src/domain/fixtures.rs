//! Test data shared by the domain's unit tests.

use chrono::{TimeZone, Utc};
use revu_kernel::{PullRequestRef, WebUrl};

use super::PullRequestSummary;

/// A pull request in `o/r`, updated on 2026-12-01 at `hour`:00 UTC.
pub fn summary(number: u64, hour: u32, is_draft: bool) -> PullRequestSummary {
    PullRequestSummary {
        id: PullRequestRef::new("o/r".parse().unwrap(), number).unwrap(),
        title: format!("PR {number}"),
        author: "someone".into(),
        url: WebUrl::parse(
            &format!("https://github.com/o/r/pull/{number}"),
            "github.com",
        )
        .unwrap(),
        is_draft,
        updated_at: Utc.with_ymd_and_hms(2026, 12, 1, hour, 0, 0).unwrap(),
        additions: 0,
        deletions: 0,
        review_decision: None,
    }
}

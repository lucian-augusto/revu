//! The anti-corruption layer between two features: a pull request as the
//! `pull-requests` feature loaded it becomes the `ReviewContext` the AI
//! assistant reads, so neither feature imports the other.
//!
//! Nothing is cleaned here: every text stays as GitHub sent it, and the
//! assistant's prompt policy cleans and frames it. Words for states and
//! roles are revu's own.

use jiff::Timestamp;
use revu_ai_assistant::domain::{
    ContextFile, Discussion, Missing, Remark, ReviewContext, Thread, ThreadLine,
};
use revu_kernel::DiffSide;
use revu_pull_requests::domain::{
    Association, ChangedFile, Comment, FileDiff, FileStatus, PullRequest, Review, ReviewComment,
    ReviewState,
};

/// What the assistant is told about `pull_request`.
pub fn review_context(pull_request: &PullRequest) -> ReviewContext {
    let details = &pull_request.details;
    let gaps = pull_request.incomplete;
    let missing = [
        (gaps.files.any(), Missing::Files),
        (gaps.reviews.any(), Missing::Reviews),
        (gaps.conversation.any(), Missing::Conversation),
        (gaps.inline_comments.any(), Missing::InlineComments),
    ]
    .into_iter()
    .filter_map(|(gap, list)| gap.then_some(list))
    .collect();
    ReviewContext {
        id: details.id.clone(),
        title: details.title.clone(),
        author: details.author.clone(),
        base_branch: details.base_branch.clone(),
        head_branch: details.head_branch.clone(),
        head: details.head_sha.clone(),
        base: details.base_sha.clone(),
        description: details.body.clone(),
        files: pull_request.files.iter().map(file).collect(),
        discussion: Discussion {
            // A pending review is the reviewer's own draft, not yet said.
            reviews: pull_request
                .reviews
                .iter()
                .filter(|review| review.state != ReviewState::Pending)
                .map(review)
                .collect(),
            comments: pull_request.conversation.iter().map(comment).collect(),
            threads: pull_request
                .threads
                .iter()
                .map(|thread| Thread {
                    path: thread.path.clone(),
                    line: thread.anchor.as_ref().map(|anchor| ThreadLine {
                        line: anchor.line,
                        old: anchor.side == DiffSide::Left,
                    }),
                    comments: thread.comments.iter().map(inline_comment).collect(),
                })
                .collect(),
        },
        missing,
    }
}

fn file(file: &ChangedFile) -> ContextFile {
    ContextFile {
        path: file.path.clone(),
        previous_path: file.previous_path.clone(),
        status: match file.status {
            FileStatus::Added => "added",
            FileStatus::Modified => "modified",
            FileStatus::Removed => "removed",
            FileStatus::Renamed => "renamed",
            FileStatus::Copied => "copied",
            FileStatus::Changed => "mode changed",
        }
        .to_owned(),
        additions: file.additions.into(),
        deletions: file.deletions.into(),
        // Only a diff revu read; one it couldn't, or didn't load, isn't
        // guessed at.
        patch: match &file.diff {
            FileDiff::Parsed(patch) => Some(patch.numbered()),
            FileDiff::Unavailable | FileDiff::NotLoaded | FileDiff::Unreadable(_) => None,
        },
    }
}

fn review(review: &Review) -> Remark {
    Remark {
        author: review.author.clone(),
        role: role(review.association).to_owned(),
        verdict: Some(
            match review.state {
                ReviewState::Approved => "approved",
                ReviewState::ChangesRequested => "requested changes",
                ReviewState::Commented => "commented",
                ReviewState::Dismissed => "dismissed (was approve or request changes)",
                ReviewState::Pending => "not submitted",
            }
            .to_owned(),
        ),
        when: review
            .submitted_at
            .map_or_else(|| "not submitted".to_owned(), when),
        body: review.body.clone(),
    }
}

fn comment(comment: &Comment) -> Remark {
    Remark {
        author: comment.author.clone(),
        role: role(comment.association).to_owned(),
        verdict: None,
        when: when(comment.created_at),
        body: comment.body.clone(),
    }
}

fn inline_comment(comment: &ReviewComment) -> Remark {
    Remark {
        author: comment.author.clone(),
        role: role(comment.association).to_owned(),
        verdict: None,
        when: when(comment.created_at),
        body: comment.body.clone(),
    }
}

/// Someone's relation to the repository, in words.
fn role(association: Association) -> &'static str {
    match association {
        Association::Owner => "owner",
        Association::Member => "member",
        Association::Collaborator => "collaborator",
        Association::Contributor => "contributor",
        Association::FirstTimeContributor => "first-time contributor",
        Association::FirstTimer => "first-time GitHub user",
        Association::Mannequin => "imported account",
        Association::Unaffiliated => "no role in the repository",
    }
}

fn when(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

#[cfg(test)]
mod tests {
    use revu_ai_assistant::domain::{Ask, Nonce, PromptPolicy};
    use revu_kernel::DiffSide;
    use revu_pull_requests::domain::{Gap, Patch, Resolution, ReviewThread};

    use super::*;
    use crate::tui::fixtures::{PATCH, inline, review as a_review, with_files};

    #[test]
    fn the_details_and_files_are_passed_as_loaded() {
        let pr = with_files(42);
        let context = review_context(&pr);
        assert_eq!(context.id, pr.details.id);
        assert_eq!(context.title, "Add per-token rate limiting");
        assert_eq!(context.author, "octocat");
        assert_eq!(context.base_branch, "main");
        assert_eq!(context.head_branch, "rate-limit");
        assert_eq!(context.head, pr.details.head_sha);
        assert_eq!(context.description, "Why:\n\tbursts hit the API.");

        let files = &context.files;
        assert_eq!(
            files
                .iter()
                .map(|f| (f.path.as_str(), f.status.as_str()))
                .collect::<Vec<_>>(),
            [
                ("src/limits.rs", "modified"),
                ("logo.png", "added"),
                ("src/new.rs", "renamed")
            ]
        );
        assert_eq!(files[2].previous_path.as_deref(), Some("src/old.rs"));
        assert_eq!((files[0].additions, files[0].deletions), (3, 2));
        // The diff revu read, with the line numbers the Files tab shows.
        let text = files[0].patch.as_deref().unwrap();
        assert_eq!(text, Patch::parse(PATCH).unwrap().numbered());
        // No diff from GitHub, or not loaded: none is made up.
        assert_eq!(files[1].patch, None);
        assert_eq!(files[2].patch, None);
        assert!(context.missing.is_empty());
    }

    #[test]
    fn the_discussion_is_passed_with_who_and_when() {
        let mut pr = with_files(42);
        pr.reviews.push(a_review(
            "octo",
            Association::Owner,
            ReviewState::ChangesRequested,
            "Needs a test.",
        ));
        pr.reviews.push(a_review(
            "me",
            Association::Member,
            ReviewState::Pending,
            "draft",
        ));
        pr.threads = vec![
            ReviewThread {
                resolution: Resolution::Unknown,
                outdated: None,
                whole_file: None,
                path: "src/limits.rs".into(),
                anchor: inline(
                    1,
                    None,
                    "x",
                    "y",
                    "src/limits.rs",
                    Some((DiffSide::Right, 13)),
                )
                .anchor,
                comments: vec![
                    inline(
                        1,
                        None,
                        "octo",
                        "Why a lock?",
                        "src/limits.rs",
                        Some((DiffSide::Right, 13)),
                    ),
                    inline(2, Some(1), "octocat", "Bursts.", "src/limits.rs", None),
                ],
            },
            ReviewThread {
                resolution: Resolution::Unknown,
                outdated: None,
                whole_file: None,
                path: "src/limits.rs".into(),
                anchor: inline(
                    3,
                    None,
                    "x",
                    "y",
                    "src/limits.rs",
                    Some((DiffSide::Left, 12)),
                )
                .anchor,
                comments: vec![inline(3, None, "octo", "Gone?", "src/limits.rs", None)],
            },
            ReviewThread {
                resolution: Resolution::Unknown,
                outdated: None,
                whole_file: None,
                path: "src/old.rs".into(),
                anchor: None,
                comments: vec![inline(4, None, "octo", "Old.", "src/old.rs", None)],
            },
        ];
        let discussion = review_context(&pr).discussion;

        // The draft review is the reviewer's own and unsent: left out.
        let verdicts: Vec<_> = discussion
            .reviews
            .iter()
            .map(|r| {
                (
                    r.author.as_str(),
                    r.role.as_str(),
                    r.verdict.as_deref().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            verdicts,
            [
                ("mona", "member", "approved"),
                ("octo", "owner", "requested changes")
            ]
        );
        assert!(discussion.reviews[0].when.ends_with(" UTC"));
        assert_eq!(discussion.comments.len(), 1);
        let comment = &discussion.comments[0];
        assert_eq!(
            (
                comment.author.as_str(),
                comment.role.as_str(),
                comment.verdict.as_deref()
            ),
            ("bo", "contributor", None)
        );
        assert_eq!(comment.body, "Does this cover webhooks?");

        let lines: Vec<_> = discussion.threads.iter().map(|t| t.line).collect();
        assert_eq!(
            lines,
            [
                Some(ThreadLine {
                    line: 13,
                    old: false
                }),
                Some(ThreadLine {
                    line: 12,
                    old: true
                }),
                None
            ]
        );
        assert_eq!(discussion.threads[0].comments.len(), 2);
        assert_eq!(discussion.threads[0].comments[1].body, "Bursts.");
        assert_eq!(discussion.threads[2].path, "src/old.rs");
    }

    #[test]
    fn what_github_cut_is_passed_on() {
        let mut pr = with_files(42);
        pr.incomplete.files = Gap {
            cut: true,
            skipped: 0,
        };
        pr.incomplete.inline_comments = Gap {
            cut: false,
            skipped: 2,
        };
        assert_eq!(
            review_context(&pr).missing,
            [Missing::Files, Missing::InlineComments]
        );
        pr.incomplete.reviews.cut = true;
        pr.incomplete.conversation.skipped = 1;
        assert_eq!(review_context(&pr).missing.len(), 4);
    }

    #[test]
    fn a_loaded_pull_request_makes_a_prompt() {
        let prompt = PromptPolicy::first_turn(
            &review_context(&with_files(42)),
            &Ask::FullReview,
            &Nonce::parse("0123456789abcdef0123456789abcdef").unwrap(),
        )
        .unwrap();
        for expected in [
            "Title: Add per-token rate limiting",
            "- src/limits.rs (modified, +3 -2): diff below",
            "- src/new.rs (renamed, was src/old.rs, +3 -2): no diff",
            "--- diff of src/limits.rs ---\n@@ -12,3 +12,4 @@ impl Limiter {\n\
             12      pub fn check(&self) {\n13 -        old();\n13 +        new();\n\
             14 +        more();\n15      }\n",
            "- mona (member), approved,",
            "- bo (contributor),",
        ] {
            assert!(
                prompt.user.contains(expected),
                "missing {expected:?} in:\n{}",
                prompt.user
            );
        }
    }
}

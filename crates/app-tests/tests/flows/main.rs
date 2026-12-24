//! revu as you use it: started, pressed, and read back from its screen,
//! against a fake GitHub (see the crate's doc).

mod github;
mod harness;

use crossterm::event::KeyCode;
use github::{HEAD, sent};
use harness::Revu;
use serde_json::json;
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, ResponseTemplate};

const COMMENTS: &str = "/repos/acme/api/issues/42/comments";
const REVIEWS: &str = "/repos/acme/api/pulls/42/reviews";

const EVERY_TAB_LOADED: &str =
    "1 Review requested (1) · 2 Involved (1) · 3 Mine (1) · 4 My repos (1)";

/// Started on the list, every tab loaded and the shown one's checks read.
async fn on_the_list() -> Revu {
    let mut revu = Revu::start(None).await;
    revu.shows(EVERY_TAB_LOADED).await;
    revu.shows("✓ passed").await;
    revu.settle().await;
    revu
}

/// #42 open from the list.
async fn on_pull_request_42() -> Revu {
    let mut revu = on_the_list().await;
    revu.press(KeyCode::Enter);
    revu.shows("Limits each client to 100 requests a minute.")
        .await;
    revu.settle().await;
    revu
}

/// Which tab each search was for, in the order they were asked.
async fn searched_tabs(revu: &Revu) -> Vec<&'static str> {
    github::searches(&revu.github)
        .await
        .iter()
        .map(|q| {
            if q.contains("review-requested:@me") {
                "review requested"
            } else if q.contains("involves:@me") {
                "involved"
            } else if q.contains("author:@me") {
                "mine"
            } else {
                "my repos"
            }
        })
        .collect()
}

/// The tab shown is asked first; the others once it has loaded, together,
/// so in any order.
#[tokio::test]
async fn starting_loads_every_tab_the_one_shown_first_with_its_checks() {
    let revu = on_the_list().await;
    let screen = revu.screen();
    assert!(screen.contains("acme/api#42"), "{screen}");
    let tabs = searched_tabs(&revu).await;
    assert_eq!(tabs[0], "review requested");
    assert_eq!(sorted(&tabs[1..]), ["involved", "mine", "my repos"]);
}

fn sorted<'a>(tabs: &[&'a str]) -> Vec<&'a str> {
    let mut tabs = tabs.to_vec();
    tabs.sort_unstable();
    tabs
}

/// GitHub's text is someone else's: a title that would drive the terminal
/// or mislead reaches the screen without what does that, the rest as plain
/// text. ratatui drops control characters on its own; the bidi override
/// only revu's filter drops.
#[tokio::test]
async fn a_hostile_title_is_drawn_harmless() {
    let mut revu = on_the_list().await;
    revu.press(KeyCode::Char('2'));
    revu.shows("Fix login").await;
    let screen = revu.screen();
    let hidden: Vec<char> = screen
        .chars()
        .filter(|&c| c != '\n' && revu_kernel::text::is_hidden(c))
        .collect();
    assert!(
        hidden.is_empty(),
        "{hidden:?} reached the screen:\n{screen}"
    );
    assert!(screen.contains("Fix login ]0;pwned[31mno"), "{screen}");
}

#[tokio::test]
async fn opening_a_pull_request_reads_it_whole() {
    let revu = on_pull_request_42().await;
    let screen = revu.screen();
    assert!(
        screen.contains("acme/api#42  Add rate limiting"),
        "{screen}"
    );
    assert!(screen.contains("2 Files (1)"), "{screen}");
    assert!(screen.contains("✓ CI passed"), "{screen}");
    for route in [
        "/repos/acme/api/pulls/42/files",
        REVIEWS,
        COMMENTS,
        "/repos/acme/api/pulls/42/comments",
    ] {
        assert_eq!(sent(&revu.github, "GET", route).await.len(), 1, "{route}");
    }
}

/// The comment reaches GitHub exactly as typed; going back, the list asks
/// GitHub again for every tab.
#[tokio::test]
async fn a_comment_reaches_github_as_typed_and_the_list_refreshes() {
    let mut revu = on_pull_request_42().await;
    Mock::given(method("POST"))
        .and(path(COMMENTS))
        .and(body_json(json!({ "body": "Looks good" })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "id": 1 })))
        .expect(1)
        .mount(&revu.github)
        .await;

    revu.press(KeyCode::Char('C'));
    revu.type_text("Looks good");
    revu.ctrl('s');
    revu.shows("Comment posted on acme/api#42.").await;
    revu.settle().await;

    let before = searched_tabs(&revu).await.len();
    revu.press(KeyCode::Char('q'));
    revu.until_searched(before + 4).await;
    revu.settle().await;
    // Every tab, asked together.
    assert_eq!(
        sorted(&searched_tabs(&revu).await[before..]),
        ["involved", "mine", "my repos", "review requested"]
    );
}

/// A review carries its verdict, its commit and the draft written on the
/// diff; once sent, the draft is gone.
#[tokio::test]
async fn a_review_sends_its_draft_and_clears_it() {
    let mut revu = on_pull_request_42().await;
    Mock::given(method("POST"))
        .and(path(REVIEWS))
        .and(body_json(json!({
            "commit_id": HEAD,
            "event": "COMMENT",
            "body": "One question.",
            "comments": [{
                "path": "src/limits.rs",
                "line": 2,
                "side": "RIGHT",
                "body": "Why 100?",
            }],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 9 })))
        .expect(1)
        .mount(&revu.github)
        .await;

    // On the Files tab, down to the added line, and a draft there.
    revu.press(KeyCode::Char('2'));
    for _ in 0..3 {
        revu.press(KeyCode::Char('j'));
    }
    revu.press(KeyCode::Char('c'));
    revu.type_text("Why 100?");
    revu.ctrl('s');
    revu.shows("2 Files (1, 1 draft)").await;

    revu.press(KeyCode::Char('s'));
    revu.type_text("One question.");
    revu.shows("src/limits.rs:2  Why 100?").await;
    revu.ctrl('s');
    revu.shows("Review sent on acme/api#42: commented, with 1 comment.")
        .await;
    let screen = revu.screen();
    assert!(!screen.contains("draft"), "{screen}");
}

/// GitHub refuses: its reason is shown, the text is kept, and as nothing
/// changed on GitHub, going back asks it nothing.
#[tokio::test]
async fn a_refusal_keeps_the_text_and_refreshes_nothing() {
    let mut revu = on_pull_request_42().await;
    Mock::given(method("POST"))
        .and(path(REVIEWS))
        .respond_with(ResponseTemplate::new(422).set_body_json(json!({
            "message": "Unprocessable Entity",
            "errors": ["Can not approve your own pull request"],
        })))
        .expect(1)
        .mount(&revu.github)
        .await;

    revu.press(KeyCode::Char('a'));
    revu.type_text("Ship it");
    revu.ctrl('s');
    revu.shows("Can not approve your own pull request").await;
    let screen = revu.screen();
    assert!(screen.contains("Ship it"), "{screen}");

    // Discarded (asked first, as it has text), then back to the list.
    let before = searched_tabs(&revu).await.len();
    revu.ctrl('d');
    revu.ctrl('d');
    revu.press(KeyCode::Char('q'));
    revu.shows("1 Review requested (1)").await;
    revu.settle().await;
    assert_eq!(searched_tabs(&revu).await.len(), before);
}

/// `revu acme/api#42`: the pull request first, the list loading behind it.
#[tokio::test]
async fn starting_on_a_pull_request_loads_the_list_behind_it() {
    let mut revu = Revu::start(Some("acme/api#42")).await;
    revu.shows("Limits each client to 100 requests a minute.")
        .await;
    revu.press(KeyCode::Char('q'));
    revu.shows("acme/api#42").await;
    revu.shows("1 Review requested (1)").await;
    revu.press(KeyCode::Char('q'));
    assert!(revu.has_quit());
}

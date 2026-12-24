//! What's typed or pasted in the PR list's "open a pull request" box:
//! `owner/repo#123`, or a link copied from anywhere. Anything accepted
//! opens exactly that pull request's page on GitHub, and its id prints as
//! text that parses back to it.
#![no_main]

use libfuzzer_sys::fuzz_target;
use revu_kernel::PullRequestRef;

fuzz_target!(|text: &str| {
    let Ok((id, link)) = revu::fuzzing::parse_open_box(text) else {
        return;
    };
    let page = format!("https://github.com/{}/pull/{}", id.repo(), id.number());
    assert_eq!(link.as_str(), page, "{text:?}");
    let again: PullRequestRef = id
        .to_string()
        .parse()
        .expect("an id prints as text that parses");
    assert_eq!(again, id, "{text:?}");
});

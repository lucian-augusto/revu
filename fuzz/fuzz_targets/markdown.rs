//! Descriptions and comments, rendered as Markdown and as written (`M`):
//! written by anyone who can open a pull request or comment. In both views
//! every row keeps the gutter, so it can't pass for one of revu's own
//! lines, fits the width, and shows no character that `plain` hides. The
//! first byte picks the width.
#![no_main]

use libfuzzer_sys::fuzz_target;
use revu_kernel::text::is_hidden;
use unicode_width::UnicodeWidthStr;

const INDENT: &str = "  ";
const GUTTER: &str = "│ ";

fuzz_target!(|data: &[u8]| {
    let Some((&first, rest)) = data.split_first() else {
        return;
    };
    let Ok(text) = std::str::from_utf8(rest) else {
        return;
    };
    // From the narrowest pane revu draws in to a wide terminal.
    let width = 12 + usize::from(first % 200);
    let rendered = revu::fuzzing::markdown_rows(text, INDENT, width, false);
    let raw = revu::fuzzing::markdown_rows(text, INDENT, width, true);
    for row in rendered.into_iter().chain(raw) {
        assert!(
            row.starts_with(&format!("{INDENT}{GUTTER}")),
            "{row:?} in {text:?}"
        );
        assert!(row.width() <= width, "{row:?} past {width} in {text:?}");
        assert!(!row.chars().any(is_hidden), "{row:?} in {text:?}");
    }
});

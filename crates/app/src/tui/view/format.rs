use std::ops::Range;

use jiff::{SignedDuration, Timestamp};
use ratatui::style::Stylize;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The filter for other people's text: `revu_kernel::text::plain`.
// Not a link: on a re-export in a library, it crashes rustdoc 1.94.
pub use revu_kernel::text::plain;

/// The start of `text` that fills `columns`: cleaned as [`plain`] does,
/// tabs as four spaces, for a line revu cuts at the edge rather than wraps.
/// It reads on past hidden and zero-width characters, however many, so
/// padding can't push text out of sight without filling the screen, and
/// stops one character past the edge, so the line is still cut there. Of a
/// run of zero-width characters that show (accents), it keeps four: more
/// don't draw anything new, and the result stays within five characters per
/// column.
///
/// Its time grows with what precedes the edge, padding included: call it
/// once per layout, not on every draw.
pub fn plain_start(text: &str, columns: usize) -> String {
    const MARKS_KEPT: usize = 4;
    let mut out = String::new();
    let mut width = 0;
    let mut marks = 0;
    for c in text.chars() {
        if width > columns {
            break;
        }
        if c == '\t' {
            out.push_str("    ");
            width += 4;
            marks = 0;
        } else if revu_kernel::text::is_hidden(c) {
            continue;
        } else {
            match c.width().unwrap_or(0) {
                0 if marks >= MARKS_KEPT => {}
                0 => {
                    out.push(c);
                    marks += 1;
                }
                w => {
                    out.push(c);
                    width += w;
                    marks = 0;
                }
            }
        }
    }
    out
}

/// Compact age, as in "5m", "3h", "2d", "3w", "4mo", "1y".
pub fn age(since: Timestamp, now: Timestamp) -> String {
    let elapsed = now.duration_since(since).max(SignedDuration::ZERO);
    let minutes = elapsed.as_mins();
    let hours = elapsed.as_hours();
    let days = hours / 24;
    match () {
        _ if minutes < 1 => "now".to_owned(),
        _ if hours < 1 => format!("{minutes}m"),
        _ if days < 1 => format!("{hours}h"),
        _ if days < 14 => format!("{days}d"),
        _ if days < 60 => format!("{}w", days / 7),
        _ if days < 365 => format!("{}mo", days / 30),
        _ => format!("{}y", days / 365),
    }
}

/// Starts every row of other people's text. Their text can't produce or
/// remove it, so it can't pass for one of revu's own lines.
pub const GUTTER: &str = "│ ";

/// One line of other people's text, already cleaned with [`plain`], as
/// screen rows of at most `width` columns, each with the gutter.
pub fn quote(indent: &str, text: &str, width: usize) -> Vec<Line<'static>> {
    let room = width.saturating_sub(indent.width() + GUTTER.width()).max(1);
    wrap(text, room)
        .into_iter()
        .map(|row| {
            Line::from(vec![
                Span::raw(indent.to_owned()),
                Span::raw(GUTTER).dark_gray(),
                Span::raw(row),
            ])
        })
        .collect()
}

/// Split `text` into rows of at most `width` columns, at spaces where it
/// can, inside words where it must. Leading spaces stay, for indented code.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    wrap_ranges(text, width)
        .into_iter()
        .map(|row| text[row].to_owned())
        .collect()
}

/// [`wrap`] for styled text: each span keeps its style on the rows it
/// lands on.
pub fn wrap_styled(spans: &[Span<'static>], width: usize) -> Vec<Vec<Span<'static>>> {
    let mut text = String::new();
    let mut pieces = Vec::with_capacity(spans.len());
    for span in spans {
        let start = text.len();
        text.push_str(&span.content);
        pieces.push((start..text.len(), span.style));
    }
    // Rows and pieces both run forward through `text`.
    let mut first = 0;
    wrap_ranges(&text, width)
        .into_iter()
        .map(|row| {
            while pieces.get(first).is_some_and(|(at, _)| at.end <= row.start) {
                first += 1;
            }
            pieces[first..]
                .iter()
                .take_while(|(at, _)| at.start < row.end)
                .filter_map(|(at, style)| {
                    let (from, to) = (at.start.max(row.start), at.end.min(row.end));
                    (from < to).then(|| Span::styled(text[from..to].to_owned(), *style))
                })
                .collect()
        })
        .collect()
}

/// [`wrap`]'s rows, as byte ranges of `text`.
fn wrap_ranges(text: &str, width: usize) -> Vec<Range<usize>> {
    let trimmed = |start: usize, end: usize| start..start + text[start..end].trim_end().len();
    let mut rows = Vec::new();
    let mut start = 0;
    let mut row_width = 0;
    // Byte index of the last space in the row, and the width up to and including it.
    let mut last_space: Option<(usize, usize)> = None;
    for (i, c) in text.char_indices() {
        let w = c.width().unwrap_or(0);
        if c == ' ' && row_width + w > width {
            // The row ends here; the space between the rows goes.
            rows.push(trimmed(start, i));
            start = i + 1;
            row_width = 0;
            last_space = None;
            continue;
        }
        while row_width + w > width && i > start {
            match last_space.take() {
                // Break at the space only if text comes before it.
                Some((at, through)) if !text[start..at].trim().is_empty() => {
                    rows.push(trimmed(start, at + 1));
                    start = at + 1;
                    row_width -= through;
                }
                _ => {
                    rows.push(start..i);
                    start = i;
                    row_width = 0;
                }
            }
        }
        if c == ' ' {
            last_space = Some((i, row_width + w));
        }
        row_width += w;
    }
    rows.push(start..text.len());
    rows
}

/// `200000` as `200,000`.
pub fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_get_separators() {
        assert_eq!(thousands(200_000), "200,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(thousands(999), "999");
    }

    #[test]
    fn formats_ages() {
        let now = Timestamp::now();
        let days = |n: i64| SignedDuration::from_hours(24 * n);
        let cases = [
            (SignedDuration::from_secs(20), "now"),
            (SignedDuration::from_mins(5), "5m"),
            (SignedDuration::from_hours(3), "3h"),
            (days(2), "2d"),
            (days(21), "3w"),
            (days(125), "4mo"),
            (days(800), "2y"),
            (SignedDuration::from_mins(-5), "now"),
        ];
        for (elapsed, expected) in cases {
            assert_eq!(age(now - elapsed, now), expected, "{elapsed}");
        }
    }

    #[test]
    fn wrap_breaks_at_spaces_and_inside_long_words() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("    indented code", 10), ["    indent", "ed code"]);
        assert_eq!(wrap("", 5), [""]);
        // Wide characters count two columns.
        assert_eq!(wrap("日本語です", 4), ["日本", "語で", "す"]);
    }

    #[test]
    fn plain_start_cleans_and_stops_past_the_edge() {
        assert_eq!(plain_start("a\x1b[31m\tb\u{202e}c", 80), "a[31m    bc");
        let long = "x".repeat(1 << 20);
        assert_eq!(plain_start(&long, 10), "x".repeat(11));
        // Wide characters count their columns.
        assert_eq!(plain_start(&"日".repeat(100), 10), "日".repeat(6));
        // A letter and its accent take one column: all 10 columns keep
        // their accent, then one letter past the edge.
        let accented = "e\u{301}".repeat(1 << 18);
        assert_eq!(plain_start(&accented, 10), "e\u{301}".repeat(10) + "e");
        // Hidden or zero-width padding can't push text out of sight.
        let hidden = "safe();".to_owned() + &"\u{200b}".repeat(1 << 20) + "evil();";
        assert_eq!(plain_start(&hidden, 80), "safe();evil();");
        let marks = "ok".to_owned() + &"\u{301}".repeat(1 << 20) + "worse();";
        assert_eq!(
            plain_start(&marks, 80),
            "ok\u{301}\u{301}\u{301}\u{301}worse();"
        );
        assert_eq!(plain_start("", 10), "");
        assert_eq!(plain_start("short", 0), "s");
    }
}

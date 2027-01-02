//! The findings in what the agent wrote, as the review guide lays them out
//! (`**Finding 1, LOW, …: the problem.**` and its bullets), with the lines
//! each names as `path:line`: for the reviewer to turn one into a draft
//! comment.
//!
//! The agent's text can be steered by the pull request's author, so it is
//! read as data: cleaned of hidden characters, bounded, and never acted on.
//! A place is only a claim; the caller checks it against the diff.

use std::fmt;

use revu_kernel::text::plain;

/// Most findings read from one answer.
pub const MAX_FINDINGS: usize = 100;
/// Most places kept for one finding.
pub const MAX_PLACES: usize = 20;
/// Most characters kept of one finding's text: under what a GitHub comment
/// takes, with room for the reviewer's own words.
pub const MAX_FINDING_CHARS: usize = 60_000;

/// One finding, as the agent wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub number: u32,
    /// As written: `LOW`, `MEDIUM`, `HIGH`, `OPTIONAL`…
    pub severity: String,
    /// The problem in one line.
    pub title: String,
    /// The whole finding, its heading and bullets, cleaned line by line.
    pub text: String,
    /// The `path:line` places it names, in order, each once.
    pub places: Vec<Place>,
}

/// The lines a finding names: `calc.rs:10`, or `calc.rs:1-11`, in the
/// new version of the file, or in the old one with `(old)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub path: String,
    /// The first line.
    pub line: u32,
    /// The last line: `line` unless it names a range.
    pub last: u32,
    /// The numbers are the old version's: written `path:line (old)`, as
    /// the prompt asks for a removed line.
    pub old: bool,
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.path, self.line)?;
        if self.last != self.line {
            write!(f, "-{}", self.last)?;
        }
        if self.old {
            f.write_str(" (old)")?;
        }
        Ok(())
    }
}

/// The findings in `text`, in order.
///
/// A finding runs from its heading to the next heading, bold paragraph or
/// rule of the review, or to a paragraph that starts at the line's start
/// after a blank line: the review's own words, not the finding's bullets.
/// Code blocks are kept as text but never read for headings or places.
pub fn findings(text: &str) -> Vec<Finding> {
    // Tabs as spaces: `plain` drops them, and code would lose its indents.
    let lines: Vec<String> = text
        .lines()
        .map(|line| plain(&line.replace('\t', "    ")))
        .collect();
    let code = code_lines(&lines);
    let mut found = Vec::new();
    let mut current: Option<(Finding, Vec<String>)> = None;
    let mut after_blank = false;
    for (line, &code) in lines.iter().zip(&code) {
        if !code {
            if let Some(heading) = heading(line) {
                finish(&mut found, current.take());
                if found.len() == MAX_FINDINGS {
                    return found;
                }
                current = Some((heading, vec![line.clone()]));
                after_blank = false;
                continue;
            }
            let ends = line.starts_with("**")
                || line.starts_with('#')
                || is_rule(line)
                || (after_blank && !line.starts_with(' ') && marker(line).is_none());
            if ends && !line.trim().is_empty() {
                finish(&mut found, current.take());
            }
        }
        if let Some((finding, kept)) = &mut current {
            if !code {
                places(line, &mut finding.places);
            }
            kept.push(line.clone());
        }
        after_blank = line.trim().is_empty();
    }
    finish(&mut found, current);
    found
}

/// A fenced code block's opening: its character, how many, and the column
/// its fence starts at.
struct Fence {
    mark: char,
    len: usize,
    column: usize,
}

/// Which lines are code: a fenced block, its fences included. A block opens
/// with three or more `` ` `` or `~` at a line's start or after a list
/// item's marker, and closes with at least as many of the same character
/// alone on a line, or before a line indented less than its fence (its list
/// item ended). A finding's heading at a line's start ends it too: the
/// guide puts none in code, and a block never closed would otherwise hide
/// every finding after it.
fn code_lines(lines: &[String]) -> Vec<bool> {
    let mut code = vec![false; lines.len()];
    let mut open: Option<Fence> = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some(fence) = &open {
            let blank = line.trim().is_empty();
            let heading_here = line.starts_with("**Finding ") && heading(line).is_some();
            let ended = (!blank && indent(line) < fence.column) || heading_here;
            if !ended {
                code[i] = true;
                if closes(line, fence) {
                    open = None;
                }
                continue;
            }
        }
        open = opening(line);
        code[i] = open.is_some();
    }
    code
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// How many bytes a list item's marker takes at the start of `text`
/// (`- `, `* `, `+ `, `1. `, `1) `), spaces after it included.
fn marker(text: &str) -> Option<usize> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let width = match text.as_bytes() {
        [b'-' | b'*' | b'+', b' ', ..] => 2,
        bytes
            if (1..=9).contains(&digits)
                && matches!(bytes.get(digits..digits + 2), Some([b'.' | b')', b' '])) =>
        {
            digits + 2
        }
        _ => return None,
    };
    let rest = &text[width..];
    Some(width + indent(rest))
}

fn opening(line: &str) -> Option<Fence> {
    let mut column = indent(line);
    let rest = &line[column..];
    let rest = match marker(rest) {
        Some(width) => {
            column += width;
            &rest[width..]
        }
        None => rest,
    };
    let mark = rest.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let len = rest.chars().take_while(|&c| c == mark).count();
    // A backtick in the info string makes it inline code, not a fence.
    let info = &rest[len..];
    (len >= 3 && !(mark == '`' && info.contains('`'))).then_some(Fence { mark, len, column })
}

fn closes(line: &str, fence: &Fence) -> bool {
    let rest = line.trim_start_matches(' ');
    let len = rest.chars().take_while(|&c| c == fence.mark).count();
    len >= fence.len && rest[len..].trim().is_empty()
}

/// A thematic break: `---`, `***` or `___`, spaces allowed.
fn is_rule(line: &str) -> bool {
    let marks: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    marks.len() >= 3
        && (marks.bytes().all(|b| b == b'-')
            || marks.bytes().all(|b| b == b'*')
            || marks.bytes().all(|b| b == b'_'))
}

/// A finding's heading: `**Finding <n>, <severity>, …: <title>.**`.
fn heading(line: &str) -> Option<Finding> {
    let rest = line.trim_start().strip_prefix("**Finding ")?;
    let inner = &rest[..rest.find("**")?];
    let (number, rest) = inner.split_once(',')?;
    let number = number.trim().parse().ok()?;
    let rest = rest.trim_start();
    let severity: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .take(12)
        .collect();
    if severity.is_empty() {
        return None;
    }
    let title = inner
        .split_once(": ")
        .map_or(rest, |(_, title)| title)
        .trim()
        .trim_end_matches('.')
        .to_owned();
    let mut places_found = Vec::new();
    places(inner, &mut places_found);
    Some(Finding {
        number,
        severity,
        title,
        text: String::new(),
        places: places_found,
    })
}

/// Close a finding: its text, without trailing blank lines, within
/// [`MAX_FINDING_CHARS`].
fn finish(found: &mut Vec<Finding>, current: Option<(Finding, Vec<String>)>) {
    let Some((mut finding, mut lines)) = current else {
        return;
    };
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let text = lines.join("\n");
    finding.text = if text.chars().count() > MAX_FINDING_CHARS {
        let cut: String = text.chars().take(MAX_FINDING_CHARS).collect();
        format!("{cut}…")
    } else {
        text
    };
    found.push(finding);
}

/// What marks a place's numbers as the old version's, inside its code
/// span or right after it, with or without one space before it.
const OLD: &str = "(old)";

/// The `path:line` places in `line`'s code spans, added to `into` once
/// each, up to [`MAX_PLACES`].
fn places(line: &str, into: &mut Vec<Place>) {
    // Code spans are the odd parts between backticks, each followed by the
    // text after it; a backtick never closed starts none.
    let parts: Vec<&str> = line.split('`').collect();
    for pair in parts[1..].chunks_exact(2) {
        if into.len() == MAX_PLACES {
            return;
        }
        let (span, after) = (pair[0], pair[1]);
        let (span, inside) = match span.strip_suffix(OLD) {
            Some(rest) => (rest.strip_suffix(' ').unwrap_or(rest), true),
            None => (span, false),
        };
        let right_after = after.strip_prefix(' ').unwrap_or(after).starts_with(OLD);
        if let Some(mut place) = place(span) {
            place.old = inside || right_after;
            if !into.contains(&place) {
                into.push(place);
            }
        }
    }
}

/// `path:line` or `path:first-last`: a relative path without spaces.
fn place(span: &str) -> Option<Place> {
    let (path, lines) = span.rsplit_once(':')?;
    let (first, last) = lines.split_once('-').unwrap_or((lines, lines));
    let number = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u32>().ok())
            .flatten()
            .filter(|&n| n > 0)
    };
    let (line, last) = (number(first)?, number(last)?);
    if last < line {
        return None;
    }
    let relative = !path.is_empty()
        && !path.starts_with('/')
        && !path.contains(char::is_whitespace)
        && !path.contains(':')
        && path.len() <= 4096
        && !path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..");
    relative.then(|| Place {
        path: path.to_owned(),
        line,
        last,
        old: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A review as the live check got it, cut down.
    const REVIEW: &str = "\
## Summary

**Approve with one change.** A small change to `calc.rs`.

**Security** (threat model: a caller):
- **No new route.** All of `calc.rs:1-11` is safe.

**Finding 1, LOW, certain from the code (here): overflow is handled differently in `add` and `mul`.**
- **What happens:** `add(i32::MAX, 1)` returns `i32::MAX` (`calc.rs:2`). `mul` uses `*` (`calc.rs:10`); `sub` too (`calc.rs:6`).
- **Fix:** use it throughout:
  ```rust
  a.saturating_mul(b) // `fake.rs:3`
  **Finding 9, HIGH, in a fence: not one.**
  ```
- **Test:** assert it (`calc.rs:2`, again).

**Finding 2, MEDIUM, depends on callers (`src/lib.rs:40`): a second one.**
- **What happens:** see `src/lib.rs:41-44` and `../etc/passwd:1`, `/abs.rs:2`, `a b.rs:3`.

**Note, no change needed:** saturating hides overflow (`calc.rs:2`).

## Verdict
";

    #[test]
    fn findings_come_with_their_text_and_places() {
        let found = findings(REVIEW);
        assert_eq!(found.len(), 2, "{found:#?}");
        let first = &found[0];
        assert_eq!((first.number, first.severity.as_str()), (1, "LOW"));
        assert_eq!(
            first.title,
            "overflow is handled differently in `add` and `mul`"
        );
        let place = |path: &str, line| Place {
            path: path.into(),
            line,
            last: line,
            old: false,
        };
        // Each once, in order; none from the fenced code.
        assert_eq!(
            first.places,
            [
                place("calc.rs", 2),
                place("calc.rs", 10),
                place("calc.rs", 6)
            ]
        );
        assert!(first.text.starts_with("**Finding 1, LOW,"));
        assert!(first.text.contains("a.saturating_mul(b)"));
        assert!(
            first
                .text
                .ends_with("- **Test:** assert it (`calc.rs:2`, again).")
        );
        assert!(!first.text.contains("Finding 2"));

        let second = &found[1];
        assert_eq!((second.number, second.severity.as_str()), (2, "MEDIUM"));
        assert_eq!(second.title, "a second one");
        // The heading's place first, then a range; nothing that climbs, is
        // absolute or has a space.
        let range = Place {
            last: 44,
            ..place("src/lib.rs", 41)
        };
        assert_eq!(second.places, [place("src/lib.rs", 40), range]);
        assert_eq!(second.places[1].to_string(), "src/lib.rs:41-44");
        assert_eq!(second.places[0].to_string(), "src/lib.rs:40");
        // The note after it isn't part of it.
        assert!(!second.text.contains("saturating hides"));
    }

    #[test]
    fn hidden_characters_go_and_sizes_are_bounded() {
        let text = "**Finding 1, LOW, x: a\u{202e}b\u{1b}[2J.**\n- see `a.rs:1`\u{200b}";
        let found = findings(text);
        assert_eq!(found[0].title, "ab[2J");
        assert!(!found[0].text.contains(['\u{202e}', '\u{1b}', '\u{200b}']));

        let many: String = (1..=MAX_FINDINGS + 5)
            .map(|n| format!("**Finding {n}, LOW, x: y.**\n"))
            .collect();
        assert_eq!(findings(&many).len(), MAX_FINDINGS);

        let spans: String = (1..=MAX_PLACES + 5)
            .map(|n| format!(" `a.rs:{n}`"))
            .collect();
        let found = findings(&format!("**Finding 1, LOW, x: y.**\n-{spans}"));
        assert_eq!(found[0].places.len(), MAX_PLACES);

        let long = format!(
            "**Finding 1, LOW, x: y.**\n{}",
            "z".repeat(MAX_FINDING_CHARS)
        );
        let text = &findings(&long)[0].text;
        assert_eq!(text.chars().count(), MAX_FINDING_CHARS + 1);
        assert!(text.ends_with('…'));
    }

    /// The titles of the findings in `text`, and the places each names.
    fn read(text: &str) -> Vec<(String, Vec<String>)> {
        findings(text)
            .into_iter()
            .map(|f| (f.title, f.places.iter().map(Place::to_string).collect()))
            .collect()
    }

    #[test]
    fn a_code_block_hides_no_finding_after_it() {
        let second = "**Finding 2, LOW, x: second.**\n- see `b.rs:2`.";
        let expected = |first: &[&str]| {
            vec![
                (
                    "first".to_owned(),
                    first.iter().map(|&p| p.to_owned()).collect(),
                ),
                ("second".to_owned(), vec!["b.rs:2".to_owned()]),
            ]
        };
        // Opened on a bullet's line, and never closed: the bullet ends it.
        let on_a_bullet = format!(
            "**Finding 1, LOW, x: first.**\n- ```rust\n  `a.rs:1`\n- next (`a.rs:5`)\n\n{second}"
        );
        assert_eq!(read(&on_a_bullet), expected(&["a.rs:5"]));
        // Never closed at all: the next heading ends it.
        let unclosed = format!("**Finding 1, LOW, x: first.**\n```\n`a.rs:1`\n{second}");
        assert_eq!(read(&unclosed), expected(&[]));
        // A longer fence isn't closed by a shorter one inside it.
        let nested = format!(
            "**Finding 1, LOW, x: first.**\n- `a.rs:3`\n````\n```\n`a.rs:1`\n```\n````\n{second}"
        );
        assert_eq!(read(&nested), expected(&["a.rs:3"]));
        // Nor by the other fence character.
        let other = format!("**Finding 1, LOW, x: first.**\n```\n~~~\n`a.rs:1`\n```\n{second}");
        assert_eq!(read(&other), expected(&[]));
        let found = findings(&nested);
        assert!(found[0].text.ends_with("```\n````"), "{:?}", found[0].text);
        assert!(!found[0].text.contains("second"));
        // Inline code with three backticks isn't a fence.
        let inline = format!("**Finding 1, LOW, x: first.**\n```x``` `a.rs:4`\n{second}");
        assert_eq!(read(&inline), expected(&["a.rs:4"]));
    }

    #[test]
    fn a_finding_ends_where_the_review_goes_on() {
        let text = "**Finding 1, LOW, x: first.**\n- **Fix:** this.\n\n  More on it (`a.rs:1`).\n\n\
                    Overall the change is sound (`z.rs:9`).\n\n---\n";
        let found = findings(text);
        assert_eq!(found.len(), 1);
        assert!(
            found[0].text.ends_with("More on it (`a.rs:1`)."),
            "{:?}",
            found[0].text
        );
        assert_eq!(read(text)[0].1, ["a.rs:1"]);
        // A rule ends it too, and tabs become spaces.
        let found = findings("**Finding 1, LOW, x: y.**\n```\n\tindented\n```\n---\nafter");
        assert_eq!(
            found[0].text,
            "**Finding 1, LOW, x: y.**\n```\n    indented\n```"
        );
    }

    #[test]
    fn a_line_of_the_old_version_is_read_either_way() {
        let text = "**Finding 1, LOW, x: y.**\n\
            - `a.rs:480` (old), `b.rs:481 (old)`, `c.rs:3(old)`, `d.rs:4`(old).\n\
            - `e.rs:5-7 (old)`; not: `f.rs:9` (older code), `g.rs:10` (old path), \
              `h.rs:11 (older)`, `i.rs:12`  (old).\n\
            - `a.rs:5` and `a.rs:5 (old)` are two places.";
        let expected = [
            "a.rs:480 (old)",
            "b.rs:481 (old)",
            "c.rs:3 (old)",
            "d.rs:4 (old)",
            "e.rs:5-7 (old)",
            "f.rs:9",
            "g.rs:10",
            "i.rs:12",
            "a.rs:5",
            "a.rs:5 (old)",
        ];
        assert_eq!(read(text)[0].1, expected);
        let found = &findings(text)[0].places;
        assert!(found[4].old && (found[4].line, found[4].last) == (5, 7));
        assert!(!found[5].old && !found[8].old);
    }

    #[test]
    fn a_range_keeps_both_ends() {
        let text = "**Finding 1, LOW, x: y.**\n- `a.rs:90-130`, `a.rs:5-3`, `a.rs:0`, `a.rs:7-`";
        assert_eq!(read(text)[0].1, ["a.rs:90-130"]);
    }

    #[test]
    fn text_without_findings_has_none() {
        assert!(findings("Looks fine. See `calc.rs:2`.").is_empty());
        // Not the guide's heading.
        assert!(findings("**Finding one, LOW: x.**").is_empty());
        assert!(findings("**Finding 1: x.**").is_empty());
        assert!(findings("Finding 1, LOW, x: y.").is_empty());
    }
}

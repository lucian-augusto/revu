//! The findings in what the agent wrote, as the review guide lays them out
//! (`**Finding 1, LOW, …: the problem.**` and its bullets), with the lines
//! each names as `path:line`: for the reviewer to turn one into a draft
//! comment.
//!
//! The agent's text can be steered by the pull request's author, so it is
//! read as data: cleaned of hidden characters, bounded, and never acted on.
//! A place is only a claim; the caller checks it against the diff.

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

/// A line a finding names: `calc.rs:10`, or the first line of
/// `calc.rs:1-11`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub path: String,
    pub line: u32,
}

/// The findings in `text`, in order.
pub fn findings(text: &str) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut current: Option<(Finding, Vec<String>)> = None;
    let mut fenced = false;
    for line in text.lines() {
        let clean = plain(line);
        let fence = clean.trim_start().starts_with("```") || clean.trim_start().starts_with("~~~");
        if !fenced {
            if let Some(heading) = heading(&clean) {
                finish(&mut found, current.take());
                if found.len() == MAX_FINDINGS {
                    return found;
                }
                current = Some((heading, vec![clean]));
                continue;
            }
            // Another paragraph or a heading of the review: the finding is over.
            let ends = clean.starts_with("**") || clean.starts_with('#');
            if ends {
                finish(&mut found, current.take());
            }
        }
        if let Some((finding, lines)) = &mut current {
            if !fenced {
                places(&clean, &mut finding.places);
            }
            lines.push(clean);
        }
        if fence {
            fenced = !fenced;
        }
    }
    finish(&mut found, current);
    found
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

/// The `path:line` places in `line`'s code spans, added to `into` once
/// each, up to [`MAX_PLACES`].
fn places(line: &str, into: &mut Vec<Place>) {
    // Code spans are the odd parts between backticks.
    for span in line.split('`').skip(1).step_by(2) {
        if into.len() == MAX_PLACES {
            return;
        }
        if let Some(place) = place(span)
            && !into.contains(&place)
        {
            into.push(place);
        }
    }
}

/// `path:line` or `path:first-last`: a relative path without spaces.
fn place(span: &str) -> Option<Place> {
    let (path, lines) = span.rsplit_once(':')?;
    let first = lines.split_once('-').map_or(lines, |(first, _)| first);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(first) || !lines.split('-').all(digits) || lines.split('-').count() > 2 {
        return None;
    }
    let line: u32 = first.parse().ok().filter(|&n| n > 0)?;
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
        // The heading's place first, a range's first line; nothing that
        // climbs, is absolute or has a space.
        assert_eq!(
            second.places,
            [place("src/lib.rs", 40), place("src/lib.rs", 41)]
        );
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

    #[test]
    fn text_without_findings_has_none() {
        assert!(findings("Looks fine. See `calc.rs:2`.").is_empty());
        // Not the guide's heading.
        assert!(findings("**Finding one, LOW: x.**").is_empty());
        assert!(findings("**Finding 1: x.**").is_empty());
        assert!(findings("Finding 1, LOW, x: y.").is_empty());
    }
}

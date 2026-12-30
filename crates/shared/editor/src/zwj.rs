//! Unicode's recommended emoji ZWJ sequences (👨‍👩‍👧, 👩🏽‍💻): the only
//! places a zero-width joiner is drawn as part of an emoji. Anywhere else
//! it is a token, so `😀‍😀` can't hide one.
//!
//! The list is `zwj_table.rs`, made from Unicode's
//! `data/emoji-zwj-sequences.txt` by this module's test. The test fails
//! while the table and the file differ, or while the table's Unicode
//! version isn't the one `unicode-segmentation` splits text by.
//!
//! For a new Unicode version:
//! 1. Bump `unicode-segmentation` to the release that follows it.
//! 2. Replace the file with the new one from
//!    <https://www.unicode.org/Public/emoji/latest/emoji-zwj-sequences.txt>.
//! 3. Run `UPDATE_ZWJ_TABLE=1 cargo test -p revu-editor zwj`. It rewrites
//!    the table, but the version test still fails this once: the test was
//!    compiled with the old table.
//! 4. Run `cargo test -p revu-editor zwj` again, without the variable: it
//!    now passes.

use std::collections::HashSet;
use std::sync::OnceLock;

use crate::zwj_table::{MAX_CHARS, SEQUENCES};

/// The longest of Unicode's sequences at the start of `chars` (a
/// grapheme's characters and their byte offsets in it), as a count of
/// characters, if one is there. Sequences are taken exactly as Unicode
/// lists them: with every variation selector they're listed with.
pub(crate) fn sequence_at(grapheme: &str, chars: &[(usize, char)]) -> Option<usize> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    let set = SET.get_or_init(|| SEQUENCES.iter().copied().collect());
    let start = chars.first()?.0;
    // A sequence has at least three characters: emoji, joiner, emoji.
    (3..=MAX_CHARS.min(chars.len())).rev().find(|&n| {
        let end = chars.get(n).map_or(grapheme.len(), |&(offset, _)| offset);
        set.contains(&grapheme[start..end])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zwj_table::UNICODE_VERSION;

    const SOURCE: &str = include_str!("../data/emoji-zwj-sequences.txt");

    /// `zwj_table.rs` as Unicode's file makes it.
    fn generated() -> String {
        let version = SOURCE
            .lines()
            .find_map(|line| line.strip_prefix("# Version: "))
            .expect("the file names its version");
        let (major, minor) = version.trim().split_once('.').expect("major.minor");
        let mut sequences: Vec<String> = SOURCE
            .lines()
            .map(|line| line.split('#').next().unwrap_or("").trim())
            .filter(|line| !line.is_empty())
            .map(|line| {
                let points = line.split(';').next().unwrap_or("");
                points
                    .split_whitespace()
                    .map(|hex| {
                        let code = u32::from_str_radix(hex, 16).expect("a hex code point");
                        format!("\\u{{{code:X}}}")
                    })
                    .collect()
            })
            .collect();
        sequences.sort_unstable();
        sequences.dedup();
        let longest = SOURCE
            .lines()
            .map(|line| line.split('#').next().unwrap_or("").trim())
            .filter(|line| !line.is_empty())
            .map(|line| {
                line.split(';')
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .count()
            })
            .max()
            .unwrap_or(0);
        let mut out = String::new();
        out.push_str(
            "// Generated from data/emoji-zwj-sequences.txt by `zwj::tests`: don't edit.\n",
        );
        out.push_str("// To regenerate: `UPDATE_ZWJ_TABLE=1 cargo test -p revu-editor zwj`.\n\n");
        out.push_str("/// The Unicode version the sequences are from.\n#[cfg(test)]\n");
        out.push_str(&format!(
            "pub(crate) const UNICODE_VERSION: (u64, u64, u64) = ({major}, {minor}, 0);\n"
        ));
        out.push_str("/// The longest sequence, in characters.\n");
        out.push_str(&format!("pub(crate) const MAX_CHARS: usize = {longest};\n"));
        out.push_str("/// Unicode's recommended emoji ZWJ sequences, fully qualified.\n");
        out.push_str(&format!(
            "pub(crate) static SEQUENCES: [&str; {}] = [\n",
            sequences.len()
        ));
        for sequence in &sequences {
            out.push_str(&format!("    \"{sequence}\",\n"));
        }
        out.push_str("];\n");
        out
    }

    #[test]
    fn the_table_is_unicodes_file() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/zwj_table.rs");
        let fresh = generated();
        if std::env::var_os("UPDATE_ZWJ_TABLE").is_some() {
            std::fs::write(path, &fresh).expect("write zwj_table.rs");
        }
        let table = std::fs::read_to_string(path).expect("read zwj_table.rs");
        assert!(
            table == fresh,
            "zwj_table.rs doesn't match data/emoji-zwj-sequences.txt: \
             run `UPDATE_ZWJ_TABLE=1 cargo test -p revu-editor zwj`"
        );
    }

    #[test]
    fn the_table_follows_the_unicode_version_text_is_split_by() {
        assert_eq!(UNICODE_VERSION, unicode_segmentation::UNICODE_VERSION);
    }

    fn found(text: &str) -> Option<usize> {
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        sequence_at(text, &chars)
    }

    #[test]
    fn every_sequence_is_found_whole() {
        for sequence in SEQUENCES {
            assert_eq!(
                found(sequence),
                Some(sequence.chars().count()),
                "{sequence}"
            );
        }
    }

    #[test]
    fn the_longest_sequence_at_the_start_is_found() {
        // 👨‍👩‍👧‍👦 holds 👨‍👩‍👧, which is a sequence too.
        assert_eq!(found("👨\u{200D}👩\u{200D}👧\u{200D}👦"), Some(7));
        assert_eq!(found("👨\u{200D}👩\u{200D}👧\u{200D}😀"), Some(5));
        assert_eq!(found("😀\u{200D}😀"), None);
        assert_eq!(found("©\u{200D}©"), None);
        // Fully qualified only: 👁️‍🗨️ without its selectors isn't listed.
        assert_eq!(found("👁\u{200D}🗨"), None);
        assert_eq!(found("👁\u{FE0F}\u{200D}🗨\u{FE0F}"), Some(5));
    }
}

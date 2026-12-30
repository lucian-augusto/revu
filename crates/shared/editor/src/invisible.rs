//! Which characters draw nothing, and so are shown as tokens.

/// The default test for characters the editor shows as `⟨U+XXXX⟩` tokens:
/// control characters (terminal escapes among them), format characters
/// such as zero-width spaces and bidirectional controls, and other
/// characters that draw nothing (variation selectors, fillers, tags).
///
/// Control characters are shown as tokens whatever the test says, except a
/// line break or a tab. A variation selector that is part of a well-formed
/// emoji is drawn as part of it, and a joiner only inside one of Unicode's
/// recommended emoji ZWJ sequences (👨‍👩‍👧).
pub fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            // Format characters (Unicode 16 category Cf).
            '\u{00AD}'
                | '\u{0600}'..='\u{0605}'
                | '\u{061C}'
                | '\u{06DD}'
                | '\u{070F}'
                | '\u{0890}'..='\u{0891}'
                | '\u{08E2}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{110BD}'
                | '\u{110CD}'
                | '\u{13430}'..='\u{1343F}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0001}'
                | '\u{E0020}'..='\u{E007F}'
                // Invisible, but not Cf.
                | '\u{034F}'
                | '\u{115F}'..='\u{1160}'
                | '\u{17B4}'..='\u{17B5}'
                | '\u{180B}'..='\u{180D}'
                | '\u{180F}'
                | '\u{2028}'..='\u{2029}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FFA0}'
                | '\u{E0100}'..='\u{E01EF}'
        )
}

/// Zero-width joiner: glues emoji into one (👨‍👩‍👧).
pub(crate) const ZWJ: char = '\u{200D}';
/// Variation selectors 15 and 16: draw the character before as text or as
/// an emoji (❤ / ❤️).
pub(crate) const VS15: char = '\u{FE0E}';
pub(crate) const VS16: char = '\u{FE0F}';

/// Whether `c` is an emoji that a skin tone or a variation selector may
/// follow: the common blocks of Unicode's
/// Extended_Pictographic property. A character missing here only means what
/// follows it shows as a token.
pub(crate) fn is_pictograph(c: char) -> bool {
    matches!(
        c,
        '\u{00A9}'
            | '\u{00AE}'
            | '\u{203C}'
            | '\u{2049}'
            | '\u{2122}'
            | '\u{2139}'
            | '\u{2194}'..='\u{21AA}'
            | '\u{231A}'..='\u{23FF}'
            | '\u{24C2}'
            | '\u{25AA}'..='\u{25FE}'
            | '\u{2600}'..='\u{27BF}'
            | '\u{2934}'..='\u{2935}'
            | '\u{2B05}'..='\u{2B55}'
            | '\u{3030}'
            | '\u{303D}'
            | '\u{3297}'
            | '\u{3299}'
            | '\u{1F000}'..='\u{1FAFF}'
    )
}

/// A keycap's base (1️⃣ #️⃣ *️⃣): ordinary text unless the keycap mark
/// follows, so it takes a variation selector only right before that mark.
pub(crate) fn is_keycap_base(c: char) -> bool {
    matches!(c, '0'..='9' | '#' | '*')
}

/// Combining enclosing keycap: turns `1` + VS16 into 1️⃣.
pub(crate) const KEYCAP: char = '\u{20E3}';

/// Skin tones (🏻 … 🏿): visible, and they may sit between an emoji and a
/// joiner (👩🏽‍💻).
pub(crate) fn is_skin_tone(c: char) -> bool {
    ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_bidi_and_zero_width_characters_are_invisible() {
        for c in [
            '\x1b',
            '\x07',
            '\u{9b}',
            '\u{202E}',
            '\u{2066}',
            '\u{200B}',
            '\u{FEFF}',
            ZWJ,
            VS16,
            '\u{E0041}',
        ] {
            assert!(is_invisible(c), "{:04X}", c as u32);
        }
        for c in ['a', ' ', 'é', '😀', '\u{0301}', '中'] {
            assert!(!is_invisible(c), "{:04X}", c as u32);
        }
    }
}

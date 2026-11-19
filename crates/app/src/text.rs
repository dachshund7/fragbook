//! Positions in text, in the units each toolkit counts in
//!
//! The models keep byte offsets into UTF-8 strings, as Rust and Pango's attributes do. GTK's
//! `Editable` counts characters, and WinUI counts UTF-16 code units. Every function here takes
//! any offset: one past the end counts as the end, and one inside a character as the start of
//! that character.

/// `offset`, or the end of `text` if it's past the end, moved back to the start of the character
/// it's in
#[must_use]
pub fn floor_boundary(text: &str, offset: usize) -> usize {
    text.floor_char_boundary(offset)
}

/// The part of `text` in `range`, with each end moved back to the start of the character it's in
#[must_use]
pub fn slice(text: &str, range: std::ops::Range<usize>) -> &str {
    let start = floor_boundary(text, range.start);
    let end = floor_boundary(text, range.end).max(start);

    text.get(start..end).unwrap_or_default()
}

/// The character offset of the byte offset `byte`
#[must_use]
pub fn byte_to_char(text: &str, byte: usize) -> usize {
    slice(text, 0..byte).chars().count()
}

/// The byte offset of the character offset `char`
#[must_use]
pub fn char_to_byte(text: &str, char: usize) -> usize {
    text.char_indices()
        .nth(char)
        .map_or(text.len(), |(byte, _char)| byte)
}

/// The UTF-16 offset of the byte offset `byte`
#[must_use]
pub fn byte_to_utf16(text: &str, byte: usize) -> usize {
    slice(text, 0..byte).chars().map(char::len_utf16).sum()
}

/// The byte offset of the UTF-16 offset `utf16`. An offset between the two halves of a
/// surrogate pair counts as the start of the pair.
#[must_use]
pub fn utf16_to_byte(text: &str, utf16: usize) -> usize {
    let mut units = 0;

    for (byte, char) in text.char_indices() {
        units += char.len_utf16();
        if units > utf16 {
            return byte;
        }
    }

    text.len()
}

#[cfg(test)]
mod tests {
    use super::{byte_to_char, byte_to_utf16, char_to_byte, slice, utf16_to_byte};
    use crate::tests::random_text;

    // "é" is 2 bytes and 1 UTF-16 unit, "😀" 4 bytes and 2 units
    const TEXT: &str = "aé😀b";

    #[test]
    fn test_byte_to_char() {
        let chars: Vec<usize> = (0..=9).map(|byte| byte_to_char(TEXT, byte)).collect();

        assert_eq!(chars, [0, 1, 1, 2, 2, 2, 2, 3, 4, 4]);
    }

    #[test]
    fn test_char_to_byte() {
        let bytes: Vec<usize> = (0..=5).map(|char| char_to_byte(TEXT, char)).collect();

        assert_eq!(bytes, [0, 1, 3, 7, 8, 8]);
    }

    #[test]
    fn test_byte_to_utf16() {
        let units: Vec<usize> = (0..=9).map(|byte| byte_to_utf16(TEXT, byte)).collect();

        assert_eq!(units, [0, 1, 1, 2, 2, 2, 2, 4, 5, 5]);
    }

    #[test]
    fn test_utf16_to_byte() {
        let bytes: Vec<usize> = (0..=6).map(|unit| utf16_to_byte(TEXT, unit)).collect();

        assert_eq!(bytes, [0, 1, 3, 3, 7, 8, 8]);
    }

    #[test]
    fn test_slice_clamps() {
        assert_eq!(slice(TEXT, 2..5), "é");
        assert_eq!(slice(TEXT, 5..5), "");
        assert_eq!(slice(TEXT, 7..100), "b");
    }

    #[test]
    fn test_round_trips() {
        for text in random_text(500) {
            for (byte, _char) in text.char_indices() {
                assert_eq!(char_to_byte(&text, byte_to_char(&text, byte)), byte);
                assert_eq!(utf16_to_byte(&text, byte_to_utf16(&text, byte)), byte);
            }
        }
    }
}

//! The text that searches compare, made insensitive to case, accents, the kinds of quotes and
//! dashes, and spacing

use unicode_normalization::UnicodeNormalization;

/// `s` folded for a search: "Bädwater" becomes "badwater", "Medic’s" "medic's", "a – b" "a - b"
/// and "5″9" `5"9`, so that each can be typed on any keyboard. Runs of whitespace become one
/// space, without any at the ends. The compatibility decomposition also turns the styled letters
/// some players' names use (𝕾𝖕𝖞, ｓｐｙ) into plain ones.
#[must_use]
pub fn fold(s: &str) -> String {
    let mut folded = String::with_capacity(s.len());
    if s.is_ascii() {
        // Whitespace as `char::is_whitespace` has it, which counts the vertical tab, unlike
        // `u8::is_ascii_whitespace`
        let mut space = false;
        for byte in s.bytes() {
            if matches!(byte, b' ' | b'\t'..=b'\r') {
                space = !folded.is_empty();
            } else {
                if space {
                    folded.push(' ');
                    space = false;
                }
                folded.push(char::from(byte.to_ascii_lowercase()));
            }
        }
    } else {
        fold_into(s, &mut folded);
    }
    folded
}

fn fold_into(s: &str, folded: &mut String) {
    // A double prime, as in 5″9 for inches, is a `"` to a search, and a prime a `'`. The
    // decomposition below would split the double prime into two primes, so it's replaced first.
    let replaced;
    let s = if s.contains('\u{2033}') {
        replaced = s.replace('\u{2033}', "\"");
        &replaced
    } else {
        s
    };

    // The compatibility decomposition splits accented letters into the letter and a combining
    // mark, which is dropped
    let mut space = false;
    for c in s.nfkd().flat_map(char::to_lowercase) {
        match c {
            '\u{0300}'..='\u{036f}'
            | '\u{1ab0}'..='\u{1aff}'
            | '\u{1dc0}'..='\u{1dff}'
            | '\u{20d0}'..='\u{20ff}'
            | '\u{fe20}'..='\u{fe2f}' => continue,
            _ if c.is_whitespace() => {
                space = !folded.is_empty();
                continue;
            }
            _ => (),
        }
        if space {
            folded.push(' ');
            space = false;
        }
        match c {
            // Letters that don't decompose into a base letter
            'ß' => folded.push_str("ss"),
            'æ' => folded.push_str("ae"),
            'œ' => folded.push_str("oe"),
            'ø' => folded.push('o'),
            'ł' => folded.push('l'),
            '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' | '\u{02bc}' | '\u{2032}' => {
                folded.push('\'');
            }
            '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{201f}' => folded.push('"'),
            '\u{2010}'..='\u{2015}' | '\u{2212}' => folded.push('-'),
            _ => folded.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fold;

    #[test]
    fn test_fold() {
        assert_eq!(fold("  Bad  Water\t"), "bad water");
        assert_eq!(fold("Bädwater"), "badwater");
        assert_eq!(fold("Medic’s “Uber”"), "medic's \"uber\"");
        assert_eq!(fold("a – b − c"), "a - b - c");
        assert_eq!(fold("5″9 7′"), "5\"9 7'");
        assert_eq!(fold("Straße Ærø"), "strasse aero");
        assert_eq!(fold("𝕾𝖕𝖞 ｓｐｙ"), "spy spy");
        assert_eq!(fold("\u{a0}x\u{2003}y "), "x y");
        assert_eq!(fold(""), "");
    }

    #[test]
    fn test_the_ascii_path_agrees() {
        for text in ["A\u{b}B", " a  b ", "MiXeD", "\t\n"] {
            let mut slow = String::new();
            super::fold_into(text, &mut slow);
            assert_eq!(fold(text), slow, "{text:?}");
        }
    }
}

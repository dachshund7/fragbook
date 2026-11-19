//! The demo list's search language
//!
//! A query is split into tokens at each space outside quotes. A token `key:value` with a known
//! key is a filter, and `!key:value` excludes the demos the filter matches. Any other token
//! searches all of a demo's text, `key:value` with an unknown key included. In a token, `"`
//! starts and ends a quoted part, in which spaces don't split, and `\` escapes the character
//! after it. Decoding removes the quotes, and the backslashes before `\`, a space and `"`.
//!
//! Filters of one kind match a demo if any of them does, and filters of different kinds must all
//! match (`fragbook_core::demo::Filter`).

use std::{borrow::Cow, ops::Range};

use fragbook_core::demo::Filter;

use crate::text;

/// A key of the search language
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FilterKey {
    /// `stv` or `pov`
    Type,
    /// The text of a bookmark or killstreak
    Event,
    /// The file name
    Name,
    Map,
    /// The player who recorded the demo
    Player,
    Tag,
    /// `events` or `tags`: demos that have any
    Has,
}

impl FilterKey {
    /// Every key, in the order autocompletion offers them
    pub const ALL: [Self; 7] = [
        Self::Type,
        Self::Event,
        Self::Name,
        Self::Map,
        Self::Player,
        Self::Tag,
        Self::Has,
    ];

    /// The key as it's typed
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Type => "type",
            Self::Event => "event",
            Self::Name => "name",
            Self::Map => "map",
            Self::Player => "player",
            Self::Tag => "tag",
            Self::Has => "has",
        }
    }

    /// The key typed as `key`. Keys are case-sensitive.
    #[must_use]
    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|filter_key| filter_key.as_str() == key)
    }

    fn filter(self, value: String) -> Filter {
        match self {
            Self::Type => Filter::DemoType(value),
            Self::Event => Filter::Event(value),
            Self::Name => Filter::FileName(value),
            Self::Map => Filter::MapName(value),
            Self::Player => Filter::PlayerName(value),
            Self::Tag => Filter::TagName(value),
            Self::Has => Filter::Has(value),
        }
    }
}

/// A token of a query, and where it is in the query
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// The token's bytes in the query, without the spaces around it. Empty for the token between
    /// two spaces in a row.
    pub range: Range<usize>,
    pub kind: TokenKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenKind {
    /// Free text, decoded
    Text(String),
    /// `key:value` with a known key, or `!key:value` if `negated`. The value is decoded.
    Filter {
        key: FilterKey,
        negated: bool,
        value: String,
    },
    /// `key:value` with a key the language doesn't know, such as a misspelt one. `key` is as
    /// typed, with its `!`, and the value is decoded. It searches as free text.
    InvalidFilter { key: String, value: String },
}

impl Token {
    /// Where the key of a filter is, with its `!`, for highlighting
    #[must_use]
    pub fn key_range(&self) -> Option<Range<usize>> {
        let key_len = match &self.kind {
            TokenKind::Text(_) => return None,
            TokenKind::Filter { key, negated, .. } => usize::from(*negated) + key.as_str().len(),
            TokenKind::InvalidFilter { key, .. } => key.len(),
        };

        Some(self.range.start..self.range.start + key_len)
    }

    /// Where the value of a filter is, after its `:`, as typed
    #[must_use]
    pub fn value_range(&self) -> Option<Range<usize>> {
        let key_range = self.key_range()?;

        Some(key_range.end + 1..self.range.end)
    }

    /// The backend filter for the token, or `None` for one that filters nothing: empty text, or
    /// a filter with an empty value, as while it's being typed
    #[must_use]
    pub fn to_filter(&self) -> Option<Filter> {
        match &self.kind {
            TokenKind::Text(text) if text.is_empty() => None,
            TokenKind::Text(text) => Some(Filter::FreeText(text.clone())),
            TokenKind::Filter { value, .. } if value.is_empty() => None,
            TokenKind::Filter {
                key,
                negated,
                value,
            } => {
                let filter = key.filter(value.clone());

                Some(if *negated {
                    Filter::Not(Box::new(filter))
                } else {
                    filter
                })
            }
            TokenKind::InvalidFilter { key, value } => {
                Some(Filter::FreeText(format!("{key}:{value}")))
            }
        }
    }
}

/// The tokens of `query`, in order. Joined with single spaces, their ranges give the query back.
#[must_use]
pub fn tokenize(query: &str) -> Vec<Token> {
    split(query)
        .into_iter()
        .map(|range| Token {
            kind: parse_token(text::slice(query, range.clone())),
            range,
        })
        .collect()
}

/// The backend filters that `query` asks for
#[must_use]
pub fn filters(query: &str) -> Vec<Filter> {
    tokenize(query)
        .iter()
        .filter_map(Token::to_filter)
        .collect()
}

/// The byte ranges of the tokens of `query`: the parts between spaces that aren't quoted or
/// escaped
pub(crate) fn split(query: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;

    for (index, symbol) in query.char_indices() {
        if escaped {
            escaped = false;
        } else if symbol == '\\' {
            escaped = true;
        } else if symbol == '"' {
            quoted = !quoted;
        } else if symbol == ' ' && !quoted {
            ranges.push(start..index);
            start = index + 1;
        }
    }
    ranges.push(start..query.len());

    ranges
}

/// What the token `raw` is
pub(crate) fn parse_token(raw: &str) -> TokenKind {
    if let Some((key, value)) = raw.split_once(':')
        && is_key(key)
    {
        let value = decode_value(value);
        let (negated, bare_key) = match key.strip_prefix('!') {
            Some(bare_key) => (true, bare_key),
            None => (false, key),
        };

        return match FilterKey::parse(bare_key) {
            Some(key) => TokenKind::Filter {
                key,
                negated,
                value,
            },
            None => TokenKind::InvalidFilter {
                key: key.to_owned(),
                value,
            },
        };
    }

    TokenKind::Text(decode_value(raw))
}

/// Whether `key` has the shape of a key, known or not: ASCII letters, digits, `-` and `_`, after
/// an optional `!`
fn is_key(key: &str) -> bool {
    let bare_key = key.strip_prefix('!').unwrap_or(key);

    !bare_key.is_empty()
        && bare_key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// `value` without its quotes, and with `\\`, `\ ` and `\"` unescaped. Other backslashes stay.
#[must_use]
pub fn decode_value(value: &str) -> String {
    let mut decoded = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();

    while let Some(char) = chars.next() {
        match char {
            '\\' if matches!(chars.peek(), Some('\\' | ' ' | '"')) => decoded.extend(chars.next()),
            '"' => {}
            char => decoded.push(char),
        }
    }

    decoded
}

/// `value` as it must be typed to stay one token and decode to itself: quoted, with `\` and `"`
/// escaped, if it holds whitespace, `"` or `\`, else unchanged
#[must_use]
pub fn quote_value(value: &str) -> Cow<'_, str> {
    if value.contains(|char: char| char.is_whitespace() || char == '"' || char == '\\') {
        let escaped = value.replace('\\', r"\\").replace('"', r#"\""#);

        Cow::Owned(format!("\"{escaped}\""))
    } else {
        Cow::Borrowed(value)
    }
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    clippy::string_slice,
    reason = "a test that slices wrongly fails"
)]
mod tests {
    use fragbook_core::demo::Filter;

    use super::{FilterKey, Token, TokenKind, decode_value, filters, quote_value, tokenize};
    use crate::{tests::random_text, text};

    fn raw_tokens(query: &str) -> Vec<&str> {
        tokenize(query)
            .into_iter()
            .map(|token| text::slice(query, token.range))
            .collect()
    }

    fn free_text(text: &str) -> Filter {
        Filter::FreeText(text.to_owned())
    }

    #[test]
    fn test_splits_on_spaces_only() {
        assert_eq!(raw_tokens("a b\tc"), ["a", "b\tc"]);
    }

    #[test]
    fn test_keeps_empty_tokens() {
        assert_eq!(raw_tokens(" a  b "), ["", "a", "", "b", ""]);
        assert_eq!(raw_tokens(""), [""]);
    }

    #[test]
    fn test_quotes_and_escapes_keep_spaces() {
        assert_eq!(
            raw_tokens(r#"tag:"a b" name:x\ y "c\" d" e"#),
            [r#"tag:"a b""#, r"name:x\ y", r#""c\" d""#, "e"]
        );
        // An unterminated quote runs to the end
        assert_eq!(raw_tokens(r#"a "b c"#), ["a", r#""b c"#]);
    }

    #[test]
    fn test_filters() {
        assert_eq!(
            filters("type:stv event:x name:n map:m player:p tag:t has:tags"),
            [
                Filter::DemoType("stv".into()),
                Filter::Event("x".into()),
                Filter::FileName("n".into()),
                Filter::MapName("m".into()),
                Filter::PlayerName("p".into()),
                Filter::TagName("t".into()),
                Filter::Has("tags".into()),
            ]
        );
    }

    #[test]
    fn test_negation() {
        assert_eq!(
            filters("!tag:pub"),
            [Filter::Not(Box::new(Filter::TagName("pub".into())))]
        );
        // Only known keys negate
        assert_eq!(filters("!foo:bar"), [free_text("!foo:bar")]);
        assert_eq!(filters("!pub"), [free_text("!pub")]);
        assert_eq!(filters("!!tag:x"), [free_text("!!tag:x")]);
    }

    #[test]
    fn test_empty_values_filter_nothing() {
        assert_eq!(filters("tag: !map: a  b"), [free_text("a"), free_text("b")]);
        assert_eq!(filters(r#"tag:"""#), []);
    }

    #[test]
    fn test_unknown_keys_are_text() {
        assert_eq!(filters("foo:bar"), [free_text("foo:bar")]);
        assert_eq!(filters("my-key_1:"), [free_text("my-key_1:")]);
        // Keys are case-sensitive
        assert_eq!(filters("Tag:x"), [free_text("Tag:x")]);
        // The value of an unknown key is decoded too
        assert_eq!(filters(r#"foo:"a b""#), [free_text("foo:a b")]);
    }

    #[test]
    fn test_tokens_that_arent_filters() {
        // Not the shape of a key
        assert_eq!(
            filters("a.b:c :x é:y"),
            [free_text("a.b:c"), free_text(":x"), free_text("é:y")]
        );
        // The value may hold more colons
        assert_eq!(filters("map:cp_a:b"), [Filter::MapName("cp_a:b".into())]);
    }

    #[test]
    fn test_decode_value() {
        assert_eq!(decode_value(r#""a b""#), "a b");
        assert_eq!(decode_value(r#"a\ b\"c\\d"#), r#"a b"c\d"#);
        // Other escapes stay as they are
        assert_eq!(decode_value(r"a\nb\"), r"a\nb\");
        assert_eq!(decode_value(r#"x"y"z"#), "xyz");
    }

    #[test]
    fn test_quote_value() {
        assert_eq!(quote_value("cp_badlands"), "cp_badlands");
        assert_eq!(quote_value("a b"), r#""a b""#);
        assert_eq!(quote_value(r#"say "hi"\"#), r#""say \"hi\"\\""#);
        assert_eq!(quote_value(""), "");
    }

    #[test]
    fn test_token_ranges() {
        let tokens = tokenize("ab !tag:é x:y");

        assert_eq!(
            tokens[1],
            Token {
                range: 3..10,
                kind: TokenKind::Filter {
                    key: FilterKey::Tag,
                    negated: true,
                    value: "é".into()
                }
            }
        );
        assert_eq!(tokens[1].key_range(), Some(3..7));
        assert_eq!(tokens[1].value_range(), Some(8..10));
        assert_eq!(tokens[2].key_range(), Some(11..12));
        assert_eq!(tokens[0].key_range(), None);
    }

    #[test]
    fn test_tokens_join_to_the_query() {
        for query in random_text(2000) {
            let ranges: Vec<_> = tokenize(&query)
                .into_iter()
                .map(|token| token.range)
                .collect();

            let joined: Vec<&str> = ranges.iter().map(|range| &query[range.clone()]).collect();
            assert_eq!(joined.join(" "), query);
            for token in tokenize(&query) {
                if let Some(value_range) = token.value_range() {
                    assert!(query.is_char_boundary(value_range.start));
                    assert_eq!(&query[value_range.start - 1..value_range.start], ":");
                }
            }
        }
    }

    #[test]
    fn test_quoted_values_decode_to_themselves() {
        for value in random_text(2000) {
            let quoted = quote_value(&value);
            assert_eq!(decode_value(&quoted), value);

            let query = format!("tag:{quoted}");
            let tokens = tokenize(&query);
            let [token] = tokens.as_slice() else {
                panic!("{query:?} is more than one token");
            };
            assert_eq!(
                token.kind,
                TokenKind::Filter {
                    key: FilterKey::Tag,
                    negated: false,
                    value
                }
            );
        }
    }
}
